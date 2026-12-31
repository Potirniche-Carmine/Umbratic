//! Dedicated background writer that coalesces agent steps into SQLite WAL transactions off the Tokio runtime.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use super::{held, Engine};

enum Ack {
    Async(tokio::sync::oneshot::Sender<()>),
    Sync(mpsc::SyncSender<()>),
}

impl Ack {
    fn send(self) {
        match self {
            Ack::Async(tx) => {
                let _ = tx.send(());
            }
            Ack::Sync(tx) => {
                let _ = tx.send(());
            }
        }
    }
}

enum StepMsg {
    Batch(Vec<crate::store::QueuedStep>),
    Flush(Ack),
}

pub(super) struct StepReceiver(mpsc::Receiver<StepMsg>);

/// Coalescing FIFO queue feeding `Engine`'s dedicated step-writer thread. Dropping closes the channel automatically.
pub(super) struct StepWriter {
    tx: Mutex<Option<mpsc::Sender<StepMsg>>>,
    pending: AtomicUsize,
}

impl StepWriter {
    pub(super) fn new() -> (Self, StepReceiver) {
        let (tx, rx) = mpsc::channel();
        (Self { tx: Mutex::new(Some(tx)), pending: AtomicUsize::new(0) }, StepReceiver(rx))
    }

    pub(super) fn spawn(engine: &Arc<Engine>, StepReceiver(rx): StepReceiver) {
        let weak = Arc::downgrade(engine);
        let _ = std::thread::Builder::new().name("umbratic-steps".to_owned()).spawn(move || {
            while let Ok(first) = rx.recv() {
                if !Self::drain_batch(&weak, &rx, first) {
                    break;
                }
            }
        });
    }

    fn drain_batch(weak: &std::sync::Weak<Engine>, rx: &mpsc::Receiver<StepMsg>, first: StepMsg) -> bool {
        let mut batch = Vec::new();
        let mut acks = Vec::new();
        let absorb = |msg: StepMsg, batch: &mut Vec<crate::store::QueuedStep>, acks: &mut Vec<Ack>| match msg {
            StepMsg::Batch(mut items) => batch.append(&mut items),
            StepMsg::Flush(ack) => acks.push(ack),
        };
        absorb(first, &mut batch, &mut acks);

        // Coalesce concurrent agent/subagent bursts over a brief window into one SQLite WAL transaction,
        // unless a caller explicitly requested an immediate flush or the batch is already large.
        let deadline = Instant::now() + Duration::from_millis(25);
        while batch.len() < 512 {
            let next = if !acks.is_empty() || batch.len() >= 256 {
                rx.try_recv().ok()
            } else {
                deadline.checked_duration_since(Instant::now()).and_then(|left| rx.recv_timeout(left).ok())
            };
            let Some(msg) = next else { break };
            absorb(msg, &mut batch, &mut acks);
        }

        if !batch.is_empty() {
            let count = batch.len();
            let Some(engine) = weak.upgrade() else { return false };
            for step in &engine.store.add_steps_multi(batch) {
                engine.emit_step(step);
            }
            engine.steps.pending.fetch_sub(count, Ordering::AcqRel);
        }
        for ack in acks {
            ack.send();
        }
        true
    }

    pub(super) fn close(&self) {
        held(&self.tx).take();
    }
}

impl Engine {
    pub(super) fn enqueue_steps(&self, (channel_id, run_id): (&str, &str), handle: &str, after: i64, items: Vec<providers::Did>) {
        if items.is_empty() {
            return;
        }
        let at = crate::store::now();
        let queued: Vec<crate::store::QueuedStep> = items
            .into_iter()
            .map(|did| crate::store::QueuedStep { channel_id: channel_id.to_owned(), run_id: run_id.to_owned(), handle: handle.to_owned(), after, at, did })
            .collect();
        let count = queued.len();
        self.steps.pending.fetch_add(count, Ordering::AcqRel);
        let sent = held(&self.steps.tx).as_ref().is_some_and(|tx| tx.send(StepMsg::Batch(queued)).is_ok());
        if !sent {
            self.steps.pending.fetch_sub(count, Ordering::AcqRel);
        }
    }

    pub(super) async fn flush_steps(&self) {
        if self.steps.pending.load(Ordering::Acquire) == 0 {
            return;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        let sent = held(&self.steps.tx).as_ref().is_some_and(|sender| sender.send(StepMsg::Flush(Ack::Async(tx))).is_ok());
        if sent {
            let _ = rx.await;
        }
    }

    pub(super) fn flush_steps_sync(&self, timeout: Duration) {
        if self.steps.pending.load(Ordering::Acquire) == 0 {
            return;
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let sent = held(&self.steps.tx).as_ref().is_some_and(|sender| sender.send(StepMsg::Flush(Ack::Sync(tx))).is_ok());
        if sent {
            let _ = rx.recv_timeout(timeout);
        }
    }
}

use crate::providers;
