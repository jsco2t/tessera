//! Existing-index access without initialization, migration or saved-session policy.

use rusqlite::{params, Connection, OpenFlags};
use std::{fmt, path::Path, str::FromStr, time::Duration};

#[derive(Clone, Copy)]
pub(crate) enum Access {
    ReadOnly,
    ReadWrite,
}

/// The predicate is persisted before deletion and reused after interruption.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RetirementSelector {
    Registered,
    Legacy,
    OrphanBefore(i64),
}

impl fmt::Display for RetirementSelector {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Registered => output.write_str("registered"),
            Self::Legacy => output.write_str("legacy"),
            Self::OrphanBefore(cutoff) => write!(output, "orphan-before:{cutoff}"),
        }
    }
}

impl FromStr for RetirementSelector {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "registered" => Ok(Self::Registered),
            "legacy" => Ok(Self::Legacy),
            _ => value
                .strip_prefix("orphan-before:")
                .and_then(|cutoff| cutoff.parse().ok())
                .map(Self::OrphanBefore)
                .ok_or("invalid staged session index selector"),
        }
    }
}

pub(crate) fn has_id_column(connection: &Connection) -> rusqlite::Result<bool> {
    connection
        .prepare("SELECT 1 FROM pragma_table_info('sessions') WHERE name = 'id'")?
        .exists([])
}

pub(crate) fn delete_registered_id(connection: &Connection, id: &str) -> rusqlite::Result<usize> {
    connection.execute("DELETE FROM sessions WHERE id=?1", [id])
}

pub(crate) struct ExistingIndex {
    connection: Connection,
    has_ids: bool,
}

impl ExistingIndex {
    pub(crate) fn open(path: &Path, access: Access, timeout: Duration) -> rusqlite::Result<Self> {
        let flags = match access {
            Access::ReadOnly => OpenFlags::SQLITE_OPEN_READ_ONLY,
            Access::ReadWrite => OpenFlags::SQLITE_OPEN_READ_WRITE,
        };
        let connection = Connection::open_with_flags(path, flags)?;
        connection.busy_timeout(timeout)?;
        let has_ids = has_id_column(&connection)?;
        Ok(Self {
            connection,
            has_ids,
        })
    }

    pub(crate) fn retirement_selector(&self, id: &str) -> rusqlite::Result<RetirementSelector> {
        let registered: bool = self.has_ids
            && self.connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1)",
                [id],
                |row| row.get(0),
            )?;
        Ok(if registered {
            RetirementSelector::Registered
        } else {
            RetirementSelector::Legacy
        })
    }

    pub(crate) fn retire(&self, id: &str, selector: RetirementSelector) -> rusqlite::Result<usize> {
        match (selector, self.has_ids) {
            (RetirementSelector::Registered, true) => delete_registered_id(&self.connection, id),
            (RetirementSelector::Registered, false) => Ok(0),
            (RetirementSelector::Legacy, true) => self
                .connection
                .execute("DELETE FROM sessions WHERE name=?1 AND id IS NULL", [id]),
            (RetirementSelector::Legacy, false) => self
                .connection
                .execute("DELETE FROM sessions WHERE name=?1", [id]),
            (RetirementSelector::OrphanBefore(cutoff), has_ids) => {
                let statement = if has_ids {
                    "DELETE FROM sessions WHERE last_used_at < ?2
                     AND (id=?1 OR (id IS NULL AND name=?1))"
                } else {
                    "DELETE FROM sessions WHERE name=?1 AND last_used_at < ?2"
                };
                self.connection.execute(statement, params![id, cutoff])
            },
        }
    }

    pub(crate) fn identities(&self, only_id: Option<&str>) -> rusqlite::Result<Vec<(String, i64)>> {
        let sql = match (self.has_ids, only_id.is_some()) {
            (true, true) => "SELECT COALESCE(id, name), last_used_at FROM sessions WHERE id=?1 OR (id IS NULL AND name=?1)",
            (true, false) => "SELECT COALESCE(id, name), last_used_at FROM sessions",
            (false, true) => "SELECT name, last_used_at FROM sessions WHERE name=?1",
            (false, false) => "SELECT name, last_used_at FROM sessions",
        };
        let mut statement = self.connection.prepare(sql)?;
        let rows = statement.query_map(rusqlite::params_from_iter(only_id), |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        rows.collect()
    }

    pub(crate) fn ids_before(&self, cutoff: i64) -> rusqlite::Result<Vec<String>> {
        let sql = if self.has_ids {
            "SELECT COALESCE(id, name) FROM sessions WHERE last_used_at < ?1"
        } else {
            "SELECT name FROM sessions WHERE last_used_at < ?1"
        };
        let mut statement = self.connection.prepare(sql)?;
        let rows = statement.query_map([cutoff], |row| row.get(0))?;
        rows.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_retirement_selectors_keep_their_existing_format_and_reject_unknowns() {
        for (text, selector) in [
            ("registered", RetirementSelector::Registered),
            ("legacy", RetirementSelector::Legacy),
            ("orphan-before:10", RetirementSelector::OrphanBefore(10)),
            ("orphan-before:-1", RetirementSelector::OrphanBefore(-1)),
        ] {
            assert_eq!(text.parse::<RetirementSelector>(), Ok(selector));
            assert_eq!(selector.to_string(), text);
        }
        for text in [
            "",
            "unknown",
            "orphan-before:",
            "orphan-before:tomorrow",
            "registered\n",
        ] {
            assert!(text.parse::<RetirementSelector>().is_err(), "{text:?}");
        }
    }

    #[test]
    fn existing_index_access_does_not_create_or_allow_writes_through_read_only_connections() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("index.sqlite");
        for access in [Access::ReadOnly, Access::ReadWrite] {
            assert!(ExistingIndex::open(&path, access, Duration::ZERO).is_err());
            assert!(!path.exists());
        }
        let database = Connection::open(&path).unwrap();
        database.execute_batch("CREATE TABLE sessions (name TEXT, last_used_at INTEGER); INSERT INTO sessions VALUES ('legacy',1);").unwrap();
        let index = ExistingIndex::open(&path, Access::ReadOnly, Duration::ZERO).unwrap();
        assert!(index.retire("legacy", RetirementSelector::Legacy).is_err());
        assert_eq!(index.identities(None).unwrap(), [("legacy".into(), 1)]);
        assert!(!has_id_column(&database).unwrap());
    }
}
