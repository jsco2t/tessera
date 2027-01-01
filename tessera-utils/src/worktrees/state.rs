//! Durable worktree checkpoints and the operations each checkpoint permits.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Unknown checkpoints remain visible but never grant permission to change custody.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum WorktreeState {
    Planned,
    Reserved,
    ReservationFailed,
    Materializing,
    MaterializationFailed,
    Materialized,
    Ready,
    RemovingGit,
    RemovalFailed,
    RemovedGit,
    Removed,
    Unknown(String),
}

impl Default for WorktreeState {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}

impl WorktreeState {
    /// The persisted spelling is also the diagnostic/UI label.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Planned => "planned",
            Self::Reserved => "reserved",
            Self::ReservationFailed => "reservation-failed",
            Self::Materializing => "materializing",
            Self::MaterializationFailed => "materialization-failed",
            Self::Materialized => "materialized",
            Self::Ready => "ready",
            Self::RemovingGit => "removing-git",
            Self::RemovalFailed => "removal-failed",
            Self::RemovedGit => "removed-git",
            Self::Removed => "removed",
            Self::Unknown(value) => value,
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }

    /// Completed records alone may be hidden and compacted as removal history.
    pub fn is_removed(&self) -> bool {
        matches!(self, Self::Removed)
    }

    /// Git removal was durably checkpointed; only session-data release remains.
    pub fn can_release_session(&self) -> bool {
        matches!(self, Self::RemovedGit)
    }

    pub fn can_retry_cleanup(&self) -> bool {
        matches!(
            self,
            Self::Planned
                | Self::Reserved
                | Self::ReservationFailed
                | Self::MaterializationFailed
                | Self::Materialized
                | Self::Ready
                | Self::RemovalFailed
        )
    }

    pub fn is_before_git(&self) -> bool {
        matches!(
            self,
            Self::Planned | Self::Reserved | Self::ReservationFailed
        )
    }
}

impl From<String> for WorktreeState {
    fn from(value: String) -> Self {
        match value.as_str() {
            "planned" => Self::Planned,
            "reserved" => Self::Reserved,
            "reservation-failed" => Self::ReservationFailed,
            "materializing" => Self::Materializing,
            "materialization-failed" => Self::MaterializationFailed,
            "materialized" => Self::Materialized,
            "ready" => Self::Ready,
            "removing-git" => Self::RemovingGit,
            "removal-failed" => Self::RemovalFailed,
            "removed-git" => Self::RemovedGit,
            "removed" => Self::Removed,
            _ => Self::Unknown(value),
        }
    }
}

impl From<&str> for WorktreeState {
    fn from(value: &str) -> Self {
        value.to_owned().into()
    }
}

impl From<WorktreeState> for String {
    fn from(value: WorktreeState) -> Self {
        match value {
            WorktreeState::Unknown(value) => value,
            state => state.as_str().to_owned(),
        }
    }
}

impl fmt::Display for WorktreeState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_states_keep_their_spelling_and_exact_capabilities() {
        use WorktreeState::*;
        // ready, checked cleanup, pre-Git handling, session release, history
        for (text, state, capabilities) in [
            ("planned", Planned, (false, true, true, false, false)),
            ("reserved", Reserved, (false, true, true, false, false)),
            (
                "reservation-failed",
                ReservationFailed,
                (false, true, true, false, false),
            ),
            (
                "materializing",
                Materializing,
                (false, false, false, false, false),
            ),
            (
                "materialization-failed",
                MaterializationFailed,
                (false, true, false, false, false),
            ),
            (
                "materialized",
                Materialized,
                (false, true, false, false, false),
            ),
            ("ready", Ready, (true, true, false, false, false)),
            (
                "removing-git",
                RemovingGit,
                (false, false, false, false, false),
            ),
            (
                "removal-failed",
                RemovalFailed,
                (false, true, false, false, false),
            ),
            (
                "removed-git",
                RemovedGit,
                (false, false, false, true, false),
            ),
            ("removed", Removed, (false, false, false, false, true)),
            (
                "future-checkpoint-v2",
                Unknown("future-checkpoint-v2".into()),
                (false, false, false, false, false),
            ),
            (
                "",
                WorktreeState::default(),
                (false, false, false, false, false),
            ),
        ] {
            let encoded = serde_json::to_string(text).unwrap();
            assert_eq!(
                serde_json::from_str::<WorktreeState>(&encoded).unwrap(),
                state
            );
            assert_eq!(serde_json::to_string(&state).unwrap(), encoded);
            assert_eq!(state.to_string(), text);
            assert_eq!(
                (
                    state.is_ready(),
                    state.can_retry_cleanup(),
                    state.is_before_git(),
                    state.can_release_session(),
                    state.is_removed()
                ),
                capabilities,
                "capabilities for {text}",
            );
        }
    }
}
