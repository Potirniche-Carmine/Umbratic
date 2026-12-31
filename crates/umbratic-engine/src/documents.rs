//! Documents the file viewer shows rather than reads as text: PDF pages drawn here (the native hosts have no web view),
//! Office and OpenDocument files (through LibreOffice when this computer has it, otherwise read by `office.rs`), and
//! pictures. Every one of these files is untrusted: each has a size limit, the drawing runs on a thread of its own with a
//! time limit, and a panic in a parser is an ordinary "could not be opened".

mod office;

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, Semaphore};

use crate::artifacts::{data_url, modified_nanos};
use crate::model::{DocumentView, PageImage, PageSize};
use crate::store::remove_own_folder;

const MOST_PDF_BYTES: u64 = 64 << 20;
const MOST_OFFICE_BYTES: u64 = 48 << 20;
const MOST_PICTURE_BYTES: u64 = 16 << 20;
const MOST_PAGES: usize = 500;
const MOST_PAGE_WIDTH: u32 = 2400;
const MOST_PAGE_HEIGHT: f32 = 4800.0;
const MOST_PAGE_URL: usize = 12 << 20;
const TIME_LIMIT: Duration = Duration::from_secs(20);
const CONVERT_LIMIT: Duration = Duration::from_secs(60);
const MOST_KEPT: usize = 24;
const PDF_CACHE_CAP: usize = 8;
const PAGE_CACHE_CAP: usize = 48;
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
        Some(Self { path: canonical, size: meta.len(), modified_nanos: modified_nanos(&meta) })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PageKey {
    pdf: PdfKey,
    page: usize,
    width: u32,
}

struct LruCache<K: Eq, V: Clone>(usize, Vec<(K, V)>);

impl<K: Eq, V: Clone> LruCache<K, V> {
    fn new(cap: usize) -> Self {
        Self(cap, Vec::with_capacity(cap))
    }

    fn get(&mut self, key: &K) -> Option<V> {
        let pos = self.1.iter().position(|(k, _)| k == key)?;
        let entry = self.1.remove(pos);
        let value = entry.1.clone();
        self.1.push(entry);
        Some(value)
    }

    fn insert(&mut self, key: K, value: V) {
        if let Some(pos) = self.1.iter().position(|(k, _)| k == &key) {
            self.1.remove(pos);
        } else if self.1.len() >= self.0 {
            self.1.remove(0);
        }
        self.1.push((key, value));
    }
}

static DRAWING: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(WORKER_POOL_SIZE)));
static WORKERS: LazyLock<std::sync::Mutex<Vec<std::sync::mpsc::SyncSender<WorkerJob>>>> = LazyLock::new(Default::default);
static PDF_CACHE: LazyLock<std::sync::Mutex<LruCache<PdfKey, Arc<Pdf>>>> = LazyLock::new(|| std::sync::Mutex::new(LruCache::new(PDF_CACHE_CAP)));
static PAGE_CACHE: LazyLock<std::sync::Mutex<LruCache<PageKey, PageImage>>> = LazyLock::new(|| std::sync::Mutex::new(LruCache::new(PAGE_CACHE_CAP)));
static CONVERTING: Mutex<()> = Mutex::const_new(());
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

impl Kind {
    fn max_bytes(self) -> u64 {
        match self {
            Self::Pdf => MOST_PDF_BYTES,
            Self::Picture(_) => MOST_PICTURE_BYTES,
            Self::Video => crate::videos::MOST_VIDEO_BYTES,
            Self::Office(_) | Self::OldOffice => MOST_OFFICE_BYTES,
        }
    }
}

/// The kind of document a file is, by its name. SVG, HTML, Markdown and CSV are text and are read as text.
pub fn kind(path: &Path) -> Option<Kind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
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

