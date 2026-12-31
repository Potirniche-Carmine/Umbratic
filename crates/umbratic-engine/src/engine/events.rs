//! What the engine tells everyone connected, and which agent logs they have open.

use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;

use super::*;

/// The log of one agent in one run.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogTarget {
    pub channel_id: String,
    pub run_id: String,
    pub handle: String,
}

/// What an agent has written so far of the reply it is writing; empty once the reply is there.
#[derive(Clone, Debug)]
pub struct StreamUpdate {
    pub channel_id: String,
    pub handle: String,
    pub text: Arc<String>,
}

/// What an event is of, for a connection to tell whether it wants it without reading its JSON.
#[derive(Clone, Debug)]
pub enum About {
    Everyone,
    Stream(StreamUpdate),
    Step(LogTarget),
    /// A frame of the browser session with this id.
    Browser(String),
    /// A frame of the computer-use session with this id.
    Computer(String),
}

/// One event, written as JSON once for every connection.
#[derive(Clone, Debug)]
pub struct BroadcastEvent {
    pub name: &'static str,
    pub line: Arc<String>,
    pub about: About,
    /// A slow link to another device keeps only the newest event of a subject.
    pub subject: Option<String>,
}

impl BroadcastEvent {
    pub fn new<T: Serialize>(name: &'static str, data: &T) -> Self {
        Self { name, line: Arc::new(event_line(name, data)), about: About::Everyone, subject: None }
    }
}

impl Deref for BroadcastEvent {
    type Target = str;

    fn deref(&self) -> &str {
        self.line.as_str()
    }
}

impl AsRef<str> for BroadcastEvent {
    fn as_ref(&self) -> &str {
        self.line.as_str()
    }
}

/// An event as it is sent. Its name comes first: `remote::role` reads it there.
pub fn event_line<T: Serialize>(event: &str, data: &T) -> String {
    #[derive(Serialize)]
    struct Line<'a, T: Serialize> {
        event: &'a str,
        data: &'a T,
    }
    serde_json::to_string(&Line { event, data }).unwrap_or_default()
}

