# Git worktree sessions

Tessera can create a separate Git checkout and session for a task while keeping
its relationship to the source session. Git must be installed. Start the source
session in a non-bare Git repository with at least one commit.

Press **Ctrl+Space**, then **o**, to open the session navigator with the stock
keybindings. Press **Alt+g** for **Git worktrees**. Press **n**, enter a branch
suffix, and press Enter. Tessera
creates a new `tessera/<session-id>/<suffix>` branch from the source session's
HEAD and opens a session in its checkout. Its generated name includes `-wt-`.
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

1. Switch to the parent or another session in the same worktree family. Stop the
   worktree session using the session navigator's normal Delete action and
   confirmation.
2. Open **Alt+g**, select the stopped worktree and press Delete.
3. Confirm with **y**, or press **n** or Esc to retain everything.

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

Open **Alt+g** from a session in the same worktree family to see interrupted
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
older Tessera binaries. The application version remains `0.1.0`.

A missing managed lease marker is treated as damaged custody. Tessera refuses
startup and removal rather than replacing a lock that an old process might still
hold. Stop the affected session and inspect/recover its recorded resources
manually. Small lease files and removal tombstones normally remain after checkout
removal to prevent a stale start. Git is invoked directly, with no additional Rust
crate.
