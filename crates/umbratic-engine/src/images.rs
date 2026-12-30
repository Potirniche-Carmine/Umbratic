//! Fast image header inspection and thumbnail downscaling for kept screenshots and pictures.
//!
//! `dimensions` reads only the image header (PNG `IHDR`, JPEG `SOF*`, GIF, WebP `VP8`/`VP8L`/`VP8X`) in a few
//! microseconds so the interface can reserve the exact aspect-ratio box before pixels load.
//! `thumbnail` downscales oversized PNG and JPEG screenshots into compact fast-encoded PNG thumbnails for inline chat
//! rendering and remote links (iPhone, Tailscale, Relay), never returning a thumbnail larger than the original file.

use std::io::Cursor;

use png::{BitDepth, ColorType, Compression, Decoder, Encoder, Filter, Limits, Transformations};
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::JpegDecoder;

/// Skip thumbnail re-encoding for files already small enough to transfer instantly as-is.
const MIN_RESIZE_BYTES: usize = 48 * 1024;
/// Guard against decompression bombs when decoding untrusted pictures.
const MAX_DECODE_PIXELS: u64 = 64_000_000;
const MAX_DECODE_MEMORY: usize = 128 << 20;
const MAX_DIMENSION: u32 = 65_535;
/// Standardized pixel buckets so slightly different view sizes hit the same server & browser cache entries.
const BUCKETS: [u32; 5] = [128, 256, 512, 1280, 2048];

/// Rounds a requested maximum pixel dimension into a cache-friendly bucket.
pub fn bucket_max_px(max_px: u32) -> u32 {
    for bucket in BUCKETS {
        if max_px <= bucket {
            return bucket;
        }
    }
    *BUCKETS.last().expect("non-empty buckets")
}

/// Reads `(width, height)` in pixels from an image's header without decoding its pixels.
/// Supports PNG, JPEG, GIF and WebP.
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let (w, h) = if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        (w, h)
    } else if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        (w, h)
    } else if bytes.len() >= 25 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        webp_dimensions(bytes)?
    } else if bytes.len() >= 4 && bytes[0] == 0xff && bytes[1] == 0xd8 {
        jpeg_dimensions(bytes)?
    } else {
        return None;
    };
    (w > 0 && h > 0 && w <= MAX_DIMENSION && h <= MAX_DIMENSION).then_some((w, h))
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    match &bytes[12..16] {
        b"VP8 " if bytes.len() >= 30 && bytes[23..26] == [0x9d, 0x01, 0x2a] => {
            let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff);
            let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff);
            Some((w, h))
        }
        b"VP8L" if bytes.len() >= 25 && bytes[20] == 0x2f => {
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3fff) + 1;
            let h = ((bits >> 14) & 0x3fff) + 1;
            Some((w, h))
        }
        b"VP8X" if bytes.len() >= 30 => {
            let w = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1;
            let h = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1;
            Some((w, h))
        }
        _ => None,
    }
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i] != 0xff {
            i += 1;
        }
        while i < bytes.len() && bytes[i] == 0xff {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let marker = bytes[i];
        i += 1;
        // Standalone markers without a length payload.
        if marker == 0x00 || marker == 0x01 || (0xd0..=0xd8).contains(&marker) {
            continue;
        }
        // EOI or Start of Scan: dimensions always precede SOS.
        if marker == 0xd9 || marker == 0xda {
            return None;
        }
        if i + 2 > bytes.len() {
            return None;
        }
        let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
        if seg_len < 2 || i + seg_len > bytes.len() {
            return None;
        }
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            if seg_len < 7 {
                return None;
            }
            let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
            let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
            return Some((w, h));
        }
        i += seg_len;
    }
    None
}

/// Downscales an oversized PNG or JPEG so its longer side fits within `max_px`, returning fast-encoded PNG bytes.
/// Returns `None` when the original should be served as-is (already small, already within `max_px`, GIF/WebP, or if
/// re-encoding would not reduce size).
pub fn thumbnail(bytes: &[u8], media_type: &str, max_px: u32) -> Option<(Vec<u8>, &'static str)> {
    if max_px == 0 || bytes.len() <= MIN_RESIZE_BYTES {
        return None;
    }
    if !matches!(media_type, "image/png" | "image/jpeg") {
        return None;
    }
    let (src_w, src_h) = dimensions(bytes)?;
    if src_w.max(src_h) <= max_px || u64::from(src_w) * u64::from(src_h) > MAX_DECODE_PIXELS {
        return None;
    }
    let (pixels, w, h, channels) = match media_type {
        "image/png" => decode_png(bytes)?,
        "image/jpeg" => decode_jpeg(bytes)?,
        _ => return None,
    };
    if w == 0 || h == 0 || w.max(h) <= max_px {
        return None;
    }
    let (dst_w, dst_h) = target_size(w, h, max_px);
    let resized = box_downscale(&pixels, w, h, dst_w, dst_h, channels);
    let encoded = encode_fast_png(&resized, dst_w, dst_h, channels)?;
    if encoded.len() >= bytes.len() {
        return None;
    }
    Some((encoded, "image/png"))
}

