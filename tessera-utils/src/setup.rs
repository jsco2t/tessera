use crate::distribution::DistributionLayout;
use crate::input::theme::Themes;
#[allow(unused_imports)]
use crate::{
    cli::{CliArgs, Command, SessionCommand, Sessions},
    consts::{FEATURES, TESSERA_CACHE_DIR, TESSERA_DEFAULT_THEMES, VERSION},
    data::LayoutInfo,
    errors::prelude::*,
    home::*,
    input::{
        config::{Config, ConfigError},
        layout::Layout,
        options::Options,
    },
};
use clap::Args;
use clap_complete::Shell;
use serde::{Deserialize, Serialize};
use std::{
    fmt::Write as FmtWrite,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process,
};

const CONFIG_NAME: &str = "config.kdl";
static ARROW_SEPARATOR: &str = "";

type SetupWithFileContents = (
    Config,
    Option<LayoutInfo>,
    Options,
    Config,
    Options,
    Option<String>,
);

#[cfg(not(test))]
pub fn get_default_themes() -> Themes {
    let mut themes = Themes::default();
    for file in TESSERA_DEFAULT_THEMES.files() {
        if let Some(content) = file.contents_utf8() {
            let sourced_from_external_file = true;
            if let Ok(theme) = Themes::from_string(content, sourced_from_external_file) {
                themes = themes.merge(theme)
            }
        }
    }
    themes
}

#[cfg(test)]
pub fn get_default_themes() -> Themes {
    Themes::default()
}

pub fn dump_asset(asset: &[u8]) -> std::io::Result<()> {
    std::io::stdout().write_all(asset)?;
    Ok(())
}

pub const DEFAULT_CONFIG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/config/default.kdl"
));

const INTERFACE_SWAP_LAYOUTS: &str = include_str!("../assets/layouts/default.swap.kdl");
const SIDEBAR_NAME: &str = "sidebar";
pub(crate) const STOCK_INTERFACE_LAYOUTS: &[DistributionLayout] = &[
    DistributionLayout {
        name: SIDEBAR_NAME,
        layout: include_str!("../assets/layouts/sidebar.kdl"),
        swap_layout: Some(INTERFACE_SWAP_LAYOUTS),
    },
    DistributionLayout {
        name: "tab-bar",
        layout: include_str!("../assets/layouts/tab-bar.kdl"),
        swap_layout: Some(INTERFACE_SWAP_LAYOUTS),
    },
    DistributionLayout {
        name: "tab-bar-simple",
        layout: include_str!("../assets/layouts/tab-bar-simple.kdl"),
        swap_layout: Some(INTERFACE_SWAP_LAYOUTS),
    },
];

const STOCK_UTILITY_LAYOUTS: &[DistributionLayout] = &[
    DistributionLayout {
        name: "strider",
        layout: include_str!("../assets/layouts/strider.kdl"),
        swap_layout: Some(include_str!("../assets/layouts/strider.swap.kdl")),
    },
    DistributionLayout {
        name: "welcome",
        layout: include_str!("../assets/layouts/welcome.kdl"),
        swap_layout: None,
    },
];

pub(crate) fn stock_layout_name(name: &str) -> &str {
    if name == "default" {
        SIDEBAR_NAME
    } else {
        name
    }
}

pub(crate) fn bundled_layout(name: &str) -> Option<&'static DistributionLayout> {
    crate::distribution::builtin_layout(name).or_else(|| stock_layout(name))
}

pub(crate) fn stock_layout(name: &str) -> Option<&'static DistributionLayout> {
    let name = stock_layout_name(name);
    STOCK_INTERFACE_LAYOUTS
        .iter()
        .chain(STOCK_UTILITY_LAYOUTS)
        .find(|layout| layout.name == name)
}

pub(crate) fn retired_layout_error(name: &str) -> Option<std::io::Error> {
    matches!(name, "classic" | "compact" | "disable-status" | "disable-status-bar" | "sidebar-with-bars")
        .then(|| std::io::Error::other(format!(
            "Tessera no longer includes the '{name}' layout. Choose 'sidebar', 'tab-bar', or 'tab-bar-simple'."
        )))
}

pub const FISH_EXTRA_COMPLETION: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/completions/comp.fish"
));

pub const BASH_EXTRA_COMPLETION: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/completions/comp.bash"
));

pub const ZSH_EXTRA_COMPLETION: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/completions/comp.zsh"
));

pub const BASH_AUTO_START_SCRIPT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/shell/auto-start.bash"
));

pub const FISH_AUTO_START_SCRIPT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/shell/auto-start.fish"
));

pub const ZSH_AUTO_START_SCRIPT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/",
    "assets/shell/auto-start.zsh"
));

pub fn add_layout_ext(s: &str) -> String {
    match s {
        c if s.ends_with(".kdl") => c.to_owned(),
        _ => {
            let mut s = s.to_owned();
            s.push_str(".kdl");
            s
        },
    }
}

pub fn dump_default_config() -> std::io::Result<()> {
    dump_asset(DEFAULT_CONFIG)
}

