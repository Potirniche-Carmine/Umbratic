//! One session, a window's or another device's: its requests are answered as they finish, and it hears every event it
//! may.

use std::borrow::Cow;
use std::future::pending;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc};

use super::frames::Frames;
use super::streams::{Line, Streams};
use super::{Inbound, Outbound, Outgoing, Role};
use crate::browser::BrowserWatchGuard;
use crate::computer::ComputerWatchGuard;
use crate::engine::{event_line, About, BroadcastEvent, Engine, LogTarget, StepWatch};
use crate::remote::role;

/// The other end is gone, and the session with it.
pub(super) struct Gone;
type Told = Result<(), Gone>;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Request {
    id: Value,
    method: String,
    params: Value,
}

/// What a connection turns to, each time in place of the last.
#[derive(Deserialize)]
#[serde(tag = "method", content = "params")]
enum Watch {
    /// The agent logs whose steps it hears.
    #[serde(rename = "steps.watch")]
    Steps {
        #[serde(default)]
        targets: Value,
    },
    /// The chat whose replies it hears as they are written; `delta`, as what was added.
    #[serde(rename = "streams.watch", rename_all = "camelCase")]
    Streams { channel_id: Option<String>, delta: Option<bool> },
    /// The browser it sees. The same one again says the last frame is shown.
    #[serde(rename = "browser.watch")]
    Browser { id: Option<String> },
    /// The app it sees an agent use.
    #[serde(rename = "computer.watch")]
    Computer { id: Option<String> },
}

/// The agent logs a window asks to hear the steps of.
pub(super) fn watched(targets: &Value) -> Vec<LogTarget> {
    targets.as_array().into_iter().flatten().filter_map(|target| LogTarget::deserialize(target).ok()).collect()
}

struct Answer {
    /// The replies held back go first: the answer has the chat they are written in.
    opens_chat: bool,
    wire: String,
}

/// What a session hears by, from its first request on: only then has a window shown that it holds the key.
struct Ears {
    events: broadcast::Receiver<BroadcastEvent>,
    steps: StepWatch,
    browser: BrowserWatchGuard,
    computer: ComputerWatchGuard,
}

enum Next {
    Event(Result<BroadcastEvent, RecvError>),
    Frame(Arc<String>),
    StreamsDue,
    Answer(Answer),
    Request(Option<Vec<u8>>),
}

pub(super) struct Session<O> {
    engine: Arc<Engine>,
    role: Role,
    out: O,
    /// The events it named when it opened; every one when it named none.
    wants: Option<Vec<String>>,
    ears: Option<Ears>,
    browser: Frames,
    computer: Frames,
    streams: Streams,
    /// The last snapshot sent to another device: the same again is not sent.
    last_snapshot: Option<String>,
}

pub async fn converse<I: Inbound, O: Outbound>(engine: Arc<Engine>, role: Role, inbound: I, out: O) {
    Session::new(engine, role, out, None).run(inbound).await;
}

impl<O: Outbound> Session<O> {
    pub(super) fn new(engine: Arc<Engine>, role: Role, out: O, wants: Option<Vec<String>>) -> Self {
        let (browser, computer) = (Frames::default(), Frames::default());
        Self { engine, role, out, wants, ears: None, browser, computer, streams: Streams::new(role), last_snapshot: None }
    }

    /// Goes on until the other end is gone.
    pub(super) async fn run(mut self, mut inbound: impl Inbound) {
        let (answered, mut answers) = mpsc::unbounded_channel();
        loop {
            let heard = async {
                match &mut self.ears {
                    Some(ears) => ears.events.recv().await,
                    None => pending().await,
                }
            };
            // Answers and requests, such as opening a chat, go before the events that wait.
            let next = tokio::select! {
                biased;
                Some(answer) = answers.recv() => Next::Answer(answer),
                request = inbound.receive() => Next::Request(request),
                frame = self.browser.next() => Next::Frame(frame),
                frame = self.computer.next() => Next::Frame(frame),
                () = self.streams.due() => Next::StreamsDue,
                event = heard => Next::Event(event),
            };
            if self.handle(next, &answered).await.is_err() {
                return;
            }
        }
    }

    async fn handle(&mut self, next: Next, answered: &mpsc::UnboundedSender<Answer>) -> Told {
        match next {
            Next::StreamsDue => self.flush().await,
            Next::Frame(line) => self.event(&line, None).await,
            Next::Event(Ok(event)) => self.hear(event).await,
            // One that fell behind is told to ask for everything again.
            Next::Event(Err(RecvError::Lagged(skipped))) => {
                crate::log_warn!("server", "websocket client lagged behind by {skipped} event(s); sending resync");
                self.streams.reset();
                self.last_snapshot = None;
                self.event(&event_line("behind", &()), None).await
            }
            Next::Event(Err(RecvError::Closed)) | Next::Request(None) => Err(Gone),
            Next::Answer(answer) => {
                if answer.opens_chat {
                    self.flush().await?;
                }
                self.answer(&answer.wire).await
            }
            Next::Request(Some(request)) => self.request(&request, answered).await,
        }
    }

    async fn send(&mut self, message: Outgoing<'_>) -> Told {
        if self.out.send(message).await {
            Ok(())
        } else {
            Err(Gone)
        }
    }

    async fn answer(&mut self, wire: &str) -> Told {
        self.send(Outgoing::Answer(wire)).await
    }

    async fn event(&mut self, line: &str, subject: Option<String>) -> Told {
        self.send(Outgoing::Event { line, subject }).await
    }

    async fn events(&mut self, lines: Vec<Line>) -> Told {
        for (line, subject) in lines {
            self.event(&line, subject).await?;
        }
        Ok(())
    }