/// Decodes a PNG, optionally crops from the top to match `dst_w:dst_h` aspect ratio, box-downscales to `(dst_w, dst_h)`,
/// and encodes as a fast PNG.
pub fn scale_png(bytes: &[u8], dst_w: u32, dst_h: u32, crop_top_to_aspect: bool) -> Option<Vec<u8>> {
    if dst_w == 0 || dst_h == 0 {
        return None;
    }
    let (mut pixels, mut w, mut h, ch) = decode_png(bytes)?;
    if w == 0 || h == 0 {
        return None;
    }
    if crop_top_to_aspect {
        let target_h = (u64::from(w) * u64::from(dst_h) / u64::from(dst_w)).max(1) as u32;
        if target_h < h {
            h = target_h;
            pixels.truncate((w as usize) * (h as usize) * ch);
        } else {
            let target_w = (u64::from(h) * u64::from(dst_w) / u64::from(dst_h)).max(1) as u32;
            if target_w < w {
                let row_in = (w as usize) * ch;
                let row_out = (target_w as usize) * ch;
                let x_off = ((w - target_w) as usize / 2) * ch;
                let mut cropped = Vec::with_capacity(row_out * (h as usize));
                for y in 0..h as usize {
                    let start = y * row_in + x_off;
                    cropped.extend_from_slice(&pixels[start..start + row_out]);
                }
                pixels = cropped;
                w = target_w;
            }
        }
    }
    let resized = if w == dst_w && h == dst_h { pixels } else { box_downscale(&pixels, w, h, dst_w, dst_h, ch) };
    encode_fast_png(&resized, dst_w, dst_h, ch)
}

fn target_size(w: u32, h: u32, max_px: u32) -> (u32, u32) {
    if w >= h {
        let dst_w = max_px.min(w).max(1);
        let dst_h = ((u64::from(h) * u64::from(dst_w) + u64::from(w) / 2) / u64::from(w)).max(1) as u32;
        (dst_w, dst_h)
    } else {
        let dst_h = max_px.min(h).max(1);
        let dst_w = ((u64::from(w) * u64::from(dst_h) + u64::from(h) / 2) / u64::from(h)).max(1) as u32;
        (dst_w, dst_h)
    }
}

fn decode_png(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32, usize)> {
    let mut decoder = Decoder::new_with_limits(Cursor::new(bytes), Limits { bytes: MAX_DECODE_MEMORY });
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    let (w, h) = (info.width, info.height);
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_DECODE_PIXELS {
        return None;
    }
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let out = reader.next_frame(&mut buf).ok()?;
    buf.truncate(out.buffer_size());
    match out.color_type {
        ColorType::Rgb => Some((buf, out.width, out.height, 3)),
        ColorType::Rgba => Some((buf, out.width, out.height, 4)),
        ColorType::Grayscale => {
            let mut rgb = Vec::with_capacity(buf.len() * 3);
            for &g in &buf {
                rgb.extend_from_slice(&[g, g, g]);
            }
            Some((rgb, out.width, out.height, 3))
        }
        ColorType::GrayscaleAlpha => {
            let mut rgba = Vec::with_capacity(buf.len() * 2);
            for pair in buf.chunks_exact(2) {
                rgba.extend_from_slice(&[pair[0], pair[0], pair[0], pair[1]]);
            }
            Some((rgba, out.width, out.height, 4))
        }
        ColorType::Indexed => None,
    }
}

fn decode_jpeg(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32, usize)> {
    let mut decoder = JpegDecoder::new(Cursor::new(bytes));
    decoder.decode_headers().ok()?;
    let info = decoder.info()?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_DECODE_PIXELS {
        return None;
    }
    let decoded = decoder.decode().ok()?;
    let space = decoder.output_colorspace().unwrap_or(ColorSpace::RGB);
    match space {
        ColorSpace::RGB => Some((decoded, w, h, 3)),
        ColorSpace::RGBA => Some((decoded, w, h, 4)),
        ColorSpace::Luma => {
            let mut rgb = Vec::with_capacity(decoded.len() * 3);
            for &g in &decoded {
                rgb.extend_from_slice(&[g, g, g]);
            }
            Some((rgb, w, h, 3))
        }
        _ => None,
    }
}