pub fn dump_specified_layout(layout: &str) -> std::io::Result<()> {
    if let Some(bundled_layout) = bundled_layout(layout) {
        return dump_asset(bundled_layout.layout.as_bytes());
    }
    let custom = add_layout_ext(layout);
    if let Some(path) = default_layout_dir()
        .map(|dir| dir.join(&custom))
        .filter(|path| path.exists())
    {
        std::io::stdout().write_all(fs::read_to_string(path)?.as_bytes())
    } else if let Some(error) = retired_layout_error(layout) {
        Err(error)
    } else {
        log::error!("No layout named {custom} found");
        Ok(())
    }
}

pub fn specified_keybinds_text(name: &str) -> Option<String> {
    crate::input::keybind_presets::builtin_keybind_preset_text(name)
        .map(|text| text.to_owned())
        .or_else(|| {
            default_keybinds_dir()
                .map(|dir| dir.join(add_layout_ext(name)))
                .and_then(|path| fs::read_to_string(path).ok())
        })
}

pub fn dump_specified_keybinds(name: &str) -> std::io::Result<()> {
    match specified_keybinds_text(name) {
        Some(text) => dump_asset(text.as_bytes()),
        None => Err(std::io::Error::other(format!(
            "Keybinding preset not found: {}",
            name
        ))),
    }
}

pub fn dump_specified_swap_layout(swap_layout: &str) -> std::io::Result<()> {
    match bundled_layout(swap_layout).and_then(|layout| layout.swap_layout) {
        Some(contents) => dump_asset(contents.as_bytes()),
        None => Err(retired_layout_error(swap_layout).unwrap_or_else(|| {
            std::io::Error::other(format!("Swap Layout not found for: {swap_layout}"))
        })),
    }
}

#[derive(Debug, Default, Clone, Args, Serialize, Deserialize)]
pub struct Setup {
    /// Dump the default configuration file to stdout
    #[clap(long, value_parser)]
    pub dump_config: bool,

    /// Disables loading of configuration file at default location,
    /// loads the defaults that tessera ships with
    #[clap(long, value_parser)]
    pub clean: bool,

    /// Checks the configuration of tessera and displays
    /// currently used directories
    #[clap(long, value_parser)]
    pub check: bool,

    /// Dump specified layout to stdout
    #[clap(long, value_parser)]
    pub dump_layout: Option<String>,

    /// Dump the specified swap layout file to stdout
    #[clap(long, value_parser)]
    pub dump_swap_layout: Option<String>,

    #[clap(
        long,
        value_name = "PRESET",
        value_parser,
        help = "Dump the specified keybinding preset to stdout"
    )]
    #[serde(default)]
    pub dump_keybinds: Option<String>,

    /// Generates completion for the specified shell
    #[clap(long, value_name = "SHELL", value_parser)]
    pub generate_completion: Option<String>,

    /// Generates auto-start script for the specified shell
    #[clap(long, value_name = "SHELL", value_parser)]
    pub generate_auto_start: Option<String>,

    #[clap(
        long,
        value_name = "DIR",
        value_parser,
        help = "Write man pages for tessera and each of its subcommands to DIR"
    )]
    #[serde(default)]
    pub generate_man_pages: Option<PathBuf>,

    /// Choose the built-in TMUX keymap ("default") or a custom preset and save it to the config file
    #[clap(long, value_name = "PRESET", value_parser, conflicts_with_all = SETUP_ONLY_FLAGS)]
    #[serde(default)]
    pub keybinding_preset: Option<String>,
}

const SETUP_ONLY_FLAGS: [&str; 9] = [
    "dump_config",
    "clean",
    "check",
    "dump_layout",
    "dump_swap_layout",
    "dump_keybinds",
    "generate_completion",
    "generate_auto_start",
    "generate_man_pages",
];

impl Setup {
    /// Entrypoint from main
    /// Merges options from the config file and the command line options
    /// into `[Options]`, the command line options superseding the layout
    /// file options, superseding the config file options:
    /// 1. command line options (`tessera options`)
    /// 2. layout options
    ///    (`layout.kdl` / `tessera --layout`)
    /// 3. config options (`config.kdl`)
    pub fn from_cli_args(
        cli_args: &CliArgs,
    ) -> Result<(Config, Option<LayoutInfo>, Options, Config, Options), ConfigError> {
        Self::from_cli_args_with_file_contents(cli_args).map(
            |(config, layout, options, without_layout, options_without_layout, _)| {
                (
                    config,
                    layout,
                    options,
                    without_layout,
                    options_without_layout,
                )
            },
        )
    }

