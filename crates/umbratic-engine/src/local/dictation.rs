//! The model that takes dictation on this computer, in place of the system's dictation: Cohere Transcribe 2.0 Nano, a
//! small model that writes what it hears in fourteen languages. llama.cpp's server transcribes with it, so it runs
//! wherever llama.cpp is published for, a Mac too, where the local models run in Splash. Its two files and llama.cpp
//! are fetched when the person turns it on, with the checks of every download here:
//!
//! ```text
//! <data>/local/
//!   engines/<llama.cpp>/     llama.cpp, the release Umbratic comes with: on Windows the local models' own
//!   dictation/               the model's two files; `.ready` once whole; its server's log and its process
//! ```
//!
//! Its server starts on 127.0.0.1, offline, the first time it is asked what a recording says (`transcribe`), and stops
//! after `idle` without being asked, when the person turns dictation with the model off, and with the engine. It hears
//! a recording whole; `crate::dictation` asks it again and again as the recording grows.

use super::*;
use crate::model::DictationModel;

/// Its place among the downloads.
const DICTATION: &str = ".dictation";
/// Where the model is published as llama.cpp reads it, and the revision Umbratic was tried with.
const REPO: &str = "ggml-org/cohere-transcribe-2.0-nano-GGUF";
const REPO_AT: &str = "5f9f904d20e6f5184dbf8458400d4782dc272b58";
/// How long its server may take to load, and to write what one recording says.
const LOAD_LIMIT: Duration = Duration::from_secs(2 * 60);
const ANSWER_LIMIT: Duration = Duration::from_secs(2 * 60);
/// Idle duration after which the dictation server unloads to free memory (overridden by tighter test `self.idle`).
const DICTATION_IDLE: Duration = Duration::from_secs(3 * 60);
/// What sets the recording apart from the rest of what the server is sent.
const BOUNDARY: &str = "umbratic-dictation-4c1f9b7e2a6d";

/// What takes dictation on a computer: llama.cpp for it, and the model's two files, the one that writes the words and
/// the one that hears (llama.cpp's `--mmproj`).
pub(super) struct Listens {
    pub(super) release: Release,
    pub(super) writes: File,
    pub(super) hears: File,
}

impl Listens {
    fn files(&self) -> [File; 2] {
        [self.writes.clone(), self.hears.clone()]
    }
}

/// What takes dictation on this computer: the llama.cpp Umbratic comes with, which the model was tried in. None where
/// llama.cpp is not published.
pub(super) fn offered() -> Option<Listens> {
    Some(Listens {
        release: llama_release(std::env::consts::OS, std::env::consts::ARCH)?,
        writes: gguf(REPO, REPO_AT, "cohere-transcribe-2.0-nano-Q4_K_M.gguf", 54_378_496, "ca088f52a8fccaf02a176610f0dc9cc5ea02337a6d94a43d480980addad0c74b"),
        hears: gguf(
            REPO,
            REPO_AT,
            "mmproj-cohere-transcribe-2.0-nano-Q8_0.gguf",
            383_457_888,
            "d62d82cb2613505342c83d78e0fee9d4b63aaad858f7c6d71a899e1e1f94c569",
        ),
    })
}

/// The server that transcribes, while it runs.
pub(super) struct Listening {
    port: u16,
    process: Process,
    /// When it was last asked.
    last: Instant,
}

impl Local {
    pub(super) fn dictation_dir(&self) -> PathBuf {
        self.root.join("dictation")
    }

    /// llama.cpp as dictation runs it. On Windows it is the local models' own unless the person brought theirs up to
    /// a later release, which the model was not tried in.
    fn dictation_engine(&self) -> Option<PathBuf> {
        Some(self.root.join("engines").join(&self.listens.as_ref()?.release.name))
    }

    /// Whether the model and llama.cpp are both here, whole.
    pub fn dictation_ready(&self) -> bool {
        self.dictation_dir().join(READY).is_file() && self.dictation_engine().is_some_and(|engine| engine.join(READY).is_file())
    }

