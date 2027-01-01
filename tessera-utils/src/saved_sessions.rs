//! Retention for stopped, recoverable sessions.

use std::{
    cell::OnceCell,
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::{
    consts::{is_internal_session_name, TESSERA_SESSION_INFO_CACHE_DIR, TESSERA_SOCK_DIR},
    session_index::storage::{Access, ExistingIndex, RetirementSelector},
    session_index::{default_index_path, SESSION_INDEX_FILE_NAME, SESSION_LAYOUT_FILE_NAME},
    sessions::{session_endpoint_is_stale, validate_session_folder_name},
};

pub const DEFAULT_SAVED_SESSION_LIMIT: u32 = 50;
const MAX_SAVED_SESSION_LIMIT: u32 = 250;
const INDEX_TIMEOUT: Duration = Duration::from_millis(100);
const ORPHAN_GRACE: Duration = Duration::from_secs(24 * 60 * 60);
const SMALL_FILE_LIMIT: u32 = 256;

pub fn is_valid_limit(limit: u32) -> bool {
    (1..=MAX_SAVED_SESSION_LIMIT).contains(&limit)
}

#[derive(Clone)]
pub struct SavedSessions {
    cache_dir: PathBuf,
    socket_dir: PathBuf,
    index_path: PathBuf,
}

impl Default for SavedSessions {
    fn default() -> Self {
        Self::new(
            TESSERA_SESSION_INFO_CACHE_DIR.clone(),
            TESSERA_SOCK_DIR.clone(),
            default_index_path(),
        )
    }
}

struct Candidate {
    id: String,
    marker_time: Option<SystemTime>,
    is_legacy: bool,
    layout_time: SystemTime,
    last_used: SystemTime,
}

struct StoppedSnapshot {
    folder: PathBuf,
    _lease: Option<File>,
    _endpoint: Option<LegacySocketGuard>,
}

#[cfg(unix)]
type LegacySocketGuard = crate::sessions::SessionSocketOwnership;
#[cfg(windows)]
type LegacySocketGuard = interprocess::local_socket::Listener;

struct LegacyIndex {
    owners: HashMap<String, Option<(String, SystemTime)>>,
    has_other_namespaces: bool,
}

fn valid_id(id: &str) -> bool {
    !is_internal_session_name(id) && validate_session_folder_name(id).is_ok()
}

fn missing(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error),
    }
}

fn regular_file(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata)),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_small_file(path: &Path) -> io::Result<String> {
    let mut value = String::new();
    File::open(path)?
        .take(u64::from(SMALL_FILE_LIMIT))
        .read_to_string(&mut value)?;
    Ok(value)
}

#[cfg(not(windows))]
fn try_lock_session_marker(marker: &File) -> Result<(), fs::TryLockError> {
    marker.try_lock()
}

#[cfg(windows)]
fn try_lock_session_marker(marker: &File) -> Result<(), fs::TryLockError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::ERROR_LOCK_VIOLATION,
        Storage::FileSystem::{LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY},
        System::IO::{OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0},
    };

    // Windows enforces byte-range locks on reads through other handles.
    // Reserve a byte past the owner metadata so other processes can read it.
    let mut range = OVERLAPPED {
        Internal: 0,
        InternalHigh: 0,
        Anonymous: OVERLAPPED_0 {
            Anonymous: OVERLAPPED_0_0 {
                Offset: SMALL_FILE_LIMIT,
                OffsetHigh: 0,
            },
        },
        hEvent: std::ptr::null_mut(),
    };
    // The file handle stays open for the lease and was opened for synchronous I/O.
    let locked = unsafe {
        LockFileEx(
            marker.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut range,
        )
    };
    if locked != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
        Err(fs::TryLockError::WouldBlock)
    } else {
        Err(fs::TryLockError::Error(error))
    }
}

fn open_lock(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    regular_file(path)?;
    options.open(path)
}

fn private_dir(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a private directory",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            crate::consts::prepare_private_dir(path)
        },
        Err(error) => Err(error),
    }
}