    pub(crate) fn from_cli_args_with_file_contents(
        cli_args: &CliArgs,
    ) -> Result<SetupWithFileContents, ConfigError> {
        // note that this can potentially exit the process
        Setup::handle_setup_commands(cli_args);
        let (config, config_file_contents) = Config::from_cli_args_with_contents(cli_args)?;
        let cli_config_options = command_line_options(cli_args);

        let mut config_without_layout = config.clone();
        let (layout_info, mut config) =
            Setup::parse_layout_and_override_config(cli_config_options.as_ref(), config, cli_args)?;
        if let Some(keybinds_dir) = cli_config_options
            .as_ref()
            .and_then(|options| options.keybinds_dir.clone())
        {
            for config in [&mut config, &mut config_without_layout] {
                config.keybinds_layers.keybinds_dir_override = Some(keybinds_dir.clone());
                config.resolve_keybinds();
            }
        }

        if let Some(cli_config_options) = cli_config_options.as_ref() {
            for config in [&mut config, &mut config_without_layout] {
                config.apply_command_line_keybinds(cli_config_options);
                if let Some(mode) = cli_config_options.default_mode {
                    config.apply_explicit_initial_input_mode(mode);
                }
            }
        }
        let config_options =
            apply_themes_to_config(&mut config, cli_config_options.clone(), cli_args)?;
        let config_options_without_layout =
            apply_themes_to_config(&mut config_without_layout, cli_config_options, cli_args)?;
        fn apply_themes_to_config(
            config: &mut Config,
            cli_config_options: Option<Options>,
            cli_args: &CliArgs,
        ) -> Result<Options, ConfigError> {
            let mut config_options = match cli_config_options {
                Some(cli_config_options) => config.options.merge(cli_config_options),
                None => config.options.clone(),
            };
            config_options.default_mode = config.options.default_mode;

            config.themes = config.themes.merge(get_default_themes());

            let user_theme_dir = config_options.theme_dir.clone().or_else(|| {
                get_theme_dir(cli_args.config_dir.clone().or_else(find_default_config_dir))
                    .filter(|dir| dir.exists())
            });
            if let Some(user_theme_dir) = user_theme_dir {
                config.themes = config.themes.merge(Themes::from_dir(user_theme_dir)?);
            }
            Ok(config_options)
        }

        if let Some(Command::Setup(ref setup)) = &cli_args.command {
            setup
                .from_cli_with_options(cli_args, &config_options)
                .map_or_else(
                    |e| {
                        eprintln!("{:?}", e);
                        process::exit(1);
                    },
                    |_| {},
                );
        };
        Ok((
            config,
            layout_info,
            config_options,
            config_without_layout,
            config_options_without_layout,
            config_file_contents,
        ))
    }

    /// General setup helpers
    pub fn from_cli(&self) -> Result<()> {
        if self.clean {
            return Ok(());
        }

        if self.dump_config {
            dump_default_config()?;
            std::process::exit(0);
        }

        if let Some(shell) = &self.generate_completion {
            Self::generate_completion(shell);
            std::process::exit(0);
        }

        if let Some(shell) = &self.generate_auto_start {
            Self::generate_auto_start(shell);
            std::process::exit(0);
        }

        if let Some(dir) = &self.generate_man_pages {
            Self::generate_man_pages(dir)?;
            std::process::exit(0);
        }

        if let Some(layout) = &self.dump_layout {
            dump_specified_layout(layout)?;
            std::process::exit(0);
        }

        if let Some(swap_layout) = &self.dump_swap_layout {
            dump_specified_swap_layout(swap_layout)?;
            std::process::exit(0);
        }

        if let Some(keybinds) = &self.dump_keybinds {
            dump_specified_keybinds(keybinds)?;
            std::process::exit(0);
        }

        Ok(())
    }

    /// Checks the merged configuration
    pub fn from_cli_with_options(&self, opts: &CliArgs, config_options: &Options) -> Result<()> {
        if self.check {
            Setup::check_defaults_config(opts, config_options)?;
            std::process::exit(0);
        }

        Ok(())
    }