    /// Where dictation's model stands.
    pub fn dictation(&self) -> DictationModel {
        let Some(listens) = &self.listens else {
            return DictationModel { supported: false, size: 0, state: LocalState::Absent, done: 0, total: 0, error: None };
        };
        let engine_here = self.dictation_engine().is_some_and(|engine| engine.join(READY).is_file());
        let size = listens.writes.size + listens.hears.size + if engine_here { 0 } else { listens.release.size };
        let state = self.held();
        let (now, done, total) = match state.downloads.get(DICTATION) {
            Some(download) => (LocalState::Downloading, download.progress.done, download.progress.total),
            None if engine_here && self.dictation_dir().join(READY).is_file() => (LocalState::Ready, size, size),
            None if state.failed.contains_key(DICTATION) => (LocalState::Failed, 0, size),
            None => (LocalState::Absent, 0, size),
        };
        let error = state.failed.get(DICTATION).filter(|_| now == LocalState::Failed).cloned();
        DictationModel { supported: true, size, state: now, done, total, error }
    }

    /// Turns dictation with the model on: llama.cpp is fetched when it is not here, then the model's files. How it
    /// goes is told as it goes, as a model's download is.
    pub fn dictation_download(self: &Arc<Self>) -> Result<(), String> {
        if self.listens.is_none() {
            return Err("This computer has no llama.cpp to dictate with a model in.".to_owned());
        }
        if self.dictation_ready() {
            return Ok(());
        }
        let total = self.dictation().size;
        {
            let mut state = self.held();
            if state.downloads.contains_key(DICTATION) {
                return Ok(());
            }
            state.failed.remove(DICTATION);
            state.downloads.insert(DICTATION.to_owned(), Download::new(Progress { done: 0, total, step: Some(LocalStep::Model) }));
        }
        let local = self.clone();
        let task = tokio::spawn(async move {
            let done = local.dictation_fetch().await;
            local.finished(DICTATION, done);
        });
        if let Some(download) = self.held().downloads.get_mut(DICTATION) {
            download.task = Some(task.abort_handle());
        }
        self.tell(false);
        Ok(())
    }

    async fn dictation_fetch(&self) -> Result<(), String> {
        let listens = self.listens.as_ref().ok_or("This computer has no llama.cpp to dictate with a model in.")?;
        let engine = self.dictation_engine().ok_or("This computer has no llama.cpp to dictate with a model in.")?;
        let dir = self.dictation_dir();
        std::fs::create_dir_all(&dir).map_err(|error| format!("{} could not be made: {error}.", dir.display()))?;
        let model = listens.writes.size + listens.hears.size;
        let engine_total = if engine.join(READY).is_file() { 0 } else { listens.release.size };
        {
            let _one = self.fetching_engine.lock().await;
            if !engine.join(READY).is_file() {
                self.fetch_engine(DICTATION, &listens.release, engine_total + model).await?;
            }
        }
        if llama_server(&engine).is_none() {
            return Err("llama-server is not in llama.cpp's folder.".to_owned());
        }
        let at = |done: u64, step: LocalStep| Progress { done: engine_total + done, total: engine_total + model, step: Some(step) };
        self.fetch_files(DICTATION, &dir, &listens.files(), at).await?;
        std::fs::write(dir.join(READY), b"").map_err(|error| format!("Dictation's model could not be kept: {error}."))
    }

    /// Turns dictation with the model off: its download and its server stop, and its files leave this computer.
    /// llama.cpp leaves with them where only dictation runs in it; where the local models do, it stays.
    pub async fn dictation_remove(&self) {
        let was_ready = self.dictation_ready();
        self.cancel(DICTATION);
        if let Some(listening) = self.listening.lock().await.take() {
            self.dictation_stopped(listening).await;
        }
        crate::store::remove_own_folder(&self.root, &self.dictation_dir());
        let shared = self.catalog.as_ref().is_some_and(|catalog| catalog.engine == LocalEngine::Llamacpp);
        if let (false, Some(engine)) = (shared, self.dictation_engine()) {
            crate::store::remove_own_folder(&self.root.join("engines"), &engine);
        }
        self.held().failed.remove(DICTATION);
        self.tell(was_ready);
    }

