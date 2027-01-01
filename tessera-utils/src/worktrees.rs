//! Owned Git worktrees associated with immutable Tessera session identities.
//!
//! Intent is committed before Git effects. Creation, runtime and removal share a
//! persistent OS lease. Managed IDs and legacy lease markers fence stale starts
//! after completed removal records are compacted.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

mod git_process;
mod state;
use git_process::GitControl;
pub use state::WorktreeState;

pub const WORKTREE_STARTUP_READY: &[u8] = b"ready\n";
const REMOVED_HISTORY_LIMIT: usize = 100;
const MANAGED_ID_PREFIX: &str = "w-";

fn new_managed_id() -> String {
    let uuid = uuid::Uuid::new_v4();
    // The last seven UUID bytes contain only random bits. Unpadded base64
    // encodes them in ten characters, leaving room for the namespace prefix.
    format!(
        "{MANAGED_ID_PREFIX}{}",
        URL_SAFE_NO_PAD.encode(&uuid.as_bytes()[9..])
    )
}

pub(crate) fn is_reserved_managed_id(id: &str) -> bool {
    id.len() == crate::consts::SESSION_ID_LENGTH
        && id.strip_prefix(MANAGED_ID_PREFIX).is_some_and(|suffix| {
            // Seven bytes leave only two data bits in the final base64 symbol.
            matches!(suffix.as_bytes().last(), Some(b'A' | b'Q' | b'g' | b'w'))
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
}

/// Same-host monotonic cutoff passed to an explicitly started worktree server.
#[derive(Clone, Copy)]
pub struct WorktreeHandoffDeadline(pub u64);

impl WorktreeHandoffDeadline {
    pub fn start() -> io::Result<Self> {
        Ok(Self(handoff_clock_millis()?.saturating_add(5_000)))
    }

    pub fn remaining(self) -> io::Result<Duration> {
        match self.0.checked_sub(handoff_clock_millis()?) {
            Some(millis) if millis > 0 => Ok(Duration::from_millis(millis)),
            _ => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Worktree handoff timed out",
            )),
        }
    }

    /// End Git work before the client can terminate its server child.
    pub fn git_deadline(self) -> io::Result<Instant> {
        let remaining = self.remaining()?;
        let budget = remaining
            .checked_sub(Duration::from_millis(250))
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "Worktree handoff timed out"))?;
        Ok(Instant::now() + budget)
    }
}

#[cfg(unix)]
fn handoff_clock_millis() -> io::Result<u64> {
    let mut elapsed = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: elapsed is writable for the duration of clock_gettime.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut elapsed) } == 0 {
        Ok((elapsed.tv_sec as u64) * 1_000 + (elapsed.tv_nsec as u64) / 1_000_000)
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn handoff_clock_millis() -> io::Result<u64> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    // SAFETY: GetTickCount64 has no arguments or caller-owned state.
    Ok(unsafe { GetTickCount64() })
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WorktreeSession {
    pub session_id: String,
    pub parent_id: String,
    pub name: String,
    pub parent_name: String,
    pub branch: String,
    pub path: PathBuf,
    /// Canonical custom checkout parent. Legacy checkouts use the custody root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_parent: Option<PathBuf>,
    pub common_dir: PathBuf,
    pub admin_dir: PathBuf,
    pub base_commit: String,
    pub state: WorktreeState,
    /// Identity of an empty directory reserved before Git starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_reservation: Option<CheckoutReservation>,
    /// Advisory access to the checkout when listing worktrees.
    #[serde(skip)]
    pub checkout_problem: Option<String>,
    /// Current index names are advisory display data, never durable ownership.
    #[serde(skip)]
    pub registered_name: Option<String>,
    #[serde(skip)]
    pub registered_parent_name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CheckoutReservation {
    device: u64,
    inode: u64,
    change_time: i64,
    change_time_nsec: i64,
}

pub struct WorktreeCreation<'a> {
    pub cwd: &'a Path,
    pub parent_id: &'a str,
    pub parent_name: &'a str,
    pub branch: &'a str,
    pub directory: Option<&'a str>,
}

/// Explicit unlock also releases fork-inherited copies of the same open file
/// description; relying on close alone can retain a lease until a child execs.
struct WorktreeLease(File);
impl Drop for WorktreeLease {
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            log::error!("Could not release worktree lease: {}", error);
        }
    }
}

/// The verified checkout and the lease a running session must retain.
pub struct LeasedWorktree {
    checkout: PathBuf,
    _lease: WorktreeLease,
}

impl LeasedWorktree {
    pub fn checkout(&self) -> &Path {
        &self.checkout
    }
}

pub fn related_worktrees(records: Vec<WorktreeSession>, source_id: &str) -> Vec<WorktreeSession> {
    let mut root = source_id.to_owned();
    let mut seen = std::collections::BTreeSet::new();
    while seen.insert(root.clone()) {
        let Some(parent) = records.iter().find(|record| record.session_id == root) else {
            break;
        };
        root = parent.parent_id.clone();
    }
    let mut family = std::collections::BTreeSet::from([root]);
    loop {
        let previous = family.len();
        for record in &records {
            if family.contains(&record.parent_id) {
                family.insert(record.session_id.clone());
            }
        }
        if family.len() == previous {
            break;
        }
    }
    records
        .into_iter()
        .filter(|r| !r.state.is_removed() && family.contains(&r.session_id))
        .collect()
}

pub struct WorktreeStore {
    root: PathBuf,
    conn: Connection,
}

type Result<T> = std::result::Result<T, String>;
fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn path_present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("Cannot inspect {}: {error}", path.display())),
    }
}

#[cfg(unix)]
fn protected_checkout_directory(directory: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    let owner = nix::unistd::geteuid().as_raw();
    directory.is_dir()
        && (directory.uid() == 0 || directory.uid() == owner)
        && (directory.mode() & 0o022 == 0 || directory.mode() & 0o1000 != 0)
}

#[cfg(unix)]
fn verify_private_checkout_parent(parent: &Path) -> Result<()> {
    let ancestors: Vec<_> = parent.ancestors().collect();
    for ancestor in ancestors.into_iter().rev() {
        match fs::symlink_metadata(ancestor) {
            Ok(directory) if protected_checkout_directory(&directory) => {},
            // The remaining components may still have to be created, or may
            // have been removed along with a checkout before cleanup.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            _ => {
                return Err(format!(
                    "Cannot use worktree_dir {}: {} must be protected against replacement by other users. Choose a private directory or a sticky shared directory.",
                    parent.display(),
                    ancestor.display(),
                ));
            },
        }
    }
    Ok(())
}

#[cfg(unix)]
fn create_checkout_parent(path: &Path) -> std::io::Result<()> {
    use nix::errno::Errno;
    use nix::fcntl::{open, openat, OFlag};
    use nix::sys::stat::{mkdirat, Mode};

    let flags = OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let flags = flags | OFlag::O_PATH;
    #[cfg(target_vendor = "apple")]
    let flags = flags | OFlag::from_bits_retain(libc::O_SEARCH);
    let private_mode = Mode::S_IRWXU;
    let mut directory = File::from(open(Path::new("/"), flags, Mode::empty())?);
    for component in path.components() {
        let name = match component {
            Component::RootDir => continue,
            Component::Normal(name) => name,
            _ => return Err(std::io::ErrorKind::InvalidInput.into()),
        };
        let child = match openat(&directory, name, flags, Mode::empty()) {
            Err(Errno::ENOENT) => {
                match mkdirat(&directory, name, private_mode) {
                    Ok(()) | Err(Errno::EEXIST) => {},
                    Err(error) => return Err(error.into()),
                }
                openat(&directory, name, flags, Mode::empty())?
            },
            result => result?,
        };
        directory = File::from(child);
        if !protected_checkout_directory(&directory.metadata()?) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "a checkout parent must be protected against replacement by other users",
            ));
        }
    }
    Ok(())
}

fn checkout_directory_metadata(path: &Path) -> Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        format!(
            "Cannot access worktree checkout {}: {error}",
            path.display()
        )
    })?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("Worktree path was replaced. Inspect it manually before retrying.".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("Worktree path was replaced by a reparse point. Inspect it manually before retrying.".into());
        }
    }
    Ok(metadata)
}

fn open_checkout_directory(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path)
}

impl CheckoutReservation {
    fn same_directory(self, other: Self) -> bool {
        (self.device, self.inode) == (other.device, other.inode)
    }

    #[cfg(unix)]
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            change_time: metadata.ctime(),
            change_time_nsec: metadata.ctime_nsec(),
        }
    }

    fn at_path(path: &Path) -> Result<Self> {
        // Check the leaf type without following it, even if another directory
        // with the same name happens to exist.
        let metadata = fs::symlink_metadata(path).map_err(error)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err("The checkout reservation was replaced. Inspect it manually.".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.uid() != nix::unistd::geteuid().as_raw() {
                return Err(
                    "The checkout reservation changed ownership. Inspect it manually.".into(),
                );
            }
            Ok(Self::from_metadata(&metadata))
        }
        #[cfg(not(unix))]
        Self::from_file(&open_checkout_directory(path).map_err(error)?)
    }

    fn from_file(file: &File) -> Result<Self> {
        #[cfg(unix)]
        {
            let metadata = file.metadata().map_err(error)?;
            Ok(Self::from_metadata(&metadata))
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                GetFileInformationByHandle, FILE_ATTRIBUTE_REPARSE_POINT,
            };
            let mut info = std::mem::MaybeUninit::uninit();
            // SAFETY: The handle is valid and the function initializes info on success.
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
                return Err(error(std::io::Error::last_os_error()));
            }
            let info = unsafe { info.assume_init() };
            if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err("The checkout reservation was replaced by a reparse point.".into());
            }
            Ok(Self {
                device: u64::from(info.dwVolumeSerialNumber),
                inode: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
                change_time: (i64::from(info.ftCreationTime.dwHighDateTime) << 32)
                    | i64::from(info.ftCreationTime.dwLowDateTime),
                change_time_nsec: 0,
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = file;
            Err("This platform cannot verify the identity of a checkout reservation.".into())
        }
    }
}

fn verify_checkout_parent(parent: &Path, common_dir: &Path) -> Result<()> {
    if parent.starts_with(common_dir) {
        return Err("Set worktree_dir to a path outside the Git metadata directory.".into());
    }
    #[cfg(unix)]
    verify_private_checkout_parent(parent)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

        let ancestors: Vec<_> = parent.ancestors().collect();
        for ancestor in ancestors.into_iter().rev() {
            match fs::symlink_metadata(ancestor) {
                Ok(directory)
                    if directory.is_dir()
                        && directory.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 => {},
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                _ => {
                    return Err(format!(
                        "Cannot use worktree_dir {}: {} must be an ordinary directory.",
                        parent.display(),
                        ancestor.display(),
                    ));
                },
            }
        }
    }
    Ok(())
}

fn configured_checkout_parent(cwd: &Path, common_dir: &Path, expression: &str) -> Result<PathBuf> {
    let expanded = shellexpand::full(expression)
        .map_err(|error| format!("Cannot expand the worktree_dir setting: {error}"))?;
    let directory = Path::new(expanded.as_ref());
    if directory.as_os_str().is_empty() || directory.starts_with("~") {
        return Err("Set worktree_dir to a nonempty directory and ensure the home directory is available when using ~.".into());
    }
    let directory = cwd.join(directory);
    let prepare_error = |error| format!("Cannot use worktree_dir {}: {error}", directory.display());
    let absolute = std::path::absolute(&directory).map_err(prepare_error)?;
    // Resolve existing symlinks before making directories. The final parent
    // may not exist yet, including when a symlink points into Git metadata.
    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::RootDir => {
                resolved.push(component);
                resolved = fs::canonicalize(&resolved).map_err(prepare_error)?;
            },
            Component::ParentDir => {
                resolved.pop();
            },
            Component::Normal(name) => {
                resolved.push(name);
                match fs::canonicalize(&resolved) {
                    Ok(path) if path.is_dir() => resolved = path,
                    Ok(_) => return Err(prepare_error(std::io::ErrorKind::NotADirectory.into())),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
                    Err(error) => return Err(prepare_error(error)),
                }
            },
            _ => resolved.push(component),
        }
    }
    verify_checkout_parent(&resolved, common_dir)?;
    #[cfg(unix)]
    create_checkout_parent(&resolved).map_err(prepare_error)?;
    #[cfg(not(unix))]
    fs::create_dir_all(&resolved).map_err(prepare_error)?;
    let canonical = fs::canonicalize(&resolved).map_err(prepare_error)?;
    if canonical != resolved {
        return Err(prepare_error(std::io::Error::other(
            "the checkout parent changed while it was being prepared",
        )));
    }
    verify_checkout_parent(&canonical, common_dir)?;
    if canonical.to_str().is_none() {
        return Err("The expanded worktree_dir path must be valid UTF-8.".into());
    }
    Ok(canonical)
}

