# Copyright and licenses

Unless listed below, everything in this repository is
Copyright (c) 2020 Zellij contributors and licensed under the MIT license in
[LICENSE.md](LICENSE.md). This includes:

- the Zellij logo and icons: `assets/logo.png`, `assets/logo.svg`, `assets/logo128.ico`,
  `assets/demo.gif` and the installer images in `wix/`
- the default plugins in `default-plugins/` and `tessera-tile/`, which carry their own copy of the
  same MIT license
- the built-in themes in `tessera-utils/assets/themes/`. Many are named after, and use the colors
  of, well-known color schemes (for example Dracula, Nord, Gruvbox, Catppuccin, Solarized, Tokyo
  Night). The files only contain color values written for Zellij; no code or files from those
  projects are included.
- the sixel test images `src/tests/fixtures/sixel-image-*.six`

`assets/sponsors/` contains logos of Zellij sponsors. They are trademarks of their owners and are
only used on the project website and README; they are not needed to build or run Zellij.

## Code and files from other projects

Every file below carries its full license text, either at the top of the file or in a license file
next to it.

| Path | Origin | Copyright | License | License text |
| --- | --- | --- | --- | --- |
| `tessera-utils/src/vendored/termwiz/` | [termwiz](https://github.com/wezterm/wezterm/tree/main/termwiz), part of WezTerm, with Zellij changes | 2018 Wez Furlong | MIT | `tessera-utils/src/vendored/termwiz/LICENSE.md` |
| `tessera-utils/src/common_path.rs` | [common-path](https://crates.io/crates/common-path) 1.0.0 | 2018 Paul Woolcock | MIT | top of the file |
| `tessera-server/src/panes/alacritty_functions.rs` | [Alacritty](https://github.com/alacritty/alacritty) | 2020 The Alacritty Project | Apache-2.0 | top of the file |
| `version_number` in `tessera-utils/src/shared.rs` | [Alacritty](https://github.com/alacritty/alacritty) | 2020 The Alacritty Project | Apache-2.0 | above the function; full text in `tessera-server/src/panes/alacritty_functions.rs` |

## Test fixtures

`src/tests/fixtures/` contains recordings of terminal sessions used only by tests. They are not
built into Zellij. They are Zellij contributors' own work under the main MIT license, but some
show the screen output of other programs (for example bash, fish, vim, Emacs, htop, git, fzf and
vttest), which may include short pieces of those programs' text. `emacs_longbuf_tutorial` shows
part of the GNU Emacs tutorial, Copyright (C) Free Software Foundation, Inc., GPL-3.0-or-later.

## Generated files

These files are generated from sources in this repository and are covered by the main MIT license:

| Path | Generated from | Command |
| --- | --- | --- |
| `tessera-utils/assets/prost/` | `tessera-utils/src/plugin_api/*.proto` | `cargo x proto`, or build with the `regenerate_protobuf` feature |
| `tessera-utils/assets/prost_ipc/` | `tessera-utils/src/client_server_contract/*.proto` | `cargo x proto`, or build with the `regenerate_protobuf` feature |
| `tessera-utils/assets/prost_nested_session/` | `tessera-utils/src/nested_session_contract/*.proto` | `cargo x proto`, or build with the `regenerate_protobuf` feature |
| `tessera-server/src/unit/goldens/` | test output | tests in `tessera-server` |
| `**/snapshots/*.snap` | test output | `cargo x test` |
| `tessera.1` and `tessera-*.1` man pages | the command-line definitions | `tessera setup --generate-man-pages DIR` or `cargo x manpage` |
