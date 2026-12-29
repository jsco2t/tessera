//! Native component contracts shared by the host, bundled UI crates and distributions.
use crate::data::*;
use std::{
    any::Any,
    collections::BTreeMap,
    path::PathBuf,
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default)]
pub struct ComponentPaths {
    pub host: PathBuf,
    pub cwd: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
    pub tmp: PathBuf,
}

#[derive(Debug, Default)]
pub enum HostResponse {
    #[default]
    None,
    PluginIds(PluginIds),
    Text(String),
    TextResult(Result<String, String>),
    UnitResult(Result<(), String>),
    Worktree(Result<crate::worktrees::WorktreeSession, String>),
    Worktrees(Result<Vec<crate::worktrees::WorktreeSession>, String>),
    WorktreeCreation(Result<WorktreeCreationTicket, String>),
    Pane(Option<PaneId>),
    Tab(Option<usize>),
    Tabs(Vec<usize>),
    PaneInNewTab(OpenPaneInNewTabResponse),
    FocusedPane(Result<(usize, PaneId), String>),
    PaneInfo(Option<Box<PaneInfo>>),
    TabInfo(Option<TabInfo>),
    LastSaved(Option<u64>),
    Environment(BTreeMap<String, String>),
    NestedKeybinds(NestedSessionKeybindsResponse),
    SessionLayout(Result<(String, Option<LayoutMetadata>), String>),
    ParsedLayout(Result<LayoutMetadata, LayoutParsingError>),
    Config(Box<ConfigSnapshot>),
    Scrollback(Result<PaneContents, String>),
    Pid(Result<i32, String>),
    Command(Result<Vec<String>, String>),
    SessionList(Result<SessionListSnapshot, String>),
    Cwd(Result<PathBuf, String>),
    Bool(Result<bool, String>),
}

/// The immutable target of a successful managed worktree creation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeConnectTarget {
    pub name: String,
    pub session_id: String,
    pub path: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub enum WorktreeCreationUpdate {
    Accepted,
    Rejected(String),
    Finished(Result<WorktreeConnectTarget, String>),
}

/// The total time an accepted checkout may spend in the queue and in Git.
pub const WORKTREE_CHECKOUT_DEADLINE: Duration = Duration::from_secs(10 * 60);
const WORKTREE_ADMISSION_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
struct WorktreeAdmission {
    deadline: Instant,
    gate: Mutex<()>,
}

#[derive(Clone, Debug)]
pub struct WorktreeCreationReply {
    updates: mpsc::Sender<WorktreeCreationUpdate>,
    admission: Arc<WorktreeAdmission>,
}

impl WorktreeCreationReply {
    /// Allow the worker to start only while the ticket can still accept the request.
    pub fn accept(&self) -> bool {
        let _gate = self.admission.gate.lock().unwrap();
        Instant::now() < self.admission.deadline
            && self.updates.send(WorktreeCreationUpdate::Accepted).is_ok()
    }

    pub fn reject(&self, error: String) -> bool {
        self.updates
            .send(WorktreeCreationUpdate::Rejected(error))
            .is_ok()
    }

    pub fn finish(&self, result: Result<WorktreeConnectTarget, String>) -> bool {
        self.updates
            .send(WorktreeCreationUpdate::Finished(result))
            .is_ok()
    }
}

/// A submitted checkout. Dropping its ticket before acceptance withdraws the
/// request, while dropping an accepted ticket abandons only its reply.
#[derive(Debug)]
pub struct WorktreeCreationTicket {
    results: Option<mpsc::Receiver<WorktreeCreationUpdate>>,
    admission: Arc<WorktreeAdmission>,
    accepted: bool,
    deadline: Instant,
}

impl WorktreeCreationTicket {
    pub fn channel() -> (WorktreeCreationReply, Self) {
        Self::channel_with_deadline(Instant::now() + WORKTREE_ADMISSION_TIMEOUT)
    }

    fn channel_with_deadline(deadline: Instant) -> (WorktreeCreationReply, Self) {
        let (updates, results) = mpsc::channel();
        let admission = Arc::new(WorktreeAdmission {
            deadline,
            gate: Mutex::new(()),
        });
        (
            WorktreeCreationReply {
                updates,
                admission: admission.clone(),
            },
            Self {
                results: Some(results),
                admission,
                accepted: false,
                deadline,
            },
        )
    }

    /// Poll acceptance or the terminal result without blocking the component.
    pub fn try_update(&mut self) -> Option<WorktreeCreationUpdate> {
        self.try_update_at(Instant::now())
    }