    pub fn check_defaults_config(opts: &CliArgs, config_options: &Options) -> std::io::Result<()> {
        let data_dir = opts.data_dir.clone().unwrap_or_else(get_default_data_dir);
        let config_dir = opts.config_dir.clone().or_else(find_default_config_dir);
        let layout_dir = config_options
            .layout_dir
            .clone()
            .or_else(|| get_layout_dir(config_dir.clone()));
        let system_data_dir = system_data_dir();
        let config_file = opts
            .config
            .clone()
            .or_else(|| config_dir.clone().map(|p| p.join(CONFIG_NAME)));

        // according to
        // https://gist.github.com/egmontkob/eb114294efbcd5adb1944c9f3cb5feda
        let hyperlink_start = "\u{1b}]8;;";
        let hyperlink_mid = "\u{1b}\\";
        let hyperlink_end = "\u{1b}]8;;\u{1b}\\";

        let mut message = String::new();

        writeln!(&mut message, "[Version]: {:?}", VERSION).unwrap();
        let distribution = crate::distribution::distribution();
        if !distribution.is_stock_tessera() {
            writeln!(
                &mut message,
                "[DISTRIBUTION]: {} {} (paths and command name: '{}')",
                distribution.display_name, distribution.version, distribution.name
            )
            .unwrap();
            let bundled_plugins = crate::distribution::own_plugin_names();
            if !bundled_plugins.is_empty() {
                writeln!(
                    &mut message,
                    "[DISTRIBUTION PLUGINS]: {}",
                    bundled_plugins.join(", ")
                )
                .unwrap();
            }
            let removed_plugins = crate::distribution::removed_builtin_plugin_names();
            if !removed_plugins.is_empty() {
                writeln!(
                    &mut message,
                    "[REMOVED BUILTIN PLUGINS]: {}",
                    removed_plugins.join(", ")
                )
                .unwrap();
            }
            let bundled_layouts: Vec<&str> = distribution
                .layouts
                .iter()
                .map(|layout| layout.name)
                .collect();
            if !bundled_layouts.is_empty() {
                writeln!(
                    &mut message,
                    "[DISTRIBUTION LAYOUTS]: {}",
                    bundled_layouts.join(", ")
                )
                .unwrap();
            }
        }
        if let Some(config_dir) = config_dir.clone() {
            writeln!(&mut message, "[CONFIG DIR]: \"{}\"", config_dir.display()).unwrap();
        } else {
            message.push_str("[CONFIG DIR]: Not Found\n");
            let mut default_config_dirs = default_config_dirs()
                .iter()
                .filter_map(|p| p.clone())
                .collect::<Vec<PathBuf>>();
            default_config_dirs.dedup();
            message.push_str(
                " On your system tessera looks in the following config directories by default:\n",
            );
            for dir in default_config_dirs {
                writeln!(&mut message, " \"{}\"", dir.display()).unwrap();
            }
        }
        if let Some(config_file) = config_file {
            writeln!(
                &mut message,
                "[LOOKING FOR CONFIG FILE FROM]: \"{}\"",
                config_file.display()
            )
            .unwrap();
            match Config::from_path(&config_file, None) {
                Ok(_) => message.push_str("[CONFIG FILE]: Well defined.\n"),
                Err(e) => writeln!(
                    &mut message,
                    "[CONFIG ERROR]: {}. \n By default, tessera loads default configuration",
                    e
                )
                .unwrap(),
            }
        } else {
            message.push_str("[CONFIG FILE]: Not Found\n");
            writeln!(
                &mut message,
                " By default tessera looks for a file called [{}] in the configuration directory",
                CONFIG_NAME
            )
            .unwrap();
        }
        writeln!(&mut message, "[CACHE DIR]: {}", TESSERA_CACHE_DIR.display()).unwrap();
        writeln!(&mut message, "[DATA DIR]: \"{}\"", data_dir.display()).unwrap();
        writeln!(
            &mut message,
            "[COMPONENTS]: {}",
            crate::distribution::builtin_plugin_names().join(", ")
        )
        .unwrap();
        let keybinds_dir = config_options
            .keybinds_dir
            .clone()
            .or_else(|| get_keybinds_dir(config_dir.clone()));
        if let Some(keybinds_dir) = keybinds_dir {
            writeln!(
                &mut message,
                "[KEYBINDS DIR]: \"{}\"",
                keybinds_dir.display()
            )
            .unwrap();
        } else {
            message.push_str("[KEYBINDS DIR]: Not Found\n");
        }
        if let Some(layout_dir) = layout_dir {
            writeln!(&mut message, "[LAYOUT DIR]: \"{}\"", layout_dir.display()).unwrap();
        } else {
            message.push_str("[LAYOUT DIR]: Not Found\n");
        }
        writeln!(
            &mut message,
            "[SYSTEM DATA DIR]: \"{}\"",
            system_data_dir.display()
        )
        .unwrap();

        writeln!(&mut message, "[ARROW SEPARATOR]: {}", ARROW_SEPARATOR).unwrap();
        message.push_str(" Is the [ARROW_SEPARATOR] displayed correctly?\n");
        message.push_str(" If not, use the simple top tab bar: 'tessera --new-session-with-layout tab-bar-simple'\n");
        message.push_str("[MOUSE INTERACTION]: \n");
        message.push_str(" Can be temporarily disabled through pressing the [SHIFT] key.\n");
        message.push_str(" If that doesn't fix any issues consider to disable the mouse handling of tessera: 'tessera options --mouse-mode false'\n");

        let default_editor = std::env::var("EDITOR")
            .or_else(|_| std::env::var("VISUAL"))
            .unwrap_or_else(|_| String::from("Not set, checked $EDITOR and $VISUAL"));
        writeln!(&mut message, "[DEFAULT EDITOR]: {}", default_editor).unwrap();
        writeln!(&mut message, "[FEATURES]: {:?}", FEATURES).unwrap();
        let mut hyperlink = String::new();
        hyperlink.push_str(hyperlink_start);
        hyperlink.push_str(concat!(
            env!("CARGO_PKG_REPOSITORY"),
            "/blob/main/docs/guide/README.md"
        ));
        hyperlink.push_str(hyperlink_mid);
        hyperlink.push_str("Tessera user guide");
        hyperlink.push_str(hyperlink_end);
        writeln!(&mut message, "[DOCUMENTATION]: {}", hyperlink).unwrap();
        //printf '\e]8;;http://example.com\e\\This is a link\e]8;;\e\\\n'

        std::io::stdout().write_all(message.as_bytes())?;

        Ok(())
    }
    fn generate_completion(shell: &str) {
        let shell: Shell = match shell.to_lowercase().parse() {
            Ok(shell) => shell,
            _ => {
                eprintln!("Unsupported shell: {}", shell);
                std::process::exit(1);
            },
        };
        let mut out = std::io::stdout();
        clap_complete::generate(
            shell,
            &mut CliArgs::command_for_distribution(),
            crate::distribution::name(),
            &mut out,
        );
        // add shell dependent extra completion
        match shell {
            Shell::Bash => {
                let _ = out.write_all(BASH_EXTRA_COMPLETION);
            },
            Shell::Elvish => {},
            Shell::Fish => {
                let _ = out.write_all(FISH_EXTRA_COMPLETION);
            },
            Shell::PowerShell => {},
            Shell::Zsh => {
                let _ = out.write_all(ZSH_EXTRA_COMPLETION);
            },
            _ => {},
        };
    }

