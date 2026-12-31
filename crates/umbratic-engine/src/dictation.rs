//! Dictation with a model on this computer: the microphone is heard here, and what is said is written by the model
//! the person turned on for it (`local::dictation`), with nothing leaving the computer.
//!
//! The model hears a recording whole and writes it at once, so the words are asked for again and again as the
//! recording grows (`EVERY`), and each time the windows are told all of them (the `dictation` event): what was said
//! last may still change as more of it is heard. A recording longer than the model takes at once (`LONGEST`) is cut
//! where it is quietest; what came before the cut is written for good and not asked about again.
//!
//! The microphone is open only from `start` to `stop`. A dictation ends by itself when the microphone gives nothing
//! (it is not allowed, or it is muted), when no window is left to tell, and after `LIMIT`. One goes at a time, and
//! each has a number: starting another ends the one going, and only who knows a dictation's number stops it, so the
//! microphone is never left open by one message box for another.
//!
//! A phone dictates with this computer's model too (`Fed`): it records with its own microphone and sends the sound in
//! pieces as it goes (`dictation.feed`), each answered with the words so far, which are written the same way.

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::FromSample;
use tokio::sync::Notify;

use crate::local::Local;
use crate::model::{Dictated, DictationDevice};

/// What the model hears: one channel, this many samples a second.
const RATE: usize = 16_000;
/// How long it waits before it asks again what was said so far.
const EVERY: Duration = Duration::from_millis(500);
/// A recording too short to hold a word is not asked about.
const SHORTEST: usize = RATE / 4;
/// The longest recording the model is asked about at once. Past 35 seconds it cuts a recording itself, wherever that
/// falls.
const LONGEST: usize = 28 * RATE;
/// A long recording is cut at its quietest tenth of a second among its last few seconds.
const CUT_WITHIN: usize = 8 * RATE;
const TENTH: usize = RATE / 10;
/// Quieter than this throughout, a recording is no sound at all, as a microphone that is not allowed gives it. The
/// model is not asked about one: of pure silence it writes words nobody said. The hiss of a quiet room is louder.
const NOTHING: f32 = 1e-4;
/// How long the microphone may give nothing from the start before dictation says so and ends. Long enough for someone
/// who switches windows or thinks before the first word into a noise-gated microphone that gives silence between words.
const DEAF_AFTER: Duration = Duration::from_secs(60);
/// The longest one dictation goes on.
const LIMIT: Duration = Duration::from_secs(60 * 60);

/// Why dictation ended when the microphone gave nothing, for the person.
fn deaf() -> String {
    let settings =
        if cfg!(target_os = "macos") { "System Settings › Privacy & Security › Microphone" } else { "Settings › Privacy & security › Microphone" };
    format!("Umbratic hears nothing from the microphone. Check that it is not muted, and that Umbratic may use it in {settings}.")
}

fn held<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Where the sound to write comes from: the microphone, or a stand-in in a test.
trait Hears: Send + 'static {
    /// What it heard since it was last asked, as the model takes it.
    fn take(&mut self) -> Vec<f32>;
    /// Why it stopped giving sound, if it did.
    fn failed(&self) -> Option<String>;
}

/// The microphone, open: what it hears is kept, as the model takes it, until it is taken.
struct Microphone {
    /// Dropped, it closes the microphone.
    _stream: cpal::Stream,
    heard: Arc<Mutex<Vec<f32>>>,
    failed: Arc<Mutex<Option<String>>>,
}

fn device_name(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|desc| desc.name().to_owned()).filter(|name| !name.trim().is_empty())
}

/// Lists available microphone input devices on this computer, marking the system default.
pub fn devices() -> Vec<DictationDevice> {
    let host = cpal::default_host();
    let default_name = host.default_input_device().and_then(|dev| device_name(&dev));
    let Ok(list) = host.input_devices() else {
        return default_name.into_iter().map(|name| DictationDevice { id: name.clone(), name, default: true }).collect();
    };
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for dev in list {
        let Some(name) = device_name(&dev) else { continue };
        if !seen.insert(name.clone()) {
            continue;
        }
        let default = default_name.as_deref() == Some(name.as_str());
        out.push(DictationDevice { id: name.clone(), name, default });
    }
    out
}

impl Microphone {
    /// Opens the named microphone input device when present, or the system default otherwise.
    fn open(preferred: Option<&str>) -> Result<Microphone, String> {
        let cannot = |error: cpal::Error| format!("The microphone could not be used: {error}.");
        let host = cpal::default_host();
        let device = preferred
            .and_then(|wanted| host.input_devices().ok().and_then(|mut list| list.find(|dev| device_name(dev).as_deref() == Some(wanted))))
            .or_else(|| host.default_input_device())
            .ok_or("This computer has no microphone to dictate with.")?;
        let supported = device.default_input_config().map_err(cannot)?;
        let format = supported.sample_format();
        let config = supported.config();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let failed = Arc::new(Mutex::new(None));
        let stream = match format {
            cpal::SampleFormat::F32 => listen::<f32>(&device, config, heard.clone(), failed.clone()),
            cpal::SampleFormat::I16 => listen::<i16>(&device, config, heard.clone(), failed.clone()),
            cpal::SampleFormat::U16 => listen::<u16>(&device, config, heard.clone(), failed.clone()),
            cpal::SampleFormat::I32 => listen::<i32>(&device, config, heard.clone(), failed.clone()),
            cpal::SampleFormat::I8 => listen::<i8>(&device, config, heard.clone(), failed.clone()),
            cpal::SampleFormat::U8 => listen::<u8>(&device, config, heard.clone(), failed.clone()),
            other => return Err(format!("The microphone gives its sound as {other}, which Umbratic does not read.")),
        }
        .map_err(cannot)?;
        stream.play().map_err(cannot)?;
        Ok(Microphone { _stream: stream, heard, failed })
    }
}

