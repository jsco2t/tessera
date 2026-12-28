use kdl::{KdlDocument, KdlNode, KdlValue};
use serde::{Deserialize, Serialize};

use super::config::ConfigError;
use crate::attention::AttentionStatus;

pub const DEFAULT_DONE_THRESHOLD_SECS: u64 = 10;
pub const DEFAULT_IDLE_ACTIVITY_SECS: u64 = 10;
pub const DEFAULT_IDLE_SILENCE_SECS: u64 = 3;

pub(crate) fn is_badge_colors_node(name: &str) -> bool {
    matches!(name, "badge_colors" | "tray_badge_colors")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum IdleRuleScope {
    #[default]
    All,
    Watched,
}

impl IdleRuleScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            IdleRuleScope::All => "all",
            IdleRuleScope::Watched => "watched",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "all" => Some(IdleRuleScope::All),
            "watched" => Some(IdleRuleScope::Watched),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum StartupCard {
    #[default]
    Attention,
    Always,
    Never,
}

impl StartupCard {
    pub fn as_str(&self) -> &'static str {
        match self {
            StartupCard::Attention => "attention",
            StartupCard::Always => "always",
            StartupCard::Never => "never",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "attention" => Some(StartupCard::Attention),
            "always" => Some(StartupCard::Always),
            "never" => Some(StartupCard::Never),
            _ => None,
        }
    }
}

pub const BADGE_STATUSES: [AttentionStatus; 6] = [
    AttentionStatus::NeedsYou,
    AttentionStatus::Failed,
    AttentionStatus::Done,
    AttentionStatus::Working,
    AttentionStatus::Quiet,
    AttentionStatus::NewOutput,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StatusMap<T> {
    pub needs_you: Option<T>,
    pub failed: Option<T>,
    pub done: Option<T>,
    pub working: Option<T>,
    pub quiet: Option<T>,
    pub new_output: Option<T>,
}

impl<T> Default for StatusMap<T> {
    fn default() -> Self {
        StatusMap {
            needs_you: None,
            failed: None,
            done: None,
            working: None,
            quiet: None,
            new_output: None,
        }
    }
}

impl<T: Copy> StatusMap<T> {
    pub fn get(&self, status: AttentionStatus) -> Option<T> {
        match status {
            AttentionStatus::NeedsYou => self.needs_you,
            AttentionStatus::Failed => self.failed,
            AttentionStatus::Done => self.done,
            AttentionStatus::Working => self.working,
            AttentionStatus::Quiet => self.quiet,
            AttentionStatus::NewOutput => self.new_output,
            AttentionStatus::Idle => None,
        }
    }
    pub fn set(&mut self, status: AttentionStatus, value: Option<T>) {
        let slot = match status {
            AttentionStatus::NeedsYou => &mut self.needs_you,
            AttentionStatus::Failed => &mut self.failed,
            AttentionStatus::Done => &mut self.done,
            AttentionStatus::Working => &mut self.working,
            AttentionStatus::Quiet => &mut self.quiet,
            AttentionStatus::NewOutput => &mut self.new_output,
            AttentionStatus::Idle => return,
        };
        *slot = value;
    }
    pub fn merge(&self, other: &StatusMap<T>) -> Self {
        let mut merged = *self;
        for status in BADGE_STATUSES {
            if let Some(value) = other.get(status) {
                merged.set(status, Some(value));
            }
        }
        merged
    }
    pub fn is_empty(&self) -> bool {
        BADGE_STATUSES
            .iter()
            .all(|status| self.get(*status).is_none())
    }
}

pub fn colour_text(colour: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", colour[0], colour[1], colour[2])
}

pub fn parse_colour(text: &str) -> Option<[u8; 3]> {
    let hex = text.trim().strip_prefix('#')?;
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let hex = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 => hex.to_owned(),
        _ => return None,
    };
    let part = |range: std::ops::Range<usize>| u8::from_str_radix(&hex[range], 16).ok();
    Some([part(0..2)?, part(2..4)?, part(4..6)?])
}