/// What the viewer is sent for a document. A file that cannot be shown is a view that says why, not an error.
pub async fn view(kind: Kind, path: &Path, size: u64, cache: &Path) -> DocumentView {
    if size > kind.max_bytes() {
        return message("This file is too large to show here.");
    }
    match kind {
        Kind::Pdf => pdf_view(path.to_path_buf()).await.unwrap_or_else(|e| message(&e)),
        Kind::Picture(media) => {
            let path = path.to_path_buf();
            match tokio::task::spawn_blocking(move || std::fs::read(&path).ok().map(|b| data_url(media, &b))).await {
                Ok(Some(url)) => DocumentView { kind: "image".to_owned(), url: Some(url), ..DocumentView::default() },
                _ => message("This picture could not be read."),
            }
        }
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
                Ok(Err(e)) | Err(e) => message(&e),
            }
        }
        Kind::OldOffice => {
            let Some(program) = soffice() else { return message("Install LibreOffice to show this file here.") };
            match converted(&program, path, cache, CONVERT_LIMIT).await {
                Ok(pdf) => pdf_view(pdf).await.unwrap_or_else(|e| message(&e)),
                Err(e) => message(&e),
            }
        }
    }
}

/// Page `page` (the first is 0) of a PDF, or of the PDF a document converts to, `width` pixels wide.
pub async fn page(kind: Kind, path: &Path, size: u64, cache: &Path, (page, width): (usize, u32)) -> Result<PageImage, String> {
    let pdf = match kind {
        Kind::Pdf if size <= MOST_PDF_BYTES => path.to_path_buf(),
        Kind::Office(_) | Kind::OldOffice if size <= MOST_OFFICE_BYTES => {
            converted(&soffice().ok_or("LibreOffice is not installed.")?, path, cache, CONVERT_LIMIT).await?
        }
        Kind::Pdf | Kind::Office(_) | Kind::OldOffice | Kind::Picture(_) | Kind::Video => return Err("This file has no pages to show.".to_owned()),
    };
    if page >= MOST_PAGES {
        return Err("That page is past what is shown here.".to_owned());
    }
    let width = width.clamp(100, MOST_PAGE_WIDTH);
    let page_key = PdfKey::of(&pdf).map(|pdf_key| PageKey { pdf: pdf_key, page, width });
    if let Some(key) = &page_key {
        if let Some(cached) = PAGE_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(key) {
            return Ok(cached);
        }
    }
    let image = apart(move || draw(&pdf, page, width)).await??;
    if let Some(key) = page_key {
        PAGE_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, image.clone());
    }
    Ok(image)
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

async fn apart<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    const BROKEN: &str = "This file could not be opened.";
    let permit = DRAWING.clone().acquire_owned().await.map_err(|_| BROKEN)?;
    let tx = match WORKERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pop() {
        Some(tx) => tx,
        None => spawn_worker()?,
    };
    let (done, result) = tokio::sync::oneshot::channel();
    let job: WorkerJob = Box::new(move || {
        let _permit = permit;
        if let Ok(value) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
            let _ = done.send(value);
        }
    });
    let tx = match tx.send(job) {
        Ok(()) => tx,
        Err(std::sync::mpsc::SendError(job)) => {
            let fresh = spawn_worker()?;
            fresh.send(job).map_err(|_| BROKEN)?;
            fresh
        }
    };
    match tokio::time::timeout(TIME_LIMIT, result).await {
        Ok(Ok(value)) => {
            let mut pool = WORKERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if pool.len() < WORKER_POOL_SIZE {
                pool.push(tx);
            }
            Ok(value)
        }
        Ok(Err(_)) => Err(BROKEN.to_owned()),
        Err(_) => Err("This file took too long to open.".to_owned()),
    }
}

