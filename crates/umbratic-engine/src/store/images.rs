use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::model::{ImageAttachment, MessageImage};
use crate::providers::{Seen, STEP_PICTURE_BYTES};

use super::{convert_to_png, decode_base64, encode_base64, percent_decode, random_id, Result, Store};

/// A picture larger than this is not kept with the reply that shows it: a phone is still sent one of this size whole.
const SHOWN_PICTURE_BYTES: usize = 12 << 20;
/// At most this many images are kept with a channel's unsent draft.
pub const MAX_DRAFT_IMAGES: usize = 16;
/// At most this many bytes of `data:` URLs are kept with a channel's unsent draft.
pub const MAX_DRAFT_IMAGE_BYTES: usize = 48 << 20;
/// At most this many bytes for a project's chosen picture.
pub const MAX_PROJECT_PICTURE_BYTES: usize = 5 << 20;

const IMAGE_CACHE_MAX_ENTRIES: usize = 64;
const IMAGE_CACHE_MAX_BYTES: usize = 24 << 20;
const IMAGE_CACHE_ENTRY_CAP: usize = 4 << 20;

type ImageKey = (PathBuf, u32);
type CachedImage = (Arc<Vec<u8>>, &'static str);

#[derive(Default)]
pub(super) struct ImageCache {
    entries: HashMap<ImageKey, CachedImage>,
    order: VecDeque<ImageKey>,
    total_bytes: usize,
}

impl ImageCache {
    fn get(&mut self, key: &(PathBuf, u32)) -> Option<(Arc<Vec<u8>>, &'static str)> {
        let hit = self.entries.get(key).map(|(bytes, media)| (Arc::clone(bytes), *media))?;
        if let Some(pos) = self.order.iter().position(|existing| existing == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.clone());
        Some(hit)
    }

    fn insert(&mut self, key: (PathBuf, u32), bytes: Arc<Vec<u8>>, media_type: &'static str) {
        let len = bytes.len();
        if len > IMAGE_CACHE_ENTRY_CAP {
            return;
        }
        if let Some((prev, _)) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.len());
            if let Some(pos) = self.order.iter().position(|existing| existing == &key) {
                self.order.remove(pos);
            }
        }
        while self.entries.len() >= IMAGE_CACHE_MAX_ENTRIES || self.total_bytes + len > IMAGE_CACHE_MAX_BYTES {
            let Some(oldest) = self.order.pop_front() else { break };
            if let Some((evicted, _)) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
            }
        }
        self.total_bytes += len;
        self.order.push_back(key.clone());
        self.entries.insert(key, (bytes, media_type));
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.total_bytes = 0;
    }
}

impl Store {
    /// Saves attached images inside Umbratic's own data folder under `images/<channel_id>/`.
    /// Cleans up any files written earlier in the same batch if a later attachment fails validation.
    pub fn save_images(&self, channel_id: &str, attachments: &[ImageAttachment]) -> Result<Vec<MessageImage>> {
        if attachments.is_empty() {
            return Ok(Vec::new());
        }
        let dir = self.images_dir.join(channel_id);
        std::fs::create_dir_all(&dir).map_err(|error| format!("Could not store image: {error}."))?;
        let mut saved: Vec<MessageImage> = Vec::with_capacity(attachments.len());
        for attachment in attachments {
            match save_one_image(&dir, attachment) {
                Ok(img) => saved.push(img),
                Err(err) => {
                    for image in &saved {
                        let _ = std::fs::remove_file(&image.path);
                    }
                    return Err(err);
                }
            }
        }
        Ok(saved)
    }

    /// Keeps a copy of each picture a step looked at in `images/<channel_id>/`, as a message's images are kept: the
    /// bytes its tool's result held, or the file it read as it is now. One that is not a PNG, JPEG, GIF or WebP, is
    /// larger than `STEP_PICTURE_BYTES`, or cannot be read or written is left out, and the step reads as it would
    /// without it.
    pub(super) fn keep_pictures(&self, channel_id: &str, seen: Vec<Seen>) -> Vec<MessageImage> {
        seen.into_iter().filter_map(|picture| self.keep_picture(channel_id, picture, STEP_PICTURE_BYTES)).collect()
    }

    /// Keeps a copy of a picture a reply shows by `source`, as `keep_pictures` does a step's: what the person sees stays
    /// as it was, and a phone can be shown it without reading the computer's files.
    pub fn keep_shown(&self, channel_id: &str, path: PathBuf, source: &str) -> Option<MessageImage> {
        self.keep_picture(channel_id, Seen::File(path), SHOWN_PICTURE_BYTES).map(|kept| MessageImage { source: Some(source.to_owned()), ..kept })
    }