fn is_index_file(name: &str) -> bool {
    name == SESSION_INDEX_FILE_NAME
        || name
            .strip_prefix("session_index-")
            .and_then(|name| name.strip_suffix(".sqlite"))
            .is_some_and(|hash| {
                hash.len() == 12 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
}

fn db_error(error: rusqlite::Error) -> io::Error {
    io::Error::other(error)
}

impl SavedSessions {
    pub fn new(cache_dir: PathBuf, socket_dir: PathBuf, index_path: PathBuf) -> Self {
        Self {
            cache_dir,
            socket_dir,
            index_path,
        }
    }

    fn namespace(&self) -> &str {
        self.index_path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("session index path has a namespace")
    }

    fn root(&self) -> PathBuf {
        self.cache_dir.with_file_name(".saved-session-retention")
    }

    fn marker(&self, id: &str) -> PathBuf {
        self.root().join("leases").join(id)
    }

    fn marker_has_owner(&self, marker: &Path) -> io::Result<bool> {
        Ok(regular_file(marker)?.is_some_and(|metadata| metadata.len() > 0))
    }

    fn has_legacy_snapshot(&self, id: &str) -> io::Result<bool> {
        let cache = self.cache_dir.join(id);
        Ok(!missing(&cache.join(SESSION_LAYOUT_FILE_NAME))?
            || !missing(&cache.join("session-metadata.kdl"))?)
    }

    fn namespace_dir(&self) -> PathBuf {
        self.root().join(self.namespace())
    }

    fn staging(&self) -> PathBuf {
        self.namespace_dir().join("retired")
    }

    pub(crate) fn ensure_not_retiring(&self, id: &str) -> io::Result<()> {
        if !valid_id(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid saved session identity",
            ));
        }
        if missing(&self.staging().join(id))? {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "this saved session is being retired",
            ))
        }
    }

    fn lifecycle_lock(&self) -> io::Result<File> {
        let root = self.root();
        private_dir(&root)?;
        let lock = open_lock(&root.join("lifecycle.lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    /// Own the identity before binding or reading its saved layout. The worker
    /// uses the same cross-process lease before retiring a snapshot.
    pub fn claim(&self, id: &str) -> io::Result<File> {
        if !valid_id(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid saved session identity",
            ));
        }
        let marker = self.marker(id);
        let verified_legacy_snapshot =
            if !self.marker_has_owner(&marker)? && self.has_legacy_snapshot(id)? {
                // Only this uncommon upgrade case needs a cross-namespace lookup.
                // Keep the SQLite reads outside the lifecycle lock.
                if !self.owns_legacy(id)? {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "cannot establish ownership of a legacy session",
                    ));
                }
                true
            } else {
                false
            };
        let _catalog = self.lifecycle_lock()?;
        self.ensure_not_retiring(id).map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                io::Error::new(io::ErrorKind::NotFound, error)
            } else {
                error
            }
        })?;
        private_dir(marker.parent().expect("marker directory"))?;
        let mut lease = open_lock(&marker)?;
        let namespace = read_small_file(&marker)?;
        if !namespace.is_empty() && namespace != self.namespace() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the saved session belongs to another socket namespace",
            ));
        }
        try_lock_session_marker(&lease).map_err(io::Error::from)?;
        if namespace.is_empty() {
            // An empty marker can survive an interrupted creation. The
            // snapshot must still have proven ownership before adopting it.
            if (!verified_legacy_snapshot && self.has_legacy_snapshot(id)?)
                || self.has_live_endpoint(id)?
            {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "cannot establish ownership of a legacy session",
                ));
            }
            lease.write_all(self.namespace().as_bytes())?;
            let layout = self.cache_dir.join(id).join(SESSION_LAYOUT_FILE_NAME);
            if let Some(metadata) = regular_file(&layout)? {
                lease.set_modified(metadata.modified()?)?;
            }
        }
        Ok(lease)
    }

    /// A contender can arrive while the previous daemon has closed its socket
    /// but is still releasing the identity. Wait for that transition or for
    /// another contender to publish its listening socket.
    pub fn claim_for_startup(&self, id: &str, timeout: Option<Duration>) -> io::Result<File> {
        let started = std::time::Instant::now();
        loop {
            match self.claim(id) {
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        && timeout.is_none_or(|limit| started.elapsed() < limit)
                        && self.has_live_endpoint(id).is_ok_and(|listening| !listening) =>
                {
                    let interval = Duration::from_millis(20);
                    std::thread::sleep(timeout.map_or(interval, |limit| {
                        interval.min(limit.saturating_sub(started.elapsed()))
                    }));
                },
                result => return result,
            }
        }
    }

    /// Refresh recency while the caller still holds the active session lease.
    pub fn record_use(&self, id: &str) -> io::Result<()> {
        if !valid_id(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid saved session identity",
            ));
        }
        let marker = self.marker(id);
        regular_file(&marker)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing session lease"))?;
        OpenOptions::new()
            .write(true)
            .open(marker)?
            .set_modified(SystemTime::now())
    }

    /// Saved layouts share a cache across socket directories. Apply the same
    /// ownership rules used when claiming a layout for startup.
    pub fn can_discover(&self, id: &str) -> bool {
        self.can_discover_with(id, || self.owns_legacy(id).unwrap_or(false))
    }

    fn can_discover_with(&self, id: &str, owns_legacy: impl FnOnce() -> bool) -> bool {
        if !valid_id(id) {
            return false;
        }
        let marker = self.marker(id);
        match self.marker_has_owner(&marker) {
            Ok(true) => read_small_file(&marker).is_ok_and(|owner| owner == self.namespace()),
            Ok(false) => owns_legacy(),
            Err(_) => false,
        }
    }

    /// Read the legacy index at most once while scanning a collection of layouts.
    pub fn discovery_filter(&self) -> impl Fn(&str) -> bool + '_ {
        let legacy = OnceCell::new();
        move |id: &str| {
            self.can_discover_with(id, || {
                legacy
                    .get_or_init(|| match self.legacy_index(None) {
                        Ok(index) => Some(index),
                        Err(error) => {
                            log::warn!(
                                "Could not determine ownership of legacy saved sessions: {error}"
                            );
                            None
                        },
                    })
                    .as_ref()
                    .is_some_and(|index| self.matches_legacy_owner(id, index))
            })
        }
    }

    pub fn discover_layout(&self, id: &str) -> Option<PathBuf> {
        if !valid_id(id) {
            return None;
        }
        let path = self.cache_dir.join(id).join(SESSION_LAYOUT_FILE_NAME);
        (regular_file(&path).is_ok_and(|file| file.is_some()) && self.can_discover(id))
            .then_some(path)
    }

    fn owns_legacy(&self, id: &str) -> io::Result<bool> {
        let legacy = self.legacy_index(Some(id))?;
        Ok(self.matches_legacy_owner(id, &legacy))
    }

    fn matches_legacy_owner(&self, id: &str, legacy: &LegacyIndex) -> bool {
        match legacy.owners.get(id) {
            Some(Some((owner, _))) => owner == self.namespace(),
            None => {
                !legacy.has_other_namespaces
                    && (self.namespace() == SESSION_INDEX_FILE_NAME
                        || !is_index_file(self.namespace()))
            },
            Some(None) => false,
        }
    }

    pub(crate) fn can_adopt_saved_id(&self, id: &str) -> io::Result<bool> {
        if !valid_id(id) {
            return Ok(false);
        }
        let marker = self.marker(id);
        if self.marker_has_owner(&marker)? {
            Ok(read_small_file(&marker)? == self.namespace())
        } else if missing(&self.cache_dir.join(id))? {
            // A name-keyed socket in this directory also predates registered ids.
            Ok(true)
        } else {
            self.owns_legacy(id)
        }
    }

    pub(crate) fn can_stop_for_removal(&self, id: &str) -> bool {
        self.can_adopt_saved_id(id).unwrap_or(false)
    }

    fn has_live_endpoint(&self, id: &str) -> io::Result<bool> {
        let path = self.socket_dir.join(id);
        Ok(!missing(&path)? && !session_endpoint_is_stale(&path, false))
    }

    /// Explicit removal and automatic retention share the same staging and
    /// liveness protocol. A worktree caller owns custody before reaching here.
    pub fn remove_saved(&self, id: &str) -> io::Result<bool> {
        if !valid_id(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid saved session identity",
            ));
        }
        let worker = self.worker_lock_file()?;
        match worker.try_lock() {
            Ok(()) => {},
            Err(fs::TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::ResourceBusy,
                    "Saved-session maintenance is busy. Retry removal.",
                ));
            },
            Err(error) => return Err(error.into()),
        }
        private_dir(&self.staging())?;
        if !missing(&self.staging().join(id))? {
            self.finish_retirement(id)?;
            return Ok(true);
        }
        let source = self.cache_dir.join(id);
        let marker = self.marker(id);
        let owns_legacy =
            !self.marker_has_owner(&marker)? && !missing(&source)? && self.owns_legacy(id)?;
        {
            let _catalog = self.lifecycle_lock()?;
            if missing(&source)? {
                return Ok(false);
            }
            if !fs::symlink_metadata(&source)?.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected a saved session directory",
                ));
            }
            let mut lease = None;
            let mut is_legacy = owns_legacy;
            if regular_file(&marker)?.is_some() {
                let owner = read_small_file(&marker)?;
                if owner != self.namespace() && !(owner.is_empty() && owns_legacy) {
                    return Ok(false);
                }
                is_legacy = owner.is_empty();
                let held = open_lock(&marker)?;
                try_lock_session_marker(&held).map_err(io::Error::from)?;
                lease = Some(held);
            } else if !owns_legacy {
                return Ok(false);
            }
            let _endpoint = if is_legacy {
                let Some(endpoint) = self.lock_legacy_endpoint(id)? else {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "the session is starting",
                    ));
                };
                Some(endpoint)
            } else {
                None
            };
            if self.has_live_endpoint(id)? {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "the session is still running",
                ));
            }
            self.stage_directory(id, Some(&source), None)?;
            drop(lease);
        }
        self.finish_retirement(id)?;
        Ok(true)
    }

    fn worker_lock_file(&self) -> io::Result<File> {
        let directory = self.namespace_dir();
        private_dir(&self.root())?;
        private_dir(&directory)?;
        open_lock(&directory.join("maintenance.lock"))
    }

    /// Publish the settings of a newly initialized server. Order publication
    /// under the short lifecycle lock so scan scheduling and wall time cannot
    /// change which settings win.
    pub fn publish_limit(&self, limit: u32) -> io::Result<()> {
        if !is_valid_limit(limit) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid saved session limit",
            ));
        }
        let _catalog = self.lifecycle_lock()?;
        private_dir(&self.namespace_dir())?;
        let path = self.namespace_dir().join("limit");
        let desired = format!("{limit}\n");
        if read_small_file(&path).is_ok_and(|current| current == desired) {
            return Ok(());
        }
        let mut file = tempfile::NamedTempFile::new_in(self.namespace_dir())?;
        file.write_all(desired.as_bytes())?;
        file.persist(path).map_err(|error| error.error)?;
        Ok(())
    }

    fn limit(&self) -> io::Result<u32> {
        match read_small_file(&self.namespace_dir().join("limit")) {
            Ok(contents) => contents
                .trim()
                .parse()
                .ok()
                .filter(|limit| is_valid_limit(*limit))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid retained-session policy",
                    )
                }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(DEFAULT_SAVED_SESSION_LIMIT)
            },
            Err(error) => Err(error),
        }
    }

    pub fn maintain(&self, new_limit: Option<u32>) -> io::Result<()> {
        self.maintain_with(new_limit, || {})
    }

    fn maintain_with(&self, new_limit: Option<u32>, after_census: impl FnOnce()) -> io::Result<()> {
        if let Some(limit) = new_limit {
            self.publish_limit(limit)?;
        }
        let worker = self.worker_lock_file()?;
        worker.lock()?;
        let limit = self.limit()?;

        private_dir(&self.staging())?;
        let mut first_error = None;
        for entry in fs::read_dir(self.staging())?.filter_map(Result::ok) {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if valid_id(name) {
                if let Err(error) = self.finish_retirement(name) {
                    first_error.get_or_insert(error);
                }
            } else if let Some(id) = name
                .strip_prefix('.')
                .and_then(|name| name.strip_suffix(".index"))
            {
                if valid_id(id) && missing(&self.staging().join(id)).unwrap_or(false) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }

        // Directory walks and SQL reads are outside the short-lived lifecycle
        // lock. A candidate is checked again immediately before moving it.
        let legacy = OnceCell::new();
        let mut candidates = Vec::new();
        match fs::read_dir(&self.cache_dir) {
            Ok(entries) => {
                for entry in entries.filter_map(Result::ok) {
                    if let Some(candidate) = self.candidate(&entry, &legacy) {
                        candidates.push(candidate);
                    } else if entry.file_type().is_ok_and(|kind| kind.is_dir())
                        && entry.file_name().to_str().is_some_and(|id| {
                            valid_id(id) && missing(&self.marker(id)).unwrap_or(false)
                        })
                        && fs::read_dir(entry.path())
                            .is_ok_and(|mut children| children.next().is_none())
                    {
                        // remove_dir atomically refuses a directory a writer
                        // populated since this read.
                        let _catalog = self.lifecycle_lock()?;
                        if entry
                            .file_name()
                            .to_str()
                            .is_some_and(|id| missing(&self.marker(id)).unwrap_or(false))
                        {
                            let _ = fs::remove_dir(entry.path());
                        }
                    }
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {},
            Err(error) => return Err(error),
        }
        let excess = candidates.len().saturating_sub(limit as usize);
        if excess > 0 {
            candidates.sort_by(|a, b| a.last_used.cmp(&b.last_used).then(a.id.cmp(&b.id)));
            after_census();
            let (victims, retained) = candidates.split_at(excess);
            for candidate in victims {
                match self.stage_candidate_with(candidate, Some(limit), retained, || {}) {
                    Ok(true) => {
                        if let Err(error) = self.finish_retirement(&candidate.id) {
                            first_error.get_or_insert(error);
                        }
                    },
                    Ok(false) => {
                        first_error.get_or_insert_with(|| {
                            io::Error::new(
                                io::ErrorKind::WouldBlock,
                                "a saved session changed during eviction",
                            )
                        });
                        break;
                    },
                    Err(error) => {
                        first_error.get_or_insert(error);
                    },
                }
            }
        }
        let orphans = self.forget_old_orphans();
        first_error.map_or(orphans, Err)
    }

    fn candidate(
        &self,
        entry: &fs::DirEntry,
        legacy: &OnceCell<Option<LegacyIndex>>,
    ) -> Option<Candidate> {
        let id = entry
            .file_name()
            .into_string()
            .ok()
            .filter(|id| valid_id(id))?;
        if !entry.file_type().ok()?.is_dir() {
            return None;
        }
        let folder = entry.path();
        let layout_time = regular_file(&folder.join(SESSION_LAYOUT_FILE_NAME))
            .ok()??
            .modified()
            .ok()?;
        let marker = self.marker(&id);
        let (marker_time, is_legacy) = if regular_file(&marker).ok()?.is_some() {
            let lease = open_lock(&marker).ok()?;
            try_lock_session_marker(&lease).ok()?;
            let owner = read_small_file(&marker).ok()?;
            if (!owner.is_empty() && owner != self.namespace())
                || self.has_live_endpoint(&id).ok()?
            {
                return None;
            }
            let modified = lease.metadata().ok()?.modified().ok()?;
            (Some(modified), owner.is_empty())
        } else {
            (None, true)
        };
        let last_used = if let (Some(modified), false) = (marker_time, is_legacy) {
            modified.max(layout_time)
        } else {
            if !self.is_legacy_inactive(&folder, &id).ok()? {
                return None;
            }
            let legacy = legacy
                .get_or_init(|| self.legacy_index(None).ok())
                .as_ref()?;
            let last_used = match legacy.owners.get(&id) {
                Some(Some((namespace, last_used))) if namespace == self.namespace() => *last_used,
                None if self.namespace() == SESSION_INDEX_FILE_NAME
                    && !legacy.has_other_namespaces =>
                {
                    layout_time
                },
                _ => return None,
            };
            last_used.max(layout_time)
        };
        Some(Candidate {
            id,
            marker_time,
            is_legacy,
            layout_time,
            last_used,
        })
    }

    fn is_legacy_inactive(&self, folder: &Path, id: &str) -> io::Result<bool> {
        // A pre-retention process may use another socket namespace. Its
        // published metadata is evidence of activity we cannot prove ended.
        Ok(missing(&folder.join("session-metadata.kdl"))? && missing(&self.socket_dir.join(id))?)
    }

    fn stage_candidate_with(
        &self,
        candidate: &Candidate,
        expected_limit: Option<u32>,
        retained: &[Candidate],
        before_lease: impl FnOnce(),
    ) -> io::Result<bool> {
        let _catalog = self.lifecycle_lock()?;
        if let Some(expected) = expected_limit {
            if self.limit()? != expected {
                return Ok(false);
            }
        }
        let Some(snapshot) = self.lock_stopped_snapshot(candidate, before_lease)? else {
            return Ok(false);
        };
        // A non-victim can resume after the census. Claims take the same
        // lifecycle lock, so verify there are still enough stopped layouts
        // ahead of this victim before moving its data.
        let mut stopped = Vec::with_capacity(retained.len());
        for candidate in retained {
            let Some(witness) = self.lock_stopped_snapshot(candidate, || {})? else {
                return Ok(false);
            };
            stopped.push(witness);
        }
        self.stage_directory(&candidate.id, Some(&snapshot.folder), None)?;
        Ok(true)
    }

    fn lock_stopped_snapshot(
        &self,
        candidate: &Candidate,
        before_lease: impl FnOnce(),
    ) -> io::Result<Option<StoppedSnapshot>> {
        let folder = self.cache_dir.join(&candidate.id);
        match fs::symlink_metadata(&folder) {
            Ok(metadata) if metadata.is_dir() => {},
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
        let marker = self.marker(&candidate.id);
        let lease = match (regular_file(&marker)?, candidate.marker_time) {
            (Some(_), Some(time)) => {
                let expected_owner = if candidate.is_legacy {
                    ""
                } else {
                    self.namespace()
                };
                if read_small_file(&marker)? != expected_owner {
                    return Ok(None);
                }
                let lease = open_lock(&marker)?;
                before_lease();
                match try_lock_session_marker(&lease) {
                    Ok(()) if lease.metadata()?.modified()? == time => Some(lease),
                    Ok(()) => return Ok(None),
                    Err(fs::TryLockError::WouldBlock) => return Ok(None),
                    Err(error) => return Err(error.into()),
                }
            },
            (None, None) => None,
            _ => return Ok(None),
        };
        let endpoint = if candidate.is_legacy {
            let Some(endpoint) = self.lock_legacy_endpoint(&candidate.id)? else {
                return Ok(None);
            };
            if !self.is_legacy_inactive(&folder, &candidate.id)? {
                return Ok(None);
            }
            Some(endpoint)
        } else if self.has_live_endpoint(&candidate.id)? {
            return Ok(None);
        } else {
            None
        };
        if regular_file(&folder.join(SESSION_LAYOUT_FILE_NAME))?
            .map(|metadata| metadata.modified())
            .transpose()?
            != Some(candidate.layout_time)
        {
            return Ok(None);
        }
        Ok(Some(StoppedSnapshot {
            folder,
            _lease: lease,
            _endpoint: endpoint,
        }))
    }

    fn lock_legacy_endpoint(&self, id: &str) -> io::Result<Option<LegacySocketGuard>> {
        // Older servers do not use retention leases. Exclude them through
        // the socket ownership protocol they use before loading a layout.
        let path = self.socket_dir.join(id);
        #[cfg(unix)]
        let ownership = {
            private_dir(&self.socket_dir)?;
            LegacySocketGuard::acquire(&path)
        };
        #[cfg(windows)]
        let ownership = crate::consts::ipc_bind_unpublished(&path);
        match ownership {
            Ok(guard) => Ok(Some(guard)),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::AddrInUse | io::ErrorKind::AlreadyExists
                ) =>
            {
                Ok(None)
            },
            Err(error) => Err(error),
        }
    }

    fn index_selector(&self, id: &str) -> PathBuf {
        self.staging().join(format!(".{id}.index"))
    }

    fn stage_directory(
        &self,
        id: &str,
        source: Option<&Path>,
        orphan_cutoff: Option<i64>,
    ) -> io::Result<()> {
        // A previously interrupted retirement may have unlinked the payload
        // before removing its selector. A new stage chooses its own selector.
        let selector = self.index_selector(id);
        match fs::remove_file(&selector) {
            Ok(()) => {},
            Err(error) if error.kind() == io::ErrorKind::NotFound => {},
            Err(error) => return Err(error),
        }
        if let Some(cutoff) = orphan_cutoff {
            let mut file = tempfile::NamedTempFile::new_in(self.staging())?;
            write!(file, "{}", RetirementSelector::OrphanBefore(cutoff))?;
            file.persist(selector).map_err(|error| error.error)?;
        }
        let destination = self.staging().join(id);
        match source {
            Some(source) => fs::rename(source, destination),
            None => fs::create_dir(destination),
        }
    }

    fn finish_retirement(&self, id: &str) -> io::Result<()> {
        self.finish_retirement_with(id, |path| fs::remove_dir_all(path))
    }

    fn finish_retirement_with(
        &self,
        id: &str,
        unlink: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let staged = self.staging().join(id);
        if !fs::symlink_metadata(&staged)?.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a staged session directory",
            ));
        }
        // Keep the stage present until index cleanup finishes. A managed or
        // ordinary restore cannot claim this exact ID while it is present.
        self.remove_index_id(id)?;
        unlink(&staged)?;
        match fs::remove_file(self.index_selector(id)) {
            Ok(()) => {},
            Err(error) if error.kind() == io::ErrorKind::NotFound => {},
            Err(error) => return Err(error),
        }
        {
            let _catalog = self.lifecycle_lock()?;
            let marker = self.marker(id);
            if regular_file(&marker)?.is_some() && missing(&self.cache_dir.join(id))? {
                let owner = read_small_file(&marker)?;
                if (owner.is_empty() || owner == self.namespace())
                    && try_lock_session_marker(&open_lock(&marker)?).is_ok()
                {
                    fs::remove_file(marker)?;
                }
            }
        }
        Ok(())
    }

    fn remove_index_id(&self, id: &str) -> io::Result<()> {
        if regular_file(&self.index_path)?.is_none() {
            return Ok(());
        }
        let index = ExistingIndex::open(&self.index_path, Access::ReadWrite, INDEX_TIMEOUT)
            .map_err(db_error)?;
        let selector = self.index_selector(id);
        let predicate = match read_small_file(&selector) {
            Ok(value) => value
                .parse::<RetirementSelector>()
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let predicate = index.retirement_selector(id).map_err(db_error)?;
                // Persist the predicate outside the staged payload. Retrying
                // after deletion must not fall back to an unrelated legacy row.
                let mut file = tempfile::NamedTempFile::new_in(self.staging())?;
                write!(file, "{predicate}")?;
                file.persist(&selector).map_err(|error| error.error)?;
                predicate
            },
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid staged session index selector",
                ))
            },
        };
        index.retire(id, predicate).map_err(db_error)?;
        Ok(())
    }

    fn legacy_index(&self, only_id: Option<&str>) -> io::Result<LegacyIndex> {
        let mut owners = HashMap::<String, Option<(String, SystemTime)>>::new();
        let mut has_other_namespaces = false;
        let parent = self.index_path.parent().expect("session index directory");
        for entry in fs::read_dir(parent)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(namespace) = name
                .to_str()
                .filter(|name| *name == self.namespace() || is_index_file(name))
            else {
                continue;
            };
            if !entry.file_type()?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid legacy session index",
                ));
            }
            has_other_namespaces |= namespace != self.namespace();
            let index = ExistingIndex::open(&entry.path(), Access::ReadOnly, INDEX_TIMEOUT)
                .map_err(db_error)?;
            for (id, last_used) in index.identities(only_id).map_err(db_error)? {
                let last_used = UNIX_EPOCH
                    .checked_add(Duration::from_secs(last_used.max(0) as u64))
                    .unwrap_or(UNIX_EPOCH);
                owners
                    .entry(id)
                    .and_modify(|owner| match owner {
                        Some((current, previous)) if current == namespace => {
                            *previous = (*previous).max(last_used)
                        },
                        _ => *owner = None,
                    })
                    .or_insert_with(|| Some((namespace.to_owned(), last_used)));
            }
        }
        Ok(LegacyIndex {
            owners,
            has_other_namespaces,
        })
    }

    fn forget_old_orphans(&self) -> io::Result<()> {
        let markers = self.root().join("leases");
        let cutoff = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .saturating_sub(ORPHAN_GRACE)
            .as_secs() as i64;
        let old_index_ids = self.old_index_ids(cutoff)?;
        let mut orphans = old_index_ids.clone();
        if !missing(&markers)? {
            for entry in fs::read_dir(&markers)?.filter_map(Result::ok) {
                let Ok(id) = entry.file_name().into_string() else {
                    continue;
                };
                if !valid_id(&id) || !entry.file_type().is_ok_and(|ty| ty.is_file()) {
                    continue;
                }
                if entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|mtime| mtime.elapsed().ok())
                    .is_some_and(|age| age >= ORPHAN_GRACE)
                    && read_small_file(&entry.path()).is_ok_and(|owner| owner == self.namespace())
                {
                    orphans.insert(id);
                }
            }
        }
        let legacy = OnceCell::new();
        for id in orphans {
            let source = self.cache_dir.join(&id);
            let stage = self.staging().join(&id);
            let marker = self.marker(&id);
            let owns_legacy_marker = old_index_ids.contains(&id)
                && regular_file(&marker)
                    .is_ok_and(|marker| marker.is_some_and(|metadata| metadata.len() == 0))
                && legacy
                    .get_or_init(|| self.legacy_index(None).ok())
                    .as_ref()
                    .is_some_and(|index| self.matches_legacy_owner(&id, index));
            {
                let _catalog = self.lifecycle_lock()?;
                if !missing(&stage)? {
                    continue;
                }
                let lease = if regular_file(&marker)?.is_some() {
                    let owner = read_small_file(&marker)?;
                    if owner != self.namespace() && !(owner.is_empty() && owns_legacy_marker) {
                        continue;
                    }
                    let lease = open_lock(&marker)?;
                    match try_lock_session_marker(&lease) {
                        Ok(())
                            if lease
                                .metadata()?
                                .modified()?
                                .elapsed()
                                .is_ok_and(|age| age >= ORPHAN_GRACE) =>
                        {
                            if self.has_live_endpoint(&id)? {
                                continue;
                            }
                            Some(lease)
                        },
                        Ok(()) => continue,
                        Err(fs::TryLockError::WouldBlock) => continue,
                        Err(error) => return Err(error.into()),
                    }
                } else if old_index_ids.contains(&id)
                    && missing(&source)?
                    && missing(&self.socket_dir.join(&id))?
                {
                    // A pre-retention row has no ownership marker to consult.
                    // Keep its records if any cache directory remains.
                    None
                } else {
                    continue;
                };
                let _endpoint = if lease.is_none() || owns_legacy_marker {
                    let Some(endpoint) = self.lock_legacy_endpoint(&id)? else {
                        continue;
                    };
                    if self.has_live_endpoint(&id)? {
                        continue;
                    }
                    Some(endpoint)
                } else {
                    None
                };
                match fs::symlink_metadata(&source) {
                    Ok(metadata)
                        if metadata.is_dir()
                            && lease.is_some()
                            && missing(&source.join(SESSION_LAYOUT_FILE_NAME))? =>
                    {
                        self.stage_directory(&id, Some(&source), Some(cutoff))?;
                    },
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        // Fence a new claim until the orphan index row is erased.
                        self.stage_directory(&id, None, Some(cutoff))?;
                    },
                    Ok(_) => continue,
                    Err(error) => return Err(error),
                }
                drop(lease);
            }
            self.finish_retirement(&id)?;
        }
        Ok(())
    }

    fn old_index_ids(&self, cutoff: i64) -> io::Result<HashSet<String>> {
        if regular_file(&self.index_path)?.is_none() {
            return Ok(HashSet::new());
        }
        let index = ExistingIndex::open(&self.index_path, Access::ReadOnly, INDEX_TIMEOUT)
            .map_err(db_error)?;
        Ok(index
            .ids_before(cutoff)
            .map_err(db_error)?
            .into_iter()
            .filter(|id| valid_id(id))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_index::SessionIndex;
    use rusqlite::Connection;
    use std::{
        fs,
        path::Path,
        time::{Duration, UNIX_EPOCH},
    };

    fn saved_layout(cache: &Path, id: &str, time: u64) -> PathBuf {
        let entry = cache.join(id);
        fs::create_dir_all(&entry).unwrap();
        let path = entry.join("session-layout.kdl");
        let mut file = File::create(&path).unwrap();
        file.write_all(b"layout { pane; }\n").unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(time))
            .unwrap();
        path
    }

    #[test]
    fn retention_index_access_preserves_missing_and_pre_id_databases() {
        let root = tempfile::tempdir().unwrap();
        let index_path = root.path().join(SESSION_INDEX_FILE_NAME);
        let store = SavedSessions::new(
            root.path().join("session_info"),
            root.path().join("sockets"),
            index_path.clone(),
        );
        assert!(store.old_index_ids(20).unwrap().is_empty());
        store.remove_index_id("legacy").unwrap();
        assert!(!index_path.exists());

        let database = Connection::open(&index_path).unwrap();
        database
            .execute_batch(
                "CREATE TABLE sessions (name TEXT PRIMARY KEY, last_used_at INTEGER NOT NULL);
                 INSERT INTO sessions VALUES ('legacy', 10);",
            )
            .unwrap();
        let original_schema: String = database
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name='sessions'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            store.old_index_ids(20).unwrap(),
            HashSet::from(["legacy".into()])
        );
        assert!(store
            .legacy_index(Some("legacy"))
            .unwrap()
            .owners
            .contains_key("legacy"));
        let schema: String = database
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name='sessions'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            schema, original_schema,
            "inspection must not migrate a legacy index"
        );
        private_dir(&store.staging()).unwrap();
        store.remove_index_id("legacy").unwrap();
        assert_eq!(
            database
                .query_row("SELECT count(*) FROM sessions", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            database
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE name='sessions'",
                    [],
                    |row| row.get::<_, String>(0)
                )
                .unwrap(),
            original_schema
        );
    }

    #[test]
    fn retention_index_reopen_keeps_registered_and_original_cutoff_selectors() {
        let root = tempfile::tempdir().unwrap();
        let index_path = root.path().join(SESSION_INDEX_FILE_NAME);
        let store = SavedSessions::new(
            root.path().join("session_info"),
            root.path().join("sockets"),
            index_path.clone(),
        );
        private_dir(&store.staging()).unwrap();
        let database = Connection::open(&index_path).unwrap();
        database
            .execute_batch(
                "CREATE TABLE sessions (name TEXT PRIMARY KEY, id TEXT, last_used_at INTEGER NOT NULL);
                 INSERT INTO sessions VALUES ('registered-name', 'exact-id', 1);
                 INSERT INTO sessions VALUES ('exact-id', NULL, 1);
                 INSERT INTO sessions VALUES ('orphan', NULL, 1);",
            )
            .unwrap();
        store.remove_index_id("exact-id").unwrap();
        assert_eq!(
            fs::read_to_string(store.index_selector("exact-id")).unwrap(),
            "registered"
        );
        fs::write(store.index_selector("orphan"), "orphan-before:10").unwrap();
        drop(store);
        // The DELETE landed before retirement finished. A restart must retain
        // its selector, including when a newer registration arrived after census.
        database
            .execute("INSERT INTO sessions VALUES ('fresh', 'orphan', 20)", [])
            .unwrap();
        let reopened = SavedSessions::new(
            root.path().join("session_info"),
            root.path().join("sockets"),
            index_path,
        );
        reopened.remove_index_id("exact-id").unwrap();
        reopened.remove_index_id("orphan").unwrap();
        reopened.remove_index_id("orphan").unwrap();
        let mut query = database
            .prepare("SELECT name FROM sessions ORDER BY name")
            .unwrap();
        let names: Vec<String> = query
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(names, ["exact-id", "fresh"]);
        assert_eq!(
            fs::read_to_string(reopened.index_selector("orphan")).unwrap(),
            "orphan-before:10"
        );
    }

    #[test]
    fn retention_index_contention_keeps_the_short_access_budget() {
        let root = tempfile::tempdir().unwrap();
        let index_path = root.path().join(SESSION_INDEX_FILE_NAME);
        let database = Connection::open(&index_path).unwrap();
        database
            .execute_batch(
                "CREATE TABLE sessions (name TEXT, last_used_at INTEGER); BEGIN EXCLUSIVE;",
            )
            .unwrap();
        let store = SavedSessions::new(
            root.path().join("session_info"),
            root.path().join("sockets"),
            index_path,
        );
        let started = std::time::Instant::now();
        let error = store.old_index_ids(20).unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "retention must not inherit the ordinary index's two-second budget"
        );
        assert!(error.to_string().contains("locked"), "{error}");
        database.execute_batch("ROLLBACK").unwrap();
        assert!(store.old_index_ids(20).unwrap().is_empty());
    }

    #[test]
    fn an_active_lease_keeps_its_owner_readable_and_defers_removal() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        let store = SavedSessions::new(
            cache.clone(),
            sockets.clone(),
            root.path().join("session_index.sqlite"),
        );
        let other = SavedSessions::new(
            cache.clone(),
            sockets,
            root.path().join("session_index-111111111111.sqlite"),
        );
        let id = "owned";
        let lease = store.claim(id).unwrap();
        let layout = saved_layout(&cache, id, 10);

        assert!(store.can_discover(id));
        assert!(store.can_stop_for_removal(id));
        assert!(!other.can_discover(id));
        assert!(!other.remove_saved(id).unwrap());
        assert_eq!(
            store.claim(id).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            store.remove_saved(id).unwrap_err().kind(),
            io::ErrorKind::WouldBlock,
        );
        assert!(layout.exists());

        drop(lease);
        assert!(store.remove_saved(id).unwrap());
        assert!(!layout.exists());
    }

    #[test]
    fn explicit_removal_reports_busy_while_maintenance_holds_the_worker_lock() {
        use std::sync::mpsc;

        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let store = SavedSessions::new(
            cache.clone(),
            root.path().join("sockets"),
            root.path().join(SESSION_INDEX_FILE_NAME),
        );
        let id = "stopped";
        drop(store.claim(id).unwrap());
        let layout = saved_layout(&cache, id, 10);
        let worker = store.worker_lock_file().unwrap();
        worker.lock().unwrap();
        let result = std::thread::scope(|scope| {
            let (send, receive) = mpsc::channel();
            let store = &store;
            scope.spawn(move || {
                let _ = send.send(store.remove_saved(id));
            });
            let result = receive.recv_timeout(Duration::from_secs(2));
            drop(worker);
            result
        });

        assert_eq!(
            result.unwrap().unwrap_err().kind(),
            io::ErrorKind::ResourceBusy
        );
        assert!(layout.exists());
        assert!(store.remove_saved(id).unwrap());
    }

    #[test]
    fn keeps_fifty_saved_layouts_and_evicts_only_the_oldest_when_another_is_added() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        fs::create_dir_all(&sockets).unwrap();
        let index_path = root.path().join("session_index.sqlite");
        let index = SessionIndex::open(&index_path, sockets.clone(), cache.clone()).unwrap();
        let store = SavedSessions::new(cache.clone(), sockets, index_path);
        let oldest = saved_layout(&cache, "oldest", 10);
        fs::write(oldest.with_file_name("pane-0.txt"), "saved pane output").unwrap();
        index.ensure_row("oldest", 10).unwrap();
        for index in 0..49 {
            saved_layout(&cache, &format!("saved-{index}"), 20 + index);
        }
        store.maintain(None).unwrap();
        assert!(oldest.exists());

        let newest = saved_layout(&cache, "newest", 100);
        store.maintain(None).unwrap();

        assert!(
            !oldest.parent().unwrap().exists(),
            "layout and pane contents must age out together"
        );
        assert!(newest.exists());
        assert!(
            !index.delete("oldest").unwrap(),
            "eviction should remove the exact saved index row"
        );
        assert_eq!(
            fs::read_dir(&cache)
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| entry.path().join("session-layout.kdl").is_file())
                .count(),
            50,
        );
    }

    #[test]
    fn recency_and_live_leases_control_which_saved_session_is_evicted() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        fs::create_dir_all(&sockets).unwrap();
        let store = SavedSessions::new(
            cache.clone(),
            sockets,
            root.path().join("session_index.sqlite"),
        );
        let reopened = saved_layout(&cache, "reopened", 1);
        let restored = store.claim("reopened").unwrap();
        store.record_use("reopened").unwrap();
        drop(restored);
        let active = saved_layout(&cache, "active", 2);
        let running = store.claim("active").unwrap();
        let inactive = saved_layout(&cache, "inactive", 3);

        store.maintain(Some(1)).unwrap();

        assert!(
            active.exists(),
            "a live server's snapshot must remain available"
        );
        assert!(
            reopened.exists(),
            "reattaching a workspace should refresh its recency"
        );
        assert!(
            !inactive.exists(),
            "the least recently used stopped session must be evicted"
        );
        drop(running);
    }

    #[test]
    fn a_new_snapshot_refreshes_an_old_session() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        fs::create_dir_all(&sockets).unwrap();
        let store = SavedSessions::new(
            cache.clone(),
            sockets,
            root.path().join(SESSION_INDEX_FILE_NAME),
        );
        let refreshed = saved_layout(&cache, "refreshed", 1);
        drop(store.claim("refreshed").unwrap());
        let old = saved_layout(&cache, "some-id", 2);
        drop(store.claim("some-id").unwrap());
        saved_layout(&cache, "refreshed", 3);

        store.maintain(Some(1)).unwrap();

        assert!(
            refreshed.exists(),
            "saving a newer snapshot must refresh recency"
        );
        assert!(!old.exists());
    }

    #[test]
    fn removing_a_registered_id_preserves_an_unrelated_legacy_name() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        fs::create_dir_all(&sockets).unwrap();
        let index_path = root.path().join(SESSION_INDEX_FILE_NAME);
        let index = SessionIndex::open(&index_path, sockets.clone(), cache.clone()).unwrap();
        let store = SavedSessions::new(cache.clone(), sockets, index_path);
        let old = saved_layout(&cache, "some-id", 2);
        drop(store.claim("some-id").unwrap());
        index
            .register_managed_worktree("another-name", "some-id", root.path())
            .unwrap();
        index.ensure_row("some-id", 2).unwrap();

        let entry = fs::read_dir(&cache).unwrap().next().unwrap().unwrap();
        let candidate = store.candidate(&entry, &OnceCell::new()).unwrap();
        private_dir(&store.staging()).unwrap();
        assert!(store
            .stage_candidate_with(&candidate, None, &[], || {})
            .unwrap());
        assert!(store
            .finish_retirement_with("some-id", |_| Err(io::Error::other("failed unlink")))
            .is_err());
        assert!(index.get("some-id").unwrap().is_some());
        assert!(index.get("another-name").unwrap().is_none());

        store.finish_retirement("some-id").unwrap();

        assert!(!old.exists());
        assert!(
            index.get("some-id").unwrap().is_some(),
            "preserve an unrelated legacy name"
        );
        assert!(index.get("another-name").unwrap().is_none());
    }

    #[test]
    fn a_worktree_cannot_reregister_while_its_retirement_is_pending() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        fs::create_dir_all(&sockets).unwrap();
        let index_path = root.path().join(SESSION_INDEX_FILE_NAME);
        let store = SavedSessions::new(cache.clone(), sockets.clone(), index_path.clone());
        let index = SessionIndex::open(&index_path, sockets, cache).unwrap();
        let staged = store.staging().join("worktree");
        private_dir(&staged).unwrap();

        assert!(index
            .restore_managed_worktree("reopened", "worktree", root.path())
            .is_err());
        assert!(index.get("reopened").unwrap().is_none());

        store.finish_retirement("worktree").unwrap();
        assert_eq!(
            index
                .restore_managed_worktree("reopened", "worktree", root.path())
                .unwrap(),
            "reopened"
        );
    }

    #[test]
    fn one_unreadable_stage_does_not_block_retirement_of_other_victims() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let store = SavedSessions::new(
            cache.clone(),
            root.path().join("sockets"),
            root.path().join(SESSION_INDEX_FILE_NAME),
        );
        private_dir(&store.staging()).unwrap();
        let blocked = store.staging().join("blocked");
        fs::write(&blocked, "damaged stage").unwrap();
        let older = saved_layout(&cache, "older", 1);
        drop(store.claim("older").unwrap());
        let newer = saved_layout(&cache, "newer", 2);
        drop(store.claim("newer").unwrap());

        assert!(store.maintain(Some(1)).is_err());

        assert!(
            !older.exists(),
            "a failed retry must not block unrelated cleanup"
        );
        assert!(newer.exists());
        assert!(blocked.exists());
    }

    #[test]
    fn a_session_released_during_staging_keeps_its_refreshed_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let store = SavedSessions::new(
            cache.clone(),
            root.path().join("sockets"),
            root.path().join(SESSION_INDEX_FILE_NAME),
        );
        let layout = saved_layout(&cache, "reopened", 1);
        drop(store.claim("reopened").unwrap());
        let entry = fs::read_dir(&cache).unwrap().next().unwrap().unwrap();
        let candidate = store.candidate(&entry, &OnceCell::new()).unwrap();
        private_dir(&store.staging()).unwrap();
        let active = store.claim("reopened").unwrap();

        let staged = store
            .stage_candidate_with(&candidate, None, &[], || {
                store.record_use("reopened").unwrap();
                drop(active);
            })
            .unwrap();

        assert!(
            !staged,
            "staging must recheck recency after claiming the lease"
        );
        assert!(layout.exists());
    }

    #[test]
    fn resuming_a_retained_session_after_the_census_preserves_the_only_stopped_layout() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let store = SavedSessions::new(
            cache.clone(),
            root.path().join("sockets"),
            root.path().join(SESSION_INDEX_FILE_NAME),
        );
        let stopped = saved_layout(&cache, "older", 1);
        let resumed = saved_layout(&cache, "newer", 2);
        drop(store.claim("older").unwrap());
        drop(store.claim("newer").unwrap());
        let mut active = None;

        let outcome = store.maintain_with(Some(1), || active = Some(store.claim("newer").unwrap()));
        assert_eq!(outcome.unwrap_err().kind(), io::ErrorKind::WouldBlock);

        assert!(stopped.is_file());
        assert!(resumed.is_file());
        assert!(active.is_some());
    }

    #[test]
    fn unrelated_startup_can_claim_identity_while_victim_unlink_is_paused() {
        use std::{sync::mpsc, thread};

        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        let store = SavedSessions::new(
            cache.clone(),
            sockets,
            root.path().join(SESSION_INDEX_FILE_NAME),
        );
        saved_layout(&cache, "victim", 1);
        drop(store.claim("victim").unwrap());
        let entry = fs::read_dir(&cache).unwrap().next().unwrap().unwrap();
        let candidate = store.candidate(&entry, &OnceCell::new()).unwrap();
        private_dir(&store.namespace_dir()).unwrap();
        private_dir(&store.staging()).unwrap();
        assert!(store
            .stage_candidate_with(&candidate, None, &[], || {})
            .unwrap());
        let (deleting, deletion_started) = mpsc::channel();
        let (resume, resume_deletion) = mpsc::channel();

        thread::scope(|scope| {
            let store = &store;
            let worker = scope.spawn(move || {
                store.finish_retirement_with("victim", |path| {
                    deleting.send(()).unwrap();
                    resume_deletion.recv_timeout(Duration::from_secs(3)).ok();
                    fs::remove_dir_all(path)
                })
            });
            deletion_started
                .recv_timeout(Duration::from_secs(3))
                .unwrap();
            let (claim_result, claim_finished) = mpsc::channel();
            scope.spawn(move || {
                let unrelated = store.claim("unrelated");
                let victim = store.claim("victim");
                let _ = claim_result.send((unrelated, victim));
            });
            let result = claim_finished.recv_timeout(Duration::from_secs(1));
            let _ = resume.send(());
            worker.join().unwrap().unwrap();
            let (unrelated, victim) =
                result.expect("unrelated startup was blocked by eviction I/O");
            assert!(unrelated.is_ok());
            assert_eq!(victim.unwrap_err().kind(), io::ErrorKind::NotFound);
        });
    }

    #[test]
    fn later_maintenance_completes_staged_deletion_after_an_unlink_error() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        let store = SavedSessions::new(
            cache.clone(),
            sockets,
            root.path().join(SESSION_INDEX_FILE_NAME),
        );
        saved_layout(&cache, "victim", 1);
        drop(store.claim("victim").unwrap());
        let entry = fs::read_dir(&cache).unwrap().next().unwrap().unwrap();
        let candidate = store.candidate(&entry, &OnceCell::new()).unwrap();
        private_dir(&store.namespace_dir()).unwrap();
        private_dir(&store.staging()).unwrap();
        assert!(store
            .stage_candidate_with(&candidate, None, &[], || {})
            .unwrap());
        store
            .finish_retirement_with("victim", |_| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "test unlink failure",
                ))
            })
            .unwrap_err();
        assert!(store.staging().join("victim").is_dir());

        store.maintain(None).unwrap();
        assert!(!store.staging().join("victim").exists());
        assert!(!store.marker("victim").exists());
    }

    #[test]
    fn a_new_policy_wins_even_if_a_worker_already_scanned_its_victim() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let store = SavedSessions::new(
            cache.clone(),
            root.path().join("sockets"),
            root.path().join(SESSION_INDEX_FILE_NAME),
        );
        let oldest = saved_layout(&cache, "oldest", 1);
        drop(store.claim("oldest").unwrap());
        store.publish_limit(1).unwrap();
        let entry = fs::read_dir(&cache).unwrap().next().unwrap().unwrap();
        let candidate = store.candidate(&entry, &OnceCell::new()).unwrap();
        private_dir(&store.staging()).unwrap();

        store.publish_limit(2).unwrap();
        assert!(!store
            .stage_candidate_with(&candidate, Some(1), &[], || {})
            .unwrap());
        assert!(oldest.exists());
    }

    #[test]
    fn maintenance_clears_old_legacy_index_residue_without_removing_recent_registrations() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        fs::create_dir_all(&sockets).unwrap();
        let index_path = root.path().join(SESSION_INDEX_FILE_NAME);
        let index = SessionIndex::open(&index_path, sockets.clone(), cache.clone()).unwrap();
        let store = SavedSessions::new(cache.clone(), sockets, index_path);
        let recent = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        index.ensure_row("orphan", 1).unwrap();
        index.ensure_row("starting", recent).unwrap();
        index.ensure_row("recoverable", 2).unwrap();
        let layout = saved_layout(&cache, "recoverable", 2);

        store.maintain(None).unwrap();

        assert!(index.get("orphan").unwrap().is_none());
        assert!(index.get("starting").unwrap().is_some());
        assert!(index.get("recoverable").unwrap().is_some());
        assert!(layout.exists());
    }

    #[test]
    fn orphan_cleanup_preserves_a_recent_registration_matching_an_old_legacy_name() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        let index_path = root.path().join(SESSION_INDEX_FILE_NAME);
        let index = SessionIndex::open(&index_path, sockets.clone(), cache.clone()).unwrap();
        let store = SavedSessions::new(cache, sockets, index_path);
        let recent = crate::session_index::now_secs();
        let id = index.register("new-session", recent).unwrap();
        index.ensure_row(&id, 1).unwrap();
        let marker = store.marker(&id);
        private_dir(marker.parent().unwrap()).unwrap();
        File::create(marker)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();

        store.maintain(None).unwrap();

        assert!(index.get("new-session").unwrap().is_some());
        assert_eq!(index.register("new-session", recent).unwrap(), id);
        assert!(index.get(&id).unwrap().is_none());
    }

    #[test]
    fn orphan_cleanup_does_not_retire_a_fresh_worktree_registration() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        let index_path = root.path().join(SESSION_INDEX_FILE_NAME);
        let index = SessionIndex::open(&index_path, sockets.clone(), cache.clone()).unwrap();
        let store = SavedSessions::new(cache, sockets, index_path);
        let id = "w-Ab_09-cD1Q";
        let lease = store.claim(id).unwrap();
        lease
            .set_modified(UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
        drop(lease);
        index
            .restore_managed_worktree("fresh-worktree", id, root.path())
            .unwrap();

        store.maintain(None).unwrap();

        assert!(index.get("fresh-worktree").unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn eviction_leaves_a_legacy_snapshot_whose_server_is_starting() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        let store = SavedSessions::new(
            cache.clone(),
            sockets.clone(),
            root.path().join(SESSION_INDEX_FILE_NAME),
        );
        let legacy = saved_layout(&cache, "older", 1);
        let newer = saved_layout(&cache, "newer", 2);
        fs::create_dir(&sockets).unwrap();
        let socket_lock = File::create(sockets.join(".older.lock")).unwrap();
        socket_lock.lock().unwrap();

        let _ = store.maintain(Some(1));

        assert!(legacy.is_file());
        assert!(newer.is_file());
    }

    #[test]
    fn a_clock_correction_cannot_keep_the_next_servers_limit_from_taking_effect() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        let store = SavedSessions::new(
            cache.clone(),
            sockets,
            root.path().join(SESSION_INDEX_FILE_NAME),
        );
        let old = saved_layout(&cache, "old", 1);
        let new = saved_layout(&cache, "new", 2);
        private_dir(&store.namespace_dir()).unwrap();
        fs::write(
            store.namespace_dir().join("limit"),
            "2 999999999999999999999\n",
        )
        .unwrap();

        store.maintain(Some(1)).unwrap();

        assert!(
            !old.exists(),
            "a later startup should replace the stored limit"
        );
        assert!(new.exists());
    }

    #[test]
    fn maintenance_reclaims_abandoned_marked_metadata_but_preserves_live_sessions() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        fs::create_dir_all(&sockets).unwrap();
        let index_path = root.path().join(SESSION_INDEX_FILE_NAME);
        let index = SessionIndex::open(&index_path, sockets.clone(), cache.clone()).unwrap();
        let store = SavedSessions::new(cache.clone(), sockets.clone(), index_path);
        let seed = |id: &str| {
            let lease = store.claim(id).unwrap();
            lease
                .set_modified(UNIX_EPOCH + Duration::from_secs(1))
                .unwrap();
            let folder = cache.join(id);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("session-metadata.kdl"), "unfinished session").unwrap();
            fs::write(folder.join("pane-0.txt"), "unfinished pane").unwrap();
            index.ensure_row(id, 1).unwrap();
            lease
        };
        drop(seed("abandoned"));
        #[cfg(unix)]
        drop(std::os::unix::net::UnixListener::bind(sockets.join("abandoned")).unwrap());
        let active = seed("active");
        #[cfg(unix)]
        let older_build = {
            drop(seed("older-build"));
            std::os::unix::net::UnixListener::bind(sockets.join("older-build")).unwrap()
        };

        store.maintain(None).unwrap();

        assert!(
            !cache.join("abandoned").exists(),
            "crash metadata must age out"
        );
        assert!(index.get("abandoned").unwrap().is_none());
        assert!(!store.marker("abandoned").exists());
        assert!(cache.join("active/session-metadata.kdl").exists());
        assert!(index.get("active").unwrap().is_some());
        #[cfg(unix)]
        {
            assert!(cache.join("older-build/session-metadata.kdl").exists());
            assert!(index.get("older-build").unwrap().is_some());
            drop(older_build);
        }
        drop(active);
    }

    #[test]
    fn an_override_cannot_adopt_a_live_cache_owned_by_a_legacy_namespace() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        let default = root.path().join(SESSION_INDEX_FILE_NAME);
        let index = SessionIndex::open(&default, sockets.clone(), cache.clone()).unwrap();
        index.ensure_row("legacy", 1).unwrap();
        let layout = saved_layout(&cache, "legacy", 1);
        assert!(layout.is_file());
        fs::create_dir_all(&sockets).unwrap();
        #[cfg(unix)]
        let _legacy = std::os::unix::net::UnixListener::bind(sockets.join("legacy")).unwrap();
        let other = SavedSessions::new(
            cache,
            root.path().join("other-sockets"),
            root.path().join("session_index-123456789abc.sqlite"),
        );

        assert!(other.claim("legacy").is_err());
        assert!(!other.marker("legacy").exists());
    }

    #[test]
    fn an_interrupted_marker_creation_does_not_transfer_legacy_ownership() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        let default = root.path().join(SESSION_INDEX_FILE_NAME);
        let index = SessionIndex::open(&default, sockets.clone(), cache.clone()).unwrap();
        index.ensure_row("legacy", 1).unwrap();
        saved_layout(&cache, "legacy", 1);
        let original = SavedSessions::new(cache.clone(), sockets, default);
        let alternate = SavedSessions::new(
            cache,
            root.path().join("other-sockets"),
            root.path().join("session_index-123456789abc.sqlite"),
        );
        let marker = original.marker("legacy");
        private_dir(marker.parent().unwrap()).unwrap();
        fs::File::create(&marker).unwrap();

        assert!(alternate.claim("legacy").is_err());
        assert!(fs::read(&marker).unwrap().is_empty());
        assert!(original.claim("legacy").is_ok());
        assert_eq!(fs::read_to_string(marker).unwrap(), SESSION_INDEX_FILE_NAME);
    }

    #[test]
    fn maintenance_retires_proven_legacy_sessions_with_interrupted_markers() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("sockets");
        let index_path = root.path().join(SESSION_INDEX_FILE_NAME);
        let index = SessionIndex::open(&index_path, sockets.clone(), cache.clone()).unwrap();
        let store = SavedSessions::new(cache.clone(), sockets, index_path);
        let legacy = saved_layout(&cache, "old-legacy", 1);
        let newer = saved_layout(&cache, "newer", 2);
        for id in ["old-legacy", "orphan"] {
            index.ensure_row(id, 1).unwrap();
            let marker = store.marker(id);
            private_dir(marker.parent().unwrap()).unwrap();
            File::create(&marker)
                .unwrap()
                .set_modified(UNIX_EPOCH)
                .unwrap();
        }
        let abandoned = cache.join("orphan");
        fs::create_dir_all(&abandoned).unwrap();
        fs::write(abandoned.join("session-metadata.kdl"), "stopped").unwrap();

        store.maintain(Some(1)).unwrap();

        assert!(!legacy.exists());
        assert!(newer.exists());
        assert!(!abandoned.exists());
        for id in ["old-legacy", "orphan"] {
            assert!(!store.marker(id).exists());
            assert!(index.get(id).unwrap().is_none());
        }
    }

    #[test]
    fn rebuilding_another_index_preserves_the_owner_of_unmarked_saved_layouts() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("default-sockets");
        let default = root.path().join(SESSION_INDEX_FILE_NAME);
        let index = SessionIndex::open(&default, sockets.clone(), cache.clone()).unwrap();
        let registered = index.register("known", 1).unwrap();
        index.ensure_row("legacy", 1).unwrap();
        saved_layout(&cache, &registered, 1);
        saved_layout(&cache, "legacy", 1);
        let override_path = root.path().join("session_index-123456789abc.sqlite");
        let alternate =
            SessionIndex::open(&override_path, root.path().join("override"), cache.clone())
                .unwrap();
        let original = SavedSessions::new(cache, sockets, default);

        assert!(alternate.get(&registered).unwrap().is_none());
        assert!(alternate.get("legacy").unwrap().is_none());
        assert!(
            original.claim(&registered).is_ok(),
            "a backfill must not make the registered owner ambiguous"
        );
        assert!(
            original.claim("legacy").is_ok(),
            "a backfill must not shadow the established legacy owner"
        );
    }

    #[test]
    fn deleting_an_unmarked_saved_layout_respects_foreign_ownership() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("default-sockets");
        let default = root.path().join(SESSION_INDEX_FILE_NAME);
        let _index = SessionIndex::open(&default, sockets.clone(), cache.clone()).unwrap();
        let alternate = SessionIndex::open(
            &root.path().join("session_index-123456789abc.sqlite"),
            root.path().join("override"),
            cache.clone(),
        )
        .unwrap();
        alternate.ensure_row("legacy", 1).unwrap();
        let layout = saved_layout(&cache, "legacy", 1);
        let original = SavedSessions::new(cache, sockets, default);

        assert!(!original.remove_saved("legacy").unwrap());
        assert!(layout.is_file());
        assert!(alternate.get("legacy").unwrap().is_some());
    }

    #[test]
    fn only_the_owner_discovers_a_legacy_saved_layout() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let owner_sockets = root.path().join("owner-sockets");
        let owner_index = root.path().join(SESSION_INDEX_FILE_NAME);
        let other_sockets = root.path().join("other-sockets");
        let other_index = root.path().join("session_index-123456789abc.sqlite");
        let index = SessionIndex::open(&owner_index, owner_sockets.clone(), cache.clone()).unwrap();
        let _other =
            SessionIndex::open(&other_index, other_sockets.clone(), cache.clone()).unwrap();
        let owner = SavedSessions::new(cache.clone(), owner_sockets, owner_index);
        let other = SavedSessions::new(cache.clone(), other_sockets, other_index);

        index.ensure_row("legacy", 1).unwrap();
        saved_layout(&cache, "legacy", 1);
        assert!(owner.can_discover("legacy"));
        assert!(!other.can_discover("legacy"));

        let marker = owner.marker("legacy");
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        File::create(marker).unwrap();
        assert!(owner.can_discover("legacy"));
        assert!(!other.can_discover("legacy"));
    }

    #[test]
    fn registering_a_name_in_another_namespace_cannot_adopt_its_legacy_layout() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("default-sockets");
        let default = root.path().join(SESSION_INDEX_FILE_NAME);
        let index = SessionIndex::open(&default, sockets.clone(), cache.clone()).unwrap();
        index.ensure_row("legacy", 1).unwrap();
        saved_layout(&cache, "legacy", 1);
        let alternate = SessionIndex::open(
            &root.path().join("session_index-123456789abc.sqlite"),
            root.path().join("override"),
            cache.clone(),
        )
        .unwrap();
        let original = SavedSessions::new(cache, sockets, default);

        assert_ne!(alternate.register("legacy", 2).unwrap(), "legacy");
        assert!(original.claim("legacy").is_ok());
    }

    #[test]
    fn a_corrupt_sibling_index_does_not_prevent_rebuilding_owned_layouts() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        let sockets = root.path().join("default-sockets");
        let default = root.path().join(SESSION_INDEX_FILE_NAME);
        let original = SavedSessions::new(cache.clone(), sockets.clone(), default.clone());
        saved_layout(&cache, "owned", 1);
        drop(original.claim("owned").unwrap());
        saved_layout(&cache, "unknown", 1);
        fs::write(
            root.path().join("session_index-123456789abc.sqlite"),
            "incomplete database",
        )
        .unwrap();

        let rebuilt = SessionIndex::open(&default, sockets, cache).unwrap();
        assert!(rebuilt.get("owned").unwrap().is_some());
        assert!(rebuilt.get("unknown").unwrap().is_none());
    }

    #[test]
    fn an_override_backfill_does_not_assign_an_owner_to_unknown_legacy_layouts() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("session_info");
        saved_layout(&cache, "unknown", 1);
        let override_path = root.path().join("session_index-123456789abc.sqlite");
        let sockets = root.path().join("override");
        let rebuilt = SessionIndex::open(&override_path, sockets.clone(), cache.clone()).unwrap();
        let store = SavedSessions::new(cache, sockets, override_path);

        assert!(rebuilt.get("unknown").unwrap().is_none());
        assert!(store.claim("unknown").is_err());
    }
}
