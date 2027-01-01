# Git worktree sessions

Tessera can create a separate Git checkout and session for a task while keeping
its relationship to the source session. Git must be installed. Start the source
session in a non-bare Git repository with at least one commit.

With a content pane focused and the stock TMUX keymap, press **Ctrl+Space**,
then **Ctrl+g**, to open **Git worktrees**. The TMUX help popup lists this
command under **Session**.
From the Session Manager, switch to **Sessions** with **Tab** if needed,
then press **Ctrl+g**. If the keymap takes **Ctrl+g** for another action,
the Sessions footer shows **Alt+g** when it can reach the manager.
Press **Esc** to return to the previous Session Manager tab or close
**Git worktrees** when you opened it directly from a content pane.

The shortcuts on this page use the stock bindings. The worktree footer and
help show the controls available in the current view and input mode.
If a control is marked **unavailable**, return to your usual input mode.
If a binding still blocks the control, remove the conflict. The hints refresh
when Tessera reloads the keymap.
Press the function key beside **all keys** for shortcuts in the current list or
prompt. The stock key is **F1**. If the keymap sends it to another action, the
footer shows the first usable function key through **F12**, when there is one.
Press that key again to return from help. **Esc** also cancels branch entry
from its help view. In removal help, use a displayed cancel key to cancel
the confirmation.
Return to the prompt before confirming removal.

The content-pane shortcut opens a floating pane. From Session Manager,
**Git worktrees** opens inside the existing pane or popup. The sidebar's **o**
shortcut opens Session Manager in a popup that captures all keys. A focused
CLI popup receives plain **Esc** and **Enter** directly, or every physical key
when opened with `--popup-capture-all-keys`.

Press **n** for **New worktree branch**, enter a branch suffix, and press
**Enter**. Use **Backspace** to edit the suffix or **Esc** to cancel. Tessera
creates a new `tessera/<session-id>/<suffix>` branch from the source session's
HEAD and opens a session in its checkout. Its generated name includes `-wt-`.
Existing branches and the source checkout are preserved. Changes in the source
checkout are not copied into the new worktree.

Press **Esc** to leave the Session Manager's worktree panel during a checkout.
If the request was accepted, the checkout continues in the background. Reopen
**Git worktrees** and select the finished worktree to open it.

When you press **Enter** on a ready checkout, Session Manager validates it in
the background and shows that Open is pending. Press **Esc** to leave the view
and cancel the session switch. If validation fails, the view shows the error
and you can retry. The 30-second Git deadline starts when the session queues
the request, including time spent waiting in the queue.