    /// Keeps a copy of a video a reply shows or links to by `source`, and a still of it to draw in the chat. The copy's
    /// name ends in the video's own (`kept_video`).
    pub fn keep_video(&self, channel_id: &str, path: &Path, source: &str) -> Option<MessageImage> {
        if !crate::videos::playable(path) {
            return None;
        }
        let dir = self.images_dir.join(channel_id);
        let id = random_id(8);
        let target = dir.join(format!("{id}-{}", path.file_name()?.to_str()?));
        if let Err(error) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::copy(path, &target)) {
            let _ = std::fs::remove_file(&target);
            crate::log_debug!("store", "could not keep a video: {error}");
            return None;
        }
        let still = dir.join(format!("{id}.jpg"));
        let size = crate::videos::make_still(&target, &still).then(|| std::fs::read(&still).ok().and_then(|b| crate::images::dimensions(&b))).flatten();
        Some(MessageImage {
            path: if size.is_some() { still.display().to_string() } else { String::new() },
            media_type: "image/jpeg".to_owned(),
            source: Some(source.to_owned()),
            width: size.map(|(w, _)| w),
            height: size.map(|(_, h)| h),
            video: Some(target.display().to_string()),
        })
    }

    /// A video `keep_video` kept, by its path, and the name it had. None for any other file.
    pub fn kept_video(&self, path: &str) -> Option<(PathBuf, String)> {
        if !Path::new(path).is_absolute() || !crate::videos::is_video(Path::new(path)) {
            return None;
        }
        let target = std::fs::canonicalize(path).ok()?;
        if !target.starts_with(self.canonical_images_root().ok()?) {
            return None;
        }
        let name = target.file_name()?.to_str()?.split_once('-')?.1.to_owned();
        Some((target, name))
    }

    fn keep_picture(&self, channel_id: &str, picture: Seen, most: usize) -> Option<MessageImage> {
        let dir = self.images_dir.join(channel_id);
        match picture {
            Seen::Bytes { data, .. } => {
                if data.len() > most {
                    return None;
                }
                let media_type = web_image_type(&data)?;
                let (width, height) = crate::images::dimensions(&data).unzip();
                let target = dir.join(format!("{}.{}", random_id(8), extension_for_media_type(media_type)));
                std::fs::create_dir_all(&dir)
                    .and_then(|_| std::fs::write(&target, &data))
                    .map_err(|e| crate::log_debug!("store", "could not keep a picture: {e}"))
                    .ok()?;
                Some(MessageImage { path: target.display().to_string(), media_type: media_type.to_owned(), source: None, width, height, video: None })
            }
            Seen::File(path) => {
                let meta = std::fs::metadata(&path).ok()?;
                if !meta.is_file() || meta.len() == 0 || meta.len() > most as u64 {
                    return None;
                }
                // Inspect only the file header (up to 64 KiB) for media type & dimensions, then copy via the OS.
                let mut head = Vec::with_capacity((meta.len() as usize).min(65_536));
                std::fs::File::open(&path).ok()?.take(65_536).read_to_end(&mut head).ok()?;
                let media_type = web_image_type(&head)?;
                let (width, height) = crate::images::dimensions(&head).unzip();
                let target = dir.join(format!("{}.{}", random_id(8), extension_for_media_type(media_type)));
                std::fs::create_dir_all(&dir).map_err(|e| crate::log_debug!("store", "could not keep a picture: {e}")).ok()?;
                match std::fs::copy(&path, &target) {
                    Ok(copied) if copied > 0 && copied <= most as u64 => {
                        Some(MessageImage { path: target.display().to_string(), media_type: media_type.to_owned(), source: None, width, height, video: None })
                    }
                    other => {
                        let _ = std::fs::remove_file(&target);
                        if let Err(e) = other {
                            crate::log_debug!("store", "could not keep a picture: {e}");
                        }
                        None
                    }
                }
            }
        }
    }

    fn canonical_images_root(&self) -> Result<PathBuf> {
        let mut cached = self.canonical_images_dir.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(root) = cached.as_ref() {
            return Ok(root.clone());
        }
        let root = std::fs::canonicalize(&self.images_dir).map_err(|error| format!("Could not open image: {error}."))?;
        *cached = Some(root.clone());
        Ok(root)
    }

    /// Reads raw bytes and MIME type of a stored image inside Umbratic's `images/` folder.
    /// When `max_px` is given, downscales oversized PNG/JPEG screenshots into a cached thumbnail so inline views and
    /// remote links do not transfer multi-megabyte originals.
    pub fn read_image_bytes(&self, path: &str, max_px: Option<u32>) -> Result<(Arc<Vec<u8>>, &'static str)> {
        let root = self.canonical_images_root()?;
        let target = std::fs::canonicalize(path).map_err(|error| format!("Could not open image: {error}."))?;
        if !target.starts_with(&root) {
            return Err("That image is outside Umbratic's data folder.".to_owned());
        }
        if let Some(max_px) = max_px.filter(|&px| px > 0) {
            let bucket = crate::images::bucket_max_px(max_px);
            let key = (target.clone(), bucket);
            if let Some(hit) = self.image_cache.lock().unwrap_or_else(|p| p.into_inner()).get(&key) {
                return Ok(hit);
            }
            let bytes = std::fs::read(&target).map_err(|error| format!("Could not read image: {error}."))?;
            let media_type = media_type_from_path(&target).unwrap_or("image/png");
            let (out_bytes, out_media) = match crate::images::thumbnail(&bytes, media_type, bucket) {
                Some((thumb, thumb_media)) => (Arc::new(thumb), thumb_media),
                None => (Arc::new(bytes), media_type),
            };
            self.image_cache.lock().unwrap_or_else(|p| p.into_inner()).insert(key, Arc::clone(&out_bytes), out_media);
            return Ok((out_bytes, out_media));
        }
        let bytes = std::fs::read(&target).map_err(|error| format!("Could not read image: {error}."))?;
        Ok((Arc::new(bytes), media_type_from_path(&target).unwrap_or("image/png")))
    }

    /// Reads a stored image inside Umbratic's `images/` folder and returns a `data:` URL, optionally downscaled to fit
    /// `max_px` on its longer side.
    pub fn read_image_resized(&self, path: &str, max_px: Option<u32>) -> Result<String> {
        let (bytes, media_type) = self.read_image_bytes(path, max_px)?;
        Ok(format!("data:{media_type};base64,{}", encode_base64(&bytes)))
    }

    /// Reads a stored image inside Umbratic's `images/` folder and returns a `data:` URL.
    pub fn read_image(&self, path: &str) -> Result<String> {
        self.read_image_resized(path, None)
    }
}

