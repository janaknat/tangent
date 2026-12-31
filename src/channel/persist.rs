//! Dedicated background persistence worker so JSON serialization, file writes,
//! and `fdatasync` never stall the interactive TUI loop.
//!
//! Guarantees:
//! - Single worker thread -> strict ordering across channel saves, deletes, and
//!   `workspace.json` updates (an older write can never overwrite a newer one).
//! - At most one pending snapshot per channel; newer snapshots replace older
//!   ones, and a pending full save is never downgraded to a checkpoint.
//! - Deleting a channel cancels any queued save for that ID and runs strictly
//!   after any in-flight write, so a deleted channel is never recreated.
//! - `workspace.json` always moves to the back of the queue so it is written
//!   only after preceding channel saves and deletes have reached disk.
//! - `flush()` and `shutdown()` / `Drop` drain all pending work before exiting.

use super::state::{ChannelState, ChannelStore, WorkspaceManifest};
use anyhow::Result;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

#[derive(Debug, Clone)]
pub(super) enum PersistOutcome {
    ChannelSaved {
        id: String,
        ok: bool,
        err: Option<String>,
    },
    ChannelDeleteFailed {
        err: String,
    },
    WorkspaceSaved {
        ok: bool,
        err: Option<String>,
    },
}

/// Runs one job, turning a panic into an error. A dead worker would leave
/// `flush()` waiting forever and silently drop every later save.
fn guarded(job: impl FnOnce() -> Result<()>) -> Result<()> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("internal error while writing")))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingOp {
    SaveChannel(String),
    DeleteChannel(String),
    SaveWorkspace,
}

struct PendingChannelSave {
    state: ChannelState,
    full: bool,
    seq: u64,
}

enum WorkerJob {
    SaveChannel(Box<PendingChannelSave>),
    DeleteChannel(String),
    SaveWorkspace(WorkspaceManifest),
}

struct QueueState {
    next_seq: u64,
    channels: HashMap<String, PendingChannelSave>,
    deleted_seq: HashMap<String, u64>,
    workspace: Option<WorkspaceManifest>,
    order: VecDeque<PendingOp>,
    in_flight: bool,
    closing: bool,
    closed: bool,
}