    async fn flush(&mut self) -> Told {
        let lines = self.streams.flush();
        self.events(lines).await
    }

    fn wants(&self, event: &str) -> bool {
        self.wants.as_ref().is_none_or(|wanted| wanted.iter().any(|name| name == event))
    }

    async fn hear(&mut self, event: BroadcastEvent) -> Told {
        if !self.wants(event.name) {
            return Ok(());
        }
        match event.about {
            About::Stream(update) => {
                let line = self.streams.allows(&update.channel_id).then(|| self.streams.push(update, &event.line)).flatten();
                self.events(line.into_iter().collect()).await
            }
            About::Browser(id) => {
                self.browser.offer(&id, event.line);
                Ok(())
            }
            About::Computer(id) => {
                self.computer.offer(&id, event.line);
                Ok(())
            }
            About::Step(target) if self.ears.as_ref().is_some_and(|ears| !ears.steps.hears(&target)) => Ok(()),
            About::Step(_) | About::Everyone => self.forward(event.name, &event.line, event.subject).await,
        }
    }

    /// Sends an event as its role hears it, after the replies held back.
    async fn forward(&mut self, name: &str, line: &str, subject: Option<String>) -> Told {
        let (line, subject) = match self.role {
            Role::Window => (Cow::Borrowed(line), None),
            Role::Computer if role::computer_allows_event(name) => (Cow::Borrowed(line), subject),
            Role::Phone if name == "snapshot" => {
                let Some((line, subject)) = role::event(line) else { return Ok(()) };
                (Cow::Owned(line), subject)
            }
            Role::Phone if role::phone_allows_event(name) => (Cow::Borrowed(line), subject),
            Role::Computer | Role::Phone => return Ok(()),
        };
        if name == "snapshot" && self.role != Role::Window {
            if self.last_snapshot.as_deref() == Some(&*line) {
                return Ok(());
            }
            self.last_snapshot = Some(line.clone().into_owned());
        }
        self.flush().await?;
        self.event(&line, subject).await
    }

    async fn request(&mut self, request: &[u8], answered: &mpsc::UnboundedSender<Answer>) -> Told {
        let request: Value = serde_json::from_slice(request).unwrap_or_default();
        let watch = Watch::deserialize(&request).ok();
        let request = Request::deserialize(request).unwrap_or_default();
        let allowed = match self.role {
            Role::Window => true,
            Role::Computer => role::computer_allowed(&request.method),
            Role::Phone => role::allowed(&request.method),
        };
        if !allowed {
            self.listen();
            return self.answer(&role::refusal(&request.id)).await;
        }
        if let Some(watch) = watch {
            self.watch(watch).await?;
            return self.answer(&json!({"id": request.id, "ok": true, "result": null}).to_string()).await;
        }
        self.listen();
        let opens_chat = request.method == "channels.open";
        if let Some(id) = request.params["id"].as_str().filter(|id| opens_chat && !id.is_empty()) {
            if self.streams.open(id) {
                self.replay(id).await?;
            }
        }
        let (engine, role, answered) = (Arc::clone(&self.engine), self.role, answered.clone());
        tokio::spawn(async move {
            let _ = answered.send(Answer { opens_chat, wire: answer(&engine, role, request).await });
        });
        Ok(())
    }

    fn listen(&mut self) -> &mut Ears {
        let steps = self.wants("step");
        self.ears.get_or_insert_with(|| {
            let ears = Ears {
                events: self.engine.events(),
                steps: self.engine.watch_steps(),
                browser: self.engine.watch_browser(),
                computer: self.engine.watch_computer(),
            };
            if !steps {
                ears.steps.set(Vec::new());
            }
            ears
        })
    }

    async fn watch(&mut self, watch: Watch) -> Told {
        let named = |id: Option<String>| id.filter(|id| !id.is_empty());
        let ears = self.listen();
        match watch {
            Watch::Steps { targets } => ears.steps.set(watched(&targets)),
            Watch::Streams { channel_id, delta } => {
                let channel_id = named(channel_id);
                self.streams.watch(channel_id.clone(), delta == Some(true));
                if let Some(id) = channel_id {
                    self.replay(&id).await?;
                }
            }
            // The newest frame there is goes at once: the next may be long in coming.
            Watch::Browser { id } => {
                let newest = ears.browser.set(named(id.clone()));
                self.browser.watch(named(id));
                if let Some(frame) = newest {
                    self.browser.held = Some(Arc::new(event_line("browserframe", &frame)));
                }
            }
            Watch::Computer { id } => {
                let newest = ears.computer.set(named(id.clone()));
                self.computer.watch(named(id));
                if let Some(frame) = newest {
                    self.computer.held = Some(Arc::new(event_line("computerframe", &frame)));
                }
            }
        }
        Ok(())
    }

    /// The replies being written in a chat it turns to, as far as they are.
    async fn replay(&mut self, channel_id: &str) -> Told {
        if !self.wants("stream") {
            return Ok(());
        }
        let lines = self.engine.streams_of(channel_id).into_iter().map(|update| self.streams.replay(update)).collect();
        self.events(lines).await
    }
}

/// The answer to a request, narrowed to what its role may ask and be told.
async fn answer(engine: &Arc<Engine>, role: Role, Request { id, method, params }: Request) -> String {
    match role {
        Role::Window => engine.call_wire(&id, &method, &params).await,
        Role::Computer => role::computer_answer(engine.call_wire(&id, &method, &role::computer_narrow(&method, &params)).await),
        Role::Phone => match role::narrow(engine, &method, &params).await {
            Ok(params) => role::answer(&method, engine.call_wire(&id, &method, &params).await),
            Err(error) => json!({"id": id, "ok": false, "error": error}).to_string(),
        },
    }
}
