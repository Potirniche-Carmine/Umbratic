//! Documents the file viewer shows rather than reads as text: PDF pages drawn here (the native hosts have no web view),
//! Office and OpenDocument files (through LibreOffice when this computer has it, otherwise read by `office.rs`), and
//! pictures. Every one of these files is untrusted: each has a size limit, the drawing runs on a thread of its own with a
//! time limit, and a panic in a parser is an ordinary "could not be opened".

mod office;

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine as _;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, Semaphore};

use crate::model::{DocumentSection, DocumentView, PageImage, PageSize};
use crate::store::remove_own_folder;

/// The largest PDF or Office file opened.
const MOST_PDF_BYTES: u64 = 64 << 20;
const MOST_OFFICE_BYTES: u64 = 48 << 20;
/// The largest picture: as a `data:` URL it is a third longer, and another computer takes 32 MB at most.
const MOST_PICTURE_BYTES: u64 = 16 << 20;
/// Pages past this are not listed.
const MOST_PAGES: usize = 500;
/// The widest and tallest a page is drawn, in pixels.
const MOST_PAGE_WIDTH: u32 = 2400;
const MOST_PAGE_HEIGHT: f32 = 4800.0;
const MOST_PAGE_URL: usize = 12 << 20;
const TIME_LIMIT: Duration = Duration::from_secs(20);
const CONVERT_LIMIT: Duration = Duration::from_secs(60);
/// Converted PDFs kept.
const MOST_KEPT: usize = 24;
/// Parsed PDFs kept in memory.
const PDF_CACHE_CAP: usize = 8;
/// Rendered PDF page images kept in memory.
const PAGE_CACHE_CAP: usize = 48;
/// Reusable worker threads kept for untrusted document parsing/rendering.
const WORKER_POOL_SIZE: usize = 2;

type WorkerJob = Box<dyn FnOnce() + Send>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct PdfKey {
    path: PathBuf,
    size: u64,
    modified_nanos: u128,
}

impl PdfKey {
    fn of(path: &Path) -> Option<Self> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let meta = std::fs::metadata(&canonical).ok()?;
        let modified_nanos = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_nanos());
        Some(Self { path: canonical, size: meta.len(), modified_nanos })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PageKey {
    pdf: PdfKey,
    page: usize,
    width: u32,
}

struct LruCache<K: Eq, V: Clone> {
    cap: usize,
    entries: Vec<(K, V)>,
}

impl<K: Eq, V: Clone> LruCache<K, V> {
    fn new(cap: usize) -> Self {
        Self { cap, entries: Vec::with_capacity(cap) }
    }

    fn get(&mut self, key: &K) -> Option<V> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        let entry = self.entries.remove(pos);
        let value = entry.1.clone();
        self.entries.push(entry);
        Some(value)
    }

    fn insert(&mut self, key: K, value: V) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| k == &key) {
            self.entries.remove(pos);
        } else if self.entries.len() >= self.cap {
            self.entries.remove(0);
        }
        self.entries.push((key, value));
    }
}

/// Pages drawn at once. A draw past its time limit cannot be stopped, so it keeps its place until it ends.
static DRAWING: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(WORKER_POOL_SIZE)));
/// Idle reusable 16MB-stack worker threads.
static WORKERS: LazyLock<std::sync::Mutex<Vec<std::sync::mpsc::SyncSender<WorkerJob>>>> = LazyLock::new(Default::default);
/// Bounded LRU cache of parsed PDFs.
static PDF_CACHE: LazyLock<std::sync::Mutex<LruCache<PdfKey, Arc<Pdf>>>> = LazyLock::new(|| std::sync::Mutex::new(LruCache::new(PDF_CACHE_CAP)));
/// Bounded LRU cache of rendered PDF page images.
static PAGE_CACHE: LazyLock<std::sync::Mutex<LruCache<PageKey, PageImage>>> = LazyLock::new(|| std::sync::Mutex::new(LruCache::new(PAGE_CACHE_CAP)));
/// LibreOffice converts one file at a time: its profile folder is shared.
static CONVERTING: Mutex<()> = Mutex::const_new(());
/// Why the files LibreOffice could not convert failed, by the name their PDF would have had, so that opening one again
/// does not wait for it to fail again. A file that changes gets another name, and so another try.
static UNCONVERTED: LazyLock<std::sync::Mutex<HashMap<PathBuf, String>>> = LazyLock::new(Default::default);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pdf,
    Picture(&'static str),
    Video,
    Office(office::Format),
    /// The binary formats before 2007, which only LibreOffice reads.
    OldOffice,
}

