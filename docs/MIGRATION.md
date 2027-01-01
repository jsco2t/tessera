# Migrating from Zellij to Tessera

Tessera is a fork of [Zellij](https://github.com/zellij-org/zellij), built on the
excellent work of the Zellij authors and contributors. Tessera has its own
configuration, environment variables, native component API, and releases.

Tessera started its own application version sequence at **0.1.0**. Earlier fork
builds used the upstream **0.47.0** version; the lower number starts independent
Tessera releases. Replace those early builds explicitly: automatic upgrade checks
compare version numbers and will not offer 0.3.6 over 0.47.0.

## Install and switch commands

Build from this checkout with `cargo install --path . --locked`. Run `tessera`
in your terminal.
Update shell aliases, scripts, editor integrations and command panes
that call `zellij` to call `tessera` when you want this fork. Upstream package
names and download scripts still select upstream Zellij.

If you used an earlier Tessera launcher, run `tessera` from a terminal instead.
Existing configuration files can still contain settings and shortcuts for the
retired app. Tessera skips those entries and applies the remaining terminal
settings and actions. The `badge_colors` block under `attention` controls
Status indicator colors.

A running Tessera server continues using the executable and native components
it started with. Save your work and quit all sessions before switching versions.
Use the same Tessera version for the client and the server.

## Start from a fresh environment

Start from a fresh shell outside the old session. Tessera reads `TESSERA_*`
variables for explicit overrides and pane identity. Use separate runtime
directories for the two applications.

If you are switching between Tessera sessions from a reused shell, clear any
inherited session metadata first:

```sh
unset TESSERA TESSERA_SOCKET_DIR TESSERA_SESSION_NAME TESSERA_SESSION_ID TESSERA_PANE_ID
tessera setup --check
tessera --session work
```

In PowerShell, remove the corresponding `Env:` entries before launching. If your
shell profile sets `ZELLIJ_CONFIG_FILE`, `ZELLIJ_CONFIG_DIR`
or `ZELLIJ_SOCKET_DIR` for an earlier Tessera build, give those Tessera
settings the `TESSERA_` prefix. Set the layout directory with `layout_dir` in
`config.kdl`. Choose a Tessera-only socket directory and
leave any upstream Zellij settings separate. Keep socket and named-pipe files
in their original runtime directories.

## Configuration, data and cache paths

`tessera setup --check` reports the actual directories for the current process.
The following table lists defaults; platform environment settings, compile-time
`PREFIX`, `--config`, `--config-dir`, `--data-dir` and Tessera environment overrides
can change them.

| Purpose | Zellij location | Tessera location |
| --- | --- | --- |
| Unix home configuration (checked first when present) | `~/.config/zellij` | `~/.config/tessera` |
| Linux XDG configuration | `$XDG_CONFIG_HOME/zellij` or `~/.config/zellij` | `$XDG_CONFIG_HOME/tessera` or `~/.config/tessera` |
| Linux user data | `$XDG_DATA_HOME/zellij` or `~/.local/share/zellij` | `$XDG_DATA_HOME/tessera` or `~/.local/share/tessera` |
| Linux cache | `$XDG_CACHE_HOME/zellij` or `~/.cache/zellij` | `$XDG_CACHE_HOME/tessera` or `~/.cache/tessera` |
| Unix system configuration | `/etc/zellij` | `/etc/tessera` |
| Unix system data | `<PREFIX>/share/zellij`, normally `/usr/share/zellij` | `<PREFIX>/share/tessera`, normally `/usr/share/tessera` |
| macOS platform configuration and data | `~/Library/Application Support/org.Zellij-Contributors.Zellij` | `~/Library/Application Support/org.tessera.Tessera` |
| macOS cache | `~/Library/Caches/org.Zellij-Contributors.Zellij` | `~/Library/Caches/org.tessera.Tessera` |
| Windows configuration | `%APPDATA%\Zellij\config` | `%APPDATA%\Tessera\config` |
| Windows user data | `%APPDATA%\Zellij\data` | `%APPDATA%\Tessera\data` |
| Windows cache | `%LOCALAPPDATA%\Zellij\cache` | `%LOCALAPPDATA%\Tessera\cache` |
| Windows system configuration and data | `C:\ProgramData\Zellij` and its `data` subdirectory | `C:\ProgramData\Tessera` and its `data` subdirectory |

On macOS, the Unix home configuration directory is checked before the platform
Application Support directory. On Linux, runtime sockets normally live below
`$XDG_RUNTIME_DIR/tessera/contract_version_2`, falling back to
`<temporary-directory>/tessera-<uid>/contract_version_2`. macOS uses that temporary
fallback. Windows uses its temporary `tessera/contract_version_2` namespace with
named-pipe transport. Earlier Tessera builds used `contract_version_1`. Zellij uses separate `zellij`
roots with its own contract version. Retain old directories for the matching
binary.
Unix logs are under `<temporary-directory>/tessera-<uid>/tessera-log/tessera.log`;
Windows logs use `<temporary-directory>/tessera/tessera-log/tessera.log`.

### Reuse settings explicitly

Back up both directories first. To copy common Unix settings into a separate
Tessera directory while keeping any files already there:

```sh
mkdir -p ~/.config/tessera
cp -an ~/.config/zellij/. ~/.config/tessera/
```

Use your platform's copy tool for the paths in the table. Copy `config.kdl`,
`layouts/`, `themes/` and keybinding presets as needed. Edit your Tessera copies
and existing Tessera settings to use the current component names. For example,
change `plugin location="zellij:bars"` to `plugin location="tessera:bars"` and
`hide_zellij true` to `hide_tessera true`. Review embedded absolute paths and
commands. Run `tessera setup --check` against the intended configuration, then
start a fresh session with the layout you updated to verify its components.

Set `--config-dir` to use a separate copied directory. Tessera's configuration
editor can write to that directory.

## Shortcuts and interface layout

The stock shortcut model uses **Ctrl+Space** as the TMUX leader. Press it once
to select a command and twice to send Ctrl+Space to the application. Resize,
move, scroll, search, and rename states remain available from command mode.
Review explicit `keybinds` overrides, especially configurations that set
`clear-defaults=true`. See [contextual help](contextual-keybinding-help.md).
The former built-in `unlock-first` preset falls back to the stock TMUX
shortcuts and reports that it could not load the preset. Remove the
`preset="unlock-first"` setting or use `preset="default"` to select TMUX
explicitly.

Use `default_layout "sidebar"` for the default interface, or choose `"tab-bar"`
for a powerline-inspired top bar or `"tab-bar-simple"` for a simple top bar.
The `default` layout name also selects the sidebar. Change any setting that
selects a retired bundled layout, including `classic`, `compact`, or
`sidebar-with-bars`.

Remove old `status-bar` and `compact-bar` panes from custom layouts and swap
layouts. Loading older layouts drops those panes and retains their content
siblings. Use the sidebar or the top tab bar for contextual help and
`MessagePlugin "tessera:bars"` for manual help messages. Existing pane splits,
floating panes, stacks, and tabs still work.

## Sessions and saved state

Live processes and their PTYs cannot transfer from a running Zellij server to
Tessera. Save work and quit the old sessions; then start new Tessera sessions.
Normal Tessera detach and reattach preserve the session's identity. Short
session IDs and cache filenames remain the same. This release uses client/server
contract version 2 and stores its sockets and saved sessions under
`contract_version_2` within Tessera's runtime and cache directories.

For an earlier Tessera build with the same contract version, stop the servers
and back up the cache before editing its saved layouts. The contract directory
under the Tessera cache contains `session_info/<session-id>/session-layout.kdl`,
metadata, and `session_index.sqlite`. Keep the session IDs and matching index.
Custom socket directories may have an index named `session_index-<suffix>.sqlite`.
Keep those indexes with their corresponding runtime configuration.

Update old component URLs in the saved `session-layout.kdl` files, then inspect
their commands, paths and components. Use `tessera list-sessions` and
`tessera attach <name>` to resurrect the updated layout. Resurrecting starts
fresh processes. The saved layout and index stay on disk when the layout cannot
be read, so you can correct it and retry. Start fresh if your old cache belongs
to upstream Zellij.

Native components are statically linked application code and run with the
application's authority. Tessera does not load external executable plugins or
consult old `permissions.kdl` grants. Rebuild your distribution to add a native
component; review that component's source before including it.

### Saved pane names when rolling back Tessera

Current Tessera restores generated pane names from v0.3.5 saves and preserves
their ability to follow layout changes. It also restores older saves without
pane name metadata and treats their saved names as explicit names.

Current saves keep the pane's name in the standard `name` property, with a
KDL annotation recording whether the name follows layout changes. Tessera
v0.3.0 can read that property and restore the visible name. If an older build
saves the session again, it can drop the annotation. On a later upgrade,
Tessera then restores that saved name as an explicit name.

Before rolling back to v0.3.0 with a v0.3.5 layout that contains
`name_follows_layout=true`, enable `session_serialization true` in current
Tessera and attach to the saved session. Run
`tessera --session <name> action save-session` to update the saved layout, then
quit the current session before starting v0.3.0.

You can also stop the servers, back up the cache, and remove only the
`name_follows_layout=true` property from the affected `pane` lines in
`session-layout.kdl`. For example, change
`pane name="shell01" name_follows_layout=true focus=true` to
`pane name="shell01" focus=true`. Keep the `name` property, the rest of the
layout, the session ID, and the index. Both procedures let v0.3.0 restore the
saved pane name. The manual edit makes the saved name explicit. On a later
upgrade, Tessera keeps that name through layout changes and gives it precedence
over application titles. If a rollback attempt already failed to parse the
layout, make the same correction and retry `tessera attach <name>`.

## Native components and Rust APIs

Tessera runs **statically linked Rust components**. Port upstream plugins to
Tessera's native API, register them with `Distribution::with_plugin`, then
rebuild the distribution.

Native component locations use `tessera:`. For example,
`plugin location="tessera:bars"` and the `sidebar` and `tab-bar` aliases select
bundled components. Launching the retired `status-bar` or `compact-bar` roles
returns an error.

The Rust library is `tessera`. Workspace crates include `tessera-client`,
`tessera-server`, `tessera-utils`, `tessera-tile` and
`tessera-integration-tests`. For a custom distribution, use a local dependency:

```toml
tessera = { path = "../path/to/checkout" }
```

Use `tessera::run(distribution)` and `Distribution::tessera()` when starting or
extending the stock distribution. Update imports, component traits such as
`TesseraPlugin`, and generated protocol types when you rebuild.

## Environment and shell integration

Use `TESSERA`, `TESSERA_SESSION_NAME`, `TESSERA_SESSION_ID` and `TESSERA_PANE_ID`
to identify Tessera sessions and panes in scripts. Update scripts written for
an earlier Tessera build to reference those names.

Regenerate completions and auto-start integration with the new executable:

```sh
tessera setup --generate-completion bash
tessera setup --generate-auto-start bash
```

Install each generated script in the appropriate location for your shell and
remove outdated copies.

## Remote workspaces

SSH uses a separate `ssh-remotes.db` registry. You can find the previous HTTP
host and token database in `remote_sessions.db` in the per-user data directory.
Register each remote by its OpenSSH alias with `tessera remote add <alias>`.
Update scripts to use `tessera attach ssh://<alias>/<session>` and add
`--create` where they should start a missing session or restore a saved one.
For SSH setup and the Session Manager workflow, see the
[command-line guide](guide/command-line.md#use-a-workspace-on-another-machine).

## External follow-ups

The fork repository is [jsco2t/tessera](https://github.com/jsco2t/tessera).
External actions remain separate maintainer work:

- Select and register available Cargo and OS-package names, including any
  internally named crates, before publishing; upstream registrations do not
  grant publishing rights for this fork.
- Publish Tessera release artifacts, update package recipes and installer feeds,
  and arrange platform signing/notarization where required.
- Publish fork-specific documentation, screenshots/demo recordings and support
  destinations before advertising them as available.

Upstream documentation, historical release links, authors and sponsors continue
to identify upstream Zellij. They do not imply endorsement or fork support.

## Rust source consumers

The lint cleanup changes Rust source APIs. Rebuild native components and update
callers when rebasing code onto this checkout.

Long argument lists now use named inputs such as `PluginPaneInit`, `PaneCreation`,
`LayoutApplication`, `GridResources` and `SessionStartup`. Construct these records
with the corresponding fields at the call site. Read-only helpers accept slices,
`&Path` or `&dyn Pane`; pass `box_value.as_ref()` when borrowing a boxed pane.

Large diagnostic and message payloads now use `Box<T>` (or `Option<Box<T>>`).
Construct these with `Box::new(payload)` and dereference when taking ownership
from a matched variant. Prefer the existing configuration error constructors or
`From<KdlError>` over directly constructing diagnostic variants. Boxing changes
ownership in Rust and leaves the encoded payload shape intact. Tessera's naming
change renames the component location's Serde tag and its KDL URL scheme.
Protobuf numbers for retained fields and enum values stay the same. The retired
HTTP `remote_url` field was removed from `ConnectToSession`, and tag 8 is reserved.

Builder and conversion names follow Rust conventions.
`entry_from_values` and the pane-frame builder's `with_pinned` replace their old
spellings. `SessionInfo` implements `Display`, so `.to_string()` continues to work.
The Rust parser variants `SyncOutput::Dcs` and `SyncOutput::Csi` retain the serialized
names `DCS` and `CSI` and the same terminal escape sequences.

The unused cached/resumable `Downloader` instance API, its cache-only error
variants, and the `shared::_hex_to_rgb` and `shared::eightbit_to_rgb` helpers
have been removed.
URL layouts still load through `Layout::from_url` and
`Layout::stringified_from_url`; uncached HTTP text retrieval remains available
through `Downloader::download_without_cache` and its blocking counterpart.

Native component permission requests still receive a `Granted` event, including
requests made while loading without an event subscription. The retired
permission-dialog and suppression hooks on the server's `Pane` trait have been
removed; ordinary native popup input and focus behavior remain available.

### Worktree reconnect contract

Tessera 0.2.0, 0.3.0, 0.3.5, 0.3.6, 0.3.7, and 0.3.8 use local client/server
contract version 2.
Managed worktree switches carry an exact immutable session ID, which must
never degrade to ordinary name-based session creation. Contract1 clients could
ignore that new intent, so their socket namespace remains separate. Existing
contract1 sessions and data are preserved and remain usable with the matching
older binary. New clients use contract2, including custom socket-directory roots.
Worktree custody lives in non-versioned durable user data. Working copies use
that directory by default. See [Checkout directory](git-worktrees.md#checkout-directory)
to configure a different location.