/// Starts hearing a microphone that gives samples of `T`.
fn listen<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    heard: Arc<Mutex<Vec<f32>>>,
    failed: Arc<Mutex<Option<String>>>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: cpal::SizedSample,
    f32: FromSample<T>,
{
    let mut resampler = Resampler::new(config.sample_rate as usize, config.channels as usize);
    device.build_input_stream(
        config,
        move |frames: &[T], _: &cpal::InputCallbackInfo| resampler.feed(frames.iter().map(|&sample| f32::from_sample_(sample)), &mut held(&heard)),
        move |error: cpal::Error| {
            // A late or skipped buffer, or another device taking over, is not the end of it.
            if !matches!(error.kind(), cpal::ErrorKind::Xrun | cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::RealtimeDenied) {
                *held(&failed) = Some(format!("The microphone stopped: {error}."));
            }
        },
        None,
    )
}

impl Hears for Microphone {
    fn take(&mut self) -> Vec<f32> {
        std::mem::take(&mut *held(&self.heard))
    }

    fn failed(&self) -> Option<String> {
        held(&self.failed).clone()
    }
}

/// Makes of a microphone's sound what the model hears: the channels of each frame become one, and the frames that
/// fall in the time of one sample at `RATE` become that sample, their mean. A microphone slower than `RATE` has each
/// frame said again.
struct Resampler {
    channels: usize,
    /// How many of its frames make one sample.
    step: f64,
    /// The channels of the frame coming in, and how many of them are here.
    frame: f32,
    in_frame: usize,
    /// The frames of the sample being made, how many, and how far toward `step` they are.
    sum: f32,
    count: u32,
    at: f64,
    last: f32,
}

impl Resampler {
    fn new(rate: usize, channels: usize) -> Resampler {
        Resampler { channels: channels.max(1), step: rate.max(1) as f64 / RATE as f64, frame: 0.0, in_frame: 0, sum: 0.0, count: 0, at: 0.0, last: 0.0 }
    }

    fn feed(&mut self, samples: impl Iterator<Item = f32>, out: &mut Vec<f32>) {
        for sample in samples {
            self.frame += sample;
            self.in_frame += 1;
            if self.in_frame < self.channels {
                continue;
            }
            self.sum += self.frame / self.channels as f32;
            self.count += 1;
            self.at += 1.0;
            (self.frame, self.in_frame) = (0.0, 0);
            while self.at >= self.step {
                if self.count > 0 {
                    self.last = self.sum / self.count as f32;
                }
                out.push(self.last);
                (self.sum, self.count) = (0.0, 0);
                self.at -= self.step;
            }
        }
    }
}

/// How loud a stretch of sound is: the root of the mean of its squares.
fn loudness(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Whether a recording holds any sound: some tenth of a second of it is louder than nothing.
fn sounds(recording: &[f32]) -> bool {
    recording.chunks(TENTH).any(|tenth| loudness(tenth) >= NOTHING)
}

/// Where to cut a long recording: the middle of its quietest tenth of a second among its last few seconds.
fn quietest(recording: &[f32]) -> usize {
    let from = recording.len().saturating_sub(CUT_WITHIN);
    let quiet = recording[from..].chunks_exact(TENTH).enumerate().min_by(|(_, a), (_, b)| loudness(a).total_cmp(&loudness(b))).map_or(0, |(index, _)| index);
    (from + quiet * TENTH + TENTH / 2).clamp(1, recording.len())
}

/// The first piece of a recording longer than the model takes at once, cut from it where it is quietest within what
/// the model takes; none when it is short enough. A recording that grew while the model was writing is cut more than
/// once, each piece short enough.
fn cut(recording: &mut Vec<f32>) -> Option<Vec<f32>> {
    (recording.len() > LONGEST).then(|| {
        let at = quietest(&recording[..LONGEST]);
        recording.drain(..at).collect()
    })
}

/// 16-bit little-endian samples, as a phone sends them, as the model takes them.
fn pcm16(bytes: &[u8]) -> Vec<f32> {
    bytes.chunks_exact(2).map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / f32::from(i16::MAX)).collect()
}

/// The sound of a WAV file of 16-bit samples, at any rate and with any number of channels, as the model takes it.
fn wav_samples(file: &[u8]) -> Result<Vec<f32>, String> {
    let unread = || "Recording could not be read.".to_owned();
    if file.len() < 12 || &file[..4] != b"RIFF" || &file[8..12] != b"WAVE" {
        return Err(unread());
    }
    let (mut at, mut format) = (12, None);
    while at + 8 <= file.len() {
        let size = u32::from_le_bytes(file[at + 4..at + 8].try_into().map_err(|_| unread())?) as usize;
        let body = &file[at + 8..(at + 8).saturating_add(size).min(file.len())];
        match &file[at..at + 4] {
            b"fmt " if body.len() >= 16 => {
                let word = |from: usize| u16::from_le_bytes([body[from], body[from + 1]]);
                let rate = u32::from_le_bytes(body[4..8].try_into().map_err(|_| unread())?) as usize;
                format = Some((word(0), word(2) as usize, rate, word(14)));
            }
            b"data" => {
                let Some((1, channels, rate, 16)) = format else { return Err(unread()) };
                let mut out = Vec::with_capacity(body.len() / 2 / channels.max(1));
                Resampler::new(rate, channels).feed(pcm16(body).into_iter(), &mut out);
                return Ok(out);
            }
            _ => {}
        }
        at += 8 + size + size % 2;
    }
    Err(unread())
}

/// What a whole recording says, cut where it is quiet into pieces the model takes at once: a phone of an older
/// Umbratic sends its recording whole when it is stopped (`dictation.transcribe`).
pub async fn transcribe_whole<A, F>(file: &[u8], ask: A) -> Result<String, String>
where
    A: Fn(Vec<u8>) -> F,
    F: Future<Output = Result<String, String>>,
{
    let mut recording = wav_samples(file)?;
    let mut written = String::new();
    while let Some(first) = cut(&mut recording) {
        if sounds(&first) {
            written = joined(&written, &ask(wav(&first)).await?);
        }
    }
    if recording.len() >= SHORTEST && sounds(&recording) {
        written = joined(&written, &ask(wav(&recording)).await?);
    }
    Ok(written)
}