/// The kind of document a file is, by its name. SVG, HTML, Markdown and CSV are text and are read as text.
pub fn kind(path: &Path) -> Option<Kind> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "pdf" => Kind::Pdf,
        "png" => Kind::Picture("image/png"),
        "jpg" | "jpeg" => Kind::Picture("image/jpeg"),
        "gif" => Kind::Picture("image/gif"),
        "webp" => Kind::Picture("image/webp"),
        "bmp" => Kind::Picture("image/bmp"),
        "mp4" | "m4v" | "mov" | "webm" => Kind::Video,
        "docx" => Kind::Office(office::Format::Word),
        "pptx" => Kind::Office(office::Format::Slides),
        "xlsx" => Kind::Office(office::Format::Sheets),
        "odt" | "odp" | "ods" => Kind::Office(office::Format::Open),
        "doc" | "ppt" | "xls" => Kind::OldOffice,
        _ => return None,
    })
}

fn message(text: &str) -> DocumentView {
    DocumentView { kind: "none".to_owned(), message: Some(text.to_owned()), ..DocumentView::default() }
}

/// What the viewer is sent for a document. A file that cannot be shown is a view that says why, not an error, so that
/// its name and the Open button stay. `cache` is where converted files are kept.
pub async fn view(kind: Kind, path: &Path, size: u64, cache: &Path) -> DocumentView {
    let most = match kind {
        Kind::Pdf => MOST_PDF_BYTES,
        Kind::Picture(_) => MOST_PICTURE_BYTES,
        Kind::Video => crate::videos::MOST_VIDEO_BYTES,
        Kind::Office(_) | Kind::OldOffice => MOST_OFFICE_BYTES,
    };
    if size > most {
        return message("This file is too large to show here.");
    }
    match kind {
        Kind::Pdf => pdf_view(path.to_path_buf()).await.unwrap_or_else(|error| message(&error)),
        Kind::Picture(media) => {
            let path = path.to_path_buf();
            match tokio::task::spawn_blocking(move || {
                let bytes = std::fs::read(&path).ok()?;
                Some(data_url(media, &bytes))
            })
            .await
            {
                Ok(Some(url)) => DocumentView { kind: "image".to_owned(), url: Some(url), ..DocumentView::default() },
                _ => message("This picture could not be read."),
            }
        }
        // The viewer asks for its bytes itself (`files.part`).
        Kind::Video => DocumentView { kind: "video".to_owned(), ..DocumentView::default() },
        Kind::Office(format) => {
            if let Some(program) = soffice() {
                if let Ok(pdf) = converted(&program, path, cache, CONVERT_LIMIT).await {
                    if let Ok(view) = pdf_view(pdf).await {
                        return view;
                    }
                }
            }
            let path = path.to_path_buf();
            match apart(move || office::read(&path, format)).await {
                Ok(Ok(view)) => view,
                Ok(Err(error)) | Err(error) => message(&error),
            }
        }
        Kind::OldOffice => {
            let Some(program) = soffice() else { return message("Install LibreOffice to show this file here.") };
            match converted(&program, path, cache, CONVERT_LIMIT).await {
                Ok(pdf) => pdf_view(pdf).await.unwrap_or_else(|error| message(&error)),
                Err(error) => message(&error),
            }
        }
    }
}

/// Page `page` (the first is 0) of a PDF, or of the PDF a document converts to, `width` pixels wide.
pub async fn page(kind: Kind, path: &Path, size: u64, cache: &Path, page: usize, width: u32) -> Result<PageImage, String> {
    let pdf = match kind {
        Kind::Pdf if size <= MOST_PDF_BYTES => path.to_path_buf(),
        Kind::Office(_) | Kind::OldOffice if size <= MOST_OFFICE_BYTES => {
            let program = soffice().ok_or("LibreOffice is not installed.")?;
            converted(&program, path, cache, CONVERT_LIMIT).await?
        }
        _ => return Err("This file has no pages to show.".to_owned()),
    };
    if page >= MOST_PAGES {
        return Err("That page is past what is shown here.".to_owned());
    }
    let width = width.clamp(100, MOST_PAGE_WIDTH);
    let page_key = PdfKey::of(&pdf).map(|pdf_key| PageKey { pdf: pdf_key, page, width });
    if let Some(key) = &page_key {
        if let Some(cached) = PAGE_CACHE.lock().unwrap_or_else(|p| p.into_inner()).get(key) {
            return Ok(cached);
        }
    }
    let image = apart(move || draw(&pdf, page, width)).await??;
    if let Some(key) = page_key {
        PAGE_CACHE.lock().unwrap_or_else(|p| p.into_inner()).insert(key, image.clone());
    }
    Ok(image)
}