    /// Whether the dictation model server is currently loaded and responding.
    pub async fn dictation_loaded(&self) -> bool {
        let mut listening = self.listening.lock().await;
        if let Some(gone) = listening.take_if(|running| !matches!(running.process.child.try_wait(), Ok(None))) {
            self.dictation_stopped(gone).await;
        }
        listening.is_some()
    }

    /// Starts the dictation model server when not already running, keeping it warm for upcoming requests.
    pub async fn warm_dictation(&self) -> Result<(), String> {
        let mut listening = self.listening.lock().await;
        if let Some(gone) = listening.take_if(|running| !matches!(running.process.child.try_wait(), Ok(None))) {
            self.dictation_stopped(gone).await;
        }
        match listening.as_mut() {
            Some(running) => running.last = Instant::now(),
            None => {
                let started = self.dictation_start().await?;
                *listening = Some(started);
            }
        }
        Ok(())
    }

    /// What a recording says, as the model writes it: nothing when it hears no words. `wav` is the recording as a WAV
    /// file's bytes. The server is started first when it is not running, which takes a few seconds.
    pub async fn transcribe(&self, wav: &[u8]) -> Result<String, String> {
        let port = {
            let mut listening = self.listening.lock().await;
            // One that ended by itself is started again.
            if let Some(gone) = listening.take_if(|running| !matches!(running.process.child.try_wait(), Ok(None))) {
                self.dictation_stopped(gone).await;
            }
            let running = match listening.as_mut() {
                Some(running) => running,
                None => listening.insert(self.dictation_start().await?),
            };
            running.last = Instant::now();
            running.port
        };
        heard(port, wav).await
    }

