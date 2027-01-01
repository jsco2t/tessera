//! Session-owned worktree jobs. The queue holds snapshots, so shutdown can
//! drain the worker without servicing replies from the Screen or server.
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Once,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tessera_utils::{
    channels::SenderWithContext,
    components::{
        WorktreeConnectTarget, WorktreeCreationReply, WorktreeJobReply, WorktreeOperation,
        WorktreeOperationReply, WorktreeOperationResult, WORKTREE_CHECKOUT_DEADLINE,
        WORKTREE_OPERATION_DEADLINE,
    },
    saved_sessions::SavedSessions,
    session_index::SessionIndex,
    worktrees::{WorktreeCreation, WorktreeSession, WorktreeStore},
};

use crate::{background_jobs::BackgroundJob, session_suggestions::SessionSuggestionsJob};

const QUEUE_CAPACITY: usize = 4;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
const HISTORY_MAINTENANCE_INTERVAL: Duration = Duration::from_secs(15 * 60);

pub(crate) fn schedule_history_maintenance() {
    static START: Once = Once::new();
    static PENDING: tokio::sync::Notify = tokio::sync::Notify::const_new();
    START.call_once(|| {
        crate::global_async_runtime::get_tokio_runtime().spawn(async {
            let mut interval = tokio::time::interval(HISTORY_MAINTENANCE_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            interval.tick().await;
            loop {
                tokio::select! {
                    _ = PENDING.notified() => {},
                    _ = interval.tick() => {},
                }
                match tokio::task::spawn_blocking(WorktreeStore::compact_default_removed_history)
                    .await
                {
                    Ok(Ok(_)) => {},
                    Ok(Err(error)) => log::warn!("Worktree history cleanup failed: {error}"),
                    Err(error) => log::warn!("Worktree history cleanup thread failed: {error}"),
                }
            }
        });
    });
    PENDING.notify_one();
}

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

impl CheckoutRequest {
    fn run(
        &self,
        cancelled: &AtomicBool,
        deadline: Instant,
    ) -> Result<WorktreeConnectTarget, String> {
        let index = SessionIndex::open_default().map_err(|error| error.to_string())?;
        // The index is disposable. Repair the live parent's row from the
        // accepted snapshot when needed, before registering the new child.
        let _ =
            index.restore_managed_worktree(&self.source_name, &self.source_id, &self.source_cwd);
        let record = WorktreeStore::open_default()?.create_with_directory_cancellable(
            WorktreeCreation {
                cwd: &self.source_cwd,
                parent_id: &self.source_id,
                parent_name: &self.source_name,
                branch: &self.branch,
                directory: self.directory.as_deref(),
            },
            cancelled,
            deadline,
            |record| {
                index
                    .register_managed_worktree(&record.name, &record.session_id, &record.path)
                    .map_err(|error| error.to_string())
            },
        )?;
        Ok(connect_target(record))
    }
}

pub(crate) struct OperationRequest {
    pub source_id: String,
    pub source_name: String,
    pub source_cwd: PathBuf,
    pub operation: WorktreeOperation,
}

type GitBudget<'a> = (&'a AtomicBool, Instant);

impl OperationRequest {
    fn run(self, budget: GitBudget<'_>) -> Result<WorktreeOperationResult, String> {
        match self.operation {
            WorktreeOperation::Open(id) => {
                if let Ok(index) = SessionIndex::open_default() {
                    // As with the synchronous Open, repair the live source's
                    // disposable index row without replacing another session.
                    let _ = index.restore_managed_worktree(
                        &self.source_name,
                        &self.source_id,
                        &self.source_cwd,
                    );
                }
                let record = prepare_worktree(&self.source_id, &id, Some(budget))?;
                Ok(WorktreeOperationResult::Opened(connect_target(record)))
            },
            WorktreeOperation::Remove(id) => {
                remove_worktree(&id, Some((&self.source_id, budget)))?;
                Ok(WorktreeOperationResult::Removed(id))
            },
        }
    }
}

fn connect_target(record: WorktreeSession) -> WorktreeConnectTarget {
    WorktreeConnectTarget {
        name: record.name,
        session_id: record.session_id,
        path: record.path,
    }
}

