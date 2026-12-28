<h1 align="center">
  <img src="assets/logo.svg" alt="Tessera mosaic panes" width="160">
  <br>Tessera
</h1>

**Tessera is a fork of [Zellij](https://github.com/zellij-org/zellij), built on the excellent work of the Zellij authors and contributors. We gratefully acknowledge their foundational work.**

Tessera is a workspace for your existing terminal. It provides tiled, floating
and stacked panes, persistent sessions, and a session sidebar. Run `tessera`
to open a workspace.

[User guide](docs/guide/README.md) · [Install](#installation) · [Migration from Zellij](docs/MIGRATION.md) ·
[Contributing](CONTRIBUTING.md) · [Licensing](LICENSING.md)

## Origin of the name

A [tessera](https://en.wikipedia.org/wiki/Tessera) is an individual mosaic tile;
the plural is *tesserae*. Terminal panes are individual pieces composing a complete
workspace. The name keeps the mosaic theme of
[Zellij's name](https://github.com/zellij-org/zellij#origin-of-the-name), which
refers to geometric mosaic tilework, while giving this fork its own identity.

## Installation

Build and install from this checkout with the Rust toolchain specified in
`rust-toolchain.toml`:

```sh
cargo install --path . --locked
```

Or clone the current fork repository first:

```sh
git clone https://github.com/jsco2t/tessera.git tessera
cd tessera
cargo install --path . --locked
```

Upstream Zellij packages and the upstream download/launch script install Zellij.
See [installation and packaging](docs/THIRD_PARTY_INSTALL.md) for details.

## Start a workspace

```sh
tessera
tessera --session work
tessera attach work
tessera --new-session-with-layout tab-bar
tessera --new-session-with-layout tab-bar-simple
```

New sessions use the [sidebar](docs/sidebar.md) by default. Choose `tab-bar` for
powerline-style tabs at the top, or `tab-bar-simple` for plain tabs at the top.
Each interface supports the same pane arrangements and TMUX shortcuts.

Press **Ctrl+Space** to enter the command mode and see the
[available shortcuts](docs/contextual-keybinding-help.md). Press **Ctrl+Space**
twice to send the key to the application. To detach, press **Ctrl+Space**, then
**d**. The session keeps running and `tessera attach work` reconnects to it.
See [window titles](docs/window-title.md) and [bar customization](CUSTOMIZATIONS.md)
for display options.

To return to an earlier local session automatically after a disconnection or session
closure, opt into [`reconnect_to_previous_session`](docs/session-reconnection.md).
Deliberate Quit and Detach still return to your terminal.

## Configuration

Start with `tessera setup --check` to see the actual configuration and cache
locations. On Linux, the usual configuration file is
`~/.config/tessera/config.kdl`. If you are upgrading an earlier Tessera
build or reusing settings from Zellij, review the
[migration guide](docs/MIGRATION.md) before changing your configuration.

To generate a configuration when the file does not exist:

```sh
mkdir -p ~/.config/tessera
(
    set -C
    tessera setup --dump-config > ~/.config/tessera/config.kdl
)
```

Tessera uses `TESSERA_*` environment variables and `tessera:` component URLs.

Tessera's bundled UI components are statically linked Rust components. This fork
does not load standalone WebAssembly plugins. See the [migration guide](docs/MIGRATION.md)
for changes to built-in layout names, the shortcut model, and retired components.

Generate shell completions and startup integration from the installed executable:

```sh
tessera setup --generate-completion bash
tessera setup --generate-auto-start bash
tessera setup --generate-man-pages /tmp/tessera-man
```

Replace `bash` with your supported shell; see `tessera setup --help`.

## Development

From a source checkout, GNU Make provides grouped build and test commands:

```sh
make help
make build
make test
make lint
```

The existing Cargo and xtask commands remain available:

```sh
cargo xtask run
cargo xtask test
cargo fmt --all -- --check
```

See [CONTRIBUTING.md](CONTRIBUTING.md#make-target-families) for Make target families,
arguments, prerequisites and native component development, and
[docs/RELEASE.md](docs/RELEASE.md) for release preparation.

## Relationship to upstream

The [upstream Zellij project](https://github.com/zellij-org/zellij) created the
foundation on which Tessera is built. Its [documentation](https://zellij.dev/documentation/)
and [tutorials](https://zellij.dev/screencasts/) are useful background for shared
concepts. They describe upstream Zellij and may differ from this fork.

Report Tessera issues to [this fork's repository](https://github.com/jsco2t/tessera/issues).
Upstream maintainers, community channels and sponsors do not imply support for or
endorsement of Tessera. [GOVERNANCE.md](GOVERNANCE.md) preserves the upstream
governance record as historical context. [CHANGELOG.md](CHANGELOG.md) retains
historical release names and links.

## License

Tessera retains the upstream MIT license, including
`Copyright (c) 2020 Zellij contributors`. See [LICENSE.md](LICENSE.md) for the
unaltered upstream grant and disclaimer, [LICENSING.md](LICENSING.md) for provenance,
and [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) for third-party notices.
