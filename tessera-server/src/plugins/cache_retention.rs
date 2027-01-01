//! Asynchronous retention for storage owned by native components.

use std::collections::BTreeMap;
use std::fs::{self, File, Metadata, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::{Duration, SystemTime};
use tokio::sync::Notify;
use uuid::Uuid;

const LEASE_NAME: &str = ".tessera-storage.lease";
const MAINTENANCE_LOCK: &str = ".tessera-plugin-storage.lock";
const SCAN_LOCK: &str = ".tessera-plugin-scan.lock";
const TRASH_DIR: &str = ".tessera-plugin-trash";
// Older daemons use `plugin_cache` without a lease and can still be running.
pub(super) const CACHE_DIR: &str = "plugin_cache-v2";
const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(15 * 60);
const DEBOUNCE: Duration = Duration::from_secs(15);
const PRODUCTION_POLICY: Policy = Policy {
    cache_entries: 64,
    cache_bytes: 128 * 1024 * 1024,
    cache_age: Duration::from_secs(30 * 86_400),
    scratch_age: Duration::from_secs(7 * 86_400),
};
const RELEASE_MARKERS_TO_KEEP: usize = 10;

struct Policy {
    cache_entries: usize,
    cache_bytes: u64,
    cache_age: Duration,
    scratch_age: Duration,
}

static MAINTENANCE: Notify = Notify::const_new();
static START_MAINTENANCE: Once = Once::new();

pub(super) fn schedule() {
    START_MAINTENANCE.call_once(|| {
        crate::global_async_runtime::get_tokio_runtime().spawn(async {
            let mut ticker = tokio::time::interval(MAINTENANCE_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                let result = tokio::task::spawn_blocking(|| {
                    let root = &*tessera_utils::consts::TESSERA_CACHE_DIR;
                    let plugins = maintain(root, &PRODUCTION_POLICY, SystemTime::now());
                    let release_notes = prune_release_markers(root, tessera_utils::consts::VERSION);
                    let debug_logs = tessera_utils::logging::maintain_terminal_debug_logs();
                    plugins.and(release_notes).and(debug_logs)
                })
                .await;
                match result {
                    Ok(Ok(())) => {},
                    Ok(Err(error)) => log::warn!("Could not maintain plugin storage: {error}"),
                    Err(error) => log::warn!("Plugin storage maintenance stopped: {error}"),
                }
                tokio::select! {
                    _ = ticker.tick() => {},
                    _ = MAINTENANCE.notified() => {
                        tokio::time::sleep(DEBOUNCE).await;
                    },
                }
            }
        });
    });
    MAINTENANCE.notify_one();
}

pub(super) struct StorageLease {
    cache: File,
    enclosing_caches: Vec<File>,
    scratch: File,
}

impl Drop for StorageLease {
    fn drop(&mut self) {
        let now = SystemTime::now();
        let _ = self.cache.set_modified(now);
        for cache in &self.enclosing_caches {
            let _ = cache.set_modified(now);
        }
        let _ = self.scratch.set_modified(now);
        MAINTENANCE.notify_one();
    }
}

fn ordinary_directory(path: &Path) -> io::Result<()> {
    if let Err(error) = fs::create_dir(path) {
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
    if fs::symlink_metadata(path)?.is_dir() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a directory",
        ))
    }
}

fn storage_subdirectories(root: &Path, path: &Path, create: bool) -> io::Result<()> {
    let invalid_path =
        || io::Error::new(io::ErrorKind::InvalidInput, "Invalid plugin storage path");
    let relative = path.strip_prefix(root).map_err(|_| invalid_path())?;
    let mut directory = root.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(component) = component else {
            return Err(invalid_path());
        };
        directory.push(component);
        if create {
            ordinary_directory(&directory)?;
        } else if !fs::symlink_metadata(&directory)?.is_dir() {
            return Err(invalid_path());
        }
    }
    Ok(())
}

fn open_lease(path: &Path, create: bool) -> io::Result<File> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected a lease file",
            ));
        },
        Ok(_) => {},
        Err(error) if error.kind() == io::ErrorKind::NotFound && create => {},
        Err(error) => return Err(error),
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .open(path)
}

fn maintenance_lock(root: &Path) -> io::Result<File> {
    let lock = open_lease(&root.join(MAINTENANCE_LOCK), true)?;
    lock.lock()?;
    Ok(lock)
}