pub(crate) fn prepare_worktree(
    source_id: &str,
    id: &str,
    budget: Option<GitBudget<'_>>,
) -> Result<WorktreeSession, String> {
    let store = WorktreeStore::open_default()?;
    if !store
        .list_related(source_id)?
        .iter()
        .any(|record| record.session_id == id)
    {
        return Err("This session has no related worktree. Start a repository session and use n to create one.".into());
    }
    let index = SessionIndex::open_default().map_err(|error| error.to_string())?;
    let restore = |record: &WorktreeSession| {
        index
            .restore_managed_worktree_with_status(&record.name, &record.session_id, &record.path)
            .map_err(|error| format!("Cannot restore this worktree's session identity: {error}. Rename any conflicting session in the navigator and retry; no existing session was replaced."))
    };
    let rollback = |record: &WorktreeSession| {
        index
            .delete_registered_id(&record.session_id)
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    match budget {
        Some((cancelled, deadline)) => {
            store.prepare_for_open_with_cancellable(id, cancelled, deadline, restore, rollback)
        },
        None => store.prepare_for_open_with(id, restore, rollback),
    }
}

pub(crate) fn remove_worktree(
    id: &str,
    operation: Option<(&str, GitBudget<'_>)>,
) -> Result<(), String> {
    let store = WorktreeStore::open_default()?;
    let release = |record: &WorktreeSession| {
        // Worktree custody proves the runtime has drained. The saved-session
        // store coordinates this exact ID with automatic eviction and startup.
        let removed = SavedSessions::default()
            .remove_saved(&record.session_id)
            .map_err(|error| {
                format!("Could not remove this worktree's saved session: {error}. Retry cleanup.")
            })?;
        if !removed {
            SessionIndex::open_default()
                .and_then(|index| index.delete_registered_id(&record.session_id))
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    };
    match operation {
        Some((source_id, (cancelled, deadline))) => {
            if !store
                .list_related(source_id)?
                .iter()
                .any(|record| record.session_id == id)
            {
                return Err("This session has no related worktree to remove. Reopen Git worktrees and retry.".into());
            }
            store.remove_with_cancellable(id, cancelled, deadline, release)
        },
        None => store.remove_with(id, release),
    }
}

type ExecuteJob = Box<dyn FnOnce(&AtomicBool, Instant, Result<(), &'static str>) + Send>;

struct QueuedWorktreeJob {
    deadline: Instant,
    admitted: mpsc::Receiver<()>,
    execute: ExecuteJob,
}

pub(crate) struct WorktreeWorker {
    requests: mpsc::SyncSender<QueuedWorktreeJob>,
    stopping: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl WorktreeWorker {
    pub(crate) fn start() -> std::io::Result<Self> {
        let (requests, queue) = mpsc::sync_channel::<QueuedWorktreeJob>(QUEUE_CAPACITY);
        let stopping = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_stopping = stopping.clone();
        let worker_cancelled = cancelled.clone();
        let thread = thread::Builder::new()
            .name("worktree_jobs".to_owned())
            .spawn(move || {
                for job in queue {
                    if job.admitted.recv().is_err() {
                        continue;
                    }
                    let can_start = if worker_stopping.load(Ordering::Acquire) {
                        Err("The source session closed before the worktree operation started.")
                    } else if Instant::now() >= job.deadline {
                        Err("The worktree request expired before the operation started.")
                    } else {
                        Ok(())
                    };
                    (job.execute)(&worker_cancelled, job.deadline, can_start);
                }
            })?;
        Ok(Self {
            requests,
            stopping,
            cancelled,
            thread,
        })
    }

    pub(crate) fn submit_checkout(&self, request: CheckoutRequest, updates: WorktreeCreationReply) {
        if !tessera_utils::data::session_management_id_is_valid(&request.source_id) {
            updates.reject(
                "The source session has no stable identity. Start it in a Git repository and try again.".into(),
            );
            return;
        }
        self.submit_job(
            WORKTREE_CHECKOUT_DEADLINE,
            updates,
            false,
            move |cancelled, deadline| request.run(cancelled, deadline),
        );
    }

    pub(crate) fn submit_operation(
        &self,
        request: OperationRequest,
        updates: WorktreeOperationReply,
        to_background_jobs: Option<SenderWithContext<BackgroundJob>>,
    ) {
        if !tessera_utils::data::session_management_id_is_valid(&request.source_id) {
            updates.reject(
                "The source session has no stable identity. Restart it and try again.".into(),
            );
            return;
        }
        self.submit_job(
            WORKTREE_OPERATION_DEADLINE,
            updates,
            matches!(request.operation, WorktreeOperation::Remove(_)),
            move |cancelled, deadline| {
                let result = request.run((cancelled, deadline))?;
                if matches!(result, WorktreeOperationResult::Removed(_)) {
                    if let Some(sender) = to_background_jobs {
                        let _ = sender.send(BackgroundJob::SessionSuggestions(
                            SessionSuggestionsJob::IndexChanged,
                        ));
                    }
                }
                Ok(result)
            },
        );
    }

    fn submit_job<T: Clone + Send + 'static>(
        &self,
        timeout: Duration,
        updates: WorktreeJobReply<T>,
        maintain_history_on_success: bool,
        run: impl FnOnce(&AtomicBool, Instant) -> Result<T, String> + Send + 'static,
    ) {
        let (admitted, admission) = mpsc::channel();
        let worker_updates = updates.clone();
        let job = QueuedWorktreeJob {
            deadline: Instant::now() + timeout,
            admitted: admission,
            execute: Box::new(move |cancelled, deadline, can_start| {
                let result = can_start
                    .map_err(str::to_owned)
                    .and_then(|()| run(cancelled, deadline));
                let schedule_maintenance = maintain_history_on_success && result.is_ok();
                worker_updates.finish(result);
                if schedule_maintenance {
                    schedule_history_maintenance();
                }
            }),
        };
        match self.requests.try_send(job) {
            Ok(()) => {
                // Dropping before acceptance closes the admission channel.
                if updates.accept() {
                    let _ = admitted.send(());
                }
            },
            Err(mpsc::TrySendError::Full(_)) => {
                updates.reject(
                    "The worktree queue is full. Wait for an operation to finish and retry.".into(),
                );
            },
            Err(mpsc::TrySendError::Disconnected(_)) => {
                updates.reject("The worktree worker is unavailable.".into());
            },
        }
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
            log::error!("The worktree worker stopped unexpectedly");
        }
    }
}
