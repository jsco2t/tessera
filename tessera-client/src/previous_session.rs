use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tessera_utils::session_history::SESSION_HISTORY_LIMIT;

const RECOVERY_LIMIT: Duration = Duration::from_secs(5);
const VALIDATION_CLEANUP_GRACE: Duration = Duration::from_millis(250);

/// Watches the IPC phase of automatic recovery against the original deadline.
/// Timeout cleanup must not use the connection's sender or receiver mutexes,
/// and the watchdog must stop before a retry can start a Git query.
pub(crate) struct AttachmentDeadline {
    expires_at: Instant,
    armed: Arc<AtomicBool>,
    cancel: Option<std::sync::mpsc::Sender<()>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl AttachmentDeadline {
    pub(crate) fn start(expires_at: Instant, on_timeout: impl FnOnce() + Send + 'static) -> Self {
        let armed = Arc::new(AtomicBool::new(true));
        let (cancel, receiver) = std::sync::mpsc::channel();
        let active = armed.clone();
        let worker = std::thread::spawn(move || {
            if matches!(
                receiver.recv_timeout(expires_at.saturating_duration_since(Instant::now())),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) && active.swap(false, Ordering::SeqCst)
            {
                on_timeout();
            }
        });
        Self {
            expires_at,
            armed,
            cancel: Some(cancel),
            worker: Some(worker),
        }
    }

    pub(crate) fn finish_on_render(mut self) {
        if Instant::now() >= self.expires_at {
            // Keep the watchdog armed if the render arrived after expiry,
            // even when the watchdog has not yet had a chance to run.
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }
}

impl Drop for AttachmentDeadline {
    fn drop(&mut self) {
        // Disarm before waking the worker, so timeout and usable attachment
        // have a single winner even at the deadline boundary.
        self.armed.store(false, Ordering::SeqCst);
        self.cancel.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Default)]
pub(crate) struct ClientExitIntent {
    pub intentional: AtomicBool,
    pub user_input: AtomicBool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Destination {
    pub name: String,
    pub endpoint: PathBuf,
    pub managed_worktree_id: Option<String>,
}

pub(crate) struct RecoveryTarget {
    pub destination: Destination,
    pub deadline: Instant,
}

impl RecoveryTarget {
    pub(crate) fn is_available(&self) -> bool {
        resolve_available(&self.destination, self.deadline).is_some()
    }
}

/// Successful local attachments in this client process, oldest first.
/// Automatic recovery never consults name resolution or creates a session.
#[derive(Default)]
pub struct ReconnectHistory {
    sessions: Vec<Destination>,
    attempted: HashSet<PathBuf>,
    pub(crate) intent: Arc<ClientExitIntent>,
}

impl ReconnectHistory {
    pub(crate) fn attached(
        &mut self,
        destination: Destination,
        automatic: bool,
        record: impl FnOnce(&Destination) -> Option<Destination>,
    ) {
        if !automatic {
            self.attempted.clear();
        }
        self.sessions
            .retain(|entry| entry.endpoint != destination.endpoint);
        let destination = if automatic || destination.managed_worktree_id.is_some() {
            // These endpoints were validated just before connecting. Avoid
            // another index lookup on the first render.
            destination
        } else {
            let Some(destination) = record(&destination) else {
                return;
            };
            destination
        };
        self.sessions.push(destination);
        if self.sessions.len() > SESSION_HISTORY_LIMIT {
            self.sessions.remove(0);
        }
    }

    pub(crate) fn begin_recovery(
        &mut self,
        current: &std::path::Path,
        usable: bool,
    ) -> Option<RecoveryTarget> {
        let deadline = Instant::now() + RECOVERY_LIMIT;
        let destination =
            self.recover(current, usable, |entry| resolve_available(entry, deadline))?;
        Some(RecoveryTarget {
            destination,
            deadline,
        })
    }

    pub(crate) fn retry_recovery(&mut self, deadline: Instant) -> Option<RecoveryTarget> {
        let destination = self.next_available(|entry| resolve_available(entry, deadline))?;
        Some(RecoveryTarget {
            destination,
            deadline,
        })
    }

    pub(crate) fn recover(
        &mut self,
        current: &std::path::Path,
        usable: bool,
        resolve_available: impl Fn(&Destination) -> Option<Destination>,
    ) -> Option<Destination> {
        if !usable || self.intent.intentional.load(Ordering::SeqCst) {
            return None;
        }
        if self.intent.user_input.swap(false, Ordering::SeqCst) {
            self.attempted.clear();
        }
        self.attempted.insert(current.to_owned());
        self.next_available(resolve_available)
    }

    pub(crate) fn next_available(
        &mut self,
        resolve_available: impl Fn(&Destination) -> Option<Destination>,
    ) -> Option<Destination> {
        let target = self
            .sessions
            .iter()
            .rev()
            .filter(|entry| !self.attempted.contains(&entry.endpoint))
            .find_map(resolve_available)?;
        self.attempted.insert(target.endpoint.clone());
        Some(target)
    }
}

fn resolve_available(destination: &Destination, deadline: Instant) -> Option<Destination> {
    if Instant::now() >= deadline {
        return None;
    }
    let destination = destination.clone();
    let (send, receive) = std::sync::mpsc::channel();
    // Keep checkout I/O off the terminal thread. Controlled Git queries stop
    // at the deadline. Leave time to reap them before returning to the shell,
    // even if the validation thread is waiting on another filesystem operation.
    std::thread::Builder::new()
        .name("previous_session_validation".into())
        .spawn(move || {
            let available = resolve_destination(
                &destination,
                crate::endpoint_has_managed_identity,
                |id| crate::managed_worktree_endpoint_until(id, deadline),
                tessera_utils::session_index::registered_session_name_for_id,
            );
            let _ = send.send(available);
        })
        .ok()?;
    let wait = (deadline + VALIDATION_CLEANUP_GRACE).saturating_duration_since(Instant::now());
    receive
        .recv_timeout(wait)
        .ok()
        .flatten()
        .filter(|_| Instant::now() < deadline)
}

pub(crate) fn recordable_destination(destination: &Destination) -> Option<Destination> {
    resolve_identity(
        destination,
        crate::endpoint_has_managed_identity,
        tessera_utils::session_index::registered_session_name_for_id,
    )
}

fn resolve_destination(
    destination: &Destination,
    has_managed_identity: impl FnOnce(&std::path::Path) -> Result<bool, String>,
    managed_endpoint: impl FnOnce(&str) -> Result<PathBuf, String>,
    registered_name: impl FnOnce(&str) -> Option<String>,
) -> Option<Destination> {
    if !destination.endpoint.exists() {
        return None;
    }
    let destination = resolve_identity(destination, has_managed_identity, registered_name)?;
    if let Some(id) = destination.managed_worktree_id.as_deref() {
        if managed_endpoint(id).ok()? != destination.endpoint {
            return None;
        }
    }
    Some(destination)
}

fn resolve_identity(
    destination: &Destination,
    has_managed_identity: impl FnOnce(&std::path::Path) -> Result<bool, String>,
    registered_name: impl FnOnce(&str) -> Option<String>,
) -> Option<Destination> {
    let endpoint_id = destination.endpoint.file_name()?.to_str()?;
    let managed_worktree_id = match destination.managed_worktree_id.as_deref() {
        Some(id) => Some(id),
        None if has_managed_identity(&destination.endpoint).ok()? => Some(endpoint_id),
        None => None,
    };
    let name = match managed_worktree_id {
        Some(_) => registered_name(endpoint_id).unwrap_or_else(|| destination.name.clone()),
        None if destination.name != endpoint_id => {
            registered_name(endpoint_id).filter(|name| name != endpoint_id)?
        },
        None => return None,
    };
    Some(Destination {
        name,
        endpoint: destination.endpoint.clone(),
        managed_worktree_id: managed_worktree_id.map(str::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn destination(name: &str, id: &str) -> Destination {
        Destination {
            name: name.into(),
            endpoint: PathBuf::from(id),
            managed_worktree_id: None,
        }
    }

    fn registered(destination: &Destination) -> Option<Destination> {
        Some(destination.clone())
    }

    #[test]
    fn recovery_refreshes_the_name_and_preserves_resolved_worktree_identity() {
        let endpoint = tempfile::NamedTempFile::new().unwrap();
        let mut prior = Destination {
            name: "old-name".into(),
            endpoint: endpoint.path().to_owned(),
            managed_worktree_id: None,
        };
        let id = endpoint.path().file_name().unwrap().to_str().unwrap();
        let resolved = resolve_destination(
            &prior,
            |_| Ok(true),
            |queried_id| {
                assert_eq!(queried_id, id);
                Ok(endpoint.path().to_owned())
            },
            |queried_id| {
                assert_eq!(queried_id, id);
                Some("renamed".into())
            },
        )
        .unwrap();
        assert_eq!(resolved.endpoint, prior.endpoint);
        assert_eq!(resolved.managed_worktree_id.as_deref(), Some(id));
        assert_eq!(resolved.name, "renamed");
        assert!(resolve_destination(
            &prior,
            |_| Err("custody unavailable".into()),
            |_| panic!("unverified custody cannot be opened"),
            |_| None,
        )
        .is_none());
        assert!(resolve_destination(&prior, |_| Ok(false), |_| unreachable!(), |_| None).is_none());
        prior.managed_worktree_id = Some(id.into());
        assert!(resolve_destination(
            &prior,
            |_| panic!("an explicit identity must be retained"),
            |_| Ok(PathBuf::from("different-endpoint")),
            |_| None,
        )
        .is_none());
    }

    #[test]
    fn recovery_skips_an_ordinary_endpoint_without_a_distinct_registered_identity() {
        let endpoint = tempfile::NamedTempFile::new().unwrap();
        let id = endpoint.path().file_name().unwrap().to_str().unwrap();
        let mut prior = Destination {
            name: id.into(),
            endpoint: endpoint.path().to_owned(),
            managed_worktree_id: None,
        };
        let resolve = |prior: &Destination, registered_name: Option<&str>| {
            resolve_destination(
                prior,
                |_| Ok(false),
                |_| unreachable!(),
                |_| registered_name.map(str::to_owned),
            )
        };
        assert!(
            resolve(&prior, Some(id)).is_none(),
            "a name-based endpoint can be reused"
        );
        prior.name = "old-name".into();
        assert!(
            resolve(&prior, None).is_none(),
            "no registered identity remains"
        );
        assert_eq!(resolve(&prior, Some("renamed")).unwrap().name, "renamed");
    }

    #[test]
    fn attaching_to_a_validated_worktree_records_history_without_an_index_lookup() {
        let mut history = ReconnectHistory::default();
        let mut worktree = destination("worktree", "worktree-id");
        worktree.managed_worktree_id = Some("worktree-id".into());
        history.attached(worktree.clone(), false, |_| {
            panic!("a validated worktree should not need another index lookup before rendering")
        });
        assert_eq!(
            history.recover(std::path::Path::new("other-id"), true, registered),
            Some(worktree)
        );
    }

    #[test]
    fn recovery_uses_mru_exact_identity_and_skips_unavailable_entries() {
        let mut history = ReconnectHistory::default();
        history.attached(destination("reused", "old-id"), false, registered);
        history.attached(destination("b", "b-id"), false, registered);
        history.attached(destination("c", "c-id"), false, registered);
        let target = history
            .recover(std::path::Path::new("c-id"), true, |d| {
                (d.endpoint != std::path::Path::new("b-id")).then(|| d.clone())
            })
            .unwrap();
        assert_eq!(target, destination("reused", "old-id"));
        assert!(history
            .recover(std::path::Path::new("old-id"), true, |d| Some(d.clone()))
            .is_some());
        assert!(history
            .recover(std::path::Path::new("b-id"), true, |d| Some(d.clone()))
            .is_none());
    }

    #[test]
    fn independent_disconnects_can_return_to_a_live_previous_destination() {
        let mut history = ReconnectHistory::default();
        history.attached(destination("a", "a"), false, registered);
        history.attached(destination("b", "b"), false, registered);
        let a = history
            .recover(std::path::Path::new("b"), true, |d| Some(d.clone()))
            .unwrap();
        history.attached(a, true, registered);
        // A render alone cannot restart a failed recovery chain.
        assert!(history
            .recover(std::path::Path::new("a"), true, |d| Some(d.clone()))
            .is_none());
        history.intent.user_input.store(true, Ordering::SeqCst);
        assert_eq!(
            history.recover(std::path::Path::new("a"), true, |d| Some(d.clone())),
            Some(destination("b", "b"))
        );
    }

    #[test]
    fn missing_prior_failed_attach_and_intentional_exits_never_recover() {
        let mut history = ReconnectHistory::default();
        assert!(history
            .recover(std::path::Path::new("a"), true, |d| Some(d.clone()))
            .is_none());
        history.attached(destination("a", "a"), false, registered);
        history.attached(destination("b", "b"), false, registered);
        assert!(history
            .recover(std::path::Path::new("b"), false, |d| Some(d.clone()))
            .is_none());
        history.intent.intentional.store(true, Ordering::SeqCst);
        assert!(history
            .recover(std::path::Path::new("b"), true, |d| Some(d.clone()))
            .is_none());
    }

    #[test]
    fn history_is_bounded_and_repeated_visits_move_to_mru() {
        let mut history = ReconnectHistory::default();
        for n in 0..30 {
            history.attached(
                destination(&n.to_string(), &n.to_string()),
                false,
                registered,
            );
        }
        assert_eq!(history.sessions.len(), SESSION_HISTORY_LIMIT);
        history.attached(destination("12", "12"), false, registered);
        assert_eq!(
            history.recover(std::path::Path::new("other"), true, |d| Some(d.clone())),
            Some(destination("12", "12"))
        );
        assert_eq!(history.sessions.len(), SESSION_HISTORY_LIMIT);
    }
}
