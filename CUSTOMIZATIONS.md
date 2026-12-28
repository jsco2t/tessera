# Top tab-bar customization

The bundled `tab-bar` and `tab-bar-simple` layouts use the same top tab-bar
component. Its settings apply to the pane that loads the alias.

| Plugin option | Behavior |
| --- | --- |
| `hide_zellij true` | Remove the ` Tessera ` prefix and reclaim its columns. Defaults to `false`. |
| `mode_indicator true` | Put a responsive, colored mode indicator at the start of the bar, after branding if branding is enabled. |
| `mode_indicator false` | Hide the mode indicator. |
| `tab_style "powerline"` | Draw powerline separators between tabs. |
| `tab_style "simple"` | Draw tabs with plain separators. |
| `tab_style` omitted | Respect the client's existing display preference. |
| `contextual_help true` | Show [contextual keybinding help](docs/contextual-keybinding-help.md) from the tab's content panes. |

The indicator uses at most a quarter of the available bar width and shrinks
further when the active tab and session attention indicator need space. For
example, ` NORMAL ` becomes ` NORM ` and then `N`; ` RESIZE ` becomes ` RSZ `
and then `R`. The single character has no padding. On extremely narrow bars,
tabs yield to the mode indicator. Resizing back restores the longer label.

The colors come from the active theme: emphasis 2 for Normal, emphasis 3 for
Locked, and emphasis 0 for command modes. Nested sessions retain their dimmed
appearance. No powerline font is needed for the indicator.

| Mode | Single character |
| --- | --- |
| Normal / Locked | `N` / `L` |
| Resize / Move | `R` / `M` |
| Pane / Tab | `P` / `T` |
| Scroll / EnterSearch / Search | `S` / `/` / `?` |
| RenameTab / RenamePane / RenameSession | `t` / `p` / `r` |
| Session / Prompt / Tmux | `s` / `!` / `C` |

For a customized bar, the shortest session attention indicator is reserved
before allocating space to labels and tabs, provided it fits alongside the
minimum prefix. Tab attention markers retain their existing rendering. Attention
takes precedence over transient hints, and mouse targets follow the resized
prefix.

## Configuration

The bundled layouts set `tab_style`, `mode_indicator`, and `contextual_help`
in the pane. Pane settings take precedence over alias settings. To configure
these options through the alias, use a custom layout that loads
`plugin location="tab-bar"` and omits those options in the pane. Add this alias
to the existing `plugins` block in `~/.config/tessera/config.kdl`.

```kdl
plugins {
    tab-bar location="zellij:bars" {
        role "tab-bar"
        hide_zellij true
        mode_indicator true
        tab_style "simple"
        contextual_help true
    }
}
```

The alias can also set `hide_zellij true` for either bundled top layout. In a
custom layout, combine it with `mode_indicator false` to hide both labels.
Each attached client renders its own current input mode and width.

## Build and install

From the checkout root, build and install the native components with the application:

```sh
cargo install --path . --locked --force
```

Cargo tracks all bundled component sources and links their current implementations
into the executable. `cargo xtask install /path/to/tessera` also builds them.

Start a fresh session with the new executable to validate the change. An
existing server continues running its previously loaded plugin.

## Validation

```sh
cargo test -p bars --locked
cargo fmt --all -- --check
```

The bars tests cover all 15 modes, Unicode tab names, attention, optional
branding and mode display, resize behavior down to one column, RGB and indexed
theme colors, mode updates, and click regions. The legacy `hide_zellij` option
name is retained for configuration compatibility; it controls the Tessera prefix.
