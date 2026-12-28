# Git worktree sessions

Tessera can create a separate Git checkout and session for a task while keeping
its relationship to the source session. Git must be installed. Start the source
session in a non-bare Git repository with at least one commit.

With the stock TMUX keymap, press **Ctrl+Space**, then **Ctrl+g**, to open
**Git worktrees**. The TMUX help popup lists this command under **Session**.
From the Session Manager, switch to **Sessions** with **Tab** if needed,
then press **Ctrl+g**. The Sessions footer shows this shortcut. **Alt+g**
also works when your terminal sends it as a modified key.
When the panel displays a help key, press it to see the shortcuts for the
current list or prompt. The stock bindings use **F1** for this help.

Press **n**, enter a branch suffix, and press **Enter**. Tessera creates a new
`tessera/<session-id>/<suffix>` branch from the source session's HEAD and opens
a session in its checkout. Its generated name includes `-wt-`.
Existing branches and the source checkout are preserved. Changes in the source
checkout are not copied into the new worktree.

The worktree list shows each related session's branch, checkout path, parent
session and operation state. Use Up/Down to select a worktree and Enter to open
one in the `ready` state. The session navigator also marks worktree sessions
with their branch, parent and path. The sidebar groups running worktree sessions
beneath their parent. The expanded sidebar marks them with a `[wt]` indicator.
The relationship follows session identities when a parent is renamed. If a
parent is unavailable, the expanded sidebar shows its recorded name next to the
worktree session.

If the list is empty, it explains how to start a repository session and create a
worktree. A non-repository source also produces that guidance when creation is
attempted.

## Stop and remove

Stopping a worktree session retains its checkout and branch. To remove them:

1. In the parent session or another session in the same worktree family, open
   the Session Manager with **Ctrl+Space**, then **o**. Use **Tab** to reach
   **Sessions** if needed.
2. Select the running worktree session. Press **Delete**, then **y** to stop
   it. The checkout and branch stay on disk.
3. Press **Ctrl+g** from **Sessions** to open **Git worktrees**. Select the
   stopped worktree and press **Delete**.
4. Press **y** to remove the checkout from disk. Press **n** or **Esc** to
   cancel removal.

Removal requires exclusive ownership of the worktree. If the session is running
or shutting down, stop it and retry after it exits. Successful removal
releases the checkout, its Git registration, its generated branch, and that
session's saved layout/cache and index entry. The parent session and unrelated
branches and worktrees are preserved.

Removal refuses changed, untracked or ignored files, new commits on the generated
branch, a changed branch, or a checkout whose Git identity has changed. Move or
save your files before retrying. If you have committed work, merge/preserve it and
inspect the branch manually; Tessera does not force-delete it. An ownership error
also requires manual inspection. No Git force-removal option is used.

## Interrupted operations

Open **Git worktrees** from a session in the same worktree family to see interrupted
operations, including those without a live session or saved layout. A `planned`
record precedes Git dispatch. A `materialized` record means
Git creation finished but the session handoff did not. A `removed-git` record
means Git removal finished but session-data release did not. The
`materialization-failed` and `removal-failed` states mean Git returned an error and
its process was confirmed stopped. These known states support identity-checked
cleanup or retry with Delete after inspection.

A `materializing` or `removing-git` record means Git effects are uncertain: a Git
child may outlive an interrupted Tessera process. Tessera refuses destructive
retry, session startup, resource release and tombstoning for these records, even
if the current files look clean or Git later finishes. Inspect running Git
processes and `git worktree list` in the source repository, preserve your work,
and recover the displayed checkout and branch manually. The custody record stays
visible; Tessera does not claim automatic recovery for an uncertain effect.

Working copies, ownership records, persistent lease files and removal tombstones
live in Tessera's durable user-data directory under `worktrees`, separated by the
same socket-directory namespace as sessions. They are independent of versioned
cache data. The session index remains disposable name/context information; the
navigator restores the original managed identity safely when opening after cache
loss. A conflicting session name produces an error instead of replacing it.

Opening a managed worktree carries its exact session identity through the client
reconnect. If removal wins that race, opening fails instead of creating an
ordinary session or attaching a reused name. This requires client/server contract
2; see [migration guidance](MIGRATION.md#worktree-reconnect-contract) when using
older Tessera binaries.

A missing managed lease marker is treated as damaged custody. Tessera refuses
startup and removal rather than replacing a lock that an old process might still
hold. Stop the affected session and inspect/recover its recorded resources
manually. Small lease files and removal tombstones normally remain after checkout
removal to prevent a stale start. Git is invoked directly, with no additional Rust
crate.