fn save_one_image(dir: &Path, attachment: &ImageAttachment) -> Result<MessageImage> {
    let (mut bytes, mut media_type) = decode_attachment(attachment)?;
    if bytes.is_empty() {
        return Err("An attached image was empty.".to_owned());
    }
    if bytes.len() > 20 << 20 {
        return Err("An attached image is too large.".to_owned());
    }
    if matches!(media_type.as_str(), "image/tiff" | "image/bmp") {
        if let Some(png) = convert_to_png(dir, &bytes) {
            bytes = png;
            media_type = "image/png".to_owned();
        }
    }
    let (width, height) = crate::images::dimensions(&bytes).unzip();
    let target = dir.join(format!("{}.{}", random_id(8), extension_for_media_type(&media_type)));
    std::fs::write(&target, &bytes).map_err(|error| format!("Could not write image: {error}."))?;
    Ok(MessageImage { path: target.display().to_string(), media_type, source: None, width, height, video: None })
}

pub(super) fn decode_attachment(attachment: &ImageAttachment) -> Result<(Vec<u8>, String)> {
    let uri = attachment.uri.trim();
    if let Some(rest) = uri.strip_prefix("data:") {
        let (header, payload) = rest.split_once(',').ok_or_else(|| "The pasted image data URL is malformed.".to_owned())?;
        let media = header
            .split(';')
            .next()
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .or_else(|| attachment.media_type.clone())
            .unwrap_or_else(|| "image/png".to_owned());
        return Ok((decode_base64(payload)?, media));
    }
    let path = uri.strip_prefix("file://localhost").or_else(|| uri.strip_prefix("file://")).map(percent_decode).unwrap_or_else(|| uri.to_owned());
    let bytes = std::fs::read(&path).map_err(|error| format!("Could not read image file {path}: {error}."))?;
    let media_type = attachment
        .media_type
        .as_deref()
        .filter(|m| m.starts_with("image/"))
        .or_else(|| media_type_from_path(Path::new(&path)))
        .or_else(|| media_type_from_bytes(&bytes))
        .unwrap_or("image/png")
        .to_owned();
    Ok((bytes, media_type))
}

/// The bytes and media type of a picture file a project may keep.
pub(super) fn project_picture(source: &str) -> Result<(Vec<u8>, &'static str)> {
    let meta = std::fs::metadata(source).map_err(|error| format!("Could not read project picture: {error}."))?;
    if !meta.is_file() {
        return Err("That picture path is not a file.".to_owned());
    }
    if meta.len() > MAX_PROJECT_PICTURE_BYTES as u64 {
        return Err("A project picture can be at most 5 MB.".to_owned());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(source)
        .and_then(|file| file.take(MAX_PROJECT_PICTURE_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("Could not read project picture: {error}."))?;
    if bytes.len() > MAX_PROJECT_PICTURE_BYTES {
        return Err("A project picture can be at most 5 MB.".to_owned());
    }
    let media_type = web_image_type(&bytes).ok_or_else(|| "A project picture must be a PNG, JPEG, GIF or WebP image.".to_owned())?;
    Ok((bytes, media_type))
}

fn web_image_type(bytes: &[u8]) -> Option<&'static str> {
    media_type_from_bytes(bytes).filter(|kind| matches!(*kind, "image/png" | "image/jpeg" | "image/gif" | "image/webp"))
}

fn media_type_from_path(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "tif" | "tiff" => Some("image/tiff"),
        _ => None,
    }
}

fn media_type_from_bytes(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"II\x2a\x00") || bytes.starts_with(b"MM\x00\x2a") {
        Some("image/tiff")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}

pub(super) fn extension_for_media_type(media_type: &str) -> &'static str {
    match media_type.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        _ => "png",
    }
}