fn data_url(media: &str, bytes: &[u8]) -> String {
    format!("data:{media};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn spawn_worker() -> Result<std::sync::mpsc::SyncSender<WorkerJob>, String> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<WorkerJob>(1);
    std::thread::Builder::new()
        .name("document".to_owned())
        .stack_size(16 << 20)
        .spawn(move || {
            while let Ok(job) = rx.recv() {
                job();
            }
        })
        .map_err(|_| "This file could not be opened.".to_owned())?;
    Ok(tx)
}

/// Runs a parser over an untrusted file on a reusable 16MB-stack worker pool with a time limit.
/// A panic ends only that job (and replaces the worker slot); a timeout abandons the hung worker slot.
async fn apart<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    const BROKEN: &str = "This file could not be opened.";
    let permit = DRAWING.clone().acquire_owned().await.map_err(|_| BROKEN)?;
    let tx = {
        let mut pool = WORKERS.lock().unwrap_or_else(|p| p.into_inner());
        pool.pop()
    };
    let tx = match tx {
        Some(tx) => tx,
        None => spawn_worker()?,
    };
    let (done, result) = tokio::sync::oneshot::channel();
    let job: WorkerJob = Box::new(move || {
        let _permit = permit;
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
        if let Ok(value) = outcome {
            let _ = done.send(value);
        }
    });
    let tx = match tx.send(job) {
        Ok(()) => tx,
        Err(std::sync::mpsc::SendError(job)) => {
            // Worker died unexpectedly; spawn a fresh replacement once.
            let fresh = spawn_worker()?;
            fresh.send(job).map_err(|_| BROKEN)?;
            fresh
        }
    };
    match tokio::time::timeout(TIME_LIMIT, result).await {
        Ok(Ok(value)) => {
            let mut pool = WORKERS.lock().unwrap_or_else(|p| p.into_inner());
            if pool.len() < WORKER_POOL_SIZE {
                pool.push(tx);
            }
            Ok(value)
        }
        Ok(Err(_)) => Err(BROKEN.to_owned()),
        Err(_) => {
            // Abandon the hung worker thread so it can never deadlock the pool.
            drop(tx);
            Err("This file took too long to open.".to_owned())
        }
    }
}

fn load(path: &Path) -> Result<Pdf, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MOST_PDF_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| "This PDF could not be read.".to_owned())?;
    Pdf::new(bytes).map_err(|error| match error {
        LoadPdfError::Decryption(_) => "This PDF is locked with a password.".to_owned(),
        LoadPdfError::Invalid => "This PDF could not be opened.".to_owned(),
    })
}

fn load_cached(path: &Path) -> Result<Arc<Pdf>, String> {
    let key = PdfKey::of(path);
    if let Some(key) = &key {
        if let Some(cached) = PDF_CACHE.lock().unwrap_or_else(|p| p.into_inner()).get(key) {
            return Ok(cached);
        }
    }
    let pdf = Arc::new(load(path)?);
    if let Some(key) = key {
        PDF_CACHE.lock().unwrap_or_else(|p| p.into_inner()).insert(key, pdf.clone());
    }
    Ok(pdf)
}

async fn pdf_view(path: PathBuf) -> Result<DocumentView, String> {
    apart(move || {
        let pdf = load_cached(&path)?;
        let pages = pdf.pages();
        if pages.is_empty() {
            return Err("This PDF has no pages.".to_owned());
        }
        let sizes = pages.iter().take(MOST_PAGES).map(|page| {
            let (width, height) = page.render_dimensions();
            PageSize { width: width.max(1.0), height: height.max(1.0) }
        });
        Ok(DocumentView { kind: "pdf".to_owned(), pages: sizes.collect(), page_total: pages.len(), ..DocumentView::default() })
    })
    .await?
}

fn draw(path: &Path, index: usize, width: u32) -> Result<PageImage, String> {
    let pdf = load_cached(path)?;
    let page = pdf.pages().get(index).ok_or("That page is not in the file.")?;
    let (points_wide, points_high) = page.render_dimensions();
    let mut scale = (width as f32 / points_wide.max(1.0)).min(MOST_PAGE_HEIGHT / points_high.max(1.0));
    let cache = RenderCache::new();
    loop {
        let pixels = ((points_wide * scale) as u32, (points_high * scale) as u32);
        if pixels.0 < 1 || pixels.1 < 1 {
            return Err("That page cannot be drawn.".to_owned());
        }
        let settings = PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE };
        let pixmap = hayro::render(page, &cache, &InterpreterSettings::default(), &RenderSettings::default(), &settings);
        let (width, height) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
        let png = pixmap.into_png().map_err(|_| "That page cannot be drawn.".to_owned())?;
        let url = data_url("image/png", &png);
        if url.len() <= MOST_PAGE_URL {
            return Ok(PageImage { url, width, height });
        }
        scale /= 2.0;
    }
}