    fn try_update_at(&mut self, now: Instant) -> Option<WorktreeCreationUpdate> {
        let update = {
            let _gate = self.admission.gate.lock().unwrap();
            match self.results.as_ref()?.try_recv() {
                Ok(update) => update,
                Err(mpsc::TryRecvError::Empty) if now >= self.deadline => {
                    // Close the receiver before releasing the admission gate.
                    self.results.take();
                    let message = "Timed out waiting for the worktree checkout.".into();
                    if self.accepted {
                        WorktreeCreationUpdate::Finished(Err(message))
                    } else {
                        WorktreeCreationUpdate::Rejected(message)
                    }
                },
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) if self.accepted => {
                    WorktreeCreationUpdate::Finished(Err(
                        "The worktree creation request ended without a result.".into(),
                    ))
                },
                Err(mpsc::TryRecvError::Disconnected) => WorktreeCreationUpdate::Rejected(
                    "The worktree creation request ended before acceptance.".into(),
                ),
            }
        };
        Some(self.record_update(update, now))
    }

    pub fn wait_update(&mut self) -> Option<WorktreeCreationUpdate> {
        let timeout = self.deadline.saturating_duration_since(Instant::now());
        match self.results.as_ref()?.recv_timeout(timeout) {
            Ok(update) => Some(self.record_update(update, Instant::now())),
            Err(_) => self.try_update(),
        }
    }

    fn record_update(
        &mut self,
        update: WorktreeCreationUpdate,
        now: Instant,
    ) -> WorktreeCreationUpdate {
        if matches!(update, WorktreeCreationUpdate::Accepted) {
            self.accepted = true;
            self.deadline = now + WORKTREE_CHECKOUT_DEADLINE + WORKTREE_ADMISSION_TIMEOUT;
        } else {
            self.results.take();
        }
        update
    }

    pub fn is_accepted(&self) -> bool {
        self.accepted
    }

    /// Poll for the terminal result, consuming an admission update if available.
    pub fn try_result(&mut self) -> Option<Result<WorktreeConnectTarget, String>> {
        loop {
            match self.try_update()? {
                WorktreeCreationUpdate::Accepted => {},
                WorktreeCreationUpdate::Rejected(error) => return Some(Err(error)),
                WorktreeCreationUpdate::Finished(result) => return Some(result),
            }
        }
    }
}

#[cfg(test)]
mod worktree_creation_ticket_tests {
    use super::*;

    #[test]
    fn disconnect_before_acceptance_is_a_rejection() {
        let (sender, mut ticket) = WorktreeCreationTicket::channel();
        drop(sender);
        assert!(matches!(
            ticket.try_update(),
            Some(WorktreeCreationUpdate::Rejected(_))
        ));
        assert_eq!(ticket.try_update(), None);
    }

    #[test]
    fn admission_timeout_rejects_and_withdraws_an_unaccepted_checkout() {
        let (sender, mut ticket) = WorktreeCreationTicket::channel();
        assert_eq!(
            ticket.try_update_at(ticket.deadline - Duration::from_nanos(1)),
            None
        );
        assert!(matches!(
            ticket.try_update_at(ticket.deadline),
            Some(WorktreeCreationUpdate::Rejected(error)) if error.contains("Timed out")
        ));
        assert!(!sender.accept());
        assert_eq!(ticket.try_update(), None);
    }

    #[test]
    fn admission_cannot_start_a_checkout_after_the_ticket_deadline() {
        for wait in [false, true] {
            let (sender, mut ticket) =
                WorktreeCreationTicket::channel_with_deadline(Instant::now());
            assert!(
                !sender.accept(),
                "acceptance after the deadline must fail even before the UI polls"
            );
            let update = if wait {
                ticket.wait_update()
            } else {
                ticket.try_update()
            };
            assert!(matches!(update, Some(WorktreeCreationUpdate::Rejected(_))));
        }
    }

    #[test]
    fn accepted_checkout_has_its_own_completion_deadline() {
        let (sender, mut ticket) = WorktreeCreationTicket::channel();
        let admission_deadline = ticket.deadline;
        assert!(sender.accept());
        assert_eq!(
            ticket.try_update_at(admission_deadline),
            Some(WorktreeCreationUpdate::Accepted)
        );
        assert_eq!(ticket.try_update_at(admission_deadline), None);
        assert!(matches!(
            ticket.try_update_at(admission_deadline + WORKTREE_CHECKOUT_DEADLINE + WORKTREE_ADMISSION_TIMEOUT),
            Some(WorktreeCreationUpdate::Finished(Err(error))) if error.contains("Timed out")
        ));
        assert_eq!(ticket.try_update(), None);
    }

