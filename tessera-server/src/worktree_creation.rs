//! Session-owned worktree jobs. The queue holds snapshots, so shutdown can
//! drain the worker without servicing replies from the Screen or server.
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tessera_utils::{
    components::{WorktreeConnectTarget, WorktreeCreationReply, WORKTREE_CHECKOUT_DEADLINE},
    session_index::SessionIndex,
    worktrees::{WorktreeCreation, WorktreeStore},
};

const QUEUE_CAPACITY: usize = 4;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

pub(crate) struct CheckoutRequest {
    pub source_id: String,
    pub source_name: String,
    pub source_cwd: PathBuf,
    pub branch: String,
    pub directory: Option<String>,
}

pub(crate) fn snapshot_source_folder(
    source_id: &str,
    startup_cwd: PathBuf,
    plugin_cwd: Option<PathBuf>,
) -> Result<PathBuf, String> {
    // Session Manager uses the last recorded folder, falling back to its
    // launch directory. The shared sidebar always uses startup CWD.
    let Some(plugin_cwd) = plugin_cwd else {
        return Ok(startup_cwd);
    };
    SessionIndex::recorded_folder_for_registered_id(source_id)
        .map(|folder| folder.unwrap_or(plugin_cwd))
        .map_err(|error| {
            format!("Could not read the source session's folder. Retry the checkout. {error}")
        })
}

struct QueuedCheckout {
    request: CheckoutRequest,
    deadline: Instant,
    admitted: mpsc::Receiver<()>,
    updates: WorktreeCreationReply,
}

impl QueuedCheckout {
    fn run(&self, cancelled: &AtomicBool) -> Result<WorktreeConnectTarget, String> {
        let request = &self.request;
        let index = SessionIndex::open_default().map_err(|error| error.to_string())?;
        // The index is disposable. Repair the live parent's row from the
        // accepted snapshot when needed, before registering the new child.
        let _ = index.restore_managed_worktree(
            &request.source_name,
            &request.source_id,
            &request.source_cwd,
        );
        let record = WorktreeStore::open_default()?.create_with_directory_cancellable(
            WorktreeCreation {
                cwd: &request.source_cwd,
                parent_id: &request.source_id,
                parent_name: &request.source_name,
                branch: &request.branch,
                directory: request.directory.as_deref(),
            },
            cancelled,
            self.deadline,
            |record| {
                index
                    .register_managed_worktree(&record.name, &record.session_id, &record.path)
                    .map_err(|error| error.to_string())
            },
        )?;
        Ok(WorktreeConnectTarget {
            name: record.name,
            session_id: record.session_id,
            path: record.path,
        })
    }
}

pub(crate) struct CheckoutWorker {
    requests: mpsc::SyncSender<QueuedCheckout>,
    stopping: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl CheckoutWorker {
    pub(crate) fn start() -> std::io::Result<Self> {
        let (requests, queue) = mpsc::sync_channel::<QueuedCheckout>(QUEUE_CAPACITY);
        let stopping = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_stopping = stopping.clone();
        let worker_cancelled = cancelled.clone();
        let thread = thread::Builder::new()
            .name("worktree_checkout".to_owned())
            .spawn(move || {
                for job in queue {
                    if job.admitted.recv().is_err() {
                        continue;
                    }
                    let result = if worker_stopping.load(Ordering::Acquire) {
                        Err("The source session closed before the checkout started.".into())
                    } else if Instant::now() >= job.deadline {
                        Err("The worktree request expired before the checkout started.".into())
                    } else {
                        job.run(&worker_cancelled)
                    };
                    job.updates.finish(result);
                }
            })?;
        Ok(Self {
            requests,
            stopping,
            cancelled,
            thread,
        })
    }

    pub(crate) fn submit(&self, request: CheckoutRequest, updates: WorktreeCreationReply) {
        let result = self.queue(request, updates.clone());
        match result {
            Ok(admitted) => {
                // A caller that dropped its ticket before acceptance withdrew
                // the request. The worker sees the closed admission channel.
                if updates.accept() {
                    let _ = admitted.send(());
                }
            },
            Err(error) => {
                updates.reject(error);
            },
        }
    }

    fn queue(
        &self,
        request: CheckoutRequest,
        updates: WorktreeCreationReply,
    ) -> Result<mpsc::Sender<()>, String> {
        if !tessera_utils::data::session_management_id_is_valid(&request.source_id) {
            return Err(
                "The source session has no stable identity. Start it in a Git repository and try again."
                    .into(),
            );
        }
        let (admitted, admission) = mpsc::channel();
        let job = QueuedCheckout {
            request,
            deadline: Instant::now() + WORKTREE_CHECKOUT_DEADLINE,
            admitted: admission,
            updates,
        };
        self.requests.try_send(job).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => {
                "The worktree checkout queue is full. Wait for a checkout to finish and retry."
            },
            mpsc::TrySendError::Disconnected(_) => "The worktree checkout worker is unavailable.",
        })?;
        Ok(admitted)
    }

    pub(crate) fn stop_admission(&self) {
        self.stopping.store(true, Ordering::Release);
    }

    pub(crate) fn shutdown(self) {
        self.stop_admission();
        drop(self.requests);
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while !self.thread.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        self.cancelled.store(true, Ordering::Release);
        if self.thread.join().is_err() {
            log::error!("The worktree checkout worker stopped unexpectedly");
        }
    }
}