/// A recording as a WAV file's bytes: one channel of 16-bit samples at `RATE`.
fn wav(recording: &[f32]) -> Vec<u8> {
    let data = (recording.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + recording.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    // PCM, one channel.
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(RATE as u32).to_le_bytes());
    out.extend_from_slice(&(RATE as u32 * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for sample in recording {
        out.extend_from_slice(&((sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).to_le_bytes());
    }
    out
}

/// What was written before with what was written after it, a space between them.
fn joined(before: &str, after: &str) -> String {
    match (before.trim(), after.trim()) {
        ("", after) => after.to_owned(),
        (before, "") => before.to_owned(),
        (before, after) => format!("{before} {after}"),
    }
}

/// How a dictation's limits are set: the real ones, or shorter ones in a test.
#[derive(Clone, Copy)]
struct Limits {
    every: Duration,
    deaf_after: Duration,
    limit: Duration,
}

const LIMITS: Limits = Limits { every: EVERY, deaf_after: DEAF_AFTER, limit: LIMIT };

/// Writes what `source` hears, as dictation `id`, until `stop` is told: `ask` is what a recording says, `tell` is told
/// the words so far as they come, and all of them with how it ended when it ends, and `listened` says whether any
/// window is left to tell. Gives all that was written.
async fn write<S, W, WF, A, F>(
    id: u64,
    mut source: S,
    stop: Arc<Notify>,
    warm: Option<W>,
    ask: A,
    tell: impl Fn(Dictated),
    listened: impl Fn() -> bool,
    limits: Limits,
) -> String
where
    S: Hears,
    W: FnOnce() -> WF,
    WF: Future<Output = Result<(), String>>,
    A: Fn(Vec<u8>) -> F,
    F: Future<Output = Result<String, String>>,
{
    if let Some(warm) = warm {
        tell(Dictated { id, text: String::new(), loading: true, done: false, error: None });
        let warmed = tokio::select! {
            biased;
            () = stop.notified() => {
                tell(Dictated { id, text: String::new(), loading: false, done: true, error: None });
                return String::new();
            }
            res = warm() => res,
        };
        if let Err(why) = warmed {
            tell(Dictated { id, text: String::new(), loading: false, done: true, error: Some(why) });
            return String::new();
        }
        tell(Dictated { id, text: String::new(), loading: false, done: false, error: None });
    }
    let started = Instant::now();
    // What is written for good, of the recordings before the last cut; the recording since; what the model wrote of
    // it when last asked, and how long it was then.
    let mut written = String::new();
    let mut recording: Vec<f32> = Vec::new();
    let mut said = String::new();
    let mut asked = 0;
    let mut sound = false;
    loop {
        let stopping = tokio::select! {
            biased;
            () = stop.notified() => true,
            () = tokio::time::sleep(limits.every) => false,
        };
        recording.extend(source.take());
        // Why it ends by itself, if it does: with words for the person when something is wrong.
        let ends = if stopping {
            None
        } else if let Some(why) = source.failed() {
            Some(Some(why))
        } else if !sound && !sounds(&recording) && started.elapsed() >= limits.deaf_after {
            Some(Some(deaf()))
        } else if started.elapsed() >= limits.limit || !listened() {
            Some(None)
        } else {
            None
        };
        let mut failed = None;
        // Whether the model was asked this time: only then is there anything new to tell.
        let mut wrote = false;
        // A recording grown long is cut, and what came before the cut is written for good.
        while failed.is_none() {
            let Some(first) = cut(&mut recording) else { break };
            (said, asked) = (String::new(), 0);
            if sounds(&first) {
                wrote = true;
                match ask(wav(&first)).await {
                    Ok(text) => written = joined(&written, &text),
                    Err(why) => failed = Some(why),
                }
            }
        }
        if recording.len() > asked && recording.len() >= SHORTEST && failed.is_none() && sounds(&recording) {
            (sound, wrote) = (true, true);
            match ask(wav(&recording)).await {
                Ok(text) => said = text,
                Err(why) => failed = Some(why),
            }
            asked = recording.len();
        }
        let text = joined(&written, &said);
        // Stopped, it ends with nothing wrong.
        let ended = if stopping { Some(None) } else { failed.map(Some).or(ends) };
        if let Some(error) = ended {
            tell(Dictated { id, text: text.clone(), loading: false, done: true, error });
            return text;
        }
        if wrote {
            tell(Dictated { id, text, loading: false, done: false, error: None });
        }
    }
}

/// Dictation, one at a time: while one goes, the microphone is open and what it hears is written.
#[derive(Default)]
pub struct Dictation {
    /// The one going, or the last one if it ended by itself. Held while one starts or stops, so they go in turn.
    going: tokio::sync::Mutex<Option<Going>>,
    /// The number of the last one started.
    last: AtomicU64,
}

struct Going {
    id: u64,
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<String>,
}

impl Going {
    /// Closes the microphone, and gives all that was said once the last of it is written.
    async fn stopped(self) -> String {
        self.stop.notify_one();
        self.task.await.unwrap_or_default()
    }
}

impl Dictation {
    /// Opens the microphone and starts writing what it hears with the model of `local`, and gives the dictation's
    /// number. `tell` is given the words so far as they come, and all of them when it ends; `listened` says whether
    /// any window is left to tell. One that is going is ended first, which its message box is told.
    pub async fn start(
        &self,
        local: Arc<Local>,
        device: Option<String>,
        tell: impl Fn(Dictated) + Send + Sync + 'static,
        listened: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<u64, String> {
        if !local.dictation_ready() {
            return Err("Dictation's model is not on this computer. Turn it on in Settings.".to_owned());
        }
        let loaded = local.dictation_loaded().await;
        let warm_local = local.clone();
        let warm = (!loaded).then(move || move || async move { warm_local.warm_dictation().await });
        let ask = move |recording: Vec<u8>| {
            let local = local.clone();
            async move { local.transcribe(&recording).await }
        };
        self.begin_with(move || Microphone::open(device.as_deref()), warm, ask, tell, listened, LIMITS).await
    }

    /// Starts a dictation of what `open` gives to hear, once the one going has ended, with `ask` to write it.
    #[cfg_attr(not(test), allow(dead_code))]
    async fn begin<S, A, F>(
        &self,
        open: impl FnOnce() -> Result<S, String>,
        ask: A,
        tell: impl Fn(Dictated) + Send + Sync + 'static,
        listened: impl Fn() -> bool + Send + Sync + 'static,
        limits: Limits,
    ) -> Result<u64, String>
    where
        S: Hears,
        A: Fn(Vec<u8>) -> F + Send + Sync + 'static,
        F: Future<Output = Result<String, String>> + Send + 'static,
    {
        self.begin_with(open, None::<fn() -> std::future::Ready<Result<(), String>>>, ask, tell, listened, limits).await
    }

    async fn begin_with<S, W, WF, A, F>(
        &self,
        open: impl FnOnce() -> Result<S, String>,
        warm: Option<W>,
        ask: A,
        tell: impl Fn(Dictated) + Send + Sync + 'static,
        listened: impl Fn() -> bool + Send + Sync + 'static,
        limits: Limits,
    ) -> Result<u64, String>
    where
        S: Hears,
        W: FnOnce() -> WF + Send + 'static,
        WF: Future<Output = Result<(), String>> + Send + 'static,
        A: Fn(Vec<u8>) -> F + Send + Sync + 'static,
        F: Future<Output = Result<String, String>> + Send + 'static,
    {
        let mut going = self.going.lock().await;
        if let Some(before) = going.take() {
            before.stopped().await;
        }
        let source = open()?;
        let id = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        let stop = Arc::new(Notify::new());
        let task = tokio::spawn(write(id, source, stop.clone(), warm, ask, tell, listened, limits));
        *going = Some(Going { id, stop, task });
        Ok(id)
    }

    /// Closes the microphone of dictation `id`, or of whichever is going when none is named, and gives all that was
    /// said once the last of it is written. Nothing when that one is not going: another has taken its place.
    pub async fn stop(&self, id: Option<u64>) -> String {
        let mut going = self.going.lock().await;
        match going.take_if(|going| id.is_none_or(|id| id == going.id)) {
            Some(going) => going.stopped().await,
            None => String::new(),
        }
    }
}

/// Sound a phone sends as it records (`dictation.feed`), kept until its dictation takes it.
struct Sent {
    heard: Arc<Mutex<Vec<f32>>>,
}

impl Hears for Sent {
    fn take(&mut self) -> Vec<f32> {
        std::mem::take(&mut *held(&self.heard))
    }

    fn failed(&self) -> Option<String> {
        None
    }
}

/// A phone's dictation that has not been sent anything for this long is given up: the phone went away.
const FED_GONE: Duration = Duration::from_secs(30);
/// The most phones' dictations going at once; another ends the oldest.
const MOST_FED: usize = 4;
/// A phone's microphone is its own: silence from it is not this computer's to explain, so only `LIMIT` ends it.
const FED_LIMITS: Limits = Limits { every: EVERY, deaf_after: LIMIT, limit: LIMIT };

/// Dictations a phone records and sends as it goes, written here with the same model, as it is said: each piece it
/// sends is answered with all the words so far. The phone's microphone is its own, so this computer's stays closed,
/// and a phone's dictation never ends this computer's own.
#[derive(Default)]
pub struct Fed {
    going: Mutex<std::collections::HashMap<u64, Feeding>>,
    last: AtomicU64,
}

struct Feeding {
    heard: Arc<Mutex<Vec<f32>>>,
    /// What the model wrote so far, or all of it and how it ended.
    told: Arc<Mutex<Dictated>>,
    fed: Arc<Mutex<Instant>>,
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<String>,
}

impl Fed {
    /// Takes the next piece of a phone's dictation: `id` none starts one. `pcm` is 16-bit little-endian samples, one
    /// channel at 16 kHz; `end` says it is the last, and the answer waits for all of it to be written. The answer
    /// is the words so far, and `done` once it is over; an error when the model could not write them, or the
    /// dictation is over.
    pub async fn feed(&self, local: Arc<Local>, id: Option<u64>, pcm: &[u8], end: bool) -> Result<Dictated, String> {
        if id.is_none() && !local.dictation_ready() {
            return Err("Dictation's model is not on this computer. Turn it on in Settings.".to_owned());
        }
        // The model's server starts as it is first asked, so what is said while it loads is written all the same.
        let ask = move |recording: Vec<u8>| {
            let local = local.clone();
            async move { local.transcribe(&recording).await }
        };
        self.feed_with(id, pcm, end, ask, FED_LIMITS).await
    }

    async fn feed_with<A, F>(&self, id: Option<u64>, pcm: &[u8], end: bool, ask: A, limits: Limits) -> Result<Dictated, String>
    where
        A: Fn(Vec<u8>) -> F + Send + Sync + 'static,
        F: Future<Output = Result<String, String>> + Send + 'static,
    {
        if !pcm.len().is_multiple_of(2) {
            return Err("Recording could not be read.".to_owned());
        }
        let over = || "This dictation is over. Tap Dictate to start again.".to_owned();
        let (id, told, stop, task) = {
            let mut going = held(&self.going);
            going.retain(|_, feeding| !(feeding.task.is_finished() && held(&feeding.fed).elapsed() >= FED_GONE));
            let id = match id {
                Some(id) => id,
                None => {
                    while going.len() >= MOST_FED {
                        let Some(oldest) = going.keys().min().copied() else { break };
                        if let Some(feeding) = going.remove(&oldest) {
                            feeding.stop.notify_one();
                        }
                    }
                    let id = self.last.fetch_add(1, Ordering::Relaxed) + 1;
                    let heard = Arc::new(Mutex::new(Vec::new()));
                    let told = Arc::new(Mutex::new(Dictated { id, ..Dictated::default() }));
                    let fed = Arc::new(Mutex::new(Instant::now()));
                    let stop = Arc::new(Notify::new());
                    let (telling, listened) = (told.clone(), fed.clone());
                    let task = tokio::spawn(write(
                        id,
                        Sent { heard: heard.clone() },
                        stop.clone(),
                        None::<fn() -> std::future::Ready<Result<(), String>>>,
                        ask,
                        move |dictated| *held(&telling) = dictated,
                        move || held(&listened).elapsed() < FED_GONE,
                        limits,
                    ));
                    going.insert(id, Feeding { heard, told, fed, stop, task });
                    id
                }
            };
            let feeding = going.get(&id).ok_or_else(over)?;
            held(&feeding.heard).extend(pcm16(pcm));
            *held(&feeding.fed) = Instant::now();
            let ended = end || held(&feeding.told).done;
            let feeding = if ended { going.remove(&id) } else { None };
            match feeding {
                Some(feeding) => (id, feeding.told, Some(feeding.stop), Some(feeding.task)),
                None => (id, going[&id].told.clone(), None, None),
            }
        };
        let (Some(stop), Some(task)) = (stop, task) else {
            return Ok(held(&told).clone());
        };
        stop.notify_one();
        let text = task.await.map_err(|_| over())?;
        let told = held(&told).clone();
        match told.error {
            Some(why) => Err(why),
            None => Ok(Dictated { id, text, loading: false, done: true, error: None }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tone, loud or faint, at `RATE`.
    fn tone(seconds: f32, loud: f32) -> Vec<f32> {
        (0..(seconds * RATE as f32) as usize).map(|n| loud * (n as f32 * 0.2).sin()).collect()
    }

    /// The model hears one channel at 16 kHz, whatever the microphone gives.
    #[test]
    fn a_microphone_is_heard_as_the_model_takes_it() {
        // Two channels at 48 kHz: a second of it is a second of the model's, each sample the mean of what fell in it.
        let mut out = Vec::new();
        let mut resampler = Resampler::new(48_000, 2);
        resampler.feed((0..48_000 * 2).map(|n| if n % 2 == 0 { 0.2 } else { 0.4 }), &mut out);
        assert_eq!(out.len(), RATE);
        assert!(out.iter().all(|sample| (sample - 0.3).abs() < 1e-6));
        // 44.1 kHz does not divide evenly, and comes out as long as it was, in whatever pieces it arrives.
        let mut out = Vec::new();
        let mut resampler = Resampler::new(44_100, 1);
        for piece in vec![0.5f32; 44_100 * 2].chunks(441) {
            resampler.feed(piece.iter().copied(), &mut out);
        }
        assert!((out.len() as i64 - 2 * RATE as i64).abs() <= 1, "{}", out.len());
        assert!(out.iter().all(|sample| (sample - 0.5).abs() < 1e-6));
        // A slow microphone has each frame said again.
        let mut out = Vec::new();
        Resampler::new(8_000, 1).feed([0.1, 0.2, 0.3].into_iter(), &mut out);
        assert_eq!(out, [0.1, 0.1, 0.2, 0.2, 0.3, 0.3]);
    }

    #[test]
    fn a_recording_is_a_wav_file_of_one_channel() {
        let file = wav(&[0.0, 1.0, -1.0, 2.0]);
        assert_eq!(file.len(), 44 + 8);
        assert_eq!((&file[..4], &file[8..16], &file[36..40]), (&b"RIFF"[..], &b"WAVEfmt "[..], &b"data"[..]));
        assert_eq!(u32::from_le_bytes(file[4..8].try_into().unwrap()), 36 + 8);
        assert_eq!((u16::from_le_bytes([file[20], file[21]]), u16::from_le_bytes([file[22], file[23]])), (1, 1));
        assert_eq!((u32::from_le_bytes(file[24..28].try_into().unwrap()), u16::from_le_bytes([file[34], file[35]])), (16_000, 16));
        let samples: Vec<i16> = file[44..].chunks(2).map(|pair| i16::from_le_bytes([pair[0], pair[1]])).collect();
        assert_eq!(samples, [0, i16::MAX, -i16::MAX, i16::MAX]);
    }

    /// A recording with no sound at all is told from a quiet room, and a long one is cut where it is quietest.
    #[test]
    fn silence_is_told_and_a_long_recording_is_cut_where_it_is_quiet() {
        assert!(!sounds(&vec![0.0; RATE * 2]));
        assert!(!sounds(&[]));
        assert!(sounds(&tone(1.0, 0.001)));
        let mut both = vec![0.0; RATE];
        both.extend(tone(0.2, 0.3));
        assert!(sounds(&both));
        // Thirty seconds of speech with a pause of three tenths of a second at 25.0 s: the cut falls in the pause.
        let mut long = tone(25.0, 0.3);
        long.extend(tone(0.3, 0.002));
        long.extend(tone(4.7, 0.3));
        let cut = quietest(&long);
        assert!((25 * RATE..25 * RATE + 3 * TENTH).contains(&cut), "{cut}");
        // With no pause it is cut all the same, within the last few seconds.
        let cut = quietest(&tone(30.0, 0.3));
        assert!((22 * RATE..=30 * RATE).contains(&cut), "{cut}");
        assert_eq!(quietest(&[0.5; 10]), 10);
        assert_eq!((joined("", " b "), joined("a", ""), joined("a ", " b")), ("b".into(), "a".into(), "a b".into()));
    }

    /// A stand-in for the microphone: it gives the pieces it was made with, one each time it is asked.
    struct Played {
        pieces: std::collections::VecDeque<Vec<f32>>,
        fails: Option<String>,
    }

    impl Hears for Played {
        fn take(&mut self) -> Vec<f32> {
            self.pieces.pop_front().unwrap_or_default()
        }

        fn failed(&self) -> Option<String> {
            self.fails.clone().filter(|_| self.pieces.is_empty())
        }
    }

    const QUICK: Limits = Limits { every: Duration::from_millis(5), deaf_after: Duration::from_millis(40), limit: Duration::from_secs(5) };

    /// What a dictation told, and the recordings the model was asked about, as their length in tenths of a second.
    type Told = Arc<Mutex<Vec<Dictated>>>;
    type Asked = Arc<Mutex<Vec<usize>>>;

    /// Runs a dictation on `pieces` with a model that writes how long each recording is, until it ends by itself or
    /// `until` says to stop it.
    async fn dictate(pieces: Vec<Vec<f32>>, fails: Option<String>, listened: bool, until: impl Fn(&[Dictated]) -> bool) -> (String, Vec<Dictated>, Vec<usize>) {
        let (told, asked): (Told, Asked) = Default::default();
        let (telling, asking) = (told.clone(), asked.clone());
        let stop = Arc::new(Notify::new());
        let ask = move |recording: Vec<u8>| {
            let tenths = (recording.len() - 44) / 2 / TENTH;
            held(&asking).push(tenths);
            async move {
                if tenths == 13 {
                    Err("The model is unwell.".to_owned())
                } else {
                    Ok(format!(" {tenths} tenths. "))
                }
            }
        };
        let source = Played { pieces: pieces.into(), fails };
        let task = tokio::spawn(write(
            7,
            source,
            stop.clone(),
            None::<fn() -> std::future::Ready<Result<(), String>>>,
            ask,
            move |dictated| held(&telling).push(dictated),
            move || listened,
            QUICK,
        ));
        let began = Instant::now();
        while !task.is_finished() && !until(&held(&told)) && began.elapsed() < Duration::from_secs(10) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        stop.notify_one();
        let text = task.await.unwrap();
        let (told, asked) = (held(&told).clone(), held(&asked).clone());
        (text, told, asked)
    }

    /// What is said is written as it goes: all of it is told each time more was heard, and stopping gives all of it
    /// with what came since the last time, which is told too, as its end.
    #[tokio::test]
    async fn the_words_so_far_are_told_as_the_recording_grows() {
        let live = |text: &str| Dictated { id: 7, text: text.into(), loading: false, done: false, error: None };
        let end = |text: &str| Dictated { id: 7, text: text.into(), loading: false, done: true, error: None };
        let pieces = vec![tone(0.5, 0.2), tone(0.5, 0.2), Vec::new(), tone(1.0, 0.2)];
        let (text, told, asked) = dictate(pieces, None, true, |told| told.len() == 3).await;
        assert_eq!(told, [live("5 tenths."), live("10 tenths."), live("20 tenths."), end("20 tenths.")]);
        // Nothing new heard, nothing asked: the piece that was empty, and the stop.
        assert_eq!(asked, [5, 10, 20]);
        assert_eq!(text, "20 tenths.");

        // Stopped before it was next asked, the last of it is written first.
        let (text, told, asked) = dictate(vec![tone(0.7, 0.2)], None, true, |_| true).await;
        assert_eq!((text.as_str(), told, asked), ("7 tenths.", vec![end("7 tenths.")], vec![7]));
        // A recording too short for a word is not asked about, nor is one stopped with nothing in it.
        let (text, told, asked) = dictate(vec![tone(0.1, 0.2)], None, true, |_| true).await;
        assert_eq!((text.as_str(), told, asked.len()), ("", vec![end("")], 0));
    }

    /// A long dictation is cut where it is quiet: what came before the cut is asked about once more, written for
    /// good, and not sent again.
    #[tokio::test]
    async fn a_long_dictation_is_cut_and_goes_on() {
        let mut first = tone(25.0, 0.3);
        first.extend(tone(0.3, 0.002));
        first.extend(tone(1.7, 0.3));
        let (text, told, asked) = dictate(vec![first, tone(2.0, 0.3), tone(1.0, 0.3)], None, true, |told| told.len() == 3).await;
        // 27 seconds whole; then 29 are cut in the middle of a tenth of the pause at 25 s, and what is left goes on.
        let cut = asked[1];
        assert!((250..253).contains(&cut), "{asked:?}");
        assert_eq!(asked, [270, cut, 289 - cut, 299 - cut]);
        assert_eq!(told[0].text, "270 tenths.");
        assert_eq!(told[1].text, format!("{cut} tenths. {} tenths.", 289 - cut));
        assert_eq!(text, format!("{cut} tenths. {} tenths.", 299 - cut));
        assert_eq!(told[2].text, text);
    }

    /// The model is never asked about no sound at all, and a microphone that gives none ends the dictation with why;
    /// so do a microphone that stops, a model that cannot write, and having no window left to tell.
    #[tokio::test]
    async fn a_dictation_ends_by_itself_and_says_why() {
        let silence = || vec![vec![0.0; RATE / 2]; 40];
        let (text, told, asked) = dictate(silence(), None, true, |_| false).await;
        assert_eq!((text.as_str(), asked.len()), ("", 0));
        assert_eq!(told, [Dictated { id: 7, text: String::new(), loading: false, done: true, error: Some(deaf()) }]);
        assert!(deaf().contains("Microphone"));
        // Sound that came before a silence stays written, and the silence after it is not the microphone's fault.
        let mut pieces = vec![tone(0.5, 0.2)];
        pieces.extend(silence());
        let (text, told, _) = dictate(pieces, None, true, |told| told.len() == 12).await;
        assert!(told.len() > 12 && told.iter().all(|told| told.error.is_none()), "{told:?}");
        // Only its end, when it was stopped, says it is done.
        assert_eq!(told.iter().position(|told| told.done), Some(told.len() - 1));
        assert!(text.ends_with("tenths."));

        let (text, told, _) = dictate(vec![tone(0.5, 0.2)], Some("The microphone stopped: unplugged.".into()), true, |_| false).await;
        assert_eq!(text, "5 tenths.");
        assert_eq!(
            told.last(),
            Some(&Dictated { id: 7, text: "5 tenths.".into(), loading: false, done: true, error: Some("The microphone stopped: unplugged.".into()) })
        );

        let (text, told, asked) = dictate(vec![tone(0.5, 0.2), tone(0.8, 0.2)], None, true, |_| false).await;
        assert_eq!((text.as_str(), asked), ("5 tenths.", vec![5, 13]));
        assert_eq!(told.last(), Some(&Dictated { id: 7, text: "5 tenths.".into(), loading: false, done: true, error: Some("The model is unwell.".into()) }));

        let (text, told, _) = dictate(vec![tone(0.5, 0.2)], None, false, |_| false).await;
        assert_eq!((text.as_str(), told), ("5 tenths.", vec![Dictated { id: 7, text: "5 tenths.".into(), loading: false, done: true, error: None }]));
    }

    /// One dictation goes at a time: another that starts ends it, which is told, and from then on only the new
    /// one's number stops anything.
    #[tokio::test]
    async fn one_dictation_goes_at_a_time_and_only_its_number_stops_it() {
        let dictation = Dictation::default();
        let told: Told = Default::default();
        let begin = |pieces: Vec<Vec<f32>>| {
            let telling = told.clone();
            let ask = |recording: Vec<u8>| async move { Ok(format!("{} tenths.", (recording.len() - 44) / 2 / TENTH)) };
            dictation.begin(move || Ok(Played { pieces: pieces.into(), fails: None }), ask, move |dictated| held(&telling).push(dictated), || true, QUICK)
        };
        let end = |id: u64, text: &str| Dictated { id, text: text.into(), loading: false, done: true, error: None };

        let first = begin(vec![tone(0.5, 0.2)]).await.unwrap();
        let second = begin(vec![tone(0.7, 0.2)]).await.unwrap();
        assert_eq!(second, first + 1);
        // The first ended as the second began, with what it had heard, and said so.
        assert!(held(&told).contains(&end(first, "5 tenths.")), "{:?}", held(&told));
        assert!(!held(&told).iter().any(|told| told.id == second && told.done));
        // Its number stops nothing now: the second goes on.
        assert_eq!(dictation.stop(Some(first)).await, "");
        assert!(!held(&told).iter().any(|told| told.id == second && told.done));
        assert_eq!(dictation.stop(Some(second)).await, "7 tenths.");
        assert_eq!(held(&told).last(), Some(&end(second, "7 tenths.")));
        assert_eq!(dictation.stop(Some(second)).await, "");

        // With no number, whichever goes is stopped; and with none going, nothing is.
        let third = begin(vec![tone(0.3, 0.2)]).await.unwrap();
        assert_eq!(dictation.stop(None).await, "3 tenths.");
        assert_eq!(held(&told).last(), Some(&end(third, "3 tenths.")));
        assert_eq!(dictation.stop(None).await, "");
        // A microphone that cannot be opened starts nothing.
        let ask = |_: Vec<u8>| async { Ok(String::new()) };
        let none = dictation.begin(|| Err::<Played, _>("This computer has no microphone to dictate with.".to_owned()), ask, |_| (), || true, QUICK).await;
        assert_eq!(none.unwrap_err(), "This computer has no microphone to dictate with.");
        assert_eq!(dictation.stop(None).await, "");
    }

    /// Cold-warming the dictation model emits `loading: true` then `false`, and only starts the silence timeout once loaded.
    #[tokio::test]
    async fn warming_emits_loading_and_starts_deaf_timer_afterward() {
        let told: Told = Default::default();
        let telling = told.clone();
        let stop = Arc::new(Notify::new());
        let limits = Limits { every: Duration::from_millis(5), deaf_after: Duration::from_millis(40), limit: Duration::from_secs(5) };
        let source = Played { pieces: vec![tone(0.5, 0.2)].into(), fails: None };
        let warm = || async {
            tokio::time::sleep(Duration::from_millis(60)).await;
            Ok::<_, String>(())
        };
        let ask = |_wav: Vec<u8>| async { Ok("hello".to_owned()) };
        let stop_handle = stop.clone();
        let task = tokio::spawn(write(9, source, stop_handle, Some(warm), ask, move |dictated| held(&telling).push(dictated), || true, limits));
        while !task.is_finished() && !held(&told).iter().any(|d| !d.text.is_empty()) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        stop.notify_one();
        let text = task.await.unwrap();
        assert_eq!(text, "hello");
        let events = held(&told).clone();
        assert_eq!(events[0], Dictated { id: 9, text: String::new(), loading: true, done: false, error: None });
        assert_eq!(events[1], Dictated { id: 9, text: String::new(), loading: false, done: false, error: None });
        assert!(events.iter().all(|e| e.error.is_none()), "{events:?}");
    }

    /// 16-bit samples, as a phone sends them.
    fn pcm(samples: &[f32]) -> Vec<u8> {
        wav(samples)[44..].to_vec()
    }

    /// A WAV file of a phone of an older Umbratic, with a chunk before its sound as iOS writes one, at another rate.
    #[tokio::test]
    async fn a_long_recording_sent_whole_is_cut_into_pieces_the_model_takes() {
        let mut long = tone(25.0, 0.3);
        long.extend(tone(0.3, 0.002));
        long.extend(tone(24.7, 0.3));
        long.extend(tone(0.3, 0.002));
        long.extend(tone(20.0, 0.3));
        let mono = wav(&long);
        // The same sound at 8 kHz in two channels, after a `FLLR` chunk.
        let data: Vec<u8> = long
            .iter()
            .step_by(2)
            .flat_map(|sample| {
                let value = ((sample * f32::from(i16::MAX)) as i16).to_le_bytes();
                [value, value].concat()
            })
            .collect();
        let mut stereo = mono[..12].to_vec();
        stereo.extend_from_slice(b"FLLR");
        stereo.extend_from_slice(&6u32.to_le_bytes());
        stereo.extend_from_slice(&[0; 6]);
        stereo.extend_from_slice(b"fmt ");
        stereo.extend_from_slice(&16u32.to_le_bytes());
        stereo.extend_from_slice(&[1, 0, 2, 0]);
        stereo.extend_from_slice(&8000u32.to_le_bytes());
        stereo.extend_from_slice(&32000u32.to_le_bytes());
        stereo.extend_from_slice(&[4, 0, 16, 0]);
        stereo.extend_from_slice(b"data");
        stereo.extend_from_slice(&(data.len() as u32).to_le_bytes());
        stereo.extend_from_slice(&data);
        for file in [mono, stereo] {
            let asked: Asked = Default::default();
            let asking = asked.clone();
            let ask = move |recording: Vec<u8>| {
                let tenths = (recording.len() - 44) / 2 / TENTH;
                held(&asking).push(tenths);
                async move { Ok(format!("{tenths}.")) }
            };
            let text = transcribe_whole(&file, ask).await.unwrap();
            let asked = held(&asked).clone();
            // Every piece is one the model takes at once, cut in a pause, and together they are all of it.
            assert_eq!(asked.len(), 3, "{asked:?}");
            assert!(asked.iter().all(|&piece| piece * TENTH <= LONGEST), "{asked:?}");
            assert!((250..254).contains(&asked[0]) && (500..504).contains(&(asked[0] + asked[1])), "{asked:?}");
            assert!((asked.iter().sum::<usize>() as i64 - 703).abs() <= 2, "{asked:?}");
            assert_eq!(text, asked.iter().map(|piece| format!("{piece}.")).collect::<Vec<_>>().join(" "));
        }
        assert_eq!(transcribe_whole(b"not a recording", |_| async { Ok(String::new()) }).await.unwrap_err(), "Recording could not be read.");
    }

    /// A recording that grew far past what the model takes while it was writing is cut in pieces it takes.
    #[test]
    fn a_recording_grown_long_is_cut_within_what_the_model_takes() {
        let mut recording = tone(70.0, 0.3);
        let mut pieces = Vec::new();
        while let Some(piece) = cut(&mut recording) {
            pieces.push(piece.len());
        }
        assert!(pieces.len() >= 2 && pieces.iter().all(|&piece| piece <= LONGEST), "{pieces:?}");
        assert!(recording.len() <= LONGEST);
    }

    /// A phone sends its dictation in pieces as it records: each is answered with the words so far, a long one is
    /// cut and goes on, and its last piece is answered with all of it. Another phone's goes on beside it.
    #[tokio::test]
    async fn a_phone_dictation_is_written_as_it_is_sent() {
        let fed = Fed::default();
        let asked: Asked = Default::default();
        let quick = Limits { every: Duration::from_millis(5), deaf_after: LIMIT, limit: LIMIT };
        let send = |id: Option<u64>, samples: Vec<f32>, end: bool| {
            let asking = asked.clone();
            let ask = move |recording: Vec<u8>| {
                let tenths = (recording.len() - 44) / 2 / TENTH;
                held(&asking).push(tenths);
                async move { Ok(format!("{tenths} tenths.")) }
            };
            let bytes = pcm(&samples);
            let fed = &fed;
            async move { fed.feed_with(id, &bytes, end, ask, quick).await }
        };
        let first = send(None, tone(0.5, 0.2), false).await.unwrap();
        let id = first.id;
        assert!(!first.done);
        let mut said = first.text;
        for _ in 0..200 {
            if !said.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
            said = send(Some(id), Vec::new(), false).await.unwrap().text;
        }
        assert_eq!(said, "5 tenths.");
        // Another phone's dictation has its own number and its own words.
        let other = send(None, tone(0.3, 0.2), false).await.unwrap().id;
        assert_ne!(other, id);
        // Forty seconds more, sent in pieces as a phone does: never more than the model takes at once is asked.
        for _ in 0..40 {
            assert!(!send(Some(id), tone(1.0, 0.2), false).await.unwrap().done);
        }
        let all = send(Some(id), tone(0.5, 0.2), true).await.unwrap();
        assert!(all.done && all.error.is_none());
        assert!(held(&asked).iter().all(|&tenths| tenths * TENTH <= LONGEST), "{:?}", held(&asked));
        let total: usize = all.text.split(" tenths.").filter_map(|part| part.trim().parse::<usize>().ok()).sum();
        assert!((total as i64 - 410).abs() <= 2, "{}", all.text);
        // It is over: more of it is refused, and the other goes on to its end.
        assert!(send(Some(id), tone(0.5, 0.2), false).await.unwrap_err().contains("over"));
        assert_eq!(send(Some(other), Vec::new(), true).await.unwrap().text, "3 tenths.");
        assert_eq!(send(Some(id), vec![0.0], false).await.unwrap_err(), send(Some(999), Vec::new(), true).await.unwrap_err());
        assert_eq!(fed.feed_with(None, &[1], false, |_| async { Ok(String::new()) }, quick).await.unwrap_err(), "Recording could not be read.");
    }

    /// A model that cannot write ends a phone's dictation, and the phone is told why with its next piece.
    #[tokio::test]
    async fn a_phone_is_told_why_its_dictation_ended() {
        let fed = Fed::default();
        let quick = Limits { every: Duration::from_millis(5), deaf_after: LIMIT, limit: LIMIT };
        let ask = |_: Vec<u8>| async { Err::<String, _>("Dictation's model could not write what it heard.".to_owned()) };
        let id = fed.feed_with(None, &pcm(&tone(0.5, 0.2)), false, ask, quick).await.unwrap().id;
        let mut answer = Ok(Dictated::default());
        for _ in 0..200 {
            tokio::time::sleep(Duration::from_millis(5)).await;
            answer = fed.feed_with(Some(id), &[], false, ask, quick).await;
            if answer.is_err() {
                break;
            }
        }
        assert_eq!(answer.unwrap_err(), "Dictation's model could not write what it heard.");
    }
}
