use crate::data::{CommandOrPlugin, LayoutInfo};
use crate::input::options::Options;
use crate::pane_size::Size;
use crate::{
    home::{find_default_config_dir, get_theme_dir},
    input::{
        config::{Config, ConfigFileSnapshot},
        layout::Layout,
        theme::Themes,
    },
    setup::get_default_themes,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const HOST_TERMINAL_ENV_VARS: [&str; 9] = [
    "SSH_CONNECTION",
    "SSH_TTY",
    "TERM",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "KITTY_WINDOW_ID",
    "WEZTERM_PANE",
    "ITERM_SESSION_ID",
    "GHOSTTY_RESOURCES_DIR",
];

pub fn host_terminal_env() -> BTreeMap<String, String> {
    host_terminal_env_from(|name| std::env::var(name).ok())
}

pub fn client_location(host_terminal_env: &BTreeMap<String, String>) -> Option<String> {
    if let Some(connection) = host_terminal_env.get("SSH_CONNECTION") {
        return Some(match connection.split_whitespace().next() {
            Some(address) if !address.is_empty() => {
                format!("from a terminal, over SSH from {}", address)
            },
            _ => "from a terminal, over SSH".to_owned(),
        });
    }
    if host_terminal_env.contains_key("SSH_TTY") {
        return Some("from a terminal, over SSH".to_owned());
    }
    Some("from a terminal".to_owned())
}

pub fn host_terminal_env_from<F: Fn(&str) -> Option<String>>(
    lookup: F,
) -> BTreeMap<String, String> {
    HOST_TERMINAL_ENV_VARS
        .iter()
        .filter_map(|name| lookup(name).map(|value| (name.to_string(), value)))
        .collect()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CliAssets {
    pub config_file_path: Option<PathBuf>,
    pub config_dir: Option<PathBuf>,
    pub should_ignore_config: bool,
    pub configuration_options: Option<Options>, // merged from everywhere: there are the source of truth
    pub layout: Option<LayoutInfo>,
    pub terminal_window_size: Size,
    pub data_dir: Option<PathBuf>,
    pub is_debug: bool,
    pub max_panes: Option<usize>,
    pub force_run_layout_commands: bool,
    pub cwd: Option<PathBuf>,
    pub host_terminal_env: BTreeMap<String, String>,
    pub initial_panes: Option<Vec<CommandOrPlugin>>,
    #[serde(default)]
    pub switch_context: Option<crate::session_history::SwitchContext>,
    #[serde(default)]
    pub restore_saved_session: Option<bool>,
    #[serde(default)]
    pub supports_exact_session_switch: bool,
}

impl CliAssets {
    pub fn load_config_and_layout(&self) -> (Config, Layout) {
        let (config, layout, _) = self.load_config_and_layout_with_snapshot();
        (config, layout)
    }

    // The outer option identifies an active config source. The inner option
    // holds the parsed disk configuration if it was successfully loaded.
    pub fn load_config_and_layout_with_snapshot(
        &self,
    ) -> (Config, Layout, Option<Option<ConfigFileSnapshot>>) {
        let mut file_contents = None;
        let mut config = {
            if self.should_ignore_config {
                Config::from_default_assets().unwrap_or_else(|_| Default::default())
            } else if let Some(ref path) = self.config_file_path {
                let default_config =
                    Config::from_default_assets().unwrap_or_else(|_| Default::default());
                match Config::from_path_with_contents(path, Some(default_config.clone())) {
                    Ok((config, contents)) => {
                        file_contents = Some(Some(contents));
                        config
                    },
                    Err(_) => {
                        file_contents = Some(None);
                        default_config
                    },
                }
            } else {
                Config::from_default_assets().unwrap_or_else(|_| Default::default())
            }
        };
        let config_dir = self.config_dir.clone().or_else(find_default_config_dir);
        if config.keybinds_layers.config_dir != config_dir {
            config.keybinds_layers.config_dir = config_dir.clone();
            config.resolve_keybinds();
        }
        let mut snapshot = file_contents.map(|contents| {
            contents.map(|contents| ConfigFileSnapshot {
                contents,
                config: Box::new(config.clone()),
            })
        });
        if let Some(keybinds_dir) = self
            .configuration_options
            .as_ref()
            .and_then(|options| options.keybinds_dir.clone())
        {
            let directory_changed = config.keybinds_dir().as_ref() != Some(&keybinds_dir);
            config.keybinds_layers.keybinds_dir_override = Some(keybinds_dir);
            if directory_changed {
                config.resolve_keybinds();
            }
        }

        let (mut layout, mut config_with_merged_layout_opts) = {
            let layout_dir = self
                .configuration_options
                .as_ref()
                .and_then(|e| e.layout_dir.clone())
                .or_else(|| config.options.layout_dir.clone())
                .or_else(|| {
                    self.config_dir
                        .clone()
                        .or_else(find_default_config_dir)
                        .map(|dir| dir.join("layouts"))
                });
            self.layout.as_ref().and_then(|layout_info| {
                Layout::from_layout_info_with_config(&layout_dir, layout_info, Some(config.clone()))
                    .ok()
            })
        }
        .unwrap_or_else(|| (Layout::default_layout_asset(), config));

        if self.force_run_layout_commands {
            layout.recursively_add_start_suspended(Some(false));
        }

        let default_themes = get_default_themes();
        let default_theme_dir = get_theme_dir(config_dir);
        let user_theme_dir = self
            .configuration_options
            .as_ref()
            .and_then(|o| o.theme_dir.clone())
            .or_else(|| {
                config_with_merged_layout_opts
                    .options
                    .theme_dir
                    .clone()
                    .or_else(|| default_theme_dir.clone())
                    .filter(|dir| dir.exists())
            });
        let user_themes = if let Some(Some(snapshot)) = &mut snapshot {
            let disk_theme_dir = snapshot
                .config
                .options
                .theme_dir
                .clone()
                .or(default_theme_dir)
                .filter(|dir| dir.exists());
            let disk_themes = disk_theme_dir
                .as_ref()
                .and_then(|dir| Themes::from_dir(dir.clone()).ok());
            snapshot.config.themes = snapshot.config.themes.merge(default_themes.clone());
            if let Some(themes) = &disk_themes {
                snapshot.config.themes = snapshot.config.themes.merge(themes.clone());
            }
            // When runtime uses the disk theme directory, both configurations
            // must use the same read to detect an edit before enrollment.
            if user_theme_dir == disk_theme_dir {
                disk_themes
            } else {
                user_theme_dir.and_then(|dir| Themes::from_dir(dir).ok())
            }
        } else {
            user_theme_dir.and_then(|dir| Themes::from_dir(dir).ok())
        };
        config_with_merged_layout_opts.themes =
            config_with_merged_layout_opts.themes.merge(default_themes);
        if let Some(themes) = user_themes {
            config_with_merged_layout_opts.themes =
                config_with_merged_layout_opts.themes.merge(themes);
        }

        (config_with_merged_layout_opts, layout, snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn config_snapshot_precedes_overrides_and_does_not_publish_unchanged_startup() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.kdl");
        let contents = "mouse_mode true\nscroll_buffer_size 1111\n";
        std::fs::write(&path, contents).unwrap();
        let assets = CliAssets {
            config_file_path: Some(path.clone()),
            config_dir: Some(tmp.path().to_owned()),
            layout: Some(LayoutInfo::Stringified(
                "mouse_mode false\nlayout {\n pane\n}\n".into(),
            )),
            configuration_options: Some(Options {
                scroll_buffer_size: Some(2222),
                ..Default::default()
            }),
            ..Default::default()
        };
        let (config, _, snapshot) = assets.load_config_and_layout_with_snapshot();
        let snapshot = snapshot.unwrap().unwrap();
        assert_eq!(snapshot.contents, contents);
        assert_eq!(snapshot.config.options.mouse_mode, Some(true));
        assert_eq!(
            config.options.mouse_mode,
            Some(false),
            "the layout override is still applied"
        );
        let runtime = config
            .options
            .merge(assets.configuration_options.clone().unwrap());
        assert_eq!(
            runtime.scroll_buffer_size,
            Some(2222),
            "runtime options keep their precedence"
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let watcher = super::super::config::watch_config_file_changes_from_snapshot(
            path.clone(),
            Some(tmp.path()),
            Some(snapshot),
            move |_| {
                let tx = tx.clone();
                async move {
                    let _ = tx.send(());
                }
            },
        );
        tokio::select! {
            biased;
            _ = watcher => panic!("the config watcher stopped unexpectedly"),
            result = tokio::time::timeout(std::time::Duration::from_millis(2200), rx.recv()) => {
                assert!(result.is_err(), "layout and runtime overrides must not manufacture a startup disk change");
            },
        }
    }

    #[tokio::test]
    async fn config_snapshot_detects_a_preset_edited_before_watcher_enrollment() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.kdl");
        let preset = tmp.path().join("custom.kdl");
        let original = include_str!("../test-fixtures/keybind-presets/custom-locked.kdl");
        std::fs::write(&path, "keybinds preset=\"custom.kdl\" {}\n").unwrap();
        std::fs::write(&preset, original).unwrap();
        let assets = CliAssets {
            config_file_path: Some(path.clone()),
            config_dir: Some(tmp.path().to_owned()),
            ..Default::default()
        };
        let (config, _, snapshot) = assets.load_config_and_layout_with_snapshot();
        assert_eq!(
            config.keybinds_layers.active.info.display_name,
            "Custom locked"
        );
        std::fs::write(preset, original.replace("Custom locked", "Updated preset")).unwrap();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let watcher = super::super::config::watch_config_file_changes_from_snapshot(
            path,
            Some(tmp.path()),
            snapshot.unwrap(),
            move |config| {
                let tx = tx.clone();
                async move {
                    let _ = tx.send(config.keybinds_layers.active.info.display_name);
                }
            },
        );
        tokio::select! {
            biased;
            _ = watcher => panic!("the config watcher stopped unexpectedly"),
            result = tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv()) => {
                assert_eq!(result.unwrap().as_deref(), Some("Updated preset"));
            },
        }
    }

    #[tokio::test]
    async fn config_snapshot_detects_a_theme_edited_before_watcher_enrollment() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.kdl");
        let themes = tmp.path().join("themes");
        std::fs::create_dir(&themes).unwrap();
        let theme = themes.join("custom.kdl");
        let original = include_str!("../../assets/themes/default.kdl");
        std::fs::write(&path, "theme \"before\"\n").unwrap();
        std::fs::write(&theme, original.replacen("default {", "before {", 1)).unwrap();
        let assets = CliAssets {
            config_file_path: Some(path.clone()),
            config_dir: Some(tmp.path().to_owned()),
            ..Default::default()
        };
        let (config, _, snapshot) = assets.load_config_and_layout_with_snapshot();
        assert!(config.themes.get_theme("before").is_some());
        std::fs::write(theme, original.replacen("default {", "after {", 1)).unwrap();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let watcher = super::super::config::watch_config_file_changes_from_snapshot(
            path,
            Some(tmp.path()),
            snapshot.unwrap(),
            move |config| {
                let tx = tx.clone();
                async move {
                    let _ = tx.send(config.themes);
                }
            },
        );
        tokio::select! {
            biased;
            _ = watcher => panic!("the config watcher stopped unexpectedly"),
            result = tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv()) => {
                let themes = result.unwrap().unwrap();
                assert!(themes.get_theme("before").is_none());
                assert!(themes.get_theme("after").is_some());
            },
        }
    }

    #[test]
    fn config_snapshot_distinguishes_active_sources_from_ignored_files() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("missing.kdl");
        let mut assets = CliAssets {
            config_file_path: Some(path.clone()),
            ..Default::default()
        };
        assert!(matches!(
            assets.load_config_and_layout_with_snapshot().2,
            Some(None)
        ));
        assets.should_ignore_config = true;
        assert!(assets.load_config_and_layout_with_snapshot().2.is_none());
        assets.should_ignore_config = false;
        std::fs::write(path, "not valid {\n").unwrap();
        assert!(matches!(
            assets.load_config_and_layout_with_snapshot().2,
            Some(None)
        ));
    }

    #[test]
    fn only_whitelisted_host_terminal_variables_are_captured() {
        let env = host_terminal_env_from(|name| match name {
            "TERM" => Some("xterm-kitty".to_owned()),
            "KITTY_WINDOW_ID" => Some("3".to_owned()),
            "SECRET_TOKEN" => Some("hunter2".to_owned()),
            _ => None,
        });
        assert_eq!(
            env,
            [
                ("TERM".to_owned(), "xterm-kitty".to_owned()),
                ("KITTY_WINDOW_ID".to_owned(), "3".to_owned())
            ]
            .into_iter()
            .collect::<BTreeMap<String, String>>(),
            "unset and non-whitelisted variables are left out"
        );
    }

    #[test]
    fn client_location_includes_ssh_context_when_supplied() {
        assert_eq!(
            client_location(&BTreeMap::new()).as_deref(),
            Some("from a terminal")
        );
        let over_ssh = host_terminal_env_from(|name| match name {
            "SSH_CONNECTION" => Some("192.168.1.5 50022 192.168.1.2 22".to_owned()),
            _ => None,
        });
        assert_eq!(
            client_location(&over_ssh).as_deref(),
            Some("from a terminal, over SSH from 192.168.1.5")
        );
        let tty_only = host_terminal_env_from(|name| match name {
            "SSH_TTY" => Some("/dev/pts/3".to_owned()),
            _ => None,
        });
        assert_eq!(
            client_location(&tty_only).as_deref(),
            Some("from a terminal, over SSH")
        );
    }

    #[test]
    fn a_host_without_any_of_the_known_variables_yields_an_empty_env() {
        assert!(host_terminal_env_from(|_| None).is_empty());
    }
}