fn load_cached(path: &Path) -> Result<Arc<Pdf>, String> {
    let key = PdfKey::of(path);
    if let Some(key) = &key {
        if let Some(cached) = PDF_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(key) {
            return Ok(cached);
        }
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take(MOST_PDF_BYTES + 1).read_to_end(&mut bytes)).map_err(|_| "This PDF could not be read.".to_owned())?;
    let pdf = Arc::new(Pdf::new(bytes).map_err(|e| match e {
        LoadPdfError::Decryption(_) => "This PDF is locked with a password.".to_owned(),
        LoadPdfError::Invalid => "This PDF could not be opened.".to_owned(),
    })?);
    if let Some(key) = key {
        PDF_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, pdf.clone());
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
        let sizes = pages.iter().take(MOST_PAGES).map(|p| {
            let (w, h) = p.render_dimensions();
            PageSize { width: w.max(1.0), height: h.max(1.0) }
        });
        Ok(DocumentView { kind: "pdf".to_owned(), pages: sizes.collect(), page_total: pages.len(), ..DocumentView::default() })
    })
    .await?
}

fn draw(path: &Path, index: usize, width: u32) -> Result<PageImage, String> {
    let pdf = load_cached(path)?;
    let page = pdf.pages().get(index).ok_or("That page is not in the file.")?;
    let (pw, ph) = page.render_dimensions();
    let mut scale = (width as f32 / pw.max(1.0)).min(MOST_PAGE_HEIGHT / ph.max(1.0));
    let cache = RenderCache::new();
    loop {
        if ((pw * scale) as u32) < 1 || ((ph * scale) as u32) < 1 {
            return Err("That page cannot be drawn.".to_owned());
        }
        let pixmap = hayro::render(
            page,
            &cache,
            &InterpreterSettings::default(),
            &RenderSettings::default(),
            &PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE },
        );
        let (w, h) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
        let png = pixmap.into_png().map_err(|_| "That page cannot be drawn.".to_owned())?;
        let url = data_url("image/png", &png);
        if url.len() <= MOST_PAGE_URL {
            return Ok(PageImage { url, width: w, height: h });
        }
        scale /= 2.0;
    }
}

fn soffice() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["soffice.exe"] } else { &["soffice", "libreoffice"] };
    let on_path = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .flat_map(|folder| names.iter().map(move |name| folder.join(name)));
    let installed = [
        "/Applications/LibreOffice.app/Contents/MacOS/soffice",
        "C:\\Program Files\\LibreOffice\\program\\soffice.exe",
        "C:\\Program Files (x86)\\LibreOffice\\program\\soffice.exe",
    ];
    on_path.chain(installed.into_iter().map(PathBuf::from)).find(|path| path.is_file())
}

fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let mut url = String::from(if path.starts_with('/') { "file://" } else { "file:///" });
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~:".contains(&b) {
            url.push(b as char);
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

fn converted_before(kept: &Path) -> Option<Result<PathBuf, String>> {
    if kept.is_file() {
        return Some(Ok(kept.to_path_buf()));
    }
    UNCONVERTED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(kept).cloned().map(Err)
}

async fn converted(program: &Path, source: &Path, cache: &Path, limit: Duration) -> Result<PathBuf, String> {
    const FAILED: &str = "LibreOffice could not convert this file.";
    let meta = std::fs::metadata(source).map_err(|_| FAILED)?;
    let digest = Sha256::digest(format!("{}\n{}\n{}", source.display(), meta.len(), modified_nanos(&meta)));
    let key: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    let kept = cache.join(format!("{key}.pdf"));

    if let Some(before) = converted_before(&kept) {
        return before;
    }
    let _turn = CONVERTING.lock().await;
    if let Some(before) = converted_before(&kept) {
        return before;
    }
    let work = cache.join(format!("work-{key}"));
    remove_own_folder(cache, &work);
    std::fs::create_dir_all(&work).map_err(|_| FAILED)?;
    let ext = source.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let input = work.join(format!("input.{ext}"));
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
        let refused = |why: &str| {
            UNCONVERTED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(kept.clone(), why.to_owned());
            why.to_owned()
        };
        if tokio::time::timeout(limit, child.wait()).await.is_err() {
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
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "pdf"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    kept.sort_by_key(|(changed, _)| std::cmp::Reverse(*changed));
    for (_, path) in kept.into_iter().skip(MOST_KEPT) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests;