pub(super) fn lease_paths(root: &Path, cache: &Path, data: &Path) -> io::Result<StorageLease> {
    let scratch_name = data
        .strip_prefix(root)
        .ok()
        .and_then(|relative| relative.components().next())
        .and_then(|component| component.as_os_str().to_str())
        .filter(|name| Uuid::parse_str(name).is_ok());
    let Some(scratch_name) = scratch_name else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid plugin storage paths",
        ));
    };
    if cache.file_name().and_then(|name| name.to_str()) != Some(CACHE_DIR)
        || cache.parent() == Some(root)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid plugin cache path",
        ));
    }

    fs::create_dir_all(root)?;
    let guard = maintenance_lock(root)?;
    let scratch_root = root.join(scratch_name);
    ordinary_directory(&scratch_root)?;
    storage_subdirectories(root, cache, true)?;

    let cache_lease = open_lease(&cache.join(LEASE_NAME), true)?;
    let scratch_lease = open_lease(&scratch_root.join(LEASE_NAME), true)?;
    cache_lease.lock_shared()?;
    scratch_lease.lock_shared()?;
    let now = SystemTime::now();
    cache_lease.set_modified(now)?;
    scratch_lease.set_modified(now)?;
    let mut enclosing_caches = Vec::new();
    for enclosing in cache.ancestors().skip(1).take_while(|path| *path != root) {
        if enclosing.file_name().and_then(|name| name.to_str()) == Some(CACHE_DIR) {
            // A registered nested name can put its cache below another
            // component's cache. Keep that whole tree pinned while in use.
            let lease = open_lease(&enclosing.join(LEASE_NAME), true)?;
            lease.lock_shared()?;
            lease.set_modified(now)?;
            enclosing_caches.push(lease);
        }
    }
    // Create the instance path after holding both leases. The filesystem walk
    // and recursive removal are performed only by maintenance.
    drop(guard);
    storage_subdirectories(&scratch_root, data, true)?;
    MAINTENANCE.notify_one();
    Ok(StorageLease {
        cache: cache_lease,
        enclosing_caches,
        scratch: scratch_lease,
    })
}

fn lease_timestamp(path: &Path) -> Option<SystemTime> {
    let metadata = fs::symlink_metadata(path.join(LEASE_NAME)).ok()?;
    metadata
        .is_file()
        .then(|| metadata.modified().ok())
        .flatten()
}

fn scan_cache(
    path: PathBuf,
    last_used: SystemTime,
    caches: &mut Vec<CacheEntry>,
) -> io::Result<()> {
    let mut todo = vec![path.to_path_buf()];
    let mut used = 0u64;
    while let Some(path) = todo.pop() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            // DirEntry metadata never follows symbolic links.
            let metadata = entry.metadata()?;
            if metadata.is_dir() {
                let child = entry.path();
                let nested = (entry.file_name() == CACHE_DIR)
                    .then(|| lease_timestamp(&child))
                    .flatten();
                if let Some(nested_last_used) = nested {
                    // Count the leased subtree once, under its own policy entry.
                    scan_cache(child, nested_last_used, caches)?;
                } else {
                    todo.push(child);
                }
            } else {
                used = used.saturating_add(metadata.len());
            }
        }
    }
    caches.push(CacheEntry {
        path,
        used,
        last_used,
    });
    Ok(())
}

fn directory_metadata(path: &Path) -> Option<Metadata> {
    fs::symlink_metadata(path).ok().filter(Metadata::is_dir)
}

struct CacheEntry {
    path: PathBuf,
    used: u64,
    last_used: SystemTime,
}

