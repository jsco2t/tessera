//! Owned Git worktrees associated with immutable Tessera session identities.
//!
//! Intent is committed before Git effects. Creation, runtime and removal share a
//! persistent OS lease; removed records remain as tombstones against stale starts.
use rusqlite::{params, Connection, OptionalExtension};
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WorktreeSession {
    pub session_id: String,
    pub parent_id: String,
    pub name: String,
    pub parent_name: String,
    pub branch: String,
    pub path: PathBuf,
    pub common_dir: PathBuf,
    pub admin_dir: PathBuf,
    pub base_commit: String,
    pub state: String,
    /// Current index names are advisory display data, never durable ownership.
    #[serde(skip)]
    pub registered_name: Option<String>,
    #[serde(skip)]
    pub registered_parent_name: Option<String>,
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
        .filter(|r| r.state != "removed" && family.contains(&r.session_id))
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

struct GitFailure {
    message: String,
    drained: bool,
}

fn git_process(cwd: &Path, args: &[&str]) -> std::result::Result<String, GitFailure> {
    let child = Command::new("git")
        .current_dir(cwd)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .args(args)
        .spawn()
        .map_err(|e| GitFailure {
            message: format!("Cannot run Git: {e}. Install Git and try again."),
            drained: true,
        })?;
    let output = child.wait_with_output().map_err(|e| GitFailure {
        message: format!(
            "Could not confirm Git completion: {e}. Inspect the running Git operation."
        ),
        drained: false,
    })?;
    if !output.status.success() {
        return Err(GitFailure {
            message: format!(
                "Git {} failed: {}",
                args.first().unwrap_or(&""),
                String::from_utf8_lossy(&output.stderr).trim()
            ),
            drained: true,
        });
    }
    String::from_utf8(output.stdout)
        .map(|mut stdout| {
            // Git terminates its output with a newline. Other whitespace can
            // be part of a repository path.
            if stdout.ends_with('\n') {
                stdout.pop();
                #[cfg(windows)]
                if stdout.ends_with('\r') {
                    stdout.pop();
                }
            }
            stdout
        })
        .map_err(|e| GitFailure {
            message: e.to_string(),
            drained: true,
        })
}
fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    git_process(cwd, args).map_err(|failure| failure.message)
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
        Self::runtime_lease_at(&root, &root.join("custody.sqlite"), id)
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
                Self::durable_custody_contains(&root.join("custody.sqlite"), id)
            },
            Err(error) => Err(error.to_string()),
        }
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

    fn runtime_lease_at(root: &Path, index: &Path, id: &str) -> Result<Option<LeasedWorktree>> {
        if !crate::data::session_management_id_is_valid(id) {
            // Managed IDs are generated safe components; legacy ordinary
            // sessions retain their existing name-based startup fallback.
            return Ok(None);
        }
        match fs::symlink_metadata(root.join("leases").join(id)) {
            Err(marker_error) if marker_error.kind() == std::io::ErrorKind::NotFound => {
                if !Self::durable_custody_contains(index, id)? {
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
        store.runtime_lease(id)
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
        conn.execute_batch("CREATE TABLE IF NOT EXISTS managed_worktrees (id TEXT PRIMARY KEY, record TEXT NOT NULL);").map_err(error)?;
        Ok(Self { root, conn })
    }

    fn save(&self, record: &WorktreeSession) -> Result<()> {
        self.conn.execute("INSERT INTO managed_worktrees(id, record) VALUES (?1, ?2) ON CONFLICT(id) DO UPDATE SET record=excluded.record", params![record.session_id, serde_json::to_string(record).map_err(error)?]).map_err(error)?;
        Ok(())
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
        records.retain(|record| record.state != "removed");
        Ok(records)
    }

    pub fn list_related(&self, source_id: &str) -> Result<Vec<WorktreeSession>> {
        // A removed worktree still connects its descendants to their family.
        Ok(related_worktrees(self.custody_records()?, source_id))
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
        let changed: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM managed_worktrees WHERE id=?1
             AND (json_extract(record,'$.name') IS NOT ?2
                  OR json_extract(record,'$.parent_name') IS NOT ?3))",
                params![id, name, parent_name],
                |row| row.get(0),
            )
            .map_err(error)?;
        if !changed {
            return Ok(());
        }
        self.conn.execute("UPDATE managed_worktrees SET record=json_set(record,'$.name',?2,'$.parent_name',?3) WHERE id=?1",params![id,name,parent_name]).map_err(error)?;
        Ok(())
    }
    pub fn ready_for_open(&self, id: &str) -> Result<WorktreeSession> {
        let record = self.get(id)?.ok_or(
            "This session has no owned worktree. Use n in the worktree navigator to create one."
                .to_owned(),
        )?;
        if record.state != "ready" {
            return Err(format!("Worktree is {}. Inspect its recorded state and recovery guidance before opening it.",record.state));
        }
        self.verify_checkout(&record)?;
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
        let mut record = self.ready_for_open(id)?;
        let (name, inserted) = restore(&record)?;
        record.name = name;
        if self.get(id)?.is_none_or(|current| current.state != "ready") {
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
        if self.get(id)?.is_none() {
            return Ok(None);
        }
        let lease = self.lease(id)?;
        let record = self.get(id)?.ok_or("Missing worktree custody record")?;
        if record.state != "ready" {
            return Err(format!("Worktree session is {}. Open Git worktrees from Sessions to clean up or recreate this worktree.",record.state));
        }
        self.verify_checkout(&record)?;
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
        if !crate::data::session_management_id_is_valid(parent_id) {
            return Err("The source session has no stable identity. Start a Tessera session in a Git repository and try again.".into());
        }
        let common=git(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .map_err(|e| format!("This session is not in a Git repository. Start Tessera in a Git checkout. Open Git worktrees from Sessions and press n. {e}"))?;
        if git(cwd, &["rev-parse", "--is-bare-repository"])? != "false" {
            return Err("Start Tessera in a non-bare Git repository checkout. Open Git worktrees from Sessions and press n.".into());
        }
        git(cwd, &["check-ref-format", "--branch", branch])?;
        let base_commit = git(cwd, &["rev-parse", "--verify", "HEAD^{commit}"])?;
        let id = crate::sessions::generate_session_id();
        let _lease = self.new_lease(&id)?;
        let common_dir = fs::canonicalize(common).map_err(error)?;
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
            path: self.root.join(&id),
            admin_dir: common_dir.join("worktrees").join(&id),
            common_dir,
            base_commit,
            state: "planned".into(),
            registered_name: None,
            registered_parent_name: None,
        };
        if record.path.symlink_metadata().is_ok() || record.admin_dir.symlink_metadata().is_ok() {
            return Err("Worktree path is already occupied. Choose a new worktree.".into());
        }
        self.save(&record)?;
        let result = (|| {
            self.materialize(&mut record)?;
            reserve(&record)?;
            record.state = "ready".into();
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
        failed_state: &str,
    ) -> Result<()> {
        match git_process(&record.common_dir, args) {
            Ok(_) => Ok(()),
            Err(failure) => {
                if failure.drained {
                    record.state = failed_state.into();
                    self.save(record)?;
                }
                Err(failure.message)
            },
        }
    }

    fn materialize(&self, record: &mut WorktreeSession) -> Result<()> {
        let marker = Self::marker(record);
        let branch_ref = format!("refs/heads/{}", record.branch);
        let base = record.base_commit.clone();
        let branch = record.branch.clone();
        let path = record
            .path
            .to_str()
            .ok_or("Worktree path is not UTF-8")?
            .to_owned();
        record.state = "materializing".into();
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
            "materialization-failed",
        )?;
        self.mutate_git(
            record,
            &["worktree", "add", "--", &path, &branch],
            "materialization-failed",
        )?;
        record.state = "materialized".into();
        self.save(record)?;
        self.verify_checkout(record)
    }

    fn marker(record: &WorktreeSession) -> String {
        format!("tessera-worktree:{}", record.session_id)
    }

    fn verify_checkout(&self, r: &WorktreeSession) -> Result<()> {
        if r.path != self.root.join(&r.session_id)
            || r.admin_dir != r.common_dir.join("worktrees").join(&r.session_id)
        {
            return Err("Worktree ownership paths changed; inspect Git worktree registration manually. Nothing was removed.".into());
        }
        let metadata = fs::symlink_metadata(&r.path).map_err(error)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(
                "Worktree path was replaced. Inspect it manually; nothing was removed.".into(),
            );
        }
        let admin = git(
            &r.path,
            &["rev-parse", "--path-format=absolute", "--git-dir"],
        )?;
        let common = git(
            &r.path,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        if fs::canonicalize(admin).map_err(error)? != r.admin_dir
            || fs::canonicalize(common).map_err(error)? != r.common_dir
        {
            return Err(
                "Worktree Git identity changed. Inspect it manually; nothing was removed.".into(),
            );
        }
        let registered = fs::read_to_string(r.admin_dir.join("gitdir")).map_err(error)?;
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

    fn verify_cleanup_branch(&self, r: &WorktreeSession) -> Result<()> {
        let branch=git(&r.path,&["symbolic-ref","--quiet","HEAD"]).map_err(|_|"Worktree branch changed or is detached. Restore its original branch before removal; nothing was removed.".to_owned())?;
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
        let _lease = self.lease(id)?;
        let mut r=self.get(id)?.ok_or("This session has no owned worktree. Start Tessera in a Git repository, open Git worktrees from Sessions, and press n.")?;
        if r.state == "removed" {
            return Ok(());
        }
        if r.state == "removed-git" {
            // Git completion was checkpointed. Retry only the remaining session
            // release; never touch a replacement checkout or branch.
            release(&r)?;
            r.state = "removed".into();
            return self.save(&r);
        }
        if !matches!(
            r.state.as_str(),
            "planned" | "materialized" | "ready" | "materialization-failed" | "removal-failed"
        ) {
            return Err(format!("Git effects are uncertain after interrupted state '{}'; Git may still be running. Inspect Git processes and run git worktree list from the source repository; recover the listed checkout and branch manually. Custody is retained; no cleanup or session release is attempted.",r.state));
        }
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
        if r.path.symlink_metadata().is_ok() {
            self.verify_checkout(&r)?;
            self.verify_cleanup_branch(&r)?;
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
        } else if r.admin_dir.symlink_metadata().is_ok() {
            return Err("The recorded checkout is missing but its Git registration remains. Restore the checkout or inspect Git worktree repair manually; custody is retained.".into());
        }
        let checkout = r
            .path
            .to_str()
            .ok_or("Worktree path is not UTF-8")?
            .to_owned();
        let base = r.base_commit.clone();
        r.state = "removing-git".into();
        self.save(&r)?;
        if r.path.exists() {
            self.mutate_git(
                &mut r,
                &["worktree", "remove", "--", &checkout],
                "removal-failed",
            )?;
        }
        if branch.is_some() {
            self.mutate_git(
                &mut r,
                &["update-ref", "-d", &branch_ref, &base],
                "removal-failed",
            )?;
        }
        r.state = "removed-git".into();
        self.save(&r)?;
        release(&r)?;
        r.state = "removed".into();
        self.save(&r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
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
        assert_eq!(record.state, "materialized");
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
            "removed-git"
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
        failed.state = "planned".into();
        let fresh = store.new_lease(&failed.session_id).unwrap();
        store.save(&failed).unwrap();
        assert!(
            store.materialize(&mut failed).is_err(),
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
        failed.state = "planned".into();
        let fresh = store.new_lease(&failed.session_id).unwrap();
        store.save(&failed).unwrap();
        // Model a path occupied after durable intent and before Git's effect.
        std::fs::create_dir(&failed.path).unwrap();
        std::fs::write(failed.path.join("user-file"), "preserve").unwrap();
        assert!(store.materialize(&mut failed).is_err());
        drop(fresh);
        assert!(store.remove(&failed.session_id).is_err());
        assert_eq!(
            std::fs::read_to_string(failed.path.join("user-file")).unwrap(),
            "preserve"
        );
        assert_eq!(
            store.get(&failed.session_id).unwrap().unwrap().state,
            "materialization-failed"
        );
        std::fs::rename(&failed.path, temp.path().join("user-restored-path")).unwrap();
        store.remove(&failed.session_id).unwrap();
        assert_eq!(
            store.get(&failed.session_id).unwrap().unwrap().state,
            "removed"
        );
        assert!(existing.path.exists());
        assert!(temp.path().join("user-restored-path/user-file").exists());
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
        assert_eq!(created.state, "ready");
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
            "removed"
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
            "removed"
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
        assert!(before.is_err()&&after.is_err()&&state!="removed","uncertain effects must never release custody: before={before:?}, after={after:?}, final state={state}");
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
            "removing-git"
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
                state: "materialized".into(),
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
            "removed"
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
            "removed"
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
                removing.state = "removing-git".into();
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