When a new checkout is ready or Open validates an existing one, Tessera has
up to five seconds to reload the opener's configuration, recheck the checkout,
connect, and receive the first terminal frame. If the handoff times out,
Tessera returns control to your shell and keeps the ready checkout and its
branch. Return to the source session, open **Git worktrees**, select the ready
entry, and press **Enter** to reopen the same worktree once its storage is
available. If Git creation fails before the checkout reaches `ready`, see
[Interrupted operations](#interrupted-operations) for the recorded state.

With the sidebar focused, **Ctrl+g** goes directly to the branch-suffix prompt
in Normal or TMUX mode.

Use **Up** and **Down** to highlight a checkout in the worktree list. Its row
shows its state, and the details show its branch, checkout path and parent
session as space allows. Press **Enter** to open a ready worktree or retry opening
an unavailable ready checkout. The session navigator also marks worktree sessions
with their branch, parent and path. The sidebar groups running worktree sessions
beneath their parent. The expanded sidebar marks them with a `[wt]` indicator.
The relationship follows session identities when a parent is renamed. If a
parent is unavailable, the expanded sidebar shows its recorded name next to the
worktree session.

If the list is empty, it explains how to start a repository session and create a
worktree. A non-repository source also produces that guidance when creation is
attempted.

## Checkout directory

Set `worktree_dir` in `config.kdl` to choose the parent directory for new
checkouts. For example, use one of these settings.

```kdl
worktree_dir "/srv/development/worktrees"
worktree_dir "$HOME/worktrees"
worktree_dir "~/worktrees"
```

Tessera expands `$NAME` and `${NAME}` using the server environment. Use `~`
or a path beginning with `~/` for your home directory. Relative paths start
from the directory Tessera uses to find the source checkout. The sidebar uses
the hosting session's startup directory. Session Manager uses the session's
last recorded working directory when the request is accepted. If the session has
no recorded folder, Session Manager uses its launch directory. Tessera creates
the parent if needed and names each checkout subdirectory for its managed session ID.
Choose a directory outside the repository's Git metadata. On Unix, use a
parent path whose directories are owned by you or root. Group-writable or
world-writable directories on that path must have the sticky bit set.

With the setting omitted, new checkouts use Tessera's durable user-data directory
under `worktrees`, in the namespace for the session socket directory. Changing
the setting affects new checkouts. Earlier worktrees can still be opened or
removed at their recorded paths.

## Stop and remove

Stopping a worktree session retains its checkout and branch. To remove them:

1. In the parent session or another session in the same worktree family, focus
   a content pane. Press **Ctrl+Space**, then **o**, to open the Session Manager.
   Use **Tab** to reach **Sessions** if needed.
2. Select the running worktree session. Press **Delete**, then **y** to stop
   it. The checkout and branch stay on disk.
3. Press **Ctrl+g** from **Sessions** to open **Git worktrees**. Select the
   stopped worktree and use **Delete** for **remove checkout**.
4. Check the target name or session ID in the confirmation. Press **y** to
   remove the checkout, generated branch and saved session data. Press **n** or
   **Esc** to cancel. After Tessera accepts removal, **Esc** leaves
   the view and the operation continues in the background. Reopen **Git
   worktrees** to check the result. The 30-second Git deadline starts when the
   session queues the request, including time spent waiting in the queue.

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

On Unix, a new custom checkout gives access to its owner only. Tessera can
reopen or remove a checkout whose owner has since granted group read or traverse
access. If the navigator reports a permissions problem, make sure you own the
checkout, can read and traverse it, and have cleared the group and other write bits.
Press Enter to retry opening the checkout or reopen **Git worktrees** to refresh
the list.

## Interrupted operations

Open **Git worktrees** from a session in the same worktree family to see interrupted
operations, including those without a live session or saved layout. A `planned`
record precedes Git creation. With a configured `worktree_dir`, a `reserved`
record identifies an empty directory created before Git creation starts.
`reservation-failed` means the directory reservation failed before Git creation.
Tessera removes an empty reservation only when its recorded identity still
matches the directory.
Inspect any replacement, unrecognized, or nonempty directory before retrying.
A `materialized` record means Git created the checkout, but Tessera did not
finish preparing it for session startup. A `removed-git` record
means Git removal finished but session-data release did not. The
`materialization-failed` and `removal-failed` states mean the operation stopped
at a point where Tessera can check ownership before cleanup. Inspect the recorded
paths and then use Delete to retry cleanup.

A `materializing` or `removing-git` record means Git effects are uncertain: a Git
child may outlive an interrupted Tessera process. Tessera refuses destructive
retry, session startup, resource release and tombstoning for these records, even
if the current files look clean or Git later finishes. Inspect running Git
processes and `git worktree list` in the source repository, preserve your work,
and recover the displayed checkout and branch manually. The custody record stays
visible; Tessera does not claim automatic recovery for an uncertain effect.

Ownership records, persistent lease files and removal tombstones live in
Tessera's durable user-data directory under `worktrees`, separated by the
same socket-directory namespace as sessions. They are independent of checkout
placement and versioned cache data. The session index remains disposable name
and context information. The navigator restores the original managed identity
safely when opening after cache loss. A conflicting session name produces an
error instead of replacing it.

Background cleanup keeps the latest 100 completed removal records per socket
namespace. When Tessera clears an older record, it can also discard the
removed session's lease marker. Worktrees that listed the removed session as
their parent move under that session's parent and stay in the same worktree
family. Tessera keeps records for interrupted operations that still need recovery.

Opening a managed worktree carries its exact session identity through the client
reconnect. If removal wins that race, opening fails instead of creating an
ordinary session or attaching a reused name. This requires client/server contract
2; see [migration guidance](MIGRATION.md#worktree-reconnect-contract) when using
older Tessera binaries.

A missing lease marker for an existing managed worktree indicates damaged
custody. Tessera blocks startup and removal because an old process may still
hold the original lock. Stop the affected session and inspect and recover its
recorded resources manually. Git is invoked directly, with no additional Rust
crate.
