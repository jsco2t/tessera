# Return to a previous session

Tessera can keep your client inside an earlier local session when the current
session closes or disconnects. This is disabled by default. In `config.kdl`, add:

```kdl
reconnect_to_previous_session true
```

Set it to `false`, or omit it, to return to the terminal as usual. You can also
set it under **General → Quitting** in the configuration screen, or pass
`tessera options --reconnect-to-previous-session true` for a client invocation.
The setting takes effect when starting or switching a client session.

## History and selection

The client process remembers up to 20 successfully attached local sessions in
most recently used order. Explicit local session switches keep this history;
closing the client clears it. A fresh invocation has no prior session, even if
other sessions are running. Sessions must have produced a usable client render
before they enter this history. Other clients' activity does not change it.
SSH connections open in their own terminal context and stay outside local
reconnection history. Local sessions using legacy name-based sockets are
ineligible. Ordinary sessions need a registered ID, and managed worktrees use
their recorded worktree ID.

After unexpected connection loss, closing the last pane, or stopping the
session externally, the client selects the most recently used
available prior entry. It excludes the current session and checks the original
socket identity before attaching. It does not create or resurrect a destination,
and a reused name cannot redirect it to a different session. Managed worktree
sessions also retain their exact identity and must still be ready to open.

Each recovery has five seconds from the start of history selection to the first
usable render. That includes worktree validation, the connection, and any
fallback to an older entry. A moved, removed, or inaccessible checkout is
unavailable. The client skips unavailable entries in history order while
time remains, including a socket that disappears or refuses the connection.
With no eligible entry, the client returns to the terminal. It also returns
if a connected session rejects the attachment, disconnects before rendering,
or reaches the deadline without a usable render.

When the budget expires during worktree validation, the client stops the
pending Git query and allows a short interval for cleanup before restoring the
terminal. The client also restores the terminal if a checkout metadata read
stalls past the deadline. An automatic recovery chain never visits an identity
twice. Rendering followed by keyboard or mouse input starts a new recovery
chain, so later independent disconnects can return to a still-running previous
session.

## Intentionally return to the terminal

Use your configured **Detach** or **Quit** action to leave intentionally. Both
continue to return to the terminal with this setting enabled, including after
several automatic or manual session transitions. Closing the host terminal or
sending a terminal termination signal also keeps its intentional exit behavior,
following `on_force_close`. A detach requested by another client also returns
you to the terminal. Detach keeps the session available for later use. Quit
follows `on_quit` and any configured confirmation.