impl WorktreeStore {
    fn default_root() -> PathBuf {
        let socket_override = crate::envs::get_socket_dir().ok();
        let namespace = crate::session_index::index_file_name(
            socket_override
                .as_deref()
                .map(Path::new)
                .unwrap_or_else(|| Path::new("")),
            socket_override.is_some(),
        );
        let namespace = Path::new(&namespace).file_stem().unwrap_or_default();
        crate::home::xdg_data_dir()
            .join("worktrees")
            .join(namespace)
    }
    pub fn runtime_lease_default(id: &str) -> Result<Option<LeasedWorktree>> {
        let root = Self::default_root();
        Self::runtime_lease_at_with(&root, &root.join("custody.sqlite"), id, None, true)
    }

    pub fn runtime_lease_until(id: &str, deadline: Instant) -> Result<LeasedWorktree> {
        let root = Self::default_root();
        Self::runtime_lease_at_with(
            &root,
            &root.join("custody.sqlite"),
            id,
            Some(deadline),
            false,
        )?
        .ok_or_else(|| "Missing worktree custody record".to_owned())
    }

    /// Recognize reserved worktree endpoints without opening or leasing a checkout.
    pub fn has_managed_identity_default(id: &str) -> Result<bool> {
        if !crate::data::session_management_id_is_valid(id) {
            return Ok(false);
        }
        let root = Self::default_root();
        match fs::symlink_metadata(root.join("leases").join(id)) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Self::missing_lease_is_managed(&root.join("custody.sqlite"), id, true)
            },
            Err(error) => Err(error.to_string()),
        }
    }

    fn missing_lease_is_managed(index: &Path, id: &str, allow_legacy_layout: bool) -> Result<bool> {
        if Self::durable_custody_contains(index, id)? {
            return Ok(true);
        }
        // Ordinary pre-ID sessions used their name as the cache key. A
        // compacted worktree has already released its saved layout and index.
        Ok(is_reserved_managed_id(id)
            && !(allow_legacy_layout
                && fs::symlink_metadata(crate::consts::session_layout_cache_file_name(id))
                    .is_ok_and(|metadata| metadata.is_file())))
    }

    fn durable_custody_contains(index: &Path, id: &str) -> Result<bool> {
        if !index.try_exists().map_err(error)? {
            return Ok(false);
        }
        let connection = Connection::open_with_flags(index, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| format!("Cannot determine worktree custody: {e}. Inspect the durable custody database before restarting."))?;
        let has_table: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='managed_worktrees')",
                [],
                |row| row.get(0),
            )
            .map_err(error)?;
        if !has_table {
            return Ok(false);
        }
        connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM managed_worktrees WHERE id=?1)",
                [id],
                |row| row.get(0),
            )
            .map_err(error)
    }

    #[cfg(test)]
    fn runtime_lease_at(root: &Path, index: &Path, id: &str) -> Result<Option<LeasedWorktree>> {
        Self::runtime_lease_at_with(root, index, id, None, false)
    }

    fn runtime_lease_at_with(
        root: &Path,
        index: &Path,
        id: &str,
        deadline: Option<Instant>,
        allow_legacy_layout: bool,
    ) -> Result<Option<LeasedWorktree>> {
        if !crate::data::session_management_id_is_valid(id) {
            // Managed IDs are generated safe components; legacy ordinary
            // sessions retain their existing name-based startup fallback.
            return Ok(None);
        }
        match fs::symlink_metadata(root.join("leases").join(id)) {
            Err(marker_error) if marker_error.kind() == std::io::ErrorKind::NotFound => {
                if !Self::missing_lease_is_managed(index, id, allow_legacy_layout)? {
                    return Ok(None);
                }
                return Err("Managed worktree lease marker is missing. Stop the affected session and inspect its durable custody/resources manually; startup and removal remain blocked instead of replacing a possibly live lock.".into());
            },
            Err(error) => return Err(error.to_string()),
            Ok(marker) if !marker.is_file() || marker.file_type().is_symlink() => {
                return Err(
                    "Worktree custody marker changed; inspect session storage before restarting."
                        .into(),
                );
            },
            Ok(_) => {},
        }
        let store = Self::with_paths(root, index)?;
        if store.get(id)?.is_none() {
            return Err("Worktree custody metadata is missing. Inspect session storage before restarting this managed checkout.".into());
        }
        store.runtime_lease_with(id, deadline)
    }

    pub fn open_default() -> Result<Self> {
        let root = Self::default_root();
        Self::with_paths(&root, &root.join("custody.sqlite"))
    }

    /// A disposable independent store, also useful for embedded distributions.
    pub fn open(root: &Path) -> Result<Self> {
        Self::with_paths(root, &root.join("worktrees.sqlite"))
    }

    fn with_paths(root: &Path, index: &Path) -> Result<Self> {
        crate::consts::prepare_private_dir(root).map_err(error)?;
        let root = fs::canonicalize(root).map_err(error)?;
        let conn = Connection::open(index).map_err(error)?;
        conn.busy_timeout(Duration::from_secs(2)).map_err(error)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS managed_worktrees (id TEXT PRIMARY KEY, record TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS managed_worktree_removals (
                 sequence INTEGER PRIMARY KEY,
                 id TEXT NOT NULL UNIQUE
             );",
        )
        .map_err(error)?;
        Ok(Self { root, conn })
    }

    fn save(&self, record: &WorktreeSession) -> Result<()> {
        if !record.state.is_removed() {
            return Self::save_record(&self.conn, record);
        }
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)
            .map_err(error)?;
        Self::save_record(&transaction, record)?;
        transaction
            .execute(
                "INSERT OR IGNORE INTO managed_worktree_removals(id) VALUES (?1)",
                [&record.session_id],
            )
            .map_err(error)?;
        transaction.commit().map_err(error)
    }

    fn save_record(connection: &Connection, record: &WorktreeSession) -> Result<()> {
        // A concurrent compaction can reconnect this record to its remaining
        // family while the operation is using an older snapshot of the record.
        connection
            .execute(
                "INSERT INTO managed_worktrees(id, record) VALUES (?1, ?2)
                 ON CONFLICT(id) DO UPDATE SET record = json_set(excluded.record,
                     '$.parent_id', json_extract(managed_worktrees.record, '$.parent_id'),
                     '$.parent_name', json_extract(managed_worktrees.record, '$.parent_name'))",
                params![
                    record.session_id,
                    serde_json::to_string(record).map_err(error)?
                ],
            )
            .map_err(error)?;
        Ok(())
    }

    /// Compact completed removals only. Use a background thread because an
    /// existing store may have a backlog, and its leases and database are shared.
    pub fn compact_default_removed_history() -> Result<usize> {
        let root = Self::default_root();
        let index = root.join("custody.sqlite");
        if !index.try_exists().map_err(error)? {
            return Ok(0);
        }
        Self::with_paths(&root, &index)?.compact_removed_history_with_limit(REMOVED_HISTORY_LIMIT)
    }

    fn compact_removed_history_with_limit(&self, retain: usize) -> Result<usize> {
        let victims = {
            // Pre-upgrade rows have no completion order. Keep them behind
            // tracked completions and use their old insertion order as a tie-breaker.
            let mut statement = self
                .conn
                .prepare(
                    "SELECT w.id FROM managed_worktrees w
                     LEFT JOIN managed_worktree_removals r ON w.id = r.id
                     WHERE json_extract(w.record, '$.state') = ?2
                       AND json_extract(w.record, '$.session_id') = w.id
                     ORDER BY r.sequence DESC, w.rowid DESC LIMIT -1 OFFSET ?1",
                )
                .map_err(error)?;
            let rows = statement
                .query_map(
                    params![retain as i64, WorktreeState::Removed.as_str()],
                    |row| row.get::<_, String>(0),
                )
                .map_err(error)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(error)?
        };
        let mut removed = 0;
        for id in victims.into_iter().rev() {
            removed += usize::from(self.reap_removed_record(&id, retain)?);
        }
        Ok(removed)
    }

    fn reap_removed_record(&self, id: &str, retain: usize) -> Result<bool> {
        if !crate::data::session_management_id_is_valid(id) {
            return Ok(false);
        }
        let reserved = is_reserved_managed_id(id);
        let marker = self.root.join("leases").join(id);
        let lease = match fs::symlink_metadata(&marker) {
            Ok(_) => self.lease(id).map(Some),
            Err(err) if err.kind() == io::ErrorKind::NotFound && reserved => Ok(None),
            Err(err) if err.kind() == io::ErrorKind::NotFound => self.new_lease(id).map(Some),
            Err(err) => Err(error(err)),
        };
        let lease = match lease {
            Ok(lease) => lease,
            Err(error) => {
                log::debug!("Worktree history cleanup skipped {id}: {error}");
                return Ok(false);
            },
        };

        // Use the same lease-then-SQL order as creation and removal, and
        // release the database between victims so other operations can progress.
        let transaction = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)
            .map_err(error)?;
        let candidate: Option<(String, String)> = transaction
            .query_row(
                "SELECT json_extract(record, '$.parent_id'), json_extract(record, '$.parent_name')
                 FROM managed_worktrees WHERE id = ?1
                   AND json_extract(record, '$.session_id') = ?1
                   AND json_extract(record, '$.state') = ?3
                   AND EXISTS(
                       SELECT 1 FROM managed_worktrees history
                       WHERE json_extract(history.record, '$.state') = ?3
                         AND json_extract(history.record, '$.session_id') = history.id
                       LIMIT 1 OFFSET ?2
                   )",
                params![id, retain as i64, WorktreeState::Removed.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(error)?;
        let Some((parent_id, parent_name)) = candidate.filter(|(parent, _)| parent != id) else {
            return Ok(false);
        };
        // The reserved namespace rejects stale starts without a marker.
        // Unlink first so a failed unlink leaves this victim eligible for a retry.
        if reserved && lease.is_some() {
            if let Err(error) = fs::remove_file(&marker) {
                log::debug!("Worktree history cleanup could not unlink {id}: {error}");
                return Ok(false);
            }
        }

        transaction
            .execute(
                "UPDATE managed_worktrees SET record = json_set(record,
                     '$.parent_id', ?2, '$.parent_name', ?3)
                 WHERE id <> ?1 AND json_extract(record, '$.parent_id') = ?1",
                params![id, parent_id, parent_name],
            )
            .map_err(error)?;
        transaction
            .execute("DELETE FROM managed_worktrees WHERE id = ?1", [id])
            .map_err(error)?;
        transaction
            .execute("DELETE FROM managed_worktree_removals WHERE id = ?1", [id])
            .map_err(error)?;
        transaction.commit().map_err(error)?;
        Ok(true)
    }

    pub fn get(&self, id: &str) -> Result<Option<WorktreeSession>> {
        let record: Option<String> = self
            .conn
            .query_row(
                "SELECT record FROM managed_worktrees WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()
            .map_err(error)?;
        record
            .map(|s| serde_json::from_str(&s).map_err(error))
            .transpose()
    }

    pub fn list(&self) -> Result<Vec<WorktreeSession>> {
        let mut records = self.custody_records()?;
        records.retain(|record| !record.state.is_removed());
        Ok(records)
    }

    pub fn list_related(&self, source_id: &str) -> Result<Vec<WorktreeSession>> {
        // A removed worktree still connects its descendants to their family.
        Ok(related_worktrees(self.custody_records()?, source_id))
    }

    pub fn list_related_with_checkout_access(
        &self,
        source_id: &str,
    ) -> Result<Vec<WorktreeSession>> {
        let mut records = self.list_related(source_id)?;
        for record in &mut records {
            if record.state.is_ready() {
                // Only probe filesystem access here. Opening or removing must
                // still check Git registration and leases under their own rules.
                record.checkout_problem = self.verify_checkout_access(record).err();
            }
        }
        Ok(records)
    }

    fn custody_records(&self) -> Result<Vec<WorktreeSession>> {
        let mut statement = self
            .conn
            .prepare("SELECT record FROM managed_worktrees ORDER BY id")
            .map_err(error)?;
        let rows = statement
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(error)?;
        let mut records = vec![];
        for row in rows {
            let record: WorktreeSession =
                serde_json::from_str(&row.map_err(error)?).map_err(error)?;
            records.push(record);
        }
        Ok(records)
    }

    pub fn update_display_names(&self, id: &str, name: &str, parent_name: &str) -> Result<()> {
        self.update_display_names_with_parent(id, name, parent_name, None)
    }

    pub fn refresh_display_names(&self, snapshot: &WorktreeSession) -> Result<()> {
        self.update_display_names_with_parent(
            &snapshot.session_id,
            &snapshot.name,
            &snapshot.parent_name,
            Some(&snapshot.parent_id),
        )
    }

    fn update_display_names_with_parent(
        &self,
        id: &str,
        name: &str,
        parent_name: &str,
        parent: Option<&str>,
    ) -> Result<()> {
        let changed: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM managed_worktrees WHERE id=?1
             AND (?4 IS NULL OR json_extract(record,'$.parent_id') = ?4)
             AND (json_extract(record,'$.name') IS NOT ?2
                  OR json_extract(record,'$.parent_name') IS NOT ?3))",
                params![id, name, parent_name, parent],
                |row| row.get(0),
            )
            .map_err(error)?;
        if !changed {
            return Ok(());
        }
        self.conn.execute(
            "UPDATE managed_worktrees SET record=json_set(record,'$.name',?2,'$.parent_name',?3)
             WHERE id=?1 AND (?4 IS NULL OR json_extract(record,'$.parent_id') = ?4)",
            params![id, name, parent_name, parent],
        ).map_err(error)?;
        Ok(())
    }
    pub fn ready_for_open(&self, id: &str) -> Result<WorktreeSession> {
        self.ready_for_open_with(id, |record| self.verify_checkout(record))
    }

    /// Recheck the managed checkout with a deadline for Git queries.
    pub fn ready_for_open_until(&self, id: &str, deadline: Instant) -> Result<WorktreeSession> {
        self.ready_for_open_with(id, |record| self.verify_checkout_until(record, deadline))
    }

    fn ready_for_open_with(
        &self,
        id: &str,
        verify: impl FnOnce(&WorktreeSession) -> Result<()>,
    ) -> Result<WorktreeSession> {
        let record = self.get(id)?.ok_or(
            "This session has no owned worktree. Use n in the worktree navigator to create one."
                .to_owned(),
        )?;
        if !record.state.is_ready() {
            return Err(format!("Worktree is {}. Inspect its recorded state and recovery guidance before opening it.",record.state));
        }
        verify(&record)?;
        Ok(record)
    }

    /// Coordinate identity restoration with durable teardown disposition.
    /// The restore callback reports whether it inserted a new index row.
    pub fn prepare_for_open_with(
        &self,
        id: &str,
        restore: impl FnOnce(&WorktreeSession) -> Result<(String, bool)>,
        rollback: impl FnOnce(&WorktreeSession) -> Result<()>,
    ) -> Result<WorktreeSession> {
        self.prepare_for_open_with_control(id, None, restore, rollback)
    }

    pub fn prepare_for_open_with_cancellable(
        &self,
        id: &str,
        cancelled: &AtomicBool,
        deadline: Instant,
        restore: impl FnOnce(&WorktreeSession) -> Result<(String, bool)>,
        rollback: impl FnOnce(&WorktreeSession) -> Result<()>,
    ) -> Result<WorktreeSession> {
        let control = GitControl {
            cancelled,
            deadline,
            operation: "opening",
        };
        self.prepare_for_open_with_control(id, Some(control), restore, rollback)
    }

    fn prepare_for_open_with_control(
        &self,
        id: &str,
        control: Option<GitControl<'_>>,
        restore: impl FnOnce(&WorktreeSession) -> Result<(String, bool)>,
        rollback: impl FnOnce(&WorktreeSession) -> Result<()>,
    ) -> Result<WorktreeSession> {
        let mut record = self.ready_for_open_with(id, |record| {
            self.verify_checkout_controlled(record, control)
        })?;
        if let Some(reason) = control.and_then(GitControl::stop_reason) {
            return Err(reason);
        }
        let (name, inserted) = restore(&record)?;
        record.name = name;
        if self
            .get(id)?
            .is_none_or(|current| !current.state.is_ready())
        {
            if inserted {
                rollback(&record)?;
            }
            return Err("This worktree was removed or changed while opening. Return to the navigator and refresh.".into());
        }
        record.registered_name = Some(record.name.clone());
        Ok(record)
    }

    fn lease(&self, id: &str) -> Result<WorktreeLease> {
        self.lock_lease(id, false)
    }
    fn new_lease(&self, id: &str) -> Result<WorktreeLease> {
        self.lock_lease(id, true)
    }
    fn lock_lease(&self, id: &str, fresh: bool) -> Result<WorktreeLease> {
        if !crate::data::session_management_id_is_valid(id) {
            return Err("Invalid worktree session identity".into());
        }
        let leases = self.root.join("leases");
        if fresh {
            fs::create_dir_all(&leases).map_err(error)?;
        }
        let path = leases.join(id);
        if !fresh {
            let marker=fs::symlink_metadata(&path).map_err(|e|format!("Managed worktree lease marker is missing or unreadable: {e}. Stop the session and inspect custody/resources manually; no marker is recreated and no cleanup is attempted."))?;
            if !marker.is_file() || marker.file_type().is_symlink() {
                return Err("Managed worktree lease marker changed. Inspect custody manually; nothing was removed.".into());
            }
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        if fresh {
            options.create_new(true);
        }
        let file=options.open(&path).map_err(|e|format!("Cannot open the existing worktree lease: {e}. Inspect custody manually; nothing was removed."))?;
        file.try_lock().map_err(|e|format!("This worktree session is still running or busy ({e}). Switch to its parent, stop the worktree session with Delete, then retry removal."))?;
        Ok(WorktreeLease(file))
    }

    /// Keep the returned lease until every session worker has drained and its
    /// socket is removed. Recheck state after acquiring the shared lease.
    pub fn runtime_lease(&self, id: &str) -> Result<Option<LeasedWorktree>> {
        self.runtime_lease_with(id, None)
    }

    fn runtime_lease_with(
        &self,
        id: &str,
        deadline: Option<Instant>,
    ) -> Result<Option<LeasedWorktree>> {
        if self.get(id)?.is_none() {
            return if is_reserved_managed_id(id) {
                Err("This managed worktree no longer has a custody record.".into())
            } else {
                Ok(None)
            };
        }
        let lease = self.lease(id)?;
        let record = self.get(id)?.ok_or("Missing worktree custody record")?;
        if !record.state.is_ready() {
            return Err(format!("Worktree session is {}. Open Git worktrees from Sessions to clean up or recreate this worktree.",record.state));
        }
        match deadline {
            Some(deadline) => self.verify_checkout_identity(&record, |args| {
                git_process::server_query_until(&record.path, args, deadline)
                    .map_err(|failure| failure.message)
            })?,
            None => self.verify_checkout(&record)?,
        }
        Ok(Some(LeasedWorktree {
            checkout: record.path,
            _lease: lease,
        }))
    }

    pub fn create(
        &self,
        cwd: &Path,
        parent_id: &str,
        parent_name: &str,
        branch: &str,
    ) -> Result<WorktreeSession> {
        self.create_with(cwd, parent_id, parent_name, branch, |_| Ok(()))
    }

    /// The callback reserves session index/cache context before the ready handoff.
    pub fn create_with(
        &self,
        cwd: &Path,
        parent_id: &str,
        parent_name: &str,
        branch: &str,
        reserve: impl FnOnce(&WorktreeSession) -> Result<()>,
    ) -> Result<WorktreeSession> {
        self.create_with_directory(cwd, parent_id, parent_name, branch, None, reserve)
    }

    /// Place a new checkout under the configured directory while retaining
    /// custody and leases in this store.
    pub fn create_with_directory(
        &self,
        cwd: &Path,
        parent_id: &str,
        parent_name: &str,
        branch: &str,
        directory: Option<&str>,
        reserve: impl FnOnce(&WorktreeSession) -> Result<()>,
    ) -> Result<WorktreeSession> {
        self.create_checkout(
            WorktreeCreation {
                cwd,
                parent_id,
                parent_name,
                branch,
                directory,
            },
            None,
            reserve,
        )
    }

    /// Create a checkout for a session thread that must drain requests on shutdown.
    /// Cancellation stops the active Git process and its attached subprocesses
    /// and retains uncertain custody for deliberate recovery. A hook that runs
    /// independently after Git exits owns the lifecycle of that work.
    pub fn create_with_directory_cancellable(
        &self,
        request: WorktreeCreation<'_>,
        cancelled: &AtomicBool,
        deadline: Instant,
        reserve: impl FnOnce(&WorktreeSession) -> Result<()>,
    ) -> Result<WorktreeSession> {
        self.create_checkout(
            request,
            Some(GitControl {
                cancelled,
                deadline,
                operation: "creation",
            }),
            reserve,
        )
    }

    fn create_checkout(
        &self,
        request: WorktreeCreation<'_>,
        control: Option<GitControl<'_>>,
        reserve: impl FnOnce(&WorktreeSession) -> Result<()>,
    ) -> Result<WorktreeSession> {
        let WorktreeCreation {
            cwd,
            parent_id,
            parent_name,
            branch,
            directory,
        } = request;
        if !crate::data::session_management_id_is_valid(parent_id) {
            return Err("The source session has no stable identity. Start a Tessera session in a Git repository and try again.".into());
        }
        let git =
            |args: &[&str]| git_process::run(cwd, args, control).map_err(|failure| failure.message);
        let common=git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .map_err(|e| format!("This session is not in a Git repository. Start Tessera in a Git checkout. Open Git worktrees from Sessions and press n. {e}"))?;
        if git(&["rev-parse", "--is-bare-repository"])? != "false" {
            return Err("Start Tessera in a non-bare Git repository checkout. Open Git worktrees from Sessions and press n.".into());
        }
        git(&["check-ref-format", "--branch", branch])?;
        let base_commit = git(&["rev-parse", "--verify", "HEAD^{commit}"])?;
        if let Some(reason) = control.and_then(GitControl::stop_reason) {
            return Err(reason);
        }
        let common_dir = fs::canonicalize(common).map_err(error)?;
        let checkout_parent = directory
            .map(|expression| configured_checkout_parent(cwd, &common_dir, expression))
            .transpose()?;
        let id = new_managed_id();
        let _lease = self.new_lease(&id)?;
        if self.get(&id)?.is_some() {
            return Err(
                "The generated worktree identity is still in use. Retry the checkout.".into(),
            );
        }
        let slug: String = branch
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '-'
                }
            })
            .take(24)
            .collect();
        let parent_label: String = parent_name.chars().take(32).collect();
        let mut record = WorktreeSession {
            session_id: id.clone(),
            parent_id: parent_id.into(),
            parent_name: parent_name.into(),
            name: format!("{parent_label}-wt-{slug}-{}", &id[..6]),
            branch: format!("tessera/{id}/{branch}"),
            path: checkout_parent.as_deref().unwrap_or(&self.root).join(&id),
            checkout_parent,
            admin_dir: common_dir.join("worktrees").join(&id),
            common_dir,
            base_commit,
            state: WorktreeState::Planned,
            checkout_reservation: None,
            checkout_problem: None,
            registered_name: None,
            registered_parent_name: None,
        };
        if path_present(&record.path)? || path_present(&record.admin_dir)? {
            return Err("Worktree path is already occupied. Choose a new worktree.".into());
        }
        self.save(&record)?;
        let result = (|| {
            self.materialize(&mut record, control)?;
            if let Some(reason) = control.and_then(GitControl::stop_reason) {
                return Err(reason);
            }
            reserve(&record)?;
            record.state = WorktreeState::Ready;
            self.save(&record)?;
            Ok(())
        })();
        result.map_err(|e:String| format!("{e} Worktree custody is retained. Open Git worktrees from Sessions to inspect and remove the interrupted worktree {}.",record.name))?;
        Ok(record)
    }

    fn mutate_git(
        &self,
        record: &mut WorktreeSession,
        args: &[&str],
        failed_state: WorktreeState,
        control: Option<GitControl<'_>>,
    ) -> Result<()> {
        match git_process::run(&record.common_dir, args, control) {
            Ok(_) => Ok(()),
            Err(failure) => {
                if failure.effects_known {
                    record.state = failed_state;
                    self.save(record)?;
                }
                Err(failure.message)
            },
        }
    }

    /// Record an empty checkout reservation before claiming the Git ref. A
    /// crash before this checkpoint leaves only planned intent, so an existing
    /// directory without a recorded identity must be left alone on recovery.
    fn reserve_checkout(&self, record: &mut WorktreeSession) -> Result<File> {
        self.verify_placement(record)?;
        let reserve = (|| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&record.path)
                    .map_err(error)?;
            }
            #[cfg(not(unix))]
            fs::create_dir(&record.path).map_err(error)?;
            let identity = CheckoutReservation::at_path(&record.path)?;
            record.checkout_reservation = Some(identity);

            let file = open_checkout_directory(&record.path).map_err(error)?;
            if CheckoutReservation::from_file(&file)? != identity {
                return Err("The checkout directory changed during reservation.".into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if file.metadata().map_err(error)?.mode() & 0o777 != 0o700 {
                    return Err("The new checkout must give full access only to its owner.".into());
                }
            }
            record.state = WorktreeState::Reserved;
            self.save(record)?;
            Ok(file)
        })();
        reserve.map_err(|message: String| {
            if record.checkout_reservation.is_some()
                && self.remove_empty_reservation(record).is_ok()
            {
                record.checkout_reservation = None;
            }
            record.state = WorktreeState::ReservationFailed;
            let message = format!("Cannot reserve a private directory in worktree_dir: {message}");
            match self.save(record) {
                Ok(()) => message,
                Err(error) => format!("{message}. Cannot record the reservation failure: {error}"),
            }
        })
    }

    fn remove_empty_reservation(&self, record: &WorktreeSession) -> Result<()> {
        self.verify_placement(record)?;
        let owned =
            record.checkout_reservation == Some(CheckoutReservation::at_path(&record.path)?);
        if !owned || path_present(&record.admin_dir)? {
            return Err("Cannot confirm ownership of the unregistered checkout directory. Inspect it manually before removing it.".into());
        }
        // remove_dir is atomic with respect to a nonempty directory. Never
        // recurse, including when files appeared after the last checkpoint.
        fs::remove_dir(&record.path)
            .map_err(|error| format!("Cannot remove the empty checkout reservation: {error}"))
    }

    fn materialize(
        &self,
        record: &mut WorktreeSession,
        control: Option<GitControl<'_>>,
    ) -> Result<()> {
        let marker = Self::marker(record);
        let branch_ref = format!("refs/heads/{}", record.branch);
        let base = record.base_commit.clone();
        let branch = record.branch.clone();
        let path = record
            .path
            .to_str()
            .ok_or("Worktree path is not UTF-8")?
            .to_owned();
        if let Some(reason) = control.and_then(GitControl::stop_reason) {
            return Err(reason);
        }
        let reservation = if record.checkout_parent.is_some() {
            Some(self.reserve_checkout(record)?)
        } else {
            None
        };
        if let Some(reason) = control.and_then(GitControl::stop_reason) {
            return Err(reason);
        }
        record.state = WorktreeState::Materializing;
        self.save(record)?;
        self.mutate_git(
            record,
            &[
                "update-ref",
                "--create-reflog",
                "-m",
                &marker,
                &branch_ref,
                &base,
                "",
            ],
            WorktreeState::MaterializationFailed,
            control,
        )?;
        if record.checkout_reservation.is_some() {
            let verify_reservation = self.verify_placement(record).and_then(|()| {
                let actual = CheckoutReservation::at_path(&record.path)?;
                if Some(actual) != record.checkout_reservation {
                    Err("The worktree checkout reservation changed before Git could use it. Inspect it manually.".into())
                } else {
                    Ok(())
                }
            });
            if let Err(error) = verify_reservation {
                record.state = WorktreeState::MaterializationFailed;
                self.save(record)?;
                return Err(error);
            }
        }
        self.mutate_git(
            record,
            &["worktree", "add", "--", &path, &branch],
            WorktreeState::MaterializationFailed,
            control,
        )?;
        if let Some(reservation) = reservation {
            if !CheckoutReservation::at_path(&record.path)?
                .same_directory(CheckoutReservation::from_file(&reservation)?)
            {
                return Err("The worktree checkout directory changed during Git checkout. Inspect it manually.".into());
            }
        }
        record.checkout_reservation = None;
        record.state = WorktreeState::Materialized;
        self.save(record)?;
        self.verify_checkout_controlled(record, control)
    }

    fn marker(record: &WorktreeSession) -> String {
        format!("tessera-worktree:{}", record.session_id)
    }

    fn verify_placement(&self, r: &WorktreeSession) -> Result<()> {
        let parent = r.checkout_parent.as_deref().unwrap_or(&self.root);
        if !crate::data::session_management_id_is_valid(&r.session_id)
            || !parent.is_absolute()
            || r.path != parent.join(&r.session_id)
            || r.admin_dir != r.common_dir.join("worktrees").join(&r.session_id)
        {
            return Err("Worktree ownership paths changed; inspect Git worktree registration manually. Nothing was removed.".into());
        }
        if r.checkout_parent.is_some() {
            verify_checkout_parent(parent, &r.common_dir)?;
        }
        Ok(())
    }

    fn verify_checkout_access(&self, r: &WorktreeSession) -> Result<()> {
        self.verify_placement(r)?;
        let _metadata = checkout_directory_metadata(&r.path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // The default custody root is already owner-only. Custom roots
            // can be shared, so the checkout leaf must prevent foreign writes.
            if r.checkout_parent.is_some()
                && (_metadata.uid() != nix::unistd::geteuid().as_raw()
                    || _metadata.mode() & 0o022 != 0)
            {
                return Err("The worktree checkout must be owned by your user and protected from writes by other users. Restore its ownership and permissions before retrying.".into());
            }
            if _metadata.mode() & 0o500 != 0o500 {
                return Err("The worktree checkout must allow its owner to read and traverse it. Restore its permissions before retrying.".into());
            }
        }
        Ok(())
    }

    fn verify_checkout(&self, record: &WorktreeSession) -> Result<()> {
        self.verify_checkout_controlled(record, None)
    }

    fn verify_checkout_controlled(
        &self,
        record: &WorktreeSession,
        control: Option<GitControl<'_>>,
    ) -> Result<()> {
        self.verify_checkout_identity(record, |args| {
            git_process::run(&record.path, args, control).map_err(|failure| failure.message)
        })
    }

    fn verify_checkout_until(&self, record: &WorktreeSession, deadline: Instant) -> Result<()> {
        self.verify_checkout_identity(record, |args| {
            git_process::query_until(&record.path, args, deadline)
                .map_err(|failure| failure.message)
        })
    }

    fn verify_checkout_identity(
        &self,
        r: &WorktreeSession,
        git_query: impl Fn(&[&str]) -> Result<String>,
    ) -> Result<()> {
        self.verify_checkout_access(r)?;
        let admin = git_query(&["rev-parse", "--path-format=absolute", "--git-dir"])?;
        let common = git_query(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        if fs::canonicalize(admin).map_err(error)? != r.admin_dir
            || fs::canonicalize(common).map_err(error)? != r.common_dir
        {
            return Err(
                "Worktree Git identity changed. Inspect it manually; nothing was removed.".into(),
            );
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // A replaced backlink may be a FIFO with no writer.
            options.custom_flags(libc::O_NONBLOCK);
        }
        let mut backlink = options.open(r.admin_dir.join("gitdir")).map_err(error)?;
        if !backlink.metadata().map_err(error)?.is_file() {
            return Err(
                "Worktree registration is not a regular file. Inspect it and retry.".into(),
            );
        }
        let mut registered = String::new();
        backlink.read_to_string(&mut registered).map_err(error)?;
        let registered = r.admin_dir.join(registered.trim());
        if registered.file_name() != Some(std::ffi::OsStr::new(".git"))
            || !registered
                .parent()
                .is_some_and(|parent| fs::canonicalize(parent).is_ok_and(|path| path == r.path))
        {
            return Err(
                "Worktree registration belongs to another checkout. Nothing was removed.".into(),
            );
        }
        Ok(())
    }

    fn verify_cleanup_branch(
        &self,
        r: &WorktreeSession,
        control: Option<GitControl<'_>>,
    ) -> Result<()> {
        let branch = git_process::run(&r.path, &["symbolic-ref", "--quiet", "HEAD"], control)
            .map_err(|_| control.and_then(GitControl::stop_reason).unwrap_or_else(|| {
                "Worktree branch changed or is detached. Restore its original branch before removal; nothing was removed.".to_owned()
            }))?;
        if branch != format!("refs/heads/{}", r.branch) {
            return Err("Worktree branch changed. Restore its original branch before removal; nothing was removed.".into());
        }
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        self.remove_with(id, |_| Ok(()))
    }

    /// The callback releases only this identity's session cache and index. Keep
    /// custody on every failure; retries reconcile effects already completed.
    pub fn remove_with(
        &self,
        id: &str,
        release: impl FnOnce(&WorktreeSession) -> Result<()>,
    ) -> Result<()> {
        self.remove_with_control(id, None, release)
    }

    pub fn remove_with_cancellable(
        &self,
        id: &str,
        cancelled: &AtomicBool,
        deadline: Instant,
        release: impl FnOnce(&WorktreeSession) -> Result<()>,
    ) -> Result<()> {
        let control = GitControl {
            cancelled,
            deadline,
            operation: "removal",
        };
        self.remove_with_control(id, Some(control), release)
    }

    fn remove_with_control(
        &self,
        id: &str,
        control: Option<GitControl<'_>>,
        release: impl FnOnce(&WorktreeSession) -> Result<()>,
    ) -> Result<()> {
        if let Some(reason) = control.and_then(GitControl::stop_reason) {
            return Err(reason);
        }
        let _lease = self.lease(id)?;
        let mut r=self.get(id)?.ok_or("This session has no owned worktree. Start Tessera in a Git repository, open Git worktrees from Sessions, and press n.")?;
        if r.state.is_removed() {
            return Ok(());
        }
        if r.state.can_release_session() {
            // Git completion was checkpointed. Retry only the remaining session
            // release; never touch a replacement checkout or branch.
            release(&r)?;
            r.state = WorktreeState::Removed;
            return self.save(&r);
        }
        if !r.state.can_retry_cleanup() {
            return Err(format!("Git effects are uncertain after interrupted state '{}'; Git may still be running. Inspect Git processes and run git worktree list from the source repository; recover the listed checkout and branch manually. Custody is retained; no cleanup or session release is attempted.",r.state));
        }
        self.verify_placement(&r)?;
        let git = |cwd: &Path, args: &[&str]| {
            git_process::run(cwd, args, control).map_err(|failure| failure.message)
        };
        let branch_ref = format!("refs/heads/{}", r.branch);
        // An empty successful ref inventory means absent. A Git/IO failure
        // must retain custody rather than masquerade as completed cleanup.
        let refs = git(
            &r.common_dir,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                &branch_ref,
            ],
        )?;
        let branch = refs.lines().find_map(|line| {
            line.split_once(' ')
                .filter(|(name, _)| *name == branch_ref)
                .map(|(_, oid)| oid.to_owned())
        });
        if let Some(commit) = &branch {
            let reflog = git(
                &r.common_dir,
                &["reflog", "show", "--format=%gs", &branch_ref],
            )?;
            if !reflog.lines().any(|line| line == Self::marker(&r)) || commit != &r.base_commit {
                return Err("Worktree branch ownership changed or has new commits. Preserve/merge your work and inspect the branch manually before retrying cleanup. Nothing was removed.".into());
            }
        }
        let checkout_present = path_present(&r.path)?;
        let registration_present = path_present(&r.admin_dir)?;
        let before_git = r.state.is_before_git();
        if checkout_present && !registration_present && r.checkout_reservation.is_some() {
            if let Some(reason) = control.and_then(GitControl::stop_reason) {
                return Err(reason);
            }
            self.remove_empty_reservation(&r)?;
        } else if before_git && (checkout_present || registration_present) {
            return Err("The checkout path or Git registration appeared before ownership was verified. Inspect it manually; custody is retained.".into());
        } else if checkout_present {
            self.verify_checkout_controlled(&r, control)?;
            self.verify_cleanup_branch(&r, control)?;
            let dirty = git(
                &r.path,
                &[
                    "status",
                    "--porcelain",
                    "--untracked-files=all",
                    "--ignored=matching",
                ],
            )?;
            if !dirty.is_empty() {
                return Err("Worktree contains changed, untracked or ignored files. Commit or move your work, then retry removal. Nothing was removed.".into());
            }
        } else if registration_present {
            return Err("The recorded checkout is missing but its Git registration remains. Restore the checkout or inspect Git worktree repair manually; custody is retained.".into());
        }
        let checkout = r
            .path
            .to_str()
            .ok_or("Worktree path is not UTF-8")?
            .to_owned();
        let base = r.base_commit.clone();
        if let Some(reason) = control.and_then(GitControl::stop_reason) {
            return Err(reason);
        }
        r.state = WorktreeState::RemovingGit;
        self.save(&r)?;
        if checkout_present && registration_present {
            self.mutate_git(
                &mut r,
                &["worktree", "remove", "--", &checkout],
                WorktreeState::RemovalFailed,
                control,
            )?;
        }
        if branch.is_some() {
            self.mutate_git(
                &mut r,
                &["update-ref", "-d", &branch_ref, &base],
                WorktreeState::RemovalFailed,
                control,
            )?;
        }
        r.state = WorktreeState::RemovedGit;
        self.save(&r)?;
        release(&r)?;
        r.state = WorktreeState::Removed;
        self.save(&r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn unknown_persisted_state_keeps_real_custody_visible_and_non_actionable() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let root = temp.path().join("managed");
        let store = WorktreeStore::open(&root).unwrap();
        let ready = store
            .create(&source, "parent123", "project", "ready")
            .unwrap();
        let unknown = store
            .create(&source, "parent123", "project", "future")
            .unwrap();
        store
            .conn
            .execute(
                "UPDATE managed_worktrees SET record=json_set(record,'$.state',?2) WHERE id=?1",
                params![unknown.session_id, "future-checkpoint-v2"],
            )
            .unwrap();
        let branches = git(&source, &["for-each-ref", "refs/heads"]);
        drop(store);

        let reopened = WorktreeStore::open(&root).unwrap();
        let listed = reopened.list().unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed
            .iter()
            .any(|record| record.session_id == ready.session_id));
        let future = listed
            .iter()
            .find(|record| record.session_id == unknown.session_id)
            .unwrap();
        assert_eq!(
            serde_json::to_value(future).unwrap()["state"],
            "future-checkpoint-v2"
        );
        assert!(reopened.ready_for_open(&unknown.session_id).is_err());
        assert!(reopened.runtime_lease(&unknown.session_id).is_err());
        let released = std::cell::Cell::new(false);
        assert!(reopened
            .remove_with(&unknown.session_id, |_| {
                released.set(true);
                Ok(())
            })
            .is_err());
        assert!(
            !released.get(),
            "unknown custody must not release session resources"
        );
        assert_eq!(reopened.compact_removed_history_with_limit(0).unwrap(), 0);
        assert_eq!(reopened.list().unwrap().len(), 2);
        assert!(unknown.path.is_dir());
        assert_eq!(git(&source, &["for-each-ref", "refs/heads"]), branches);
    }

    #[test]
    fn literal_legacy_records_compact_only_completed_removals() {
        let temp = tempfile::tempdir().unwrap();
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        for (id, state) in [
            ("legacy-removed", "removed"),
            ("legacy-release", "removed-git"),
            ("future-record", "future-checkpoint-v2"),
        ] {
            let mut encoded = serde_json::to_value(WorktreeSession {
                session_id: id.into(),
                parent_id: "parent123".into(),
                ..Default::default()
            })
            .unwrap();
            // Literal old on-disk state, independent of the new enum encoder.
            encoded["state"] = serde_json::Value::String(state.into());
            store
                .conn
                .execute(
                    "INSERT INTO managed_worktrees(id,record) VALUES (?1,?2)",
                    params![id, encoded.to_string()],
                )
                .unwrap();
            let decoded = store.get(id).unwrap().unwrap();
            assert_eq!(serde_json::to_value(decoded).unwrap(), encoded);
        }
        assert_eq!(store.compact_removed_history_with_limit(0).unwrap(), 1);
        assert!(store.get("legacy-removed").unwrap().is_none());
        assert_eq!(
            store.get("legacy-release").unwrap().unwrap().state,
            WorktreeState::RemovedGit
        );
        assert!(matches!(
            store.get("future-record").unwrap().unwrap().state,
            WorktreeState::Unknown(_)
        ));
        assert_eq!(store.list().unwrap().len(), 2);
    }

    #[cfg(unix)]
    fn checkout_fixture_dir() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;

        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o755))
            .tempdir()
            .unwrap()
    }
    fn git(cwd: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap().trim().into()
    }
    fn repo(path: &Path) {
        std::fs::create_dir_all(path).unwrap();
        git(path, &["init", "-q"]);
        git(
            path,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "base",
                "-q",
            ],
        );
    }

    #[test]
    fn review_worktree_creation_error_points_to_sessions_without_requiring_alt() {
        let temp = tempfile::tempdir().unwrap();
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let error = store
            .create(temp.path(), "parent123", "project", "feature")
            .unwrap_err();

        assert!(error.contains("Git worktrees from Sessions"), "{error}");
        assert!(!error.contains("Alt+g"), "{error}");
    }

    #[test]
    fn invalid_custom_checkout_parent_leaves_git_and_custody_untouched() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let worktrees = git(&source, &["worktree", "list", "--porcelain"]);
        let branches = git(&source, &["for-each-ref", "refs/heads"]);
        let occupied_file = temp.path().join("occupied");
        fs::write(&occupied_file, "keep this file").unwrap();
        let custody = temp.path().join("managed");
        let store = WorktreeStore::open(&custody).unwrap();
        let error = store
            .create_with_directory(
                &source,
                "parent123",
                "project",
                "feature",
                occupied_file.to_str(),
                |_| panic!("an invalid worktree directory cannot reach reservation"),
            )
            .unwrap_err();

        assert!(error.contains("worktree_dir"), "{error}");
        assert!(store.list().unwrap().is_empty());
        assert!(!custody.join("leases").exists());
        assert_eq!(
            fs::read_to_string(&occupied_file).unwrap(),
            "keep this file"
        );
        assert_eq!(
            git(&source, &["worktree", "list", "--porcelain"]),
            worktrees
        );
        assert_eq!(git(&source, &["for-each-ref", "refs/heads"]), branches);
    }

    #[test]
    fn custom_checkout_cannot_use_the_git_metadata_directory() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let branches = git(&source, &["for-each-ref", "refs/heads"]);
        let custody = temp.path().join("managed");
        let store = WorktreeStore::open(&custody).unwrap();

        let error = store
            .create_with_directory(
                &source,
                "parent123",
                "project",
                "feature",
                Some(".git/worktrees"),
                |_| panic!("a checkout parent inside Git metadata reached reservation"),
            )
            .unwrap_err();

        assert!(
            error.contains("outside the Git metadata directory"),
            "{error}"
        );
        assert!(!source.join(".git/worktrees").exists());
        assert_eq!(git(&source, &["for-each-ref", "refs/heads"]), branches);
        assert!(store.list().unwrap().is_empty());
        assert!(!custody.join("leases").exists());
    }

    #[cfg(windows)]
    #[test]
    fn custom_checkout_rejects_a_replaced_parent_junction() {
        let temp = tempfile::tempdir().unwrap();
        let common_dir = temp.path().join("git-metadata");
        let parent = temp.path().join("checkout-parent").join("checkouts");
        fs::create_dir_all(&parent).unwrap();
        let parent = fs::canonicalize(parent).unwrap();
        assert!(verify_checkout_parent(&parent, &common_dir).is_ok());
        fs::rename(
            temp.path().join("checkout-parent"),
            temp.path().join("moved-parent"),
        )
        .unwrap();
        let status = Command::new("cmd")
            .current_dir(temp.path())
            .args(["/C", "mklink", "/J", "checkout-parent", "moved-parent"])
            .status()
            .unwrap();
        assert!(status.success(), "fixture junction could not be created");
        assert!(verify_checkout_parent(&parent, &common_dir).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn checkout_parent_creation_requires_ordinary_intermediate_directories() {
        use std::os::unix::fs::DirBuilderExt;

        let temp = checkout_fixture_dir();
        let root = fs::canonicalize(temp.path()).unwrap();
        let directory = root.join("directory");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&directory, &alias).unwrap();

        assert!(create_checkout_parent(&alias.join("checkouts")).is_err());
        assert!(!directory.join("checkouts").exists());
        create_checkout_parent(&directory.join("checkouts")).unwrap();
        assert!(directory.join("checkouts").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn custom_checkout_rejects_a_parent_that_other_users_can_replace() {
        use std::os::unix::fs::PermissionsExt;

        let temp = checkout_fixture_dir();
        let source = temp.path().join("source");
        repo(&source);
        let branches = git(&source, &["for-each-ref", "refs/heads"]);
        let shared = temp.path().join("shared");
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
        let parent = shared.join("checkouts");
        let custody = temp.path().join("managed");
        let store = WorktreeStore::open(&custody).unwrap();

        let error = store
            .create_with_directory(
                &source,
                "parent123",
                "project",
                "feature",
                parent.to_str(),
                |_| panic!("a checkout with an unprotected ancestor reached reservation"),
            )
            .unwrap_err();

        assert!(error.contains("worktree_dir"), "{error}");
        assert!(!parent.exists());
        assert_eq!(git(&source, &["for-each-ref", "refs/heads"]), branches);
        assert!(store.list().unwrap().is_empty());
        assert!(!custody.join("leases").exists());
    }

    #[cfg(unix)]
    #[test]
    fn custom_checkout_revalidates_its_parent_before_opening_or_removing() {
        use std::os::unix::fs::PermissionsExt;

        let temp = checkout_fixture_dir();
        let source = temp.path().join("source");
        repo(&source);
        let parent = temp.path().join("custom");
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let checkout = store
            .create_with_directory(
                &source,
                "parent123",
                "project",
                "feature",
                parent.to_str(),
                |_| Ok(()),
            )
            .unwrap();

        fs::set_permissions(&parent, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(store.ready_for_open(&checkout.session_id).is_err());
        assert!(store.remove(&checkout.session_id).is_err());
        assert!(checkout.path.exists());

        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(store.ready_for_open(&checkout.session_id).is_ok());
        store.remove(&checkout.session_id).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn default_checkout_reports_loss_of_access_without_changing_custody() {
        use std::os::unix::fs::PermissionsExt;

        let temp = checkout_fixture_dir();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let checkout = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();

        fs::set_permissions(&checkout.path, fs::Permissions::from_mode(0o000)).unwrap();
        let ordinary = store.list().unwrap().pop().unwrap();
        let related = store.list_related("parent123").unwrap();
        let listed = store
            .list_related_with_checkout_access("parent123")
            .unwrap()
            .pop()
            .unwrap();
        let open_result = store.ready_for_open(&checkout.session_id);
        fs::set_permissions(&checkout.path, fs::Permissions::from_mode(0o700)).unwrap();

        assert_eq!(ordinary.session_id, checkout.session_id);
        assert_eq!(ordinary.state, WorktreeState::Ready);
        assert_eq!(ordinary.checkout_problem, None);
        assert_eq!(related, [ordinary]);
        assert_eq!(listed.state, WorktreeState::Ready);
        assert!(listed
            .checkout_problem
            .as_deref()
            .is_some_and(|problem| problem.contains("read and traverse")));
        assert!(open_result.is_err());
        assert_eq!(
            store.get(&checkout.session_id).unwrap().unwrap().state,
            WorktreeState::Ready
        );
        assert!(store.ready_for_open(&checkout.session_id).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn custom_checkout_revalidates_leaf_permissions_before_opening_or_removing() {
        use std::os::unix::fs::PermissionsExt;

        let temp = checkout_fixture_dir();
        let source = temp.path().join("source");
        repo(&source);
        let parent = temp.path().join("custom");
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let checkout = store
            .create_with_directory(
                &source,
                "parent123",
                "project",
                "feature",
                parent.to_str(),
                |_| Ok(()),
            )
            .unwrap();

        fs::set_permissions(&checkout.path, fs::Permissions::from_mode(0o770)).unwrap();
        let listed = store
            .list_related_with_checkout_access("parent123")
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(listed.state, WorktreeState::Ready);
        assert!(listed
            .checkout_problem
            .as_deref()
            .is_some_and(|problem| problem.contains("protected from writes")));
        assert_eq!(
            store
                .get(&checkout.session_id)
                .unwrap()
                .unwrap()
                .checkout_problem,
            None
        );
        assert!(store.ready_for_open(&checkout.session_id).is_err());
        assert!(store.runtime_lease(&checkout.session_id).is_err());
        assert!(store.remove(&checkout.session_id).is_err());
        assert!(checkout.path.exists());

        fs::set_permissions(&checkout.path, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(store
            .list_related_with_checkout_access("parent123")
            .unwrap()[0]
            .checkout_problem
            .is_none());
        assert!(store.ready_for_open(&checkout.session_id).is_ok());
        assert!(store.runtime_lease(&checkout.session_id).unwrap().is_some());
        store.remove(&checkout.session_id).unwrap();
    }

    #[cfg(target_os = "linux")]
    fn set_default_checkout_acl(parent: &Path, owner_permissions: u16) -> bool {
        use std::os::unix::ffi::OsStrExt;

        let directory = std::ffi::CString::new(parent.as_os_str().as_bytes()).unwrap();
        // Linux POSIX ACL xattr version 2, with group and others set to r-x.
        let mut acl = 2u32.to_le_bytes().to_vec();
        for (tag, permissions) in [(1u16, owner_permissions), (4, 5), (32, 5)] {
            acl.extend(tag.to_le_bytes());
            acl.extend(permissions.to_le_bytes());
            acl.extend(u32::MAX.to_le_bytes());
        }
        let result = unsafe {
            libc::setxattr(
                directory.as_ptr(),
                c"system.posix_acl_default".as_ptr(),
                acl.as_ptr().cast(),
                acl.len(),
                0,
            )
        };
        if result != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EOPNOTSUPP) {
                eprintln!("Filesystem does not support POSIX ACLs");
                return false;
            }
            panic!("could not set fixture's default ACL: {error}");
        }
        true
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn custom_checkout_keeps_private_mode_under_a_default_acl() {
        use std::os::unix::fs::PermissionsExt;

        let temp = checkout_fixture_dir();
        let source = temp.path().join("source");
        repo(&source);
        let parent = temp.path().join("custom");
        crate::consts::prepare_private_dir(&parent).unwrap();
        if !set_default_checkout_acl(&parent, 7) {
            return;
        }

        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let checkout = store
            .create_with_directory(
                &source,
                "parent123",
                "project",
                "feature",
                parent.to_str(),
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(
            checkout.path.metadata().unwrap().permissions().mode() & 0o077,
            0,
            "the checkout must stay private even when its parent has a default ACL"
        );
        store.remove(&checkout.session_id).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_custom_checkout_reservation_leaves_no_checkout_directory() {
        let temp = checkout_fixture_dir();
        let source = temp.path().join("source");
        repo(&source);
        let branches = git(&source, &["for-each-ref", "refs/heads"]);
        let parent = temp.path().join("custom");
        crate::consts::prepare_private_dir(&parent).unwrap();
        if !set_default_checkout_acl(&parent, 0) {
            return;
        }
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let error = store
            .create_with_directory(
                &source,
                "parent123",
                "project",
                "feature",
                parent.to_str(),
                |_| panic!("an inaccessible checkout reached session registration"),
            )
            .unwrap_err();
        assert!(error.contains("reserve a private directory"), "{error}");
        let records = store.list().unwrap();
        assert_eq!(records.len(), 1);
        let checkout = &records[0];
        assert_eq!(checkout.state, WorktreeState::ReservationFailed);
        assert!(!checkout.path.exists());
        assert_eq!(git(&source, &["for-each-ref", "refs/heads"]), branches);

        store.remove(&checkout.session_id).unwrap();
        assert_eq!(git(&source, &["for-each-ref", "refs/heads"]), branches);
    }

    #[test]
    fn creation_from_repository_owns_real_checkout_and_branch_without_changing_source() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let before = git(&source, &["symbolic-ref", "HEAD"]);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let wt = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        assert!(
            wt.path.join(".git").is_file(),
            "creation must produce a real Git worktree"
        );
        assert!(wt.name.contains("-wt-"));
        assert_eq!(git(&wt.path, &["branch", "--show-current"]), wt.branch);
        assert_eq!(git(&source, &["symbolic-ref", "HEAD"]), before);
    }
    #[cfg(unix)]
    #[test]
    fn worktree_lifecycle_preserves_trailing_space_in_the_git_common_directory() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let common_dir = temp.path().join("separate git directory ");
        git(
            &source,
            &[
                "init",
                "-q",
                "--separate-git-dir",
                common_dir.to_str().unwrap(),
            ],
        );
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let worktree = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        assert_eq!(worktree.common_dir, common_dir.canonicalize().unwrap());
        assert_eq!(
            store.ready_for_open(&worktree.session_id).unwrap(),
            worktree
        );
        store.remove(&worktree.session_id).unwrap();
        assert!(!worktree.path.exists());
    }
    #[test]
    #[cfg(unix)]
    fn opening_a_worktree_rejects_a_git_backlink_that_is_a_pipe() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let worktree = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        let backlink = worktree.admin_dir.join("gitdir");
        let contents = fs::read(&backlink).unwrap();
        fs::remove_file(&backlink).unwrap();
        assert!(Command::new("mkfifo")
            .arg(&backlink)
            .status()
            .unwrap()
            .success());
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(store.ready_for_open_until(
                &worktree.session_id,
                Instant::now() + Duration::from_secs(2),
            ));
        });
        let result = receive.recv_timeout(Duration::from_secs(3));
        if result.is_err() {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            // Release the reader in a failing run before removing the fixture.
            if let Ok(mut writer) = OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&backlink)
            {
                let _ = writer.write_all(&contents);
            }
        }
        let error = result.expect("worktree validation stalled").unwrap_err();
        assert!(
            error.contains("registration is not a regular file"),
            "{error}"
        );
    }

    #[test]
    fn worktree_lifecycle_supports_relative_git_registration() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);

        // Older Git versions silently ignore worktree.useRelativePaths.
        let help = Command::new("git")
            .current_dir(&source)
            .args(["worktree", "add", "-h"])
            .output()
            .unwrap();
        if !String::from_utf8_lossy(&help.stdout).contains("relative-paths")
            && !String::from_utf8_lossy(&help.stderr).contains("relative-paths")
        {
            return;
        }
        git(&source, &["config", "worktree.useRelativePaths", "true"]);

        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let worktree = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        let backlink = std::fs::read_to_string(worktree.admin_dir.join("gitdir")).unwrap();
        assert!(Path::new(backlink.trim()).is_relative());
        assert_eq!(
            store.ready_for_open(&worktree.session_id).unwrap(),
            worktree
        );

        store.remove(&worktree.session_id).unwrap();
        assert!(!worktree.path.exists());
        assert!(git(&source, &["branch", "--list", &worktree.branch]).is_empty());
    }
    #[test]
    fn non_repository_source_explains_how_to_create_a_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let error = store
            .create(temp.path(), "parent123", "project", "feature")
            .unwrap_err();
        assert!(
            error.contains("Git repository") && error.contains("session"),
            "{error}"
        );
    }
    #[test]
    fn refreshing_unchanged_worktree_names_does_not_need_a_write_lock() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let root = temp.path().join("managed");
        let store = WorktreeStore::open(&root).unwrap();
        let worktree = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        store.conn.busy_timeout(Duration::ZERO).unwrap();
        let writer = Connection::open(root.join("worktrees.sqlite")).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        store
            .update_display_names(&worktree.session_id, &worktree.name, &worktree.parent_name)
            .unwrap();
        writer.execute_batch("ROLLBACK").unwrap();
        store
            .update_display_names(&worktree.session_id, "renamed", "new parent")
            .unwrap();
        let updated = store.get(&worktree.session_id).unwrap().unwrap();
        assert_eq!(updated.name, "renamed");
        assert_eq!(updated.parent_name, "new parent");
    }
    #[test]
    fn explicit_cleanup_removes_checkout_branch_and_git_registration() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let wt = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        assert_eq!(
            store.list().unwrap().len(),
            1,
            "ownership must survive reopening and be discoverable"
        );
        store.remove(&wt.session_id).unwrap();
        assert!(!wt.path.exists());
        assert!(!git(&source, &["worktree", "list", "--porcelain"])
            .contains(&wt.path.display().to_string()));
        assert!(!git(&source, &["branch", "--list"]).contains(&wt.branch));
        assert!(
            store.runtime_lease(&wt.session_id).is_err(),
            "removed session must not resurrect into a deleted checkout"
        );
    }
    #[test]
    fn running_session_lease_prevents_cleanup_until_all_workers_drain() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let wt = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        let lease = store.runtime_lease(&wt.session_id).unwrap();
        assert!(
            store.remove(&wt.session_id).is_err(),
            "cleanup must reject a still-owned runtime"
        );
        drop(lease);
        store.remove(&wt.session_id).unwrap();
    }
    #[test]
    fn interrupted_git_success_retains_discoverable_custody_and_reopens_for_cleanup() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let root = temp.path().join("managed");
        let store = WorktreeStore::open(&root).unwrap();
        let result = store.create_with(&source, "parent123", "project", "feature", |record| {
            assert!(
                store.remove(&record.session_id).is_err(),
                "creation must hold the cleanup lease"
            );
            Err("simulated lost handoff before ready checkpoint".into())
        });
        assert!(result.is_err());
        drop(store);
        let reopened = WorktreeStore::open(&root).unwrap();
        let records = reopened.list().unwrap();
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.state, WorktreeState::Materialized);
        assert!(record.path.join(".git").exists());
        assert!(reopened.runtime_lease(&record.session_id).is_err());
        reopened.remove(&record.session_id).unwrap();
        assert!(!record.path.exists());
    }
    #[test]
    fn partial_cleanup_retries_session_release_without_losing_custody() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let root = temp.path().join("managed");
        let store = WorktreeStore::open(&root).unwrap();
        let record = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        assert!(store
            .remove_with(&record.session_id, |_| Err(
                "session cache unavailable".into()
            ))
            .is_err());
        assert_eq!(
            store.get(&record.session_id).unwrap().unwrap().state,
            WorktreeState::RemovedGit
        );
        assert!(!record.path.exists());
        repo(&record.path);
        git(&source, &["branch", &record.branch, &record.base_commit]);
        drop(store);
        let reopened = WorktreeStore::open(&root).unwrap();
        reopened.remove(&record.session_id).unwrap();
        assert!(reopened.list().unwrap().is_empty());
        assert!(
            record.path.join(".git/HEAD").exists(),
            "retry must preserve a replacement checkout"
        );
        assert!(
            git(&source, &["branch", "--list"]).contains(&record.branch),
            "retry must preserve a replacement branch"
        );
    }
    #[test]
    fn cleanup_preserves_untracked_ignored_committed_and_foreign_work() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let record = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        let precious = record.path.join("precious");
        std::fs::write(&precious, "user data").unwrap();
        assert!(store
            .remove(&record.session_id)
            .unwrap_err()
            .contains("files"));
        std::fs::write(source.join(".git/info/exclude"), "precious\n").unwrap();
        assert!(store
            .remove(&record.session_id)
            .unwrap_err()
            .contains("files"));
        assert_eq!(std::fs::read_to_string(&precious).unwrap(), "user data");
        std::fs::remove_file(&precious).unwrap();
        git(
            &record.path,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "unmerged work",
            ],
        );
        assert!(store
            .remove(&record.session_id)
            .unwrap_err()
            .contains("new commits"));
        assert!(record.path.exists());
        git(&record.path, &["reset", "--hard", &record.base_commit]);
        git(&record.path, &["switch", "-c", "foreign-branch"]);
        assert!(store
            .remove(&record.session_id)
            .unwrap_err()
            .contains("branch changed"));
        assert_eq!(
            git(&record.path, &["branch", "--show-current"]),
            "foreign-branch"
        );
        assert_eq!(store.list().unwrap().len(), 1);
    }
    #[test]
    fn foreign_checkout_replacement_is_never_removed() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let record = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        std::fs::rename(&record.path, temp.path().join("moved-worktree")).unwrap();
        repo(&record.path);
        assert!(store
            .remove(&record.session_id)
            .unwrap_err()
            .contains("identity changed"));
        assert!(record.path.join(".git/HEAD").exists());
        assert!(temp.path().join("moved-worktree/.git").exists());
    }
    #[test]
    fn branch_ownership_marker_is_required_even_at_the_original_commit() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let record = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        git(
            &source,
            &[
                "reflog",
                "expire",
                "--expire=now",
                &format!("refs/heads/{}", record.branch),
            ],
        );
        assert!(store
            .remove(&record.session_id)
            .unwrap_err()
            .contains("ownership changed"));
        assert!(record.path.exists());
    }
    #[cfg(unix)]
    #[test]
    fn dropping_lease_releases_ownership_even_when_a_fork_inherited_its_descriptor() {
        use std::os::fd::FromRawFd;
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let record = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        let lease = store.runtime_lease(&record.session_id).unwrap();
        let mut pipe = [0; 2];
        // SAFETY: the child uses only async-signal-safe libc calls and _exit.
        assert_eq!(unsafe { libc::pipe(pipe.as_mut_ptr()) }, 0);
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            unsafe {
                libc::close(pipe[1]);
                let mut byte = 0u8;
                libc::read(pipe[0], &mut byte as *mut u8 as *mut libc::c_void, 1);
                libc::_exit(0);
            }
        }
        unsafe {
            libc::close(pipe[0]);
        }
        let pipe_writer = unsafe { std::fs::File::from_raw_fd(pipe[1]) };
        drop(lease);
        let result = store.remove(&record.session_id);
        drop(pipe_writer);
        unsafe {
            libc::waitpid(pid, std::ptr::null_mut(), 0);
        }
        assert!(
            result.is_ok(),
            "explicit release must not depend on a fork's exec timing: {result:?}"
        );
    }
    #[test]
    fn failed_branch_claim_preserves_existing_branch_and_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let existing = store
            .create(&source, "parent123", "project", "existing")
            .unwrap();
        let mut failed = existing.clone();
        failed.session_id = "claimfail123".into();
        failed.path = store.root.join(&failed.session_id);
        failed.admin_dir = failed.common_dir.join("worktrees").join(&failed.session_id);
        failed.state = WorktreeState::Planned;
        let fresh = store.new_lease(&failed.session_id).unwrap();
        store.save(&failed).unwrap();
        assert!(
            store.materialize(&mut failed, None).is_err(),
            "exclusive ref creation must reject an existing branch"
        );
        drop(fresh);
        assert!(
            store.remove(&failed.session_id).is_err(),
            "an intent does not own an existing branch"
        );
        assert!(existing.path.exists());
        assert!(!failed.path.exists());
        assert_eq!(
            git(&existing.path, &["branch", "--show-current"]),
            existing.branch
        );
    }
    #[test]
    fn failed_worktree_add_retains_custody_and_preserves_a_concurrently_occupied_path() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let existing = store
            .create(&source, "parent123", "project", "existing")
            .unwrap();
        let mut failed = existing.clone();
        failed.session_id = "addfail12345".into();
        failed.path = store.root.join(&failed.session_id);
        failed.admin_dir = failed.common_dir.join("worktrees").join(&failed.session_id);
        failed.branch = format!("tessera/{}/feature", failed.session_id);
        failed.state = WorktreeState::Planned;
        let fresh = store.new_lease(&failed.session_id).unwrap();
        store.save(&failed).unwrap();
        // Model a path occupied after durable intent and before Git's effect.
        std::fs::create_dir(&failed.path).unwrap();
        std::fs::write(failed.path.join("user-file"), "preserve").unwrap();
        assert!(store.materialize(&mut failed, None).is_err());
        drop(fresh);
        assert!(store.remove(&failed.session_id).is_err());
        assert_eq!(
            std::fs::read_to_string(failed.path.join("user-file")).unwrap(),
            "preserve"
        );
        assert_eq!(
            store.get(&failed.session_id).unwrap().unwrap().state,
            WorktreeState::MaterializationFailed
        );
        std::fs::rename(&failed.path, temp.path().join("user-restored-path")).unwrap();
        store.remove(&failed.session_id).unwrap();
        assert_eq!(
            store.get(&failed.session_id).unwrap().unwrap().state,
            WorktreeState::Removed
        );
        assert!(existing.path.exists());
        assert!(temp.path().join("user-restored-path/user-file").exists());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_custom_checkout_reservation_preserves_an_existing_empty_directory() {
        let temp = checkout_fixture_dir();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let existing = store
            .create(&source, "parent123", "project", "existing")
            .unwrap();
        let checkout_parent = temp.path().join("custom");
        crate::consts::prepare_private_dir(&checkout_parent).unwrap();
        let mut worktree = existing;
        worktree.session_id = "addcustom123".into();
        worktree.path = checkout_parent.join(&worktree.session_id);
        worktree.checkout_parent = Some(checkout_parent);
        worktree.admin_dir = worktree
            .common_dir
            .join("worktrees")
            .join(&worktree.session_id);
        worktree.branch = format!("tessera/{}/feature", worktree.session_id);
        worktree.state = WorktreeState::Planned;
        let lease = store.new_lease(&worktree.session_id).unwrap();
        store.save(&worktree).unwrap();
        fs::create_dir(&worktree.path).unwrap();

        let error = store.materialize(&mut worktree, None).unwrap_err();
        assert!(error.contains("reserve a private directory"), "{error}");
        assert_eq!(worktree.state, WorktreeState::ReservationFailed);
        assert!(fs::read_dir(&worktree.path).unwrap().next().is_none());
        drop(lease);
        assert!(store.remove(&worktree.session_id).is_err());

        fs::remove_dir(&worktree.path).unwrap();
        store.remove(&worktree.session_id).unwrap();
        assert_eq!(
            store.get(&worktree.session_id).unwrap().unwrap().state,
            WorktreeState::Removed
        );
    }

    #[cfg(unix)]
    #[test]
    fn reopening_custody_recovers_only_a_known_empty_checkout_reservation() {
        use std::os::unix::fs::MetadataExt;

        let temp = checkout_fixture_dir();
        let source = temp.path().join("source");
        repo(&source);
        let managed = temp.path().join("managed");
        let store = WorktreeStore::open(&managed).unwrap();
        let existing = store
            .create(&source, "parent123", "project", "existing")
            .unwrap();
        let branches = git(&source, &["for-each-ref", "refs/heads"]);
        let parent = temp.path().join("custom");
        crate::consts::prepare_private_dir(&parent).unwrap();

        for (id, state) in [
            ("knownempty", "reserved"),
            ("replacedleaf", "reserved"),
            ("uncheckpointed", "planned"),
            ("nonempty", "reserved"),
        ] {
            let mut record = existing.clone();
            record.session_id = id.into();
            record.path = parent.join(id);
            record.checkout_parent = Some(parent.clone());
            record.admin_dir = record.common_dir.join("worktrees").join(id);
            record.branch = format!("tessera/{id}/feature");
            record.state = state.into();
            let _lease = store.new_lease(id).unwrap();
            store.save(&record).unwrap();
            crate::consts::prepare_private_dir(&record.path).unwrap();
            if state == "reserved" {
                let directory = record.path.metadata().unwrap();
                store.conn.execute(
                    "UPDATE managed_worktrees SET record=json_set(record, '$.checkout_reservation', json(?2)) WHERE id=?1",
                    params![id, serde_json::json!({"device": directory.dev(), "inode": directory.ino(), "change_time": directory.ctime(), "change_time_nsec": directory.ctime_nsec()}).to_string()],
                ).unwrap();
            }
            if id == "nonempty" {
                fs::write(record.path.join("keep"), "do not remove").unwrap();
            }
            if id == "replacedleaf" {
                fs::rename(&record.path, parent.join("old-reservation")).unwrap();
                fs::create_dir(&record.path).unwrap();
            }
        }
        drop(store);

        let reopened = WorktreeStore::open(&managed).unwrap();
        reopened.remove("knownempty").unwrap();
        assert!(!parent.join("knownempty").exists());
        for id in ["replacedleaf", "uncheckpointed", "nonempty"] {
            assert!(reopened.remove(id).is_err());
            assert!(parent.join(id).exists());
        }
        assert_eq!(git(&source, &["for-each-ref", "refs/heads"]), branches);
    }

    #[test]
    fn paused_creation_fences_competing_cleanup_and_startup_until_ready_handoff() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let root = temp.path().join("managed");
        let creator_root = root.clone();
        let (paused, checkpoint) = std::sync::mpsc::sync_channel(1);
        let (resume, gate) = std::sync::mpsc::sync_channel(1);
        let creator = std::thread::spawn(move || {
            WorktreeStore::open(&creator_root).unwrap().create_with(
                &source,
                "parent123",
                "project",
                "feature",
                |record| {
                    paused.send(record.clone()).unwrap();
                    gate.recv_timeout(Duration::from_secs(10)).unwrap();
                    Ok(())
                },
            )
        });
        let record = checkpoint.recv_timeout(Duration::from_secs(10)).unwrap();
        let store = WorktreeStore::open(&root).unwrap();
        let cleanup = store.remove(&record.session_id);
        let startup = store.runtime_lease(&record.session_id);
        resume.send(()).unwrap();
        let created = creator.join().unwrap().unwrap();
        assert!(
            cleanup.is_err() && startup.is_err(),
            "no competing owner may enter before ready handoff"
        );
        assert_eq!(created.state, WorktreeState::Ready);
        store.remove(&record.session_id).unwrap();
    }
    #[test]
    fn paused_removal_fences_startup_after_effects_and_persists_removed_disposition() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let root = temp.path().join("managed");
        let store = WorktreeStore::open(&root).unwrap();
        let record = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        let removal_root = root.clone();
        let id = record.session_id.clone();
        let (paused, checkpoint) = std::sync::mpsc::sync_channel(1);
        let (resume, gate) = std::sync::mpsc::sync_channel(1);
        let remover = std::thread::spawn(move || {
            WorktreeStore::open(&removal_root)
                .unwrap()
                .remove_with(&id, |_| {
                    paused.send(()).unwrap();
                    gate.recv_timeout(Duration::from_secs(10)).unwrap();
                    Ok(())
                })
        });
        checkpoint.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(
            !record.path.exists(),
            "real Git removal has landed before its final checkpoint"
        );
        let startup = store.runtime_lease(&record.session_id);
        resume.send(()).unwrap();
        remover.join().unwrap().unwrap();
        assert!(
            startup.is_err(),
            "startup must not cross removal's unresolved handoff"
        );
        drop(store);
        let reopened = WorktreeStore::open(&root).unwrap();
        assert_eq!(
            reopened.get(&record.session_id).unwrap().unwrap().state,
            WorktreeState::Removed
        );
        assert!(reopened.runtime_lease(&record.session_id).is_err());
    }
    #[test]
    fn unavailable_repository_is_an_error_and_never_a_missing_branch_release() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let record = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        git(
            &source,
            &["worktree", "remove", record.path.to_str().unwrap()],
        );
        std::fs::rename(
            &record.common_dir,
            temp.path().join("temporarily-unavailable-git"),
        )
        .unwrap();
        let result = store.remove(&record.session_id);
        assert!(
            result.is_err(),
            "a repository access error must not release custody as if the ref were missing"
        );
        assert_ne!(
            store.get(&record.session_id).unwrap().unwrap().state,
            WorktreeState::Removed
        );
    }
    #[test]
    fn review_reopen_accepts_legitimate_branch_switch_and_detached_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let record = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        git(&record.path, &["switch", "-c", "another-branch"]);
        assert!(
            store.runtime_lease(&record.session_id).is_ok(),
            "mutable branch selection must not invalidate immutable checkout identity"
        );
        git(&record.path, &["checkout", "--detach"]);
        assert!(
            store.runtime_lease(&record.session_id).is_ok(),
            "a detached owned checkout remains reopenable"
        );
        assert!(
            store.remove(&record.session_id).is_err(),
            "destructive branch policy stays strict"
        );
    }
    #[cfg(unix)]
    #[test]
    fn review_managed_checkout_root_keeps_private_source_content_private() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("managed");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _store = WorktreeStore::open(&root).unwrap();
        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o077,
            0,
            "managed checkout parent must deny group/other traversal"
        );
    }
    #[test]
    fn review_unmanaged_start_does_not_require_an_available_optional_index() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("managed");
        let unavailable = temp.path().join("index-is-directory");
        std::fs::create_dir(&unavailable).unwrap();
        assert!(
            matches!(
                WorktreeStore::runtime_lease_at(
                    &root,
                    &root.join("absent-custody.sqlite"),
                    "ordinary123"
                ),
                Ok(None)
            ),
            "unmanaged server startup must retain existing optional-index fallback"
        );
        std::fs::create_dir_all(root.join("leases")).unwrap();
        std::fs::write(root.join("leases/managed123"), "").unwrap();
        assert!(
            WorktreeStore::runtime_lease_at(&root, &unavailable, "managed123").is_err(),
            "known managed ownership must fail closed"
        );
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "subprocess fixture invoked explicitly by creator-death regression"]
    fn creator_process_fixture() {
        let root =
            PathBuf::from(std::env::var_os("TESSERA_WORKTREE_TEST_ROOT").expect("fixture root"));
        let store = WorktreeStore::open(&root.join("managed")).unwrap();
        if std::env::var("TESSERA_WORKTREE_TEST_MODE").as_deref() == Ok("remove") {
            let record = store.list().unwrap().remove(0);
            store
                .remove_with(&record.session_id, |_| {
                    std::fs::remove_file(root.join("session-resource")).map_err(error)
                })
                .unwrap();
        } else {
            store
                .create(&root.join("source"), "parent123", "project", "feature")
                .unwrap();
        }
    }
    #[cfg(unix)]
    #[test]
    fn creator_death_during_active_git_retains_uncertain_custody_before_and_after_late_effect() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("source");
        repo(&source);
        let hook = source.join(".git/hooks/reference-transaction");
        std::fs::write(
            &hook,
            r#"#!/bin/sh
if [ "$1" = prepared ]; then
    printf ready > "$TESSERA_WORKTREE_TEST_ROOT/hook_ready"
    while [ ! -f "$TESSERA_WORKTREE_TEST_ROOT/hook_release" ]; do sleep 0.01; done
fi
"#,
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut creator = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "worktrees::tests::creator_process_fixture",
                "--ignored",
                "--nocapture",
            ])
            .env("TESSERA_WORKTREE_TEST_ROOT", root)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !root.join("hook_ready").exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "Git reached the prepared reference hook"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        creator.kill().unwrap();
        creator.wait().unwrap();
        let store = WorktreeStore::open(&root.join("managed")).unwrap();
        let record = store.list().unwrap().remove(0);
        let before = store.remove(&record.session_id);
        std::fs::write(root.join("hook_release"), "").unwrap();
        let branch_ref = format!("refs/heads/{}", record.branch);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let branch = Command::new("git")
                .current_dir(&source)
                .args(["show-ref", "--verify", &branch_ref])
                .output()
                .unwrap();
            if branch.status.success()
                && !record
                    .common_dir
                    .join(format!("{branch_ref}.lock"))
                    .exists()
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "surviving Git finished its late reference effect"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let after = store.remove(&record.session_id);
        let state = store.get(&record.session_id).unwrap().unwrap().state;
        assert!(before.is_err()&&after.is_err()&&!state.is_removed(),"uncertain effects must never release custody: before={before:?}, after={after:?}, final state={state}");
        assert!(git(&source, &["branch", "--list"]).contains(&record.branch));
    }
    #[cfg(unix)]
    #[test]
    fn remover_death_during_active_git_never_releases_session_resources_or_tombstones() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("source");
        repo(&source);
        let store = WorktreeStore::open(&root.join("managed")).unwrap();
        let record = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        std::fs::write(root.join("session-resource"), "retained").unwrap();
        let hook = source.join(".git/hooks/reference-transaction");
        std::fs::write(
            &hook,
            r#"#!/bin/sh
if [ "$1" = prepared ]; then
    printf ready > "$TESSERA_WORKTREE_TEST_ROOT/hook_ready"
    while [ ! -f "$TESSERA_WORKTREE_TEST_ROOT/hook_release" ]; do sleep 0.01; done
fi
"#,
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut remover = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "worktrees::tests::creator_process_fixture",
                "--ignored",
                "--nocapture",
            ])
            .env("TESSERA_WORKTREE_TEST_ROOT", root)
            .env("TESSERA_WORKTREE_TEST_MODE", "remove")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !root.join("hook_ready").exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "Git removal reached prepared hook"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        remover.kill().unwrap();
        remover.wait().unwrap();
        let before = store.remove(&record.session_id);
        std::fs::write(root.join("hook_release"), "").unwrap();
        let branch_ref = format!("refs/heads/{}", record.branch);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let branch = Command::new("git")
                .current_dir(&source)
                .args(["show-ref", "--verify", &branch_ref])
                .output()
                .unwrap();
            if !branch.status.success()
                && !record
                    .common_dir
                    .join(format!("{branch_ref}.lock"))
                    .exists()
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "surviving Git finished reference removal"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let after = store.remove(&record.session_id);
        assert!(before.is_err() && after.is_err());
        assert_eq!(
            store.get(&record.session_id).unwrap().unwrap().state,
            WorktreeState::RemovingGit
        );
        assert_eq!(
            std::fs::read_to_string(root.join("session-resource")).unwrap(),
            "retained"
        );
    }
    #[test]
    fn related_family_projection_excludes_foreign_sources_and_retains_pending_siblings() {
        let records = vec![
            WorktreeSession {
                session_id: "child1".into(),
                parent_id: "parent1".into(),
                ..Default::default()
            },
            WorktreeSession {
                session_id: "child2".into(),
                parent_id: "parent1".into(),
                state: WorktreeState::Materialized,
                ..Default::default()
            },
            WorktreeSession {
                session_id: "foreign1".into(),
                parent_id: "parent2".into(),
                ..Default::default()
            },
        ];
        assert_eq!(related_worktrees(records.clone(), "child1").len(), 2);
        assert_eq!(related_worktrees(records.clone(), "parent1").len(), 2);
        assert!(related_worktrees(records, "unrelated").is_empty());
    }
    #[test]
    fn related_family_projection_preserves_ancestry_when_intermediate_worktree_is_removed() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let parent = store
            .create(&source, "parent123", "project", "parent")
            .unwrap();
        let child = store
            .create(&parent.path, &parent.session_id, &parent.name, "child")
            .unwrap();
        store.remove(&parent.session_id).unwrap();

        assert_eq!(store.list().unwrap(), vec![child.clone()]);
        assert_eq!(
            store.list_related("parent123").unwrap(),
            vec![child.clone()]
        );
        assert_eq!(store.list_related(&child.session_id).unwrap(), vec![child],);
    }

    #[test]
    fn history_compaction_keeps_the_latest_hundred_completions_and_legacy_denials() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let root = temp.path().join("managed");
        let store = WorktreeStore::open(&root).unwrap();
        let last_completed = store
            .create(&source, "parent123", "project", "last-completed")
            .unwrap();
        for index in 0..100 {
            let id = format!("legacy-{index}");
            let legacy_row = WorktreeSession {
                session_id: id.clone(),
                parent_id: "parent123".into(),
                state: WorktreeState::Removed,
                ..Default::default()
            };
            store
                .conn
                .execute(
                    "INSERT INTO managed_worktrees(id, record) VALUES (?1, ?2)",
                    params![id, serde_json::to_string(&legacy_row).unwrap()],
                )
                .unwrap();
        }
        store
            .save(&WorktreeSession {
                session_id: "repair".into(),
                parent_id: "parent123".into(),
                state: WorktreeState::RemovedGit,
                ..Default::default()
            })
            .unwrap();
        store.remove(&last_completed.session_id).unwrap();
        drop(store);
        let store = WorktreeStore::open(&root).unwrap();

        assert_eq!(store.compact_removed_history_with_limit(100).unwrap(), 1);
        assert!(store.get("legacy-0").unwrap().is_none());
        assert!(store.get("legacy-1").unwrap().is_some());
        assert_eq!(
            store
                .get(&last_completed.session_id)
                .unwrap()
                .unwrap()
                .state,
            WorktreeState::Removed
        );
        assert_eq!(
            store.get("repair").unwrap().unwrap().state,
            WorktreeState::RemovedGit
        );
        assert!(root.join("leases/legacy-0").is_file());
        assert!(
            WorktreeStore::runtime_lease_at(&root, &root.join("worktrees.sqlite"), "legacy-0")
                .is_err()
        );
    }

    #[test]
    fn history_compaction_preserves_family_through_a_concurrent_git_removal() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let root = temp.path().join("managed");
        let store = WorktreeStore::open(&root).unwrap();
        let parent = store
            .create(&source, "parent123", "project", "parent")
            .unwrap();
        let child = store
            .create(&parent.path, &parent.session_id, &parent.name, "child")
            .unwrap();
        let grandchild = store
            .create(&child.path, &child.session_id, &child.name, "grandchild")
            .unwrap();
        let sibling = store
            .create(&source, "parent123", "project", "sibling")
            .unwrap();
        store.remove(&parent.session_id).unwrap();

        let child_id = child.session_id.clone();
        let removal_root = root.clone();
        let (paused, checkpoint) = std::sync::mpsc::sync_channel(1);
        let (resume, gate) = std::sync::mpsc::sync_channel(1);
        let remover = std::thread::spawn(move || {
            WorktreeStore::open(&removal_root)
                .unwrap()
                .remove_with(&child_id, |_| {
                    paused.send(()).unwrap();
                    gate.recv_timeout(Duration::from_secs(10)).unwrap();
                    Ok(())
                })
        });
        checkpoint.recv_timeout(Duration::from_secs(10)).unwrap();
        let reaped = store.compact_removed_history_with_limit(0);
        resume.send(()).unwrap();
        remover.join().unwrap().unwrap();

        assert_eq!(reaped.unwrap(), 1);
        assert!(store.get(&parent.session_id).unwrap().is_none());
        assert!(!root.join("leases").join(&parent.session_id).exists());
        assert!(
            WorktreeStore::runtime_lease_at(
                &root,
                &root.join("worktrees.sqlite"),
                &parent.session_id
            )
            .is_err(),
            "the old managed ID must not start as an ordinary session"
        );
        store.refresh_display_names(&child).unwrap();
        let child = store.get(&child.session_id).unwrap().unwrap();
        assert_eq!(child.state, WorktreeState::Removed);
        assert_eq!(child.parent_id, "parent123");
        assert_eq!(child.parent_name, "project");
        let family = store.list_related(&grandchild.session_id).unwrap();
        assert_eq!(family.len(), 2);
        assert!(family
            .iter()
            .any(|record| record.session_id == sibling.session_id));
        assert!(grandchild.path.exists() && sibling.path.exists());
    }

    #[test]
    fn history_compaction_retries_a_busy_or_partially_reaped_victim() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let root = temp.path().join("managed");
        let store = WorktreeStore::open(&root).unwrap();
        let first = store
            .create(&source, "parent123", "project", "first")
            .unwrap();
        let second = store
            .create(&source, "parent123", "project", "second")
            .unwrap();
        store.remove(&first.session_id).unwrap();
        store.remove(&second.session_id).unwrap();

        let busy = store.lease(&first.session_id).unwrap();
        assert_eq!(store.compact_removed_history_with_limit(1).unwrap(), 0);
        assert!(store.get(&second.session_id).unwrap().is_some());
        drop(busy);

        // A crash after unlinking the retired lease but before committing the
        // database cleanup leaves the completed row present.
        std::fs::remove_file(root.join("leases").join(&first.session_id)).unwrap();
        drop(store);
        let store = WorktreeStore::open(&root).unwrap();
        assert_eq!(store.compact_removed_history_with_limit(1).unwrap(), 1);
        assert!(store.get(&first.session_id).unwrap().is_none());
        assert!(store.get(&second.session_id).unwrap().is_some());
    }
    #[test]
    fn review_missing_marker_does_not_drop_known_managed_runtime_ownership() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let root = temp.path().join("managed");
        let store = WorktreeStore::open(&root).unwrap();
        let record = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        std::fs::remove_file(root.join("leases").join(&record.session_id)).unwrap();
        assert!(WorktreeStore::runtime_lease_at(
            &root,
            &root.join("worktrees.sqlite"),
            &record.session_id
        )
        .is_err());
        assert!(store.remove(&record.session_id).is_err());
        assert!(record.path.exists());
        assert!(
            !root.join("leases").join(&record.session_id).exists(),
            "damaged marker must not be recreated"
        );
    }
    #[test]
    fn unlinked_runtime_marker_never_creates_a_second_lock_identity() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let root = temp.path().join("managed");
        let store = WorktreeStore::open(&root).unwrap();
        let record = store
            .create(&source, "parent123", "project", "feature")
            .unwrap();
        let original = store.runtime_lease(&record.session_id).unwrap();
        std::fs::remove_file(root.join("leases").join(&record.session_id)).unwrap();
        let competing = WorktreeStore::runtime_lease_at(
            &root,
            &root.join("worktrees.sqlite"),
            &record.session_id,
        );
        let startup_refused = competing.is_err();
        drop(competing);
        let cleanup = store.remove(&record.session_id);
        drop(original);
        assert!(startup_refused&&cleanup.is_err()&&record.path.exists(),"missing marker must not replace the live lock inode: startup_refused={startup_refused}, cleanup={cleanup:?}");
        assert_ne!(
            store.get(&record.session_id).unwrap().unwrap().state,
            WorktreeState::Removed
        );
    }

    #[test]
    fn review_corrupt_custody_cannot_be_mistaken_for_an_absent_managed_identity() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("managed");
        std::fs::create_dir(&root).unwrap();
        let custody = root.join("custody.sqlite");
        std::fs::write(&custody, "not a SQLite database").unwrap();
        assert!(
            WorktreeStore::runtime_lease_at(&root, &custody, "known123").is_err(),
            "existing damaged custody cannot establish that this identity is unmanaged"
        );
    }
    #[test]
    fn prepare_open_does_not_restore_index_after_completed_teardown() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let index = crate::session_index::SessionIndex::open(
            &temp.path().join("index.sqlite"),
            temp.path().join("sock"),
            temp.path().join("cache"),
        )
        .unwrap();
        let record = store
            .create_with(&source, "parent123", "project", "feature", |record| {
                index
                    .register_managed_worktree(&record.name, &record.session_id, &record.path)
                    .map_err(error)
            })
            .unwrap();
        let result = store.prepare_for_open_with(
            &record.session_id,
            |snapshot| {
                // This real cleanup lands after admission but before the index write.
                store.remove_with(&snapshot.session_id, |record| {
                    index
                        .delete_registered_id(&record.session_id)
                        .map(|_| ())
                        .map_err(error)
                })?;
                index
                    .restore_managed_worktree_with_status(
                        &snapshot.name,
                        &snapshot.session_id,
                        &snapshot.path,
                    )
                    .map_err(error)
            },
            |record| {
                index
                    .delete_registered_id(&record.session_id)
                    .map(|_| ())
                    .map_err(error)
            },
        );
        assert!(
            result.is_err(),
            "completed teardown must invalidate prepared open"
        );
        assert!(
            index.session_name(&record.session_id).unwrap().is_none(),
            "late restore must not leak a retired managed index row"
        );
        assert_eq!(
            store.get(&record.session_id).unwrap().unwrap().state,
            WorktreeState::Removed
        );
    }

    #[test]
    fn prepare_open_preserves_existing_index_while_teardown_is_in_progress() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        repo(&source);
        let store = WorktreeStore::open(&temp.path().join("managed")).unwrap();
        let index = crate::session_index::SessionIndex::open(
            &temp.path().join("index.sqlite"),
            temp.path().join("sock"),
            temp.path().join("cache"),
        )
        .unwrap();
        let record = store
            .create_with(&source, "parent123", "project", "feature", |record| {
                index
                    .register_managed_worktree(&record.name, &record.session_id, &record.path)
                    .map_err(error)
            })
            .unwrap();

        let result = store.prepare_for_open_with(
            &record.session_id,
            |snapshot| {
                let mut removing = snapshot.clone();
                removing.state = WorktreeState::RemovingGit;
                store.save(&removing)?;
                index
                    .restore_managed_worktree_with_status(
                        &snapshot.name,
                        &snapshot.session_id,
                        &snapshot.path,
                    )
                    .map_err(error)
            },
            |record| {
                index
                    .delete_registered_id(&record.session_id)
                    .map(|_| ())
                    .map_err(error)
            },
        );
        assert!(result.is_err(), "a worktree being removed must not open");
        assert_eq!(
            index.session_name(&record.session_id).unwrap(),
            Some(record.name),
            "an open must preserve the index row until teardown releases it"
        );
    }
}