/// Area-averaging box downsampler for 3-channel RGB or 4-channel RGBA buffers.
/// Keeps UI text and thin borders crisp without moire or ringing.
fn box_downscale(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32, ch: usize) -> Vec<u8> {
    let (sw, sh, dw, dh) = (src_w as usize, src_h as usize, dst_w as usize, dst_h as usize);
    let mut out = vec![0u8; dw * dh * ch];
    let row_stride = sw * ch;

    // Fast path for exact 2x downscale (e.g. 1280x800 -> 640x400): shift instead of divide.
    if sw == dw * 2 && sh == dh * 2 {
        if ch == 3 {
            for dy in 0..dh {
                let r0 = &src[(dy * 2) * row_stride..];
                let r1 = &src[(dy * 2 + 1) * row_stride..];
                let dst_row = &mut out[dy * dw * 3..(dy + 1) * dw * 3];
                for dx in 0..dw {
                    let s = dx * 6;
                    let o = dx * 3;
                    dst_row[o] = ((u32::from(r0[s]) + u32::from(r0[s + 3]) + u32::from(r1[s]) + u32::from(r1[s + 3]) + 2) >> 2) as u8;
                    dst_row[o + 1] = ((u32::from(r0[s + 1]) + u32::from(r0[s + 4]) + u32::from(r1[s + 1]) + u32::from(r1[s + 4]) + 2) >> 2) as u8;
                    dst_row[o + 2] = ((u32::from(r0[s + 2]) + u32::from(r0[s + 5]) + u32::from(r1[s + 2]) + u32::from(r1[s + 5]) + 2) >> 2) as u8;
                }
            }
            return out;
        } else if ch == 4 {
            for dy in 0..dh {
                let r0 = &src[(dy * 2) * row_stride..];
                let r1 = &src[(dy * 2 + 1) * row_stride..];
                let dst_row = &mut out[dy * dw * 4..(dy + 1) * dw * 4];
                for dx in 0..dw {
                    let s = dx * 8;
                    let o = dx * 4;
                    dst_row[o] = ((u32::from(r0[s]) + u32::from(r0[s + 4]) + u32::from(r1[s]) + u32::from(r1[s + 4]) + 2) >> 2) as u8;
                    dst_row[o + 1] = ((u32::from(r0[s + 1]) + u32::from(r0[s + 5]) + u32::from(r1[s + 1]) + u32::from(r1[s + 5]) + 2) >> 2) as u8;
                    dst_row[o + 2] = ((u32::from(r0[s + 2]) + u32::from(r0[s + 6]) + u32::from(r1[s + 2]) + u32::from(r1[s + 6]) + 2) >> 2) as u8;
                    dst_row[o + 3] = ((u32::from(r0[s + 3]) + u32::from(r0[s + 7]) + u32::from(r1[s + 3]) + u32::from(r1[s + 7]) + 2) >> 2) as u8;
                }
            }
            return out;
        }
    }

    // Precompute source X spans per destination column so the inner pixel loop does zero divisions.
    let x_spans: Vec<(usize, usize)> = (0..dw)
        .map(|dx| {
            let x0 = dx * sw / dw;
            let x1 = ((dx + 1) * sw / dw).max(x0 + 1).min(sw);
            (x0, x1)
        })
        .collect();
    for dy in 0..dh {
        let y0 = dy * sh / dh;
        let y1 = ((dy + 1) * sh / dh).max(y0 + 1).min(sh);
        let y_count = y1 - y0;
        let dst_row = &mut out[dy * dw * ch..(dy + 1) * dw * ch];
        if ch == 3 {
            for (dx, &(x0, x1)) in x_spans.iter().enumerate() {
                let count = ((x1 - x0) * y_count) as u32;
                let half = count / 2;
                let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                for sy in y0..y1 {
                    let row = &src[sy * row_stride..];
                    let mut idx = x0 * 3;
                    let end = x1 * 3;
                    while idx < end {
                        r += u32::from(row[idx]);
                        g += u32::from(row[idx + 1]);
                        b += u32::from(row[idx + 2]);
                        idx += 3;
                    }
                }
                let o = dx * 3;
                dst_row[o] = ((r + half) / count) as u8;
                dst_row[o + 1] = ((g + half) / count) as u8;
                dst_row[o + 2] = ((b + half) / count) as u8;
            }
        } else {
            for (dx, &(x0, x1)) in x_spans.iter().enumerate() {
                let count = ((x1 - x0) * y_count) as u32;
                let half = count / 2;
                let (mut r, mut g, mut b, mut a) = (0u32, 0u32, 0u32, 0u32);
                for sy in y0..y1 {
                    let row = &src[sy * row_stride..];
                    let mut idx = x0 * 4;
                    let end = x1 * 4;
                    while idx < end {
                        r += u32::from(row[idx]);
                        g += u32::from(row[idx + 1]);
                        b += u32::from(row[idx + 2]);
                        a += u32::from(row[idx + 3]);
                        idx += 4;
                    }
                }
                let o = dx * 4;
                dst_row[o] = ((r + half) / count) as u8;
                dst_row[o + 1] = ((g + half) / count) as u8;
                dst_row[o + 2] = ((b + half) / count) as u8;
                dst_row[o + 3] = ((a + half) / count) as u8;
            }
        }
    }
    out
}