pub(super) struct PersistenceWorker {
    shared: Arc<(Mutex<QueueState>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl PersistenceWorker {
    pub(super) fn spawn(store: ChannelStore, out_tx: Sender<PersistOutcome>) -> Self {
        let shared = Arc::new((
            Mutex::new(QueueState {
                next_seq: 1,
                channels: HashMap::new(),
                deleted_seq: HashMap::new(),
                workspace: None,
                order: VecDeque::new(),
                in_flight: false,
                closing: false,
                closed: false,
            }),
            Condvar::new(),
        ));
        let worker_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("tangent-persist".into())
            .spawn(move || worker_loop(store, worker_shared, out_tx))
            .expect("spawn persistence worker");
        PersistenceWorker {
            shared,
            handle: Some(handle),
        }
    }

    /// Enqueues a channel snapshot. Replaces any unstarted pending snapshot for
    /// the same channel ID while never downgrading `full: true` to `false`.
    pub(super) fn enqueue_save(&self, state: ChannelState, full: bool) {
        let (lock, cv) = &*self.shared;
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        if q.closing {
            return;
        }
        let id = state.id.clone();
        let seq = q.next_seq;
        q.next_seq = q.next_seq.wrapping_add(1);
        let merged_full = q.channels.get(&id).is_some_and(|prev| prev.full) || full;
        q.channels.insert(
            id.clone(),
            PendingChannelSave {
                state,
                full: merged_full,
                seq,
            },
        );
        // Remove any older queued delete for this ID (should not happen for
        // unique IDs, but keeps invariants airtight).
        q.order
            .retain(|op| !matches!(op, PendingOp::DeleteChannel(d) if d == &id));
        if !q
            .order
            .iter()
            .any(|op| matches!(op, PendingOp::SaveChannel(s) if s == &id))
        {
            q.order.push_back(PendingOp::SaveChannel(id));
        }
        cv.notify_all();
    }

    /// Enqueues deletion of a channel, cancelling any queued save for that ID
    /// and ensuring deletion executes strictly after any in-flight write.
    pub(super) fn enqueue_delete(&self, id: String) {
        let (lock, cv) = &*self.shared;
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        if q.closing {
            return;
        }
        let seq = q.next_seq;
        q.next_seq = q.next_seq.wrapping_add(1);
        q.deleted_seq.insert(id.clone(), seq);
        q.channels.remove(&id);
        q.order
            .retain(|op| !matches!(op, PendingOp::SaveChannel(s) if s == &id));
        if !q
            .order
            .iter()
            .any(|op| matches!(op, PendingOp::DeleteChannel(d) if d == &id))
        {
            q.order.push_back(PendingOp::DeleteChannel(id));
        }
        cv.notify_all();
    }

    /// Enqueues a `workspace.json` update strictly after all currently queued
    /// channel saves and deletes.
    pub(super) fn enqueue_workspace(&self, ws: WorkspaceManifest) {
        let (lock, cv) = &*self.shared;
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        if q.closing {
            return;
        }
        q.workspace = Some(ws);
        q.order.retain(|op| !matches!(op, PendingOp::SaveWorkspace));
        q.order.push_back(PendingOp::SaveWorkspace);
        cv.notify_all();
    }

    /// Blocks until every currently enqueued operation has finished writing.
    pub(super) fn flush(&self) {
        let (lock, cv) = &*self.shared;
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        while (!q.order.is_empty() || q.in_flight) && !q.closed {
            q = cv.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Drains all pending writes and joins the background worker thread.
    pub(super) fn shutdown(&mut self) {
        {
            let (lock, cv) = &*self.shared;
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            q.closing = true;
            cv.notify_all();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for PersistenceWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(
    store: ChannelStore,
    shared: Arc<(Mutex<QueueState>, Condvar)>,
    out_tx: Sender<PersistOutcome>,
) {
    let (lock, cv) = &*shared;
    // Channels whose last full save failed. Their next save is full too, so a
    // checkpoint (which skips traces) can't report the channel as saved.
    let mut owed_full: HashSet<String> = HashSet::new();
    loop {
        let job = {
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(op) = q.order.pop_front() {
                    match op {
                        PendingOp::SaveChannel(id) => {
                            if let Some(save) = q.channels.remove(&id) {
                                let del_seq = q.deleted_seq.get(&id).copied().unwrap_or(0);
                                if save.seq > del_seq {
                                    q.in_flight = true;
                                    break WorkerJob::SaveChannel(Box::new(save));
                                }
                            }
                        }
                        PendingOp::DeleteChannel(id) => {
                            q.in_flight = true;
                            break WorkerJob::DeleteChannel(id);
                        }
                        PendingOp::SaveWorkspace => {
                            if let Some(ws) = q.workspace.take() {
                                q.in_flight = true;
                                break WorkerJob::SaveWorkspace(ws);
                            }
                        }
                    }
                } else if q.closing {
                    q.closed = true;
                    cv.notify_all();
                    return;
                } else {
                    q = cv.wait(q).unwrap_or_else(|e| e.into_inner());
                }
            }
        };

        let outcome = match job {
            WorkerJob::SaveChannel(save) => {
                let full = save.full || owed_full.contains(&save.state.id);
                let res = guarded(|| {
                    if full {
                        store.save(&save.state)
                    } else {
                        store.save_checkpoint(&save.state)
                    }
                });
                if res.is_ok() {
                    owed_full.remove(&save.state.id);
                } else if full {
                    owed_full.insert(save.state.id.clone());
                }
                Some(PersistOutcome::ChannelSaved {
                    id: save.state.id,
                    ok: res.is_ok(),
                    err: res.err().map(|e| format!("{e}")),
                })
            }
            WorkerJob::DeleteChannel(id) => {
                owed_full.remove(&id);
                let res = guarded(|| store.delete(&id));
                res.err().map(|e| PersistOutcome::ChannelDeleteFailed {
                    err: format!("{e:#}"),
                })
            }
            WorkerJob::SaveWorkspace(ws) => {
                let res = guarded(|| store.save_workspace(&ws));
                Some(PersistOutcome::WorkspaceSaved {
                    ok: res.is_ok(),
                    err: res.err().map(|e| format!("{e}")),
                })
            }
        };

        if let Some(out) = outcome {
            let _ = out_tx.send(out);
        }

        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        q.in_flight = false;
        if q.order.is_empty() {
            cv.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panicking_job_becomes_an_error() {
        let err = guarded(|| panic!("boom")).unwrap_err();
        assert_eq!(err.to_string(), "internal error while writing");
        assert!(guarded(|| Ok(())).is_ok());
    }

    #[test]
    fn a_checkpoint_after_a_failed_full_save_still_writes_traces() {
        let dir = std::env::temp_dir().join(format!("tangent-owed-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&dir);
        std::fs::write(&dir, b"blocker").unwrap();

        let mut st = ChannelState::from_config(&crate::config::ChannelConfig::default());
        let id = st.push_message("claude", "", "hi", None, false, false);
        let step = crate::channel::state::TraceStep::Thinking {
            text: "why".into(),
            tokens: 1,
        };
        st.get_msg_mut(id).unwrap().steps.push(step);
        st.bump_trace_rev();

        let store = ChannelStore::at(dir.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = PersistenceWorker::spawn(store.clone(), tx);
        let saved = |out| matches!(out, PersistOutcome::ChannelSaved { ok: true, .. });
        worker.enqueue_save(st.clone(), true);
        worker.flush();
        assert!(!saved(rx.recv().unwrap()));

        std::fs::remove_file(&dir).unwrap();
        worker.enqueue_save(st.clone(), false);
        worker.flush();
        assert!(saved(rx.recv().unwrap()));
        let loaded = store.load(&st.id).unwrap();
        assert_eq!(loaded.get_msg(id).unwrap().steps.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
