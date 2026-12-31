//! The replies agents are writing, as one connection hears them.

use std::collections::HashMap;
use std::future::pending;
use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use super::Role;
use crate::engine::{stream_line, stream_subject, StreamUpdate, Words};

/// How long another device, or a window that takes additions, waits between two updates.
pub(super) const STREAM_PACE: Duration = Duration::from_millis(50);

/// The chat and the handle of who writes.
type Writer = (String, String);
/// A line to send, and its subject.
pub(super) type Line = (String, Option<String>);

/// The chats whose replies a connection hears.
enum Follows {
    /// Every one: it has not said.
    All,
    /// The one it opened last.
    Opened(String),
    /// The one it named with `streams.watch`, or none.
    Named(Option<String>),
}

pub(super) struct Streams {
    role: Role,
    follows: Follows,
    /// It takes what was added in place of the whole reply again.
    delta: bool,
    last_flush: Option<Instant>,
    held: Vec<(Writer, Arc<String>)>,
    sent: HashMap<Writer, Arc<String>>,
}

impl Streams {
    pub(super) fn new(role: Role) -> Self {
        Self { role, follows: Follows::All, delta: false, last_flush: None, held: Vec::new(), sent: HashMap::new() }
    }

    pub(super) fn allows(&self, channel_id: &str) -> bool {
        match &self.follows {
            Follows::All => true,
            Follows::Opened(id) | Follows::Named(Some(id)) => id == channel_id,
            Follows::Named(None) => false,
        }
    }

    pub(super) fn watch(&mut self, channel_id: Option<String>, delta: bool) {
        *self = Self { follows: Follows::Named(channel_id), delta, ..Self::new(self.role) };
    }

    /// The connection opens a chat. Whether that turns it to other replies than before.
    pub(super) fn open(&mut self, channel_id: &str) -> bool {
        let turns = match &self.follows {
            Follows::All => true,
            Follows::Opened(id) => id != channel_id,
            Follows::Named(_) => false,
        };
        if turns {
            *self = Self { follows: Follows::Opened(channel_id.to_owned()), delta: self.delta, ..Self::new(self.role) };
        }
        turns
    }

    /// Forgets what was sent, so that the next of each is whole.
    pub(super) fn reset(&mut self) {
        self.held.clear();
        self.sent.clear();
        self.last_flush = None;
    }

    fn subject(&self, (channel_id, handle): &Writer) -> Option<String> {
        (self.role != Role::Window).then(|| stream_subject(channel_id, handle))
    }

    /// The reply so far, whole.
    pub(super) fn replay(&mut self, StreamUpdate { channel_id, handle, text }: StreamUpdate) -> Line {
        let line = stream_line(&channel_id, &handle, Words::Whole { text: &text });
        let writer = (channel_id, handle);
        let subject = self.subject(&writer);
        self.sent.insert(writer, text);
        (line, subject)
    }

    fn line(&mut self, writer: Writer, text: Arc<String>) -> Option<Line> {
        let before = self.sent.insert(writer.clone(), Arc::clone(&text));
        let before = before.as_deref().map_or("", String::as_str);
        match text.strip_prefix(before) {
            Some("") => None,
            // It has no subject: pacing on the way must never drop one.
            Some(add) if self.delta && !before.is_empty() => {
                Some((stream_line(&writer.0, &writer.1, Words::Added { at: before.encode_utf16().count(), add }), None))
            }
            _ => Some((stream_line(&writer.0, &writer.1, Words::Whole { text: &text }), self.subject(&writer))),
        }
    }

    /// What to send at once for an update, whose event is `raw`; one that comes too soon after the last is held.
    pub(super) fn push(&mut self, StreamUpdate { channel_id, handle, text }: StreamUpdate, raw: &str) -> Option<Line> {
        let writer = (channel_id, handle);
        if text.is_empty() {
            self.held.retain(|(held, _)| *held != writer);
            self.sent.remove(&writer);
            return Some((raw.to_owned(), self.subject(&writer)));
        }
        if self.role == Role::Window && !self.delta {
            return Some((raw.to_owned(), None));
        }
        if self.held.is_empty() && self.last_flush.is_none_or(|at| at.elapsed() >= STREAM_PACE) {
            let line = self.line(writer, text)?;
            self.last_flush = Some(Instant::now());
            return Some(line);
        }
        match self.held.iter_mut().find(|(held, _)| *held == writer) {
            Some((_, newest)) => *newest = text,
            None => self.held.push((writer, text)),
        }
        None
    }

    pub(super) fn flush(&mut self) -> Vec<Line> {
        let lines: Vec<Line> = std::mem::take(&mut self.held).into_iter().filter_map(|(writer, text)| self.line(writer, text)).collect();
        if !lines.is_empty() {
            self.last_flush = Some(Instant::now());
        }
        lines
    }

    /// Resolves when what is held may go.
    pub(super) async fn due(&self) {
        if self.held.is_empty() {
            pending::<()>().await;
        }
        if let Some(at) = self.last_flush {
            tokio::time::sleep_until(at + STREAM_PACE).await;
        }
    }
}