    /// Starts the model's server and waits until it answers. One that does not start is stopped.
    async fn dictation_start(&self) -> Result<Listening, String> {
        let listens = self.listens.as_ref().filter(|_| self.dictation_ready()).ok_or("Dictation's model is not on this computer. Turn it on in Settings.")?;
        let server = self.dictation_engine().and_then(|engine| llama_server(&engine)).ok_or("llama-server is not in llama.cpp's folder.")?;
        let dir = self.dictation_dir();
        let cannot = |error: std::io::Error| format!("Dictation's model could not be started: {error}.");
        let port = free_port()?;
        let log_path = dir.join(SERVER_LOG);
        let log = std::fs::File::create(&log_path).map_err(cannot)?;
        let errors = log.try_clone().map_err(cannot)?;
        let arguments: Vec<OsString> = vec![
            "-m".into(),
            dir.join(&listens.writes.name).into(),
            "--mmproj".into(),
            dir.join(&listens.hears.name).into(),
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            port.to_string().into(),
            "--offline".into(),
        ];
        let mut process =
            providers::start_process(&server, &arguments, &self.environment(Some(&dir), false), None, Stdio::from(log), Stdio::from(errors)).map_err(cannot)?;
        if let Some(pid) = process.id() {
            let _ = std::fs::write(dir.join(SERVER), json!({"pid": pid}).to_string());
        }
        let started = Instant::now();
        loop {
            if let Ok(Some(status)) = process.child.try_wait() {
                self.dictation_stopped(Listening { port, process, last: started }).await;
                let said = std::fs::read_to_string(&log_path).unwrap_or_default();
                return Err(format!("Dictation's model could not start ({status}): {}", tail(&said.lines().map(str::to_owned).collect::<Vec<_>>())));
            }
            if get(port, "/health").await.is_some_and(|(status, body)| status == 200 && body.contains("ok")) {
                return Ok(Listening { port, process, last: Instant::now() });
            }
            if started.elapsed() > LOAD_LIMIT {
                self.dictation_stopped(Listening { port, process, last: started }).await;
                return Err(format!("Dictation's model took more than {} minutes to load.", LOAD_LIMIT.as_secs() / 60));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    async fn dictation_stopped(&self, listening: Listening) {
        listening.process.stop(STOP_GRACE).await;
        let _ = std::fs::remove_file(self.dictation_dir().join(SERVER));
    }

    /// Stops the server once it has not been asked anything for `DICTATION_IDLE` (3 minutes), freeing its memory.
    pub(super) async fn stop_idle_dictation(&self) {
        let limit = self.idle.min(DICTATION_IDLE);
        let idle = self.listening.lock().await.take_if(|running| running.last.elapsed() >= limit);
        if let Some(listening) = idle {
            crate::log_info!("local", "stopping dictation's idle server");
            self.dictation_stopped(listening).await;
        }
    }

    /// Stops dictation's server immediately if it is running, freeing its memory.
    pub(super) async fn unload_dictation(&self) -> bool {
        if let Some(listening) = self.listening.lock().await.take() {
            crate::log_info!("local", "unloading dictation's server as asked");
            self.dictation_stopped(listening).await;
            return true;
        }
        false
    }

    /// Whether dictation's server is running.
    #[cfg(test)]
    async fn dictation_serving(&self) -> bool {
        self.listening.lock().await.is_some()
    }
}

/// Sends the server on `port` a recording, and gives the words it heard in it.
async fn heard(port: u16, wav: &[u8]) -> Result<String, String> {
    let mut body = Vec::with_capacity(wav.len() + 256);
    body.extend_from_slice(
        format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"dictation.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes(),
    );
    body.extend_from_slice(wav);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let head = format!(
        "POST /v1/audio/transcriptions HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: multipart/form-data; boundary={BOUNDARY}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let ask = async {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&body).await?;
        let mut answer = Vec::new();
        stream.take(1 << 20).read_to_end(&mut answer).await?;
        Ok::<_, std::io::Error>(answer)
    };
    let answer = tokio::time::timeout(ANSWER_LIMIT, ask)
        .await
        .map_err(|_| "Dictation's model took too long to write what it heard.".to_owned())?
        .map_err(|error| format!("Dictation's model could not be asked: {error}."))?;
    let answer = String::from_utf8_lossy(&answer);
    let status = answer.split_whitespace().nth(1).and_then(|status| status.parse::<u16>().ok());
    let said = answer.split_once("\r\n\r\n").and_then(|(_, body)| serde_json::from_str::<Value>(body.trim()).ok());
    match (status, said) {
        (Some(200), Some(said)) => Ok(said["text"].as_str().unwrap_or_default().trim().to_owned()),
        (_, Some(said)) => {
            Err(format!("Dictation's model could not write what it heard: {}", said["error"]["message"].as_str().unwrap_or("it did not say why.")))
        }
        _ => Err("Dictation's model gave no answer.".to_owned()),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::tests::{script, sha, until, url};
    use super::*;

    /// A stand-in for llama-server: it answers once loaded, writes down how it was started, and of a recording says
    /// how many bytes it was sent and whether they came as a WAV file named in a form.
    const FAKE_SERVER: &str = r#"#!/usr/bin/python3 -I
import http.server, json, os, sys
args = sys.argv[1:]
port = int(args[args.index('--port') + 1])
here = os.path.dirname(os.path.abspath(__file__))
with open(os.path.join(here, 'started.log'), 'a') as log:
    log.write(json.dumps({'args': args, 'env': dict(os.environ)}) + '\n')
class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def say(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status); self.send_header('Content-Length', str(len(data))); self.end_headers(); self.wfile.write(data)
    def do_GET(self):
        self.say(200, {'status': 'ok'}) if self.path == '/health' else self.say(404, {})
    def do_POST(self):
        sent = self.rfile.read(int(self.headers['Content-Length']))
        boundary = self.headers['Content-Type'].split('boundary=')[1].encode()
        part = sent.split(b'--' + boundary)[1]
        head, _, wav = part.partition(b'\r\n\r\n')
        wav = wav[:-2]
        if self.path != '/v1/audio/transcriptions' or b'name="file"' not in head or wav[:4] != b'RIFF':
            return self.say(400, {'error': {'message': 'That is not a recording.'}})
        if wav[44:48] == b'none':
            return self.say(500, {'error': {'message': 'It heard nothing it could write.'}})
        self.say(200, {'type': 'transcript.text.done', 'text': ' %d bytes heard. ' % len(wav)})
http.server.HTTPServer(('127.0.0.1', port), Handler).serve_forever()
"#;

    /// A source to fetch llama.cpp and the model's two files from, and what is in each file.
    fn source(dir: &Path) -> (Listens, Vec<u8>, Vec<u8>) {
        let source = dir.join("source");
        script(&source.join("pack/llama-b1/llama-server"), FAKE_SERVER);
        let archive = source.join("llama.tar.gz");
        assert!(std::process::Command::new("/usr/bin/tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(source.join("pack"))
            .arg("llama-b1")
            .status()
            .unwrap()
            .success());
        let archive_bytes = std::fs::read(&archive).unwrap();
        let writes: Vec<u8> = (0..40_000u32).flat_map(|n| n.to_le_bytes()).collect();
        let hears: Vec<u8> = (0..90_000u32).flat_map(|n| (n * 7).to_le_bytes()).collect();
        std::fs::write(source.join("writes.gguf"), &writes).unwrap();
        std::fs::write(source.join("hears.gguf"), &hears).unwrap();
        let file = |name: &str, bytes: &[u8]| File { url: url(&source.join(name)), name: name.into(), size: bytes.len() as u64, sha256: sha(bytes) };
        let listens = Listens {
            release: Release { name: "llama-b1".into(), url: url(&archive), size: archive_bytes.len() as u64, sha256: sha(&archive_bytes) },
            writes: file("writes.gguf", &writes),
            hears: file("hears.gguf", &hears),
        };
        (listens, writes, hears)
    }

    /// Turned on, llama.cpp and the model's files are fetched, checked and kept; asked what a recording says, its
    /// server starts, offline, with both files, and answers; idle, the server stops; turned off, all of it is gone.
    #[tokio::test]
    async fn dictation_downloads_listens_and_leaves() {
        if !Path::new("/usr/bin/python3").exists() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (listens, writes, hears) = source(dir.path());
        let (engine_size, model_size) = (listens.release.size, (writes.len() + hears.len()) as u64);
        let root = dir.path().join("local");
        // A Mac's local models run in Splash, so llama.cpp is dictation's alone there.
        let local = Local::made(root.clone(), None, Duration::from_millis(400), STALL, Some(listens));
        let told = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = told.clone();
        local.when_changed(move |_| {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        assert_eq!(
            local.dictation(),
            DictationModel {
                supported: true,
                size: engine_size + model_size,
                state: LocalState::Absent,
                done: 0,
                total: engine_size + model_size,
                error: None
            }
        );
        assert_eq!(local.list().dictation, local.dictation());
        assert!(local.transcribe(b"RIFF").await.unwrap_err().contains("Turn it on in Settings"));

        local.dictation_download().unwrap();
        assert_eq!(local.dictation().state, LocalState::Downloading);
        until("dictation's download", || local.dictation().state != LocalState::Downloading).await;
        // With llama.cpp here, the model's files are all there is to it.
        assert_eq!(
            local.dictation(),
            DictationModel { supported: true, size: model_size, state: LocalState::Ready, done: model_size, total: model_size, error: None }
        );
        assert!(local.dictation_ready() && root.join("engines/llama-b1/.ready").is_file());
        assert_eq!(std::fs::read(root.join("dictation/writes.gguf")).unwrap(), writes);
        assert_eq!(std::fs::read(root.join("dictation/hears.gguf")).unwrap(), hears);
        assert!(told.load(std::sync::atomic::Ordering::Relaxed) >= 2);
        // Dictation's model is not one of the local models, nor a file brought into their folder.
        assert!(local.list().models.is_empty() && local.ready_models().is_empty());

        let mut wav = b"RIFF".to_vec();
        wav.resize(44 + 3200, 7);
        assert_eq!(local.transcribe(&wav).await.unwrap(), "3244 bytes heard.");
        let started: Vec<Value> =
            std::fs::read_to_string(root.join("engines/llama-b1/started.log")).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(started.len(), 1);
        let args: Vec<&str> = started[0]["args"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        let (writes_at, hears_at) = (root.join("dictation/writes.gguf"), root.join("dictation/hears.gguf"));
        assert_eq!(&args[..6], ["-m", writes_at.to_str().unwrap(), "--mmproj", hears_at.to_str().unwrap(), "--host", "127.0.0.1"]);
        assert_eq!(args.last(), Some(&"--offline"));
        // None of the person's environment, and a HOME of its own.
        assert_eq!(started[0]["env"]["HOME"], root.join("dictation").to_str().unwrap());
        assert!(started[0]["env"].get("USER").is_none());
        assert!(root.join("dictation/server.json").is_file());
        // The same server answers the next, and says why when it cannot.
        assert_eq!(local.transcribe(&wav).await.unwrap(), "3244 bytes heard.");
        wav[44..48].copy_from_slice(b"none");
        assert_eq!(local.transcribe(&wav).await.unwrap_err(), "Dictation's model could not write what it heard: It heard nothing it could write.");
        assert_eq!(std::fs::read_to_string(root.join("engines/llama-b1/started.log")).unwrap().lines().count(), 1);

        // Not asked for a while, the server stops, and `warm_dictation` brings it back before `transcribe`.
        assert!(local.dictation_serving().await && local.dictation_loaded().await);
        tokio::time::sleep(Duration::from_millis(450)).await;
        local.stop_idle_dictation().await;
        assert!(!local.dictation_serving().await && !local.dictation_loaded().await && !root.join("dictation/server.json").exists());
        local.warm_dictation().await.unwrap();
        assert!(local.dictation_loaded().await);
        wav[44..48].copy_from_slice(&[7; 4]);
        assert_eq!(local.transcribe(&wav).await.unwrap(), "3244 bytes heard.");
        assert_eq!(std::fs::read_to_string(root.join("engines/llama-b1/started.log")).unwrap().lines().count(), 2);

        // Turned off, its server stops and nothing of it is left, llama.cpp included.
        local.dictation_remove().await;
        assert!(!local.dictation_serving().await);
        assert!(!root.join("dictation").exists() && !root.join("engines/llama-b1").exists());
        assert_eq!(local.dictation().state, LocalState::Absent);
    }

    /// A file that is not the one published is not kept, and dictation says why it is not there. Where the local
    /// models run in llama.cpp too, turning dictation off leaves llama.cpp to them.
    #[tokio::test]
    async fn a_download_that_fails_says_why_and_llama_stays_for_the_models() {
        let dir = tempfile::tempdir().unwrap();
        let (mut listens, _, _) = source(dir.path());
        listens.hears.sha256 = "0".repeat(64);
        let root = dir.path().join("local");
        let catalog = Catalog { engine: LocalEngine::Llamacpp, release: listens.release.clone(), models: Vec::new() };
        let local = Local::made(root.clone(), Some(catalog), IDLE, STALL, Some(listens));
        local.dictation_download().unwrap();
        until("dictation's download", || local.dictation().state != LocalState::Downloading).await;
        let failed = local.dictation();
        assert_eq!(failed.state, LocalState::Failed);
        assert!(failed.error.as_deref().is_some_and(|why| !why.is_empty()), "{failed:?}");
        assert!(!local.dictation_ready() && !root.join("dictation/hears.gguf").exists() && root.join("dictation/writes.gguf").is_file());
        // The local models' llama.cpp came with it, and is theirs too: it stays when dictation is turned off.
        assert!(local.list().engine_ready);
        local.dictation_remove().await;
        assert!(!root.join("dictation").exists() && root.join("engines/llama-b1/.ready").is_file());
        assert_eq!((local.dictation().state, local.dictation().error), (LocalState::Absent, None));
    }
}