    fn generate_man_pages(dir: &PathBuf) -> Result<()> {
        fs::create_dir_all(dir)
            .with_context(|| format!("failed to create man page folder {}", dir.display()))?;
        let mut command = CliArgs::command_for_distribution().disable_help_subcommand(true);
        command.build();
        Self::write_man_page(&command, dir, false)?;
        for subcommand in command.get_subcommands().filter(|s| !s.is_hide_set()) {
            Self::write_man_page(subcommand, dir, true)?;
        }
        Ok(())
    }

    fn write_man_page(command: &clap::Command, dir: &Path, with_nested: bool) -> Result<()> {
        let man = clap_mangen::Man::new(command.clone());
        let mut page = Vec::new();
        man.render(&mut page)?;
        if with_nested {
            page = Self::name_subcommands_in_place(command, &page).into_bytes();
            Self::append_nested_commands(command, &mut page)?;
        }
        let path = dir.join(man.get_filename());
        fs::write(&path, page)
            .with_context(|| format!("failed to write man page {}", path.display()))?;
        Ok(())
    }

    fn name_subcommands_in_place(command: &clap::Command, page: &[u8]) -> String {
        let parent = command
            .get_display_name()
            .unwrap_or_else(|| command.get_name())
            .to_owned();
        let mut page = String::from_utf8_lossy(page).into_owned();
        for subcommand in command.get_subcommands().filter(|s| !s.is_hide_set()) {
            let reference = format!("{}-{}(1)", parent, subcommand.get_name()).replace('-', "\\-");
            let name = format!("\\fB{}\\fR", subcommand.get_name().replace('-', "\\-"));
            page = page
                .lines()
                .map(|line| {
                    if line == reference {
                        name.as_str()
                    } else {
                        line
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
        }
        page
    }

    fn append_nested_commands(command: &clap::Command, page: &mut Vec<u8>) -> Result<()> {
        for subcommand in command.get_subcommands().filter(|s| !s.is_hide_set()) {
            let man = clap_mangen::Man::new(subcommand.clone());
            let mut section = Vec::new();
            man.render_description_section(&mut section)?;
            man.render_synopsis_section(&mut section)?;
            man.render_options_section(&mut section)?;
            let name = subcommand
                .get_bin_name()
                .unwrap_or_else(|| subcommand.get_name())
                .to_uppercase();
            writeln!(page, ".SH \"{}\"", name)?;
            for line in String::from_utf8_lossy(&section).lines() {
                if line.starts_with(".ie ") || line.starts_with(".el ") || line == ".SH DESCRIPTION"
                {
                    continue;
                }
                match line.strip_prefix(".SH ") {
                    Some(heading) => writeln!(page, ".SS {}", heading)?,
                    None => writeln!(page, "{}", line)?,
                }
            }
            Self::append_nested_commands(subcommand, page)?;
        }
        Ok(())
    }

    fn generate_auto_start(shell: &str) {
        let shell: Shell = match shell.to_lowercase().parse() {
            Ok(shell) => shell,
            _ => {
                eprintln!("Unsupported shell: {}", shell);
                std::process::exit(1);
            },
        };

        let mut out = std::io::stdout();
        match shell {
            Shell::Bash => {
                let _ = out.write_all(BASH_AUTO_START_SCRIPT);
            },
            Shell::Fish => {
                let _ = out.write_all(FISH_AUTO_START_SCRIPT);
            },
            Shell::Zsh => {
                let _ = out.write_all(ZSH_AUTO_START_SCRIPT);
            },
            _ => {},
        }
    }
    fn parse_layout_and_override_config(
        cli_config_options: Option<&Options>,
        config: Config,
        cli_args: &CliArgs,
    ) -> Result<(Option<LayoutInfo>, Config), ConfigError> {
        // find the layout folder relative to which we'll look for our layout
        let layout_dir = cli_config_options
            .as_ref()
            .and_then(|cli_options| cli_options.layout_dir.clone())
            .or_else(|| config.options.layout_dir.clone())
            .or_else(|| get_layout_dir(cli_args.config_dir.clone()))
            .or_else(|| get_layout_dir(find_default_config_dir()))
            // Try to get an absolute path, else let the resolution code figure this out.
            .map(|d| d.canonicalize().unwrap_or(d));
        // the chosen layout can either be a path relative to the layout_dir or a name of one
        // of our assets, this distinction is made when parsing the layout - TODO: ideally, this
        // logic should not be split up and all the decisions should happen here
        let (layout_info, chosen_layout) = if let Some(ref layout_string) = cli_args.layout_string {
            (Some(LayoutInfo::Stringified(layout_string.clone())), None)
        } else if let Some(chosen_layout) = cli_args.layout.clone() {
            let layout_info = LayoutInfo::from_cli(
                &layout_dir,
                &Some(chosen_layout.clone()),
                std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            );
            (layout_info, Some(chosen_layout))
        } else {
            let chosen_layout = cli_config_options
                .as_ref()
                .and_then(|cli_options| cli_options.default_layout.clone())
                .or_else(|| config.options.default_layout.clone());
            let layout_info = LayoutInfo::from_config(&layout_dir, &chosen_layout);
            (layout_info, chosen_layout)
        };
        match layout_info {
            Some(LayoutInfo::Url(ref layout_url)) => {
                Layout::from_url(layout_url, config).map(|(_layout, config)| (layout_info, config))
            },
            Some(LayoutInfo::Stringified(ref raw_layout)) => {
                Layout::from_stringified_layout(raw_layout, config)
                    .map(|(_layout, config)| (layout_info, config))
            },
            _ => Layout::from_path_or_default(chosen_layout.as_ref(), layout_dir.clone(), config)
                .map(|(_layout, config)| (layout_info, config)),
        }
    }
    fn handle_setup_commands(cli_args: &CliArgs) {
        if let Some(Command::Setup(ref setup)) = &cli_args.command {
            setup.from_cli().map_or_else(
                |e| {
                    eprintln!("{:?}", e);
                    process::exit(1);
                },
                |_| {},
            );
        };
    }
}

/// Options from `tessera options` or `tessera attach … options`.
/// Resolve relative keybinding preset paths against the current directory.
pub fn command_line_options(cli_args: &CliArgs) -> Option<Options> {
    let attach_options = match &cli_args.command {
        Some(Command::Sessions(Sessions::Attach { args, .. })) => args.options.as_deref(),
        _ => None,
    };
    let mut options = match (&cli_args.command, attach_options) {
        (Some(Command::Options(options)), _) => options.as_ref().clone(),
        (_, Some(SessionCommand::Options(options))) => options.clone(),
        _ => return None,
    };
    if let Ok(cwd) = std::env::current_dir() {
        crate::input::keybind_presets::command_line_preset_relative_to(&mut options, &cwd);
    }
    Some(options)
}

#[cfg(test)]
mod setup_test {
    use super::Setup;
    use crate::cli::{CliArgs, Command};
    use crate::data::LayoutInfo;
    use crate::input::options::Options;
    use insta::assert_snapshot;
    use std::path::PathBuf;

    fn attach_config_from_the_command_line(
        config: &str,
        args: &[&str],
    ) -> (crate::input::config::Config, Options) {
        use clap::Parser;

        let config_dir = tempfile::tempdir().unwrap();
        let config_file = config_dir.path().join("config.kdl");
        std::fs::write(&config_file, config).unwrap();
        let mut command_line = vec![
            "tessera".to_owned(),
            "--config".to_owned(),
            config_file.display().to_string(),
            "--config-dir".to_owned(),
            config_dir.path().display().to_string(),
            "attach".to_owned(),
            "--create".to_owned(),
            "a-session".to_owned(),
            "options".to_owned(),
        ];
        command_line.extend(args.iter().map(|arg| arg.to_string()));
        // Parsing the config needs more stack than a test thread has.
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(move || {
                let cli_args = CliArgs::try_parse_from(command_line).unwrap();
                let (config, _, options, config_without_layout, options_without_layout) =
                    Setup::from_cli_args(&cli_args).unwrap();
                assert_eq!(config.options.default_mode, options.default_mode);
                assert_eq!(
                    config_without_layout.options.default_mode,
                    options_without_layout.default_mode
                );
                (config, options)
            })
            .unwrap()
            .join()
            .unwrap()
    }

    #[test]
    fn explicit_boolean_attach_options_win_over_the_config() {
        let (_, options) = attach_config_from_the_command_line(
            "mouse_mode true\npane_frames true\n",
            &["--mouse-mode", "true", "--pane-frames", "false"],
        );
        assert_eq!(options.mouse_mode, Some(true));
        assert_eq!(options.pane_frames, Some(false));
    }

    #[test]
    fn attach_cannot_start_in_a_retired_stock_mode_without_bindings() {
        use crate::data::InputMode;

        let (config, stock) =
            attach_config_from_the_command_line("", &["--default-mode", "locked"]);
        assert_eq!(stock.default_mode, Some(InputMode::Normal));
        assert!(!config.to_string(false).contains("default_mode"));

        let (config, missing_preset) = attach_config_from_the_command_line(
            "default_mode \"locked\"\nkeybinds preset=\"missing\" {}\n",
            &[],
        );
        assert_eq!(missing_preset.default_mode, Some(InputMode::Normal));
        assert!(config.keybinds_layers.active.error.is_some());
        assert!(config.to_string(false).contains("default_mode \"locked\""));

        let (_, custom) = attach_config_from_the_command_line(
            "keybinds { locked { bind \"Ctrl g\" { SwitchToMode \"Normal\"; }; }; }\n",
            &["--default-mode", "locked"],
        );
        assert_eq!(custom.default_mode, Some(InputMode::Locked));
    }

    #[test]
    fn attach_uses_a_custom_presets_startup_mode_unless_explicitly_overridden() {
        use crate::data::InputMode;

        let preset_dir = tempfile::tempdir().unwrap();
        let preset = preset_dir.path().join("custom-locked.kdl");
        std::fs::write(
            &preset,
            include_str!("test-fixtures/keybind-presets/custom-locked.kdl"),
        )
        .unwrap();
        let arguments = ["--keybinds-preset", preset.to_str().unwrap()];
        let (_, custom) = attach_config_from_the_command_line("", &arguments);
        assert_eq!(custom.default_mode, Some(InputMode::Locked));

        let (config, explicitly_normal) = attach_config_from_the_command_line(
            "default_mode \"normal\"\n",
            &[arguments[0], arguments[1], "--default-mode", "normal"],
        );
        assert_eq!(explicitly_normal.default_mode, Some(InputMode::Normal));
        assert!(config.to_string(false).contains("default_mode \"normal\""));
    }

    #[test]
    fn a_relative_keybinds_preset_attach_option_is_resolved_against_the_current_directory() {
        let (_, options) =
            attach_config_from_the_command_line("", &["--keybinds-preset", "./vim.kdl"]);
        assert_eq!(
            options.keybinds_preset.map(PathBuf::from),
            Some(std::env::current_dir().unwrap().join("./vim.kdl"))
        );
    }

    #[test]
    fn default_config_with_no_cli_arguments() {
        let cli_args = CliArgs::default();
        let (config, layout_info, options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", config));
        assert_snapshot!(format!("{:#?}", layout_info));
        assert_snapshot!(format!("{:#?}", options));
    }
    #[test]
    fn cli_arguments_override_config_options() {
        let cli_args = CliArgs {
            command: Some(Command::Options(Box::new(Options {
                simplified_ui: Some(true),
                ..Default::default()
            }))),
            ..CliArgs::default()
        };

        let (_config, _layout_info, options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", options));
    }
    #[test]
    fn layout_options_override_config_options() {
        let cli_args = CliArgs {
            layout: Some(PathBuf::from(format!(
                "{}/src/test-fixtures/layout-with-options.kdl",
                env!("CARGO_MANIFEST_DIR")
            ))),
            ..CliArgs::default()
        };

        let (_config, layout_info, options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", options));
        let Some(LayoutInfo::File(layout_path, _)) = layout_info else {
            panic!("layout info doesn't have expected format");
        };
        assert_eq!(
            layout_path,
            format!(
                "{}/src/test-fixtures/layout-with-options.kdl",
                env!("CARGO_MANIFEST_DIR")
            )
        );
    }
    #[test]
    fn cli_arguments_override_layout_options() {
        let cli_args = CliArgs {
            layout: Some(PathBuf::from(format!(
                "{}/src/test-fixtures/layout-with-options.kdl",
                env!("CARGO_MANIFEST_DIR")
            ))),
            command: Some(Command::Options(Box::new(Options {
                pane_frames: Some(true),
                ..Default::default()
            }))),
            ..CliArgs::default()
        };

        let (_config, layout_info, options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", options));
        let Some(LayoutInfo::File(layout_path, _)) = layout_info else {
            panic!("layout info doesn't have expected format");
        };
        assert_eq!(
            layout_path,
            format!(
                "{}/src/test-fixtures/layout-with-options.kdl",
                env!("CARGO_MANIFEST_DIR")
            )
        );
    }
    #[test]
    fn layout_env_vars_override_config_env_vars() {
        let cli_args = CliArgs {
            config: Some(PathBuf::from(format!(
                "{}/src/test-fixtures/config-with-env-vars.kdl",
                env!("CARGO_MANIFEST_DIR")
            ))),
            layout: Some(PathBuf::from(format!(
                "{}/src/test-fixtures/layout-with-env-vars.kdl",
                env!("CARGO_MANIFEST_DIR")
            ))),
            ..CliArgs::default()
        };

        let (config, _layout_info, _options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", config));
    }
    #[test]
    fn layout_ui_config_overrides_config_ui_config() {
        let cli_args = CliArgs {
            config: Some(PathBuf::from(format!(
                "{}/src/test-fixtures/config-with-ui-config.kdl",
                env!("CARGO_MANIFEST_DIR")
            ))),
            layout: Some(PathBuf::from(format!(
                "{}/src/test-fixtures/layout-with-ui-config.kdl",
                env!("CARGO_MANIFEST_DIR")
            ))),
            ..CliArgs::default()
        };

        let (config, _layout_info, _options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", config));
    }
    #[test]
    fn layout_themes_override_config_themes() {
        let cli_args = CliArgs {
            config: Some(PathBuf::from(format!(
                "{}/src/test-fixtures/config-with-themes-config.kdl",
                env!("CARGO_MANIFEST_DIR")
            ))),
            layout: Some(PathBuf::from(format!(
                "{}/src/test-fixtures/layout-with-themes-config.kdl",
                env!("CARGO_MANIFEST_DIR")
            ))),
            ..CliArgs::default()
        };

        let (config, _layout_info, _options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", config));
    }
    #[test]
    fn layout_keybinds_override_config_keybinds() {
        let cli_args = CliArgs {
            config: Some(PathBuf::from(format!(
                "{}/src/test-fixtures/config-with-keybindings-config.kdl",
                env!("CARGO_MANIFEST_DIR")
            ))),
            layout: Some(PathBuf::from(format!(
                "{}/src/test-fixtures/layout-with-keybindings-config.kdl",
                env!("CARGO_MANIFEST_DIR")
            ))),
            ..CliArgs::default()
        };

        let (config, _layout_info, _options, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        assert_snapshot!(format!("{:#?}", config));
    }
    #[test]
    fn cli_config_dir_overrides_defaults() {
        let config_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("test-fixtures")
            .join("config-dirs")
            .join("layout-upside-down");
        let cli_args = CliArgs {
            config_dir: Some(config_dir.clone()),
            ..Default::default()
        };
        let (_, layout_info, _, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        let Some(LayoutInfo::File(layout_path, _)) = layout_info else {
            panic!("layout info has unexpected format");
        };
        let expected = config_dir
            .join("layouts")
            .join("upside-down.kdl")
            .canonicalize()
            .unwrap();
        assert_eq!(layout_path, expected.display().to_string());
    }
    #[test]
    fn cli_config_dir_finds_custom_default() {
        let config_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("test-fixtures")
            .join("config-dirs")
            .join("custom-default-layout");
        let cli_args = CliArgs {
            config_dir: Some(config_dir.clone()),
            ..Default::default()
        };
        let (_, layout_info, _, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        let Some(LayoutInfo::File(layout_path, _)) = layout_info else {
            panic!("layout info has unexpected format");
        };
        let expected = config_dir
            .join("layouts")
            .join("default.kdl")
            .canonicalize()
            .unwrap();
        assert_eq!(layout_path, expected.display().to_string());
    }

    #[test]
    fn cli_with_relative_layout_and_extension() {
        // NOTE: We assume to be in `tessera-utils` root directory. If this doesn't hold, path
        // resolution cannot work (as it actually reads path to ensure they exist).
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(cwd, PathBuf::from(env!("CARGO_MANIFEST_DIR")));

        let cli_args = CliArgs {
            layout: Some(PathBuf::from("assets/layouts/tab-bar.kdl")),
            ..Default::default()
        };
        let (_, layout_info, _, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        let Some(LayoutInfo::File(layout_path, _)) = layout_info else {
            panic!("layout info has unexpected format: {:?}", &layout_info);
        };
        let expected = cwd.join("assets/layouts/tab-bar.kdl");
        assert_eq!(layout_path, expected.display().to_string());
    }

    #[test]
    fn cli_with_relative_layout_and_separator() {
        // NOTE: We assume to be in `tessera-utils` root directory. If this doesn't hold, path
        // resolution cannot work (as it actually reads path to ensure they exist).
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(cwd, PathBuf::from(env!("CARGO_MANIFEST_DIR")));

        let cli_args = CliArgs {
            layout: Some(PathBuf::from("assets/layouts/tab-bar")),
            ..Default::default()
        };
        let (_, layout_info, _, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        let Some(LayoutInfo::File(layout_path, _)) = layout_info else {
            panic!("layout info has unexpected format");
        };
        let expected = cwd.join("assets/layouts/tab-bar");
        assert_eq!(layout_path, expected.display().to_string());
    }

    #[test]
    fn layout_string_cli_argument() {
        let layout_kdl = "layout {\n    pane\n    pane\n}\n".to_string();
        let cli_args = CliArgs {
            layout_string: Some(layout_kdl.clone()),
            ..Default::default()
        };
        let (_, layout_info, _, _, _) = Setup::from_cli_args(&cli_args).unwrap();
        let Some(LayoutInfo::Stringified(content)) = layout_info else {
            panic!(
                "layout info should be Stringified variant, got: {:#?}",
                layout_info
            );
        };
        assert_eq!(content, layout_kdl);
    }
}