/// The words of a `stream` event: all there are, or those added after the first `at` UTF-16 units.
#[derive(Serialize)]
#[serde(untagged)]
pub enum Words<'a> {
    Whole { text: &'a str },
    Added { at: usize, add: &'a str },
}

pub fn stream_line(channel_id: &str, handle: &str, words: Words<'_>) -> String {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Streamed<'a> {
        channel_id: &'a str,
        handle: &'a str,
        #[serde(flatten)]
        words: Words<'a>,
    }
    event_line("stream", &Streamed { channel_id, handle, words })
}

pub fn stream_subject(channel_id: &str, handle: &str) -> String {
    format!("stream\n{channel_id}\n{handle}")
}

/// The logs each connection has open, by the connection's number; `None` for one that has not said, and hears every step.
pub(super) type StepWatchers = Arc<Mutex<HashMap<u64, Option<Vec<LogTarget>>>>>;

fn hears(watched: Option<&Vec<LogTarget>>, target: &LogTarget) -> bool {
    watched.is_none_or(|targets| targets.contains(target))
}

/// One connection's place among the `StepWatchers`, given up when dropped.
pub struct StepWatch {
    watchers: StepWatchers,
    number: u64,
}

impl StepWatch {
    pub fn set(&self, targets: Vec<LogTarget>) {
        held(&self.watchers).insert(self.number, Some(targets));
    }

    pub fn hears(&self, target: &LogTarget) -> bool {
        hears(held(&self.watchers).get(&self.number).and_then(Option::as_ref), target)
    }
}

impl Drop for StepWatch {
    fn drop(&mut self) {
        held(&self.watchers).remove(&self.number);
    }
}

impl Engine {
    pub fn events(&self) -> broadcast::Receiver<BroadcastEvent> {
        self.events.subscribe()
    }

    pub fn watch_steps(&self) -> StepWatch {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let watch = StepWatch { watchers: Arc::clone(&self.step_watchers), number: NEXT.fetch_add(1, Ordering::Relaxed) };
        held(&watch.watchers).insert(watch.number, None);
        watch
    }

    pub fn watch_browser(&self) -> crate::browser::BrowserWatchGuard {
        self.browsers.register_watcher()
    }

    pub fn watch_computer(&self) -> crate::computer::ComputerWatchGuard {
        self.computers.register_watcher()
    }

    fn tell<T: Serialize>(&self, name: &'static str, data: &T, about: About, subject: Option<String>) {
        // Nobody listening is not an error: the windows may all be closed while a team works.
        if self.events.receiver_count() > 0 {
            let _ = self.events.send(BroadcastEvent { about, subject, ..BroadcastEvent::new(name, data) });
        }
    }

    pub(super) fn emit<T: Serialize>(&self, name: &'static str, data: &T) {
        self.tell(name, data, About::Everyone, None);
    }

    pub(super) fn emit_snapshot(&self) -> Answer<Snapshot> {
        let _publish = held(&self.publishing);
        let snapshot = self.snapshot()?;
        self.tell("snapshot", &snapshot, About::Everyone, Some("snapshot".to_owned()));
        Ok(snapshot)
    }

    pub(super) fn emit_channel(&self, id: &str) -> Answer<Channel> {
        let _publish = held(&self.publishing);
        let channel = self.single_channel(id)?;
        self.tell("channel", &channel, About::Everyone, Some(format!("channel\n{id}")));
        Ok(channel)
    }

    pub(super) fn emit_activity(&self, activity: &Activity) {
        self.tell("activity", activity, About::Everyone, Some(format!("activity\n{}\n{}", activity.channel_id, activity.handle)));
    }

    pub(super) fn emit_context(&self, channel_id: &str, context: &ContextUsage) {
        self.tell("context", &json!({"channelId": channel_id, "context": context}), About::Everyone, Some(format!("context\n{channel_id}")));
    }

    pub(super) fn emit_browser_frame(&self, frame: &crate::model::BrowserFrame) {
        self.tell("browserframe", frame, About::Browser(frame.id.clone()), None);
    }

    pub(super) fn emit_computer_frame(&self, frame: &crate::model::ComputerFrame) {
        self.tell("computerframe", frame, About::Computer(frame.id.clone()), None);
    }

    pub(super) fn emit_step(&self, step: &crate::model::Step) {
        if crate::browser::is_browser_step(&step.body, step.detail.as_deref()) {
            self.browsers.nudge(&step.channel_id, &step.handle);
        }
        let target = LogTarget { channel_id: step.channel_id.clone(), run_id: step.run_id.clone(), handle: step.handle.clone() };
        let wanted = {
            let watchers = held(&self.step_watchers);
            // More who listen than connections: one of them is no connection, and hears every step.
            self.events.receiver_count() > watchers.len() || watchers.values().any(|watched| hears(watched.as_ref(), &target))
        };
        if wanted {
            self.tell("step", step, About::Step(target), None);
        }
    }

    pub(crate) fn emit_stream(&self, channel_id: &str, handle: &str, text: &str) {
        let key = (channel_id.to_owned(), handle.to_owned());
        if text.is_empty() {
            if held(&self.streams).remove(&key).is_none() {
                return;
            }
        } else {
            held(&self.streams).insert(key, text.to_owned());
        }
        if self.events.receiver_count() > 0 {
            let update = StreamUpdate { channel_id: channel_id.to_owned(), handle: handle.to_owned(), text: Arc::new(text.to_owned()) };
            let line = Arc::new(stream_line(channel_id, handle, Words::Whole { text }));
            let _ = self.events.send(BroadcastEvent { name: "stream", line, about: About::Stream(update), subject: Some(stream_subject(channel_id, handle)) });
        }
    }

    /// What the agents of a chat are writing now, for a connection that turns to it.
    pub fn streams_of(&self, channel_id: &str) -> Vec<StreamUpdate> {
        let streams = held(&self.streams);
        let here = streams.iter().filter(|((chat, _), _)| chat == channel_id);
        here.map(|((chat, handle), text)| StreamUpdate { channel_id: chat.clone(), handle: handle.clone(), text: Arc::new(text.clone()) }).collect()
    }
}