fn try_detach(
    root: &Path,
    path: &Path,
    last_used: SystemTime,
    remove_empty_parent: bool,
) -> io::Result<bool> {
    let detached = {
        let _guard = maintenance_lock(root)?;
        if directory_metadata(path).is_none() {
            return Ok(false);
        }
        storage_subdirectories(root, path, false)?;
        let lease = match open_lease(&path.join(LEASE_NAME), false) {
            Ok(lease) => lease,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        match lease.try_lock() {
            Ok(()) => {},
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        if lease.metadata()?.modified()? != last_used {
            return Ok(false);
        }
        let trash = root.join(TRASH_DIR);
        ordinary_directory(&trash)?;
        let detached = trash.join(Uuid::new_v4().to_string());
        fs::rename(path, &detached)?;
        if remove_empty_parent {
            for parent in path
                .ancestors()
                .skip(1)
                .take_while(|parent| *parent != root)
            {
                if fs::remove_dir(parent).is_err() {
                    break;
                }
            }
        }
        detached
    };
    remove_detached(&detached)?;
    Ok(true)
}

fn remove_detached(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn report_first_error<T>(result: io::Result<T>, first: &mut Option<io::Error>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            first.get_or_insert(error);
            None
        },
    }
}

fn maintain(root: &Path, policy: &Policy, now: SystemTime) -> io::Result<()> {
    fs::create_dir_all(root)?;
    let scan = open_lease(&root.join(SCAN_LOCK), true)?;
    match scan.try_lock() {
        Ok(()) => {},
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    let mut first_error = None;
    let trash = root.join(TRASH_DIR);
    if directory_metadata(&trash).is_some() {
        for entry in fs::read_dir(&trash)?.filter_map(Result::ok) {
            if entry.file_type().is_ok_and(|kind| kind.is_dir())
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| Uuid::parse_str(name).is_ok())
            {
                report_first_error(remove_detached(&entry.path()), &mut first_error);
            }
        }
    }
    let mut caches = Vec::new();
    let mut plugin_parents = Vec::new();
    for entry in fs::read_dir(root)?.filter_map(Result::ok) {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| Uuid::parse_str(name).is_ok())
        {
            // Legacy folders with no ownership marker may belong to an older
            // server that is still running. Reclaim only established roots.
            if let Some(last_used) = lease_timestamp(&path) {
                if now
                    .duration_since(last_used)
                    .is_ok_and(|age| age >= policy.scratch_age)
                {
                    report_first_error(try_detach(root, &path, last_used, false), &mut first_error);
                }
            }
            continue;
        }
        let nested = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with("tessera:") || name.starts_with("tessera_"));
        plugin_parents.push((path, nested));
    }
    while let Some((parent, nested)) = plugin_parents.pop() {
        // Native distribution tags can contain slashes. Walk those namespaces
        // without ever treating the cache payload itself as storage roots.
        if nested {
            if let Some(children) = report_first_error(fs::read_dir(&parent), &mut first_error) {
                for child in children.filter_map(Result::ok) {
                    if child.file_name() != CACHE_DIR
                        && child.file_name() != "plugin_cache"
                        && child.file_type().is_ok_and(|kind| kind.is_dir())
                    {
                        plugin_parents.push((child.path(), true));
                    }
                }
            }
        }
        let path = parent.join(CACHE_DIR);
        if directory_metadata(&path).is_none() {
            continue;
        }
        let Some(last_used) = lease_timestamp(&path) else {
            continue;
        };
        report_first_error(scan_cache(path, last_used, &mut caches), &mut first_error);
    }
    caches.sort_by(|a, b| {
        a.last_used
            .cmp(&b.last_used)
            .then_with(|| a.path.cmp(&b.path))
    });
    let mut remaining: BTreeMap<_, _> = caches
        .iter()
        .map(|entry| (entry.path.clone(), entry.used))
        .collect();
    let mut bytes = remaining.values().copied().fold(0u64, u64::saturating_add);
    for entry in caches {
        if !remaining.contains_key(&entry.path) {
            continue;
        }
        let aged = now
            .duration_since(entry.last_used)
            .is_ok_and(|age| age >= policy.cache_age);
        if aged || remaining.len() > policy.cache_entries || bytes > policy.cache_bytes {
            let detached = try_detach(root, &entry.path, entry.last_used, true);
            if report_first_error(detached, &mut first_error) == Some(true) {
                // Detaching an enclosing cache detaches all of its nested caches.
                let detached: Vec<_> = remaining
                    .range(entry.path.clone()..)
                    .map(|(path, _)| path)
                    .take_while(|path| path.starts_with(&entry.path))
                    .cloned()
                    .collect();
                for path in detached {
                    if let Some(used) = remaining.remove(&path) {
                        bytes = bytes.saturating_sub(used);
                    }
                }
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn prune_release_markers(root: &Path, current: &str) -> io::Result<()> {
    let mut markers = Vec::new();
    for entry in fs::read_dir(root)?.filter_map(Result::ok) {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let core = name.split_once('-').map_or(name, |(core, _)| core);
        let mut version = core.split('.');
        let Some((major, minor, patch)) = version
            .next()
            .and_then(|value| value.parse::<u64>().ok())
            .zip(version.next().and_then(|value| value.parse::<u64>().ok()))
            .zip(version.next().and_then(|value| value.parse::<u64>().ok()))
            .map(|((major, minor), patch)| (major, minor, patch))
        else {
            continue;
        };
        if version.next().is_some() {
            continue;
        }
        let path = entry.path().join("seen_release_notes");
        if fs::symlink_metadata(&path)
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() == 0)
        {
            markers.push((name == current, (major, minor, patch), path));
        }
    }
    markers.sort_unstable_by(|a, b| b.cmp(a));
    for (_, _, path) in markers.into_iter().skip(RELEASE_MARKERS_TO_KEEP) {
        if let Err(error) = fs::remove_file(&path) {
            if error.kind() != io::ErrorKind::NotFound {
                return Err(error);
            }
        }
        if let Some(parent) = path.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::native_bridge::make_plugin_url_path_safe;
    use std::io::Read;
    use std::path::PathBuf;
    use uuid::Uuid;

    fn policy() -> Policy {
        Policy {
            cache_entries: 1,
            cache_bytes: 12,
            cache_age: Duration::from_secs(60),
            scratch_age: Duration::from_secs(80),
        }
    }

    fn join_paths(root: &Path, plugin: &str) -> (PathBuf, PathBuf) {
        let scratch = root.join(Uuid::new_v4().to_string());
        (root.join(plugin).join(CACHE_DIR), scratch.join("instance"))
    }

    #[test]
    fn plugin_retention_preserves_live_storage_and_reclaims_it_after_release() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let now = SystemTime::now();
        let (cache, data) = join_paths(root, "first");
        let lease = lease_paths(root, &cache, &data).unwrap();
        fs::write(cache.join("cache-entry"), b"12345678").unwrap();
        fs::write(data.join("scratch-entry"), b"owned").unwrap();
        fs::write(root.join("permissions.kdl"), b"preserve").unwrap();

        let future = now + Duration::from_secs(120);
        maintain(root, &policy(), future).unwrap();
        assert!(cache.join("cache-entry").exists());
        assert!(data.join("scratch-entry").exists());

        drop(lease);
        maintain(root, &policy(), future).unwrap();
        assert!(!cache.exists());
        assert!(!data.parent().unwrap().exists());
        assert_eq!(fs::read(root.join("permissions.kdl")).unwrap(), b"preserve");
    }

    #[test]
    fn an_active_scan_coalesces_other_scans_without_blocking_plugin_leases() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let scan = open_lease(&root.join(SCAN_LOCK), true).unwrap();
        scan.lock().unwrap();
        let (cache, scratch) = join_paths(root, "plugin");
        drop(lease_paths(root, &cache, &scratch).unwrap());
        let future = SystemTime::now() + Duration::from_secs(120);

        maintain(root, &policy(), future).unwrap();
        assert!(cache.exists(), "a second scan must skip the shared cache");

        drop(scan);
        maintain(root, &policy(), future).unwrap();
        assert!(!cache.exists());
    }
    #[test]
    fn plugin_retention_bounds_cache_size_and_count_before_age_expiry() {
        let limits = [
            Policy {
                cache_entries: 10,
                ..policy()
            },
            Policy {
                cache_bytes: 1024,
                ..policy()
            },
        ];
        for limits in &limits {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            let (first, first_data) = join_paths(root, "a");
            let (second, second_data) = join_paths(root, "b");
            drop(lease_paths(root, &first, &first_data).unwrap());
            fs::write(first.join("entry"), b"12345678").unwrap();
            drop(lease_paths(root, &second, &second_data).unwrap());
            fs::write(second.join("entry"), b"12345678").unwrap();

            let now = SystemTime::now();
            open_lease(&first.join(LEASE_NAME), false)
                .unwrap()
                .set_modified(now - Duration::from_secs(2))
                .unwrap();
            maintain(root, limits, now).unwrap();
            assert!(!first.exists());
            assert!(second.join("entry").exists());
        }
    }

    #[test]
    fn registered_component_names_can_use_nested_paths_and_age_out() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let (_, scratch) = join_paths(root, "unused");
        let distribution = root.join(make_plugin_url_path_safe(
            "tessera:some-distribution".into(),
        ));
        let cache = distribution.join("custom").join(CACHE_DIR);
        let lease = lease_paths(root, &cache, &scratch);
        assert!(lease.is_ok(), "nested component paths are supported");
        fs::write(cache.join("entry"), b"custom component").unwrap();
        drop(lease);
        maintain(
            root,
            &policy(),
            SystemTime::now() + Duration::from_secs(120),
        )
        .unwrap();
        assert!(!cache.exists());
        assert!(!distribution.exists());
    }

    #[test]
    fn a_nested_live_cache_protects_its_enclosing_cache_from_eviction() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let distribution = make_plugin_url_path_safe("tessera:distribution".into());
        let (outer, outer_scratch) = join_paths(root, &distribution);
        let (_, inner_scratch) = join_paths(root, "nested");
        let inner = outer.join("nested").join(CACHE_DIR);
        drop(lease_paths(root, &outer, &outer_scratch).unwrap());
        let live = lease_paths(root, &inner, &inner_scratch).unwrap();
        fs::write(inner.join("entry"), b"live").unwrap();
        let future = SystemTime::now() + Duration::from_secs(120);

        maintain(root, &policy(), future).unwrap();
        assert!(inner.join("entry").exists());
        drop(live);
        maintain(root, &policy(), future).unwrap();
        assert!(!outer.exists());
    }

    #[test]
    fn an_expired_nested_cache_is_reclaimed_while_its_enclosing_cache_is_live() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let distribution = make_plugin_url_path_safe("tessera:distribution".into());
        let (outer, outer_scratch) = join_paths(root, &distribution);
        let (_, inner_scratch) = join_paths(root, "nested");
        let inner = outer.join("nested").join(CACHE_DIR);
        let _outer_lease = lease_paths(root, &outer, &outer_scratch).unwrap();
        fs::write(outer.join("entry"), b"live").unwrap();
        drop(lease_paths(root, &inner, &inner_scratch).unwrap());
        fs::write(inner.join("entry"), b"idle").unwrap();

        maintain(
            root,
            &policy(),
            SystemTime::now() + Duration::from_secs(120),
        )
        .unwrap();

        assert!(outer.join("entry").is_file());
        assert!(!inner.exists());
        assert!(outer.join(LEASE_NAME).is_file());
    }

    // The child uses the same production lock acquisition as the plugin loader.
    #[test]
    fn plugin_cache_process_holder() {
        let Some(root) = std::env::var_os("TESSERA_TEST_PLUGIN_LEASE_ROOT").map(PathBuf::from)
        else {
            return;
        };
        let (cache, data) = join_paths(&root, "leased-by-child");
        let _lease = lease_paths(&root, &cache, &data).unwrap();
        fs::write(cache.join("entry"), b"live").unwrap();
        fs::write(root.join("holder-pending"), data.to_str().unwrap()).unwrap();
        fs::rename(root.join("holder-pending"), root.join("holder-ready")).unwrap();
        let _ = io::stdin().read(&mut [0u8; 1]);
    }

    #[test]
    fn active_plugin_cache_is_never_evicted_across_processes() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let test = module_path!()
            .split_once("::")
            .map_or("", |(_, modules)| modules);
        let exact = if test.is_empty() {
            "tests::plugin_cache_process_holder".to_owned()
        } else {
            format!("{test}::plugin_cache_process_holder")
        };
        let mut holder = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &exact])
            .env("TESSERA_TEST_PLUGIN_LEASE_ROOT", root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let ready = root.join("holder-ready");
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        while std::time::Instant::now() < deadline && !ready.exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        if !ready.exists() {
            let _ = holder.kill();
            let _ = holder.wait();
            panic!("plugin storage holder failed to start");
        }
        let scratch = PathBuf::from(fs::read_to_string(&ready).unwrap());
        let path = root.join("leased-by-child").join(CACHE_DIR);
        let future = SystemTime::now() + Duration::from_secs(180);
        let result = maintain(root, &policy(), future);
        let while_owned = path.join("entry").exists() && scratch.exists();
        // Abrupt termination does not run the lease destructor.
        holder.kill().unwrap();
        let _ = holder.wait().unwrap();

        result.unwrap();
        assert!(while_owned);
        maintain(root, &policy(), future).unwrap();
        assert!(!path.exists());
        assert!(!scratch.parent().unwrap().exists());
    }

    #[test]
    fn release_marker_retention_preserves_current_and_unrelated_files() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let current = "0.0.0";
        for i in 0..12 {
            let path = root.join(format!("0.{i}.0"));
            fs::create_dir(&path).unwrap();
            fs::write(path.join("seen_release_notes"), []).unwrap();
        }
        let expired = root.join("0.1.0");
        fs::write(expired.join("unrelated-data"), b"keep").unwrap();
        let unowned = root.join("personal");
        fs::create_dir(&unowned).unwrap();
        fs::write(unowned.join("seen_release_notes"), []).unwrap();

        prune_release_markers(root, current).unwrap();
        assert!(root.join(current).join("seen_release_notes").exists());
        assert!(!expired.join("seen_release_notes").exists());
        assert!(!root.join("0.2.0").exists());
        assert!(root.join("0.3.0").join("seen_release_notes").exists());
        assert!(unowned.join("seen_release_notes").exists());
        assert_eq!(fs::read(expired.join("unrelated-data")).unwrap(), b"keep");
    }
}
