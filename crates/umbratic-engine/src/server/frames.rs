//! The pictures of a browser or an app in use, as one connection watches them.

use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

/// How often a viewer that never says it has shown a frame (an Umbratic from before it did) is sent one.
pub(super) const UNANSWERED: Duration = Duration::from_secs(1);
/// The longest a viewer is left alone after a frame, however long it took over it.
pub(super) const LONGEST_REST: Duration = Duration::from_secs(2);

/// The live frames one connection watches. A frame is large, and an app may need longer to open and draw it than the
/// next takes to come: they would pile up on the way, with everything after them, until that app stands still. So one
/// is on its way at a time, the newest waits for the viewer to have shown it (it asks for the same session again), and
/// the viewer then gets as long for everything else as the frame took it.
#[derive(Default)]
pub(super) struct Frames {
    pub(super) id: Option<String>,
    pub(super) sent: Option<Instant>,
    answers: bool,
    rest: Option<Instant>,
    pub(super) held: Option<Arc<String>>,
}

impl Frames {
    /// The viewer watches `id`, or nothing; the same one again says the last frame is shown.
    pub(super) fn watch(&mut self, id: Option<String>) {
        if id.is_none() || self.id != id {
            *self = Self { id, ..Self::default() };
            return;
        }
        self.answers = true;
        if let Some(sent) = self.sent.take() {
            self.rest = Some(Instant::now() + sent.elapsed().min(LONGEST_REST));
        }
    }

    /// A new frame of the session `id`, in place of one that still waits.
    pub(super) fn offer(&mut self, id: &str, line: Arc<String>) {
        if self.id.as_deref() == Some(id) {
            self.held = Some(line);
        }
    }

    /// When the next frame may go; `None` while the viewer has yet to show the last.
    fn free_at(&self) -> Option<Instant> {
        match self.sent {
            Some(_) if self.answers => None,
            Some(sent) => Some(sent + UNANSWERED),
            None => Some(self.rest.unwrap_or_else(Instant::now)),
        }
    }

    /// Resolves with the newest frame once it may go.
    pub(super) async fn next(&mut self) -> Arc<String> {
        match (self.held.is_some(), self.free_at()) {
            (true, Some(at)) => tokio::time::sleep_until(at).await,
            _ => std::future::pending().await,
        }
        self.sent = Some(Instant::now());
        self.held.take().unwrap_or_default()
    }
}
