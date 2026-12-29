//! Plugins configuration metadata
use std::collections::BTreeMap;
use std::path::PathBuf;
use thiserror::Error;

use serde::{Deserialize, Serialize};
use url::Url;

use super::layout::{PluginUserConfiguration, RunPlugin, RunPluginLocation};
pub use crate::data::PluginTag;
use crate::distribution;

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub struct PluginAliases {
    pub aliases: BTreeMap<String, RunPlugin>,
}

impl PluginAliases {
    pub fn merge(&mut self, other: Self) {
        self.aliases.extend(other.aliases);
    }
    pub fn from_data(aliases: BTreeMap<String, RunPlugin>) -> Self {
        PluginAliases { aliases }
    }
    pub fn list(&self) -> Vec<String> {
        self.aliases.keys().cloned().collect()
    }
}

/// Plugin metadata
#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct PluginConfig {
    /// Stable name of the statically linked native component.
    pub path: PathBuf,
    /// Allow command execution from plugin
    pub _allow_exec_host_cmd: bool,
    /// Original location of the
    pub location: RunPluginLocation,
    /// Custom configuration for this plugin
    pub initial_userspace_configuration: PluginUserConfiguration,
    /// plugin initial working directory
    pub initial_cwd: Option<PathBuf>,
}

impl PluginConfig {
    pub fn from_run_plugin(run_plugin: &RunPlugin) -> Option<PluginConfig> {
        if run_plugin.is_retired_bar() {
            return None;
        }
        match &run_plugin.location {
            RunPluginLocation::File(_) | RunPluginLocation::Remote(_) => None,
            RunPluginLocation::Tessera(tag) if legacy_bars_role(&tag.to_string()).is_some() => {
                Self::from_run_plugin(&canonical_run_plugin(run_plugin))
            },
            RunPluginLocation::Tessera(tag) => {
                let tag = tag.to_string();
                if distribution::is_builtin_plugin_name(&tag) {
                    Some(PluginConfig {
                        path: PathBuf::from(&tag),
                        _allow_exec_host_cmd: run_plugin._allow_exec_host_cmd,
                        location: RunPluginLocation::parse(&format!("tessera:{}", tag), None)
                            .ok()?,
                        initial_userspace_configuration: run_plugin.configuration.clone(),
                        initial_cwd: run_plugin.initial_cwd.clone(),
                    })
                } else {
                    None
                }
            },
        }
    }

    pub fn is_builtin(&self) -> bool {
        matches!(self.location, RunPluginLocation::Tessera(_))
    }

    pub fn is_builtin_name(&self) -> bool {
        self.path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(distribution::is_builtin_plugin_name)
            .unwrap_or(false)
    }
}

pub const BARS_PLUGIN_NAME: &str = "bars";
pub const SHARED_INSTANCE_KEY: &str = "instance";

pub fn is_builtin_bar_url(url: &str) -> bool {
    url.strip_prefix("tessera:").is_some_and(|tag| {
        tag == BARS_PLUGIN_NAME || legacy_bars_role(tag).is_some() || retired_bars_role(tag)
    })
}

impl RunPlugin {
    pub fn is_retired_bar(&self) -> bool {
        let role = self.configuration.inner().get("role").map(String::as_str);
        is_retired_bar_plugin(&self.location, role)
    }
}

pub(crate) fn retired_bars_role(role: &str) -> bool {
    matches!(role, "status-bar" | "compact-bar")
}

pub(crate) fn is_retired_bar_plugin(location: &RunPluginLocation, role: Option<&str>) -> bool {
    let RunPluginLocation::Tessera(tag) = location else {
        return false;
    };
    let tag = tag.to_string();
    retired_bars_role(&tag)
        || (tag == BARS_PLUGIN_NAME || legacy_bars_role(&tag).is_some())
            && role.is_some_and(retired_bars_role)
}

pub fn legacy_bars_role(tag: &str) -> Option<&'static str> {
    match tag {
        "tab-bar" => Some("tab-bar"),
        "link" => Some("link"),
        _ => None,
    }
}

pub fn canonical_plugin_location(location: &RunPluginLocation) -> RunPluginLocation {
    match location {
        RunPluginLocation::Tessera(tag) if legacy_bars_role(&tag.to_string()).is_some() => {
            RunPluginLocation::Tessera(PluginTag::new(BARS_PLUGIN_NAME))
        },
        other => other.clone(),
    }
}

pub fn canonical_run_plugin(run_plugin: &RunPlugin) -> RunPlugin {
    let mut canonical = run_plugin.clone();
    canonical.configuration = PluginUserConfiguration::new(slot_configuration(
        &run_plugin.location,
        &run_plugin.configuration,
    ));
    canonical.location = canonical_plugin_location(&run_plugin.location);
    canonical
}

pub fn slot_configuration(
    location: &RunPluginLocation,
    configuration: &PluginUserConfiguration,
) -> BTreeMap<String, String> {
    let mut configuration = configuration.inner().clone();
    if let RunPluginLocation::Tessera(tag) = location {
        if let Some(role) = legacy_bars_role(&tag.to_string()) {
            configuration
                .entry("role".to_owned())
                .or_insert_with(|| role.to_owned());
        }
    }
    configuration
}

#[derive(Error, Debug, PartialEq)]
pub enum PluginsConfigError {
    #[error("Duplication in plugin tag names is not allowed: '{}'", String::from(.0.clone()))]
    DuplicatePlugins(PluginTag),
    #[error("Failed to parse url: {0:?}")]
    InvalidUrl(#[from] url::ParseError),
    #[error(
        "Only 'tessera:' native component locations are supported. '{0}' is not a native component."
    )]
    InvalidUrlScheme(Url),
    #[error("Could not find plugin at the path: '{0:?}'")]
    InvalidPluginLocation(PathBuf),
}

#[cfg(test)]
mod native_location_tests {
    use super::*;

    #[test]
    fn external_locations_cannot_resolve_to_executable_components() {
        for location in [
            "file:/tmp/external-component",
            "https://example.org/component",
        ] {
            assert!(RunPluginLocation::parse(location, None).is_err());
        }
        for location in [
            RunPluginLocation::File(PathBuf::from("/tmp/external-component")),
            RunPluginLocation::Remote("https://example.org/component".to_owned()),
        ] {
            let run = RunPlugin {
                location,
                ..RunPlugin::default()
            };
            assert!(PluginConfig::from_run_plugin(&run).is_none());
        }
    }
}