fn encode_fast_png(pixels: &[u8], w: u32, h: u32, ch: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((pixels.len() / 6).max(4096));
    {
        let mut encoder = Encoder::new(&mut out, w, h);
        encoder.set_color(if ch == 4 { ColorType::Rgba } else { ColorType::Rgb });
        encoder.set_depth(BitDepth::Eight);
        encoder.set_compression(Compression::Fast);
        encoder.set_filter(Filter::Sub);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(pixels).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_png(w: u32, h: u32, rgba: bool) -> Vec<u8> {
        let ch = if rgba { 4 } else { 3 };
        let mut pixels = vec![0u8; (w * h) as usize * ch];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) as usize) * ch;
                // Pattern with texture so the raw PNG is non-trivial (>48 KB at 2000x1200).
                let v = ((x.wrapping_mul(37) ^ y.wrapping_mul(17) ^ (x.wrapping_add(y) >> 2)) & 0xff) as u8;
                pixels[i] = v;
                pixels[i + 1] = v.wrapping_add(64);
                pixels[i + 2] = v.wrapping_add(128);
                if rgba {
                    pixels[i + 3] = 255;
                }
            }
        }
        let mut out = Vec::new();
        {
            let mut enc = Encoder::new(&mut out, w, h);
            enc.set_color(if rgba { ColorType::Rgba } else { ColorType::Rgb });
            enc.set_depth(BitDepth::Eight);
            enc.set_compression(Compression::Fast);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(&pixels).unwrap();
        }
        out
    }

    #[test]
    fn parses_png_gif_jpeg_and_webp_dimensions_from_headers() {
        let png = make_png(640, 360, false);
        assert_eq!(dimensions(&png), Some((640, 360)));

        // GIF89a 320x200
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&320u16.to_le_bytes());
        gif.extend_from_slice(&200u16.to_le_bytes());
        assert_eq!(dimensions(&gif), Some((320, 200)));

        // Minimal JPEG with APP0 + SOF0 (1920x1080)
        let jpeg: Vec<u8> = vec![
            0xff, 0xd8, // SOI
            0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, // APP0 (len 4)
            0xff, 0xc0, 0x00, 0x0b, 0x08, 0x04, 0x38, 0x07, 0x80, 0x03, 0x01, 0x11, 0x00, // SOF0: h=1080, w=1920
            0xff, 0xd9, // EOI
        ];
        assert_eq!(dimensions(&jpeg), Some((1920, 1080)));

        // WebP VP8X (1280x720 -> stored as dim - 1)
        let mut webp = b"RIFF\x1e\x00\x00\x00WEBPVP8X\x0a\x00\x00\x00\x00\x00\x00\x00".to_vec();
        let w = 1280u32 - 1;
        let h = 720u32 - 1;
        webp.extend_from_slice(&[w as u8, (w >> 8) as u8, (w >> 16) as u8]);
        webp.extend_from_slice(&[h as u8, (h >> 8) as u8, (h >> 16) as u8]);
        assert_eq!(dimensions(&webp), Some((1280, 720)));

        assert_eq!(dimensions(b"not an image"), None);
    }

    #[test]
    fn buckets_sizes_for_cache_reuse() {
        assert_eq!(bucket_max_px(64), 128);
        assert_eq!(bucket_max_px(128), 128);
        assert_eq!(bucket_max_px(200), 256);
        assert_eq!(bucket_max_px(400), 512);
        assert_eq!(bucket_max_px(1040), 1280);
        assert_eq!(bucket_max_px(1920), 2048);
        assert_eq!(bucket_max_px(9999), 2048);
    }

    #[test]
    fn downscales_large_png_and_skips_small_ones() {
        let small = make_png(200, 120, false);
        assert!(thumbnail(&small, "image/png", 512).is_none());

        let large = make_png(2000, 1200, true);
        assert!(large.len() > MIN_RESIZE_BYTES, "fixture should exceed resize threshold ({} bytes)", large.len());
        let (thumb, media_type) = thumbnail(&large, "image/png", 512).expect("downscaled thumbnail");
        assert_eq!(media_type, "image/png");
        assert_eq!(dimensions(&thumb), Some((512, 307)));
        assert!(thumb.len() < large.len() / 4, "thumbnail {} should be much smaller than original {}", thumb.len(), large.len());
    }
}