fn status_children<T: Copy>(
    node: &KdlNode,
    allowed: &[AttentionStatus],
    read: impl Fn(&KdlNode) -> Result<T, ConfigError>,
) -> Result<StatusMap<T>, ConfigError> {
    let mut map = StatusMap::default();
    let Some(children) = node.children() else {
        return Ok(map);
    };
    for child in children.nodes() {
        let name = child.name().value();
        let status = AttentionStatus::parse(name)
            .filter(|status| allowed.contains(status))
            .ok_or_else(|| {
                let names: Vec<&str> = allowed.iter().map(|s| s.as_str()).collect();
                kdl_error(
                    format!(
                        "{} takes only {}, not \"{}\"",
                        node.name().value(),
                        names.join(", "),
                        name
                    ),
                    child,
                )
            })?;
        map.set(status, Some(read(child)?));
    }
    Ok(map)
}

fn colour_value(node: &KdlNode) -> Result<[u8; 3], ConfigError> {
    first_value(node)
        .and_then(|v| v.as_string())
        .and_then(parse_colour)
        .ok_or_else(|| {
            kdl_error(
                format!("{} must be a colour like \"#ff8c00\"", node.name().value()),
                node,
            )
        })
}

fn status_block<T: Copy>(
    name: &str,
    map: &StatusMap<T>,
    value: impl Fn(T) -> KdlValue,
) -> Option<KdlNode> {
    if map.is_empty() {
        return None;
    }
    let mut node = KdlNode::new(name);
    let mut children = KdlDocument::new();
    for status in BADGE_STATUSES {
        if let Some(v) = map.get(status) {
            let mut child = KdlNode::new(status.as_str());
            child.push(value(v));
            children.nodes_mut().push(child);
        }
    }
    node.set_children(children);
    Some(node)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct AttentionConfig {
    pub frame_markers: Option<bool>,
    pub host_status: Option<bool>,
    pub tab_markers: Option<bool>,
    pub idle_rule: Option<IdleRuleScope>,
    pub done_threshold_secs: Option<u64>,
    pub track_commands: Option<bool>,
    pub idle_activity_secs: Option<u64>,
    pub idle_silence_secs: Option<u64>,
    pub startup_card: Option<StartupCard>,
    pub enabled: Option<bool>,
    #[serde(default, alias = "tray_badge_colors")]
    pub badge_colors: StatusMap<[u8; 3]>,
}

fn kdl_error(message: String, node: &KdlNode) -> ConfigError {
    ConfigError::new_kdl_error(message, node.span().offset(), node.span().len())
}

fn first_value(node: &KdlNode) -> Option<&KdlValue> {
    node.entries()
        .iter()
        .find(|e| e.name().is_none())
        .map(|e| e.value())
}

fn bool_value(node: &KdlNode) -> Result<bool, ConfigError> {
    first_value(node).and_then(|v| v.as_bool()).ok_or_else(|| {
        kdl_error(
            format!("{} must be true or false", node.name().value()),
            node,
        )
    })
}

fn secs_value(node: &KdlNode) -> Result<u64, ConfigError> {
    match first_value(node).and_then(|v| v.as_i64()) {
        Some(v) if v >= 0 => Ok(v as u64),
        _ => Err(kdl_error(
            format!("{} must be a whole number of seconds", node.name().value()),
            node,
        )),
    }
}

impl AttentionConfig {
    pub fn enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }
    pub fn frame_markers(&self) -> bool {
        self.enabled() && self.frame_markers.unwrap_or(true)
    }
    pub fn host_status(&self) -> bool {
        self.enabled() && self.host_status.unwrap_or(true)
    }
    pub fn tab_markers(&self) -> bool {
        self.enabled() && self.tab_markers.unwrap_or(true)
    }
    pub fn idle_rule(&self) -> IdleRuleScope {
        self.idle_rule.unwrap_or_default()
    }
    pub fn done_threshold_secs(&self) -> u64 {
        self.done_threshold_secs
            .unwrap_or(DEFAULT_DONE_THRESHOLD_SECS)
    }
    pub fn track_commands(&self) -> bool {
        self.enabled() && self.track_commands.unwrap_or(false)
    }
    pub fn idle_activity_secs(&self) -> u64 {
        self.idle_activity_secs
            .unwrap_or(DEFAULT_IDLE_ACTIVITY_SECS)
    }
    pub fn idle_silence_secs(&self) -> u64 {
        self.idle_silence_secs.unwrap_or(DEFAULT_IDLE_SILENCE_SECS)
    }
    pub fn startup_card(&self) -> StartupCard {
        if self.enabled() {
            self.startup_card.unwrap_or_default()
        } else {
            StartupCard::Never
        }
    }
    pub fn from_kdl(kdl: &KdlNode) -> Result<Self, ConfigError> {
        let mut config = AttentionConfig::default();
        let Some(children) = kdl.children() else {
            return Ok(config);
        };
        for node in children.nodes() {
            match node.name().value() {
                "frame_markers" => config.frame_markers = Some(bool_value(node)?),
                "host_status" => config.host_status = Some(bool_value(node)?),
                "tab_markers" => config.tab_markers = Some(bool_value(node)?),
                "idle_rule" => {
                    let value = first_value(node).and_then(|v| v.as_string());
                    config.idle_rule =
                        Some(value.and_then(IdleRuleScope::parse).ok_or_else(|| {
                            kdl_error("idle_rule must be \"all\" or \"watched\"".to_owned(), node)
                        })?);
                },
                "done_threshold_secs" => config.done_threshold_secs = Some(secs_value(node)?),
                "track_commands" => config.track_commands = Some(bool_value(node)?),
                "idle_activity_secs" => config.idle_activity_secs = Some(secs_value(node)?),
                "idle_silence_secs" => config.idle_silence_secs = Some(secs_value(node)?),
                "startup_card" => {
                    let value = first_value(node).and_then(|v| v.as_string());
                    config.startup_card =
                        Some(value.and_then(StartupCard::parse).ok_or_else(|| {
                            kdl_error(
                                "startup_card must be \"attention\", \"always\" or \"never\""
                                    .to_owned(),
                                node,
                            )
                        })?);
                },
                "enabled" => config.enabled = Some(bool_value(node)?),
                name if is_badge_colors_node(name) => {
                    config.badge_colors = config.badge_colors.merge(&status_children(
                        node,
                        &BADGE_STATUSES,
                        colour_value,
                    )?);
                },
                "tray_icon" | "notification_details" | "desktop_notifications" | "tray_badge" => {},
                other => {
                    return Err(kdl_error(
                        format!("Unknown attention setting \"{}\"", other),
                        node,
                    ))
                },
            }
        }
        Ok(config)
    }

    pub fn to_kdl(&self) -> Option<KdlNode> {
        if self == &AttentionConfig::default() {
            return None;
        }
        let mut node = KdlNode::new("attention");
        let mut children = KdlDocument::new();
        let mut push = |name: &str, value: KdlValue| {
            let mut child = KdlNode::new(name);
            child.push(value);
            children.nodes_mut().push(child);
        };
        if let Some(v) = self.frame_markers {
            push("frame_markers", KdlValue::Bool(v));
        }
        if let Some(v) = self.host_status {
            push("host_status", KdlValue::Bool(v));
        }
        if let Some(v) = self.tab_markers {
            push("tab_markers", KdlValue::Bool(v));
        }
        if let Some(v) = self.idle_rule {
            push("idle_rule", KdlValue::String(v.as_str().to_owned()));
        }
        if let Some(v) = self.done_threshold_secs {
            push("done_threshold_secs", KdlValue::Base10(v as i64));
        }
        if let Some(v) = self.track_commands {
            push("track_commands", KdlValue::Bool(v));
        }
        if let Some(v) = self.idle_activity_secs {
            push("idle_activity_secs", KdlValue::Base10(v as i64));
        }
        if let Some(v) = self.idle_silence_secs {
            push("idle_silence_secs", KdlValue::Base10(v as i64));
        }
        if let Some(v) = self.startup_card {
            push("startup_card", KdlValue::String(v.as_str().to_owned()));
        }
        if let Some(v) = self.enabled {
            push("enabled", KdlValue::Bool(v));
        }
        if let Some(colors) = status_block("badge_colors", &self.badge_colors, |colour| {
            KdlValue::String(colour_text(colour))
        }) {
            children.nodes_mut().push(colors);
        }
        node.set_children(children);
        Some(node)
    }

    pub fn merge(&self, other: AttentionConfig) -> Self {
        AttentionConfig {
            frame_markers: other.frame_markers.or(self.frame_markers),
            host_status: other.host_status.or(self.host_status),
            tab_markers: other.tab_markers.or(self.tab_markers),
            idle_rule: other.idle_rule.or(self.idle_rule),
            done_threshold_secs: other.done_threshold_secs.or(self.done_threshold_secs),
            track_commands: other.track_commands.or(self.track_commands),
            idle_activity_secs: other.idle_activity_secs.or(self.idle_activity_secs),
            idle_silence_secs: other.idle_silence_secs.or(self.idle_silence_secs),
            startup_card: other.startup_card.or(self.startup_card),
            enabled: other.enabled.or(self.enabled),
            badge_colors: self.badge_colors.merge(&other.badge_colors),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<AttentionConfig, ConfigError> {
        let document: KdlDocument = text.parse().unwrap();
        AttentionConfig::from_kdl(document.get("attention").unwrap())
    }

    #[test]
    fn defaults_apply_when_empty() {
        let config = parse("attention {\n}").unwrap();
        assert!(config.frame_markers());
        assert!(config.host_status());
        assert!(config.tab_markers());
        assert_eq!(config.idle_rule(), IdleRuleScope::All);
        assert_eq!(config.done_threshold_secs(), 10);
        assert!(!config.track_commands());
        assert_eq!(config.idle_activity_secs(), 10);
        assert_eq!(config.idle_silence_secs(), 3);
        assert_eq!(config.startup_card(), StartupCard::Attention);
        assert!(config.enabled());
        assert_eq!(config.to_kdl(), None);
    }

    #[test]
    fn full_block_round_trips() {
        let config = parse(
            r##"
            attention {
                frame_markers false
                host_status false
                tab_markers false
                idle_rule "watched"
                done_threshold_secs 5
                track_commands false
                idle_activity_secs 20
                idle_silence_secs 4
                startup_card "never"
                enabled false
                tray_badge_colors {
                    failed "#112233"
                }
            }
            "##,
        )
        .unwrap();
        assert!(!config.frame_markers());
        assert!(!config.host_status());
        assert!(!config.tab_markers());
        assert_eq!(config.idle_rule(), IdleRuleScope::Watched);
        assert_eq!(config.done_threshold_secs(), 5);
        assert!(!config.track_commands());
        assert_eq!(config.startup_card(), StartupCard::Never);
        assert!(!config.enabled());
        assert_eq!(config.badge_colors.failed, Some([0x11, 0x22, 0x33]));
        assert!(config
            .to_kdl()
            .unwrap()
            .to_string()
            .contains("badge_colors"));
        let reparsed = AttentionConfig::from_kdl(&config.to_kdl().unwrap()).unwrap();
        assert_eq!(config, reparsed);
    }

    #[test]
    fn bad_values_are_rejected() {
        assert!(parse("attention {\n idle_rule \"some\"\n}").is_err());
        assert!(parse("attention {\n frame_markers 3\n}").is_err());
        assert!(parse("attention {\n idle_silence_secs -1\n}").is_err());
        assert!(parse("attention {\n colour true\n}").is_err());
        assert!(parse("attention {\n startup_card \"sometimes\"\n}").is_err());
        assert!(parse("attention {\n badge_colors {\n done \"red\"\n }\n}").is_err());
        assert!(parse("attention {\n enabled \"off\"\n}").is_err());
    }

    #[test]
    fn turning_attention_off_turns_every_attention_feature_off() {
        let config = parse(
            "attention {\n enabled false\n frame_markers true\n tab_markers true\n host_status true\n track_commands true\n startup_card \"always\"\n}",
        )
        .unwrap();
        assert!(!config.enabled());
        assert!(!config.frame_markers());
        assert!(!config.tab_markers());
        assert!(!config.host_status());
        assert!(!config.track_commands());
        assert_eq!(config.startup_card(), StartupCard::Never);
        let merged = config.merge(parse("attention {\n enabled true\n}").unwrap());
        assert!(merged.enabled());
        assert!(merged.frame_markers());
        assert!(merged.track_commands());
        assert_eq!(merged.startup_card(), StartupCard::Always);
    }

    #[test]
    fn status_colours_parse_and_serialize() {
        assert_eq!(parse_colour("#FF8c00"), Some([255, 140, 0]));
        assert_eq!(parse_colour("ff8c00"), None);
        assert_eq!(parse_colour("#ff8c0"), None);
        assert_eq!(parse_colour("#f80"), Some([255, 136, 0]));
        assert_eq!(colour_text([255, 140, 0]), "#ff8c00");
    }

    #[test]
    fn merge_prefers_the_other_config() {
        let base = parse("attention {\n host_status false\n idle_silence_secs 9\n}").unwrap();
        let other = parse("attention {\n idle_silence_secs 2\n}").unwrap();
        let merged = base.merge(other);
        assert_eq!(merged.host_status, Some(false));
        assert_eq!(merged.idle_silence_secs, Some(2));
    }
}