/// LibreOffice on this computer: on the PATH, or where its installers put it.
fn soffice() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["soffice.exe"] } else { &["soffice", "libreoffice"] };
    let on_path = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .flat_map(|folder| names.iter().map(move |name| folder.join(name)));
    let installed = [
        "/Applications/LibreOffice.app/Contents/MacOS/soffice",
        "C:\\Program Files\\LibreOffice\\program\\soffice.exe",
        "C:\\Program Files (x86)\\LibreOffice\\program\\soffice.exe",
    ];
    on_path.chain(installed.into_iter().map(PathBuf::from)).find(|path| path.is_file())
}

/// A folder as the `file:` URL LibreOffice takes for its profile.
fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let mut url = String::from("file://");
    if !path.starts_with('/') {
        url.push('/');
    }
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~:".contains(&byte) {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

/// How converting to `kept` went before, when it was tried.
fn converted_before(kept: &Path) -> Option<Result<PathBuf, String>> {
    if kept.is_file() {
        return Some(Ok(kept.to_path_buf()));
    }
    UNCONVERTED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(kept).cloned().map(Err)
}

/// The PDF LibreOffice makes of a file, kept in `cache` under the file's path, size and time of change.
async fn converted(program: &Path, source: &Path, cache: &Path, limit: Duration) -> Result<PathBuf, String> {
    const FAILED: &str = "LibreOffice could not convert this file.";
    let metadata = std::fs::metadata(source).map_err(|_| FAILED)?;
    let changed = metadata.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map_or(0, |since| since.as_nanos());
    let digest = Sha256::digest(format!("{}\n{}\n{changed}", source.display(), metadata.len()));
    let key: String = digest.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    let kept = cache.join(format!("{key}.pdf"));

    // Asked before waiting for a turn, and again after it: the one before may have been for this same file.
    if let Some(before) = converted_before(&kept) {
        return before;
    }
    let _turn = CONVERTING.lock().await;
    if let Some(before) = converted_before(&kept) {
        return before;
    }
    // A copy under a plain name: nothing is written beside the person's file, and no name is read as an option.
    let work = cache.join(format!("work-{key}"));
    remove_own_folder(cache, &work);
    std::fs::create_dir_all(&work).map_err(|_| FAILED)?;
    let extension = source.extension().and_then(|extension| extension.to_str()).unwrap_or_default().to_ascii_lowercase();
    let input = work.join(format!("input.{extension}"));
    let result = async {
        std::fs::copy(source, &input).map_err(|_| FAILED)?;
        let mut command = tokio::process::Command::new(program);
        command
            .arg(format!("-env:UserInstallation={}", file_url(&cache.join("profile"))))
            .args(["--headless", "--nologo", "--norestore", "--convert-to", "pdf", "--outdir"])
            .arg(&work)
            .arg(&input)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command.spawn().map_err(|_| FAILED)?;
        let ended = tokio::time::timeout(limit, child.wait()).await;
        let refused = |why: &str| {
            UNCONVERTED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(kept.clone(), why.to_owned());
            why.to_owned()
        };
        if ended.is_err() {
            // `soffice` starts `soffice.bin`, which goes with its group.
            #[cfg(unix)]
            if let Some(id) = child.id() {
                // SAFETY: the child leads a process group of its own, made above.
                unsafe { libc::kill(-(id as libc::pid_t), libc::SIGKILL) };
            }
            let _ = child.kill().await;
            return Err(refused("LibreOffice took too long to convert this file."));
        }
        std::fs::rename(work.join("input.pdf"), &kept).map_err(|_| refused(FAILED))?;
        Ok(kept.clone())
    }
    .await;
    remove_own_folder(cache, &work);
    prune(cache);
    result
}

fn prune(cache: &Path) {
    let Ok(entries) = std::fs::read_dir(cache) else { return };
    let mut kept: Vec<_> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|extension| extension == "pdf"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    kept.sort_by_key(|(changed, _)| std::cmp::Reverse(*changed));
    for (_, path) in kept.into_iter().skip(MOST_KEPT) {
        let _ = std::fs::remove_file(path);
    }
}

/// A section with a title and its blocks, shared with `office.rs`.
fn section(title: Option<String>, blocks: Vec<crate::model::DocumentBlock>) -> DocumentSection {
    DocumentSection { title, blocks }
}

#[cfg(test)]
mod tests;