    #[test]
    fn terminal_checkout_updates_are_observed_only_once() {
        for terminal in [
            Some(WorktreeCreationUpdate::Rejected("denied".into())),
            Some(WorktreeCreationUpdate::Finished(Ok(
                WorktreeConnectTarget {
                    name: "worktree".into(),
                    session_id: "checkout-id".into(),
                    path: PathBuf::from("/checkout"),
                },
            ))),
            None,
        ] {
            let (sender, mut ticket) = WorktreeCreationTicket::channel();
            assert_eq!(ticket.try_update(), None);
            if !matches!(terminal, Some(WorktreeCreationUpdate::Rejected(_))) {
                assert!(sender.accept());
                assert_eq!(ticket.try_update(), Some(WorktreeCreationUpdate::Accepted));
                assert_eq!(ticket.try_update(), None);
            }
            match terminal {
                Some(WorktreeCreationUpdate::Rejected(error)) => assert!(sender.reject(error)),
                Some(WorktreeCreationUpdate::Finished(result)) => assert!(sender.finish(result)),
                _ => {},
            }
            drop(sender);
            assert!(matches!(
                ticket.try_update(),
                Some(WorktreeCreationUpdate::Rejected(_) | WorktreeCreationUpdate::Finished(_))
            ));
            assert_eq!(ticket.try_update(), None);
        }
    }
}

/// A host environment moves into an invocation and returns to its owner afterwards.
pub trait Host: Any + Send {
    fn command(&mut self, command: PluginCommand) -> HostResponse;
    fn paths(&self) -> ComponentPaths;
    fn log(&mut self, message: &str) {
        log::error!("{message}");
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send>;
}

#[derive(Debug)]
pub enum Callback {
    Load(BTreeMap<String, String>),
    Update(Box<Event>, EventContext),
    Pipe(PipeMessage, EventContext),
    Render {
        rows: usize,
        cols: usize,
        slot_id: SlotId,
        client_id: ClientId,
    },
    SlotAdded(Slot),
    SlotRemoved(SlotId),
    ClientConnected(ClientId),
    ClientDisconnected(ClientId),
    WorkerMessage(String, String),
}

/// State is created and retained on its actor thread; it need not implement Send.
pub trait Component {
    fn call(&mut self, callback: Callback) -> RenderResponse;
}
pub type Factory = fn() -> Box<dyn Component>;
#[derive(Clone, Copy, Debug)]
pub struct WorkerDescriptor {
    pub name: &'static str,
    pub factory: Factory,
}
#[derive(Clone, Copy, Debug)]
pub struct ComponentDescriptor {
    pub factory: Factory,
    pub shared: bool,
    pub workers: &'static [WorkerDescriptor],
}

#[allow(unused_variables)]
pub trait TesseraPlugin {
    fn load(&mut self, configuration: BTreeMap<String, String>) {}
    fn update(&mut self, event: Event) -> bool {
        false
    }
    fn pipe(&mut self, message: PipeMessage) -> bool {
        false
    }
    fn render(&mut self, rows: usize, cols: usize) {}
}
#[allow(unused_variables)]
pub trait TesseraSharedPlugin {
    fn load(&mut self, configuration: BTreeMap<String, String>) {}
    fn slot_added(&mut self, slot: Slot) {}
    fn slot_removed(&mut self, slot_id: SlotId) {}
    fn client_connected(&mut self, client_id: ClientId) {}
    fn client_disconnected(&mut self, client_id: ClientId) {}
    fn update(&mut self, event: Event, context: EventContext) -> RenderResponse {
        RenderResponse::Nothing
    }
    fn pipe(&mut self, message: PipeMessage, context: EventContext) -> RenderResponse {
        RenderResponse::Nothing
    }
    fn render(&mut self, rows: usize, cols: usize, slot_id: SlotId, client_id: ClientId) {}
}
#[allow(unused_variables)]
pub trait TesseraWorker {
    fn on_message(&mut self, message: String, payload: String) {}
}

impl PartialEq for WorkerDescriptor {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && std::ptr::fn_addr_eq(self.factory, other.factory)
    }
}
impl Eq for WorkerDescriptor {}
impl PartialEq for ComponentDescriptor {
    fn eq(&self, other: &Self) -> bool {
        self.shared == other.shared
            && self.workers == other.workers
            && std::ptr::fn_addr_eq(self.factory, other.factory)
    }
}
impl Eq for ComponentDescriptor {}

thread_local! {
    static CONTAINED_PANIC: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};
}
/// Whether the current thread has an active component panic boundary.
/// The process panic hook leaves these failures to their component owner.
pub fn panic_is_contained() -> bool {
    CONTAINED_PANIC
        .try_with(|active| active.get())
        .unwrap_or(false)
}
/// Catch a component failure without invoking the application's fatal panic path.
/// Nested boundaries restore their previous state when unwinding or returning.
pub fn catch_component_panic<T>(callback: impl FnOnce() -> T) -> std::thread::Result<T> {
    struct Boundary(bool);
    impl Drop for Boundary {
        fn drop(&mut self) {
            CONTAINED_PANIC.with(|active| active.set(self.0));
        }
    }
    let _boundary = Boundary(CONTAINED_PANIC.with(|active| active.replace(true)));
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(callback))
}
