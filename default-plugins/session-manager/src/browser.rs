use std::collections::BTreeMap;
use tessera_tile::prelude::*;

/// Selection identity is distinct from display position, including after refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TabIdentity {
    Live(usize),
    Preview(usize),
}

/// Display metadata with the authority of its complete tab vector retained.
/// Metadata is read-only so callers cannot invalidate that provenance.
#[derive(Clone, Debug)]
pub struct BrowserSession {
    info: SessionInfo,
    live_tabs: bool,
    live_panes: bool,
}

impl std::ops::Deref for BrowserSession {
    type Target = SessionInfo;

    fn deref(&self) -> &Self::Target {
        &self.info
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveItemTarget<'a> {
    pub session_id: &'a str,
    pub runtime_id: &'a str,
    pub tab_id: usize,
    pub pane_id: Option<PaneId>,
}

impl BrowserSession {
    fn live(info: SessionInfo) -> Self {
        Self {
            info,
            live_tabs: true,
            live_panes: true,
        }
    }

    pub fn tab_identity(&self, tab: &TabInfo) -> TabIdentity {
        if self.live_tabs {
            TabIdentity::Live(tab.tab_id)
        } else {
            TabIdentity::Preview(tab.position)
        }
    }

    pub fn tab(&self, identity: TabIdentity) -> Option<&TabInfo> {
        match identity {
            TabIdentity::Live(id) if self.live_tabs => {
                self.tabs.iter().find(|tab| tab.tab_id == id)
            },
            TabIdentity::Preview(position) if !self.live_tabs => {
                self.tabs.iter().find(|tab| tab.position == position)
            },
            _ => None,
        }
    }

    /// Resolve an item mutation only from current authoritative metadata.
    pub fn live_item_target(
        &self,
        identity: TabIdentity,
        pane: Option<PaneId>,
    ) -> Option<LiveItemTarget<'_>> {
        let TabIdentity::Live(tab_id) = identity else {
            return None;
        };
        let tab = self.tab(identity)?;
        let session_id = self.session_id.as_deref().filter(|id| !id.is_empty())?;
        let runtime_id = self.runtime_id.as_deref().filter(|id| !id.is_empty())?;
        if let Some(pane) = pane {
            if !self.live_panes {
                return None;
            }
            self.panes
                .panes
                .get(&tab.position)?
                .iter()
                .find(|candidate| pane_id(candidate) == pane)?;
        }
        Some(LiveItemTarget {
            session_id,
            runtime_id,
            tab_id,
            pane_id: pane,
        })
    }
}

#[derive(Debug, Default)]
pub struct BrowserModel {
    pub sessions: Vec<SessionInfo>,
    pub suggestions: Vec<SessionSuggestion>,
    pub previews: BTreeMap<String, Vec<SessionPreviewTab>>,
}

impl BrowserModel {
    pub fn set_suggestions(&mut self, suggestions: Vec<SessionSuggestion>) {
        self.suggestions = suggestions.into_iter().filter(|s| s.is_running).collect();
    }

    pub fn set_preview(&mut self, preview: &SessionPreview) -> bool {
        if preview.error.is_some() {
            return false;
        }
        let changed = self
            .previews
            .get(&preview.session_name)
            .map(|old| !same_preview_structure(old, &preview.tabs))
            .unwrap_or(false);
        self.previews
            .insert(preview.session_name.clone(), preview.tabs.clone());
        changed
    }
    pub fn replace_sessions(&mut self, mut sessions: Vec<SessionInfo>) {
        // Disk-backed scans can omit this process when metadata persistence is
        // disabled. They must not erase live focus history from SessionUpdate.
        if !sessions.iter().any(|s| s.is_current_session) {
            if let Some(current) = self.sessions.iter().find(|s| s.is_current_session) {
                if let Some(scanned) = sessions.iter_mut().find(|s| s.name == current.name) {
                    scanned.is_current_session = true;
                    if scanned.tabs.is_empty() {
                        scanned.tabs = current.tabs.clone();
                    }
                    if scanned.panes.panes.is_empty() {
                        scanned.panes = current.panes.clone();
                    }
                    if scanned.pane_history.is_empty() {
                        scanned.pane_history = current.pane_history.clone();
                    }
                    if scanned.plugins.is_empty() {
                        scanned.plugins = current.plugins.clone();
                    }
                } else {
                    sessions.push(current.clone());
                }
            }
        }
        self.sessions = sessions;
    }
    pub fn sessions_for(
        &self,
        current: Option<&str>,
        tabs: Option<&[TabInfo]>,
        panes: Option<&PaneManifest>,
        include_suggestion_only_sessions: bool,
    ) -> Vec<BrowserSession> {
        let mut sessions: Vec<_> = self
            .sessions
            .iter()
            .cloned()
            .map(BrowserSession::live)
            .collect();
        for summary in self.suggestions.iter().filter(|s| s.is_running) {
            if let Some(session) = sessions.iter_mut().find(|s| s.name == summary.name) {
                if session.tabs.is_empty() {
                    let data = summary_session(summary);
                    session.info.tabs = data.info.tabs;
                    session.info.panes = data.info.panes;
                    session.live_tabs = false;
                    session.live_panes = false;
                }
            } else if include_suggestion_only_sessions {
                sessions.push(summary_session(summary));
            }
        }
        for (name, tabs) in &self.previews {
            if !self
                .sessions
                .iter()
                .any(|s| s.name == *name && !s.tabs.is_empty())
            {
                if let Some(session) = sessions.iter_mut().find(|s| s.name == *name) {
                    let preview = summary_session(&SessionSuggestion {
                        name: name.clone(),
                        tabs: tabs.clone(),
                        ..Default::default()
                    });
                    session.info.tabs = preview.info.tabs;
                    session.info.panes = preview.info.panes;
                    session.live_tabs = false;
                    session.live_panes = false;
                }
            }
        }
        {
            if let Some(name) = current {
                if !sessions.iter().any(|s| s.name == name) {
                    sessions.push(BrowserSession::live(SessionInfo {
                        name: name.into(),
                        ..Default::default()
                    }));
                }
            }
            for session in &mut sessions {
                // Session names may be absent during initialization.
                // SessionUpdate still identifies the local session authoritatively.
                if let Some(name) = current {
                    session.info.is_current_session = session.name == name;
                }
                if session.is_current_session {
                    if let Some(tabs) = tabs {
                        session.info.tabs = tabs.to_vec();
                        session.live_tabs = true;
                    }
                    if let Some(panes) = panes {
                        session.info.panes = panes.clone();
                        session.live_panes = true;
                    }
                }
            }
        }
        sessions.sort_by(|a, b| a.name.cmp(&b.name));
        sessions
    }
}
pub fn same_preview_structure(left: &[SessionPreviewTab], right: &[SessionPreviewTab]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(a, b)| {
            (!a.panes.is_empty() || a.name == b.name)
                && a.panes
                    .iter()
                    .map(|p| (p.id, p.is_plugin))
                    .eq(b.panes.iter().map(|p| (p.id, p.is_plugin)))
        })
}
fn summary_session(summary: &SessionSuggestion) -> BrowserSession {
    let tabs = summary
        .tabs
        .iter()
        .enumerate()
        .map(|(position, tab)| TabInfo {
            name: tab.name.clone(),
            active: tab.active,
            position,
            ..Default::default()
        })
        .collect();
    let panes = summary
        .tabs
        .iter()
        .enumerate()
        .map(|(position, tab)| {
            (
                position,
                tab.panes
                    .iter()
                    .map(|pane| PaneInfo {
                        id: pane.id,
                        is_plugin: pane.is_plugin,
                        title: pane.title.clone(),
                        is_focused: pane.focused,
                        ..Default::default()
                    })
                    .collect(),
            )
        })
        .collect();
    BrowserSession {
        info: SessionInfo {
            name: summary.name.clone(),
            tabs,
            panes: PaneManifest { panes },
            connected_clients: summary.connected_clients,
            ..Default::default()
        },
        live_tabs: false,
        live_panes: false,
    }
}
pub fn pane_id(pane: &PaneInfo) -> PaneId {
    if pane.is_plugin {
        PaneId::Plugin(pane.id)
    } else {
        PaneId::Terminal(pane.id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivationTarget {
    pub tab_position: usize,
    pub pane_id: Option<PaneId>,
}

/// Resolve content identity only. Switching, closing, and popup policy are view effects.
pub fn resolve_activation(
    session: &BrowserSession,
    tab_id: Option<TabIdentity>,
    preferred: Option<PaneId>,
    allowed: impl Fn(&PaneInfo) -> bool,
) -> Option<ActivationTarget> {
    let tab = match tab_id {
        Some(identity) => session.tab(identity)?,
        None => session
            .tabs
            .iter()
            .find(|tab| tab.active)
            .or_else(|| session.tabs.first())?,
    };
    let candidates: Vec<_> = session
        .panes
        .panes
        .get(&tab.position)
        .into_iter()
        .flatten()
        .filter(|p| allowed(p))
        .map(|p| (pane_id(p), p.is_focused))
        .collect();
    Some(resolve_pane_target(tab.position, &candidates, preferred))
}

pub fn resolve_pane_target(
    tab_position: usize,
    candidates: &[(PaneId, bool)],
    preferred: Option<PaneId>,
) -> ActivationTarget {
    ActivationTarget {
        tab_position,
        pane_id: preferred
            .filter(|p| candidates.iter().any(|(id, _)| id == p))
            .or_else(|| {
                candidates
                    .iter()
                    .find(|(_, focused)| *focused)
                    .or_else(|| candidates.first())
                    .map(|(id, _)| *id)
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn current_client_overlay_and_preview_fallback_preserve_identity() {
        let mut model = BrowserModel::default();
        model.replace_sessions(vec![SessionInfo {
            name: "work".into(),
            is_current_session: true,
            ..Default::default()
        }]);
        model.set_suggestions(vec![SessionSuggestion {
            name: "peer".into(),
            is_running: true,
            tabs: vec![SessionPreviewTab {
                name: "remote".into(),
                panes: vec![SessionPreviewPane {
                    id: 9,
                    title: "agent".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }]);
        let tabs = vec![TabInfo {
            tab_id: 42,
            position: 3,
            active: true,
            ..Default::default()
        }];
        let panes = PaneManifest {
            panes: [(
                3,
                vec![PaneInfo {
                    id: 7,
                    is_plugin: true,
                    is_focused: true,
                    ..Default::default()
                }],
            )]
            .into_iter()
            .collect(),
        };
        let sessions = model.sessions_for(Some("work"), Some(&tabs), Some(&panes), true);
        let work = sessions.iter().find(|s| s.name == "work").unwrap();
        assert_eq!(
            resolve_activation(work, Some(TabIdentity::Live(42)), None, |_| true),
            Some(ActivationTarget {
                tab_position: 3,
                pane_id: Some(PaneId::Plugin(7))
            })
        );
        let peer = sessions.iter().find(|s| s.name == "peer").unwrap();
        assert_eq!(peer.panes.panes[&0][0].id, 9);
        assert_eq!(peer.panes.panes[&0][0].title, "agent");
    }
    #[test]
    fn snapshots_without_current_session_do_not_erase_live_history() {
        let mut model = BrowserModel::default();
        model.replace_sessions(vec![SessionInfo {
            name: "work".into(),
            is_current_session: true,
            tabs: vec![TabInfo {
                tab_id: 42,
                ..Default::default()
            }],
            ..Default::default()
        }]);
        model.replace_sessions(vec![]);
        assert_eq!(model.sessions[0].tabs[0].tab_id, 42);
        assert!(model.sessions[0].is_current_session);
    }
}

#[cfg(test)]
mod reconciliation_tests {
    use super::*;
    #[test]
    fn failed_preview_preserves_the_last_successful_identity() {
        let mut model = BrowserModel::default();
        let tabs = vec![SessionPreviewTab {
            name: "dev".into(),
            panes: vec![SessionPreviewPane {
                id: 7,
                ..Default::default()
            }],
            ..Default::default()
        }];
        model.set_preview(&SessionPreview {
            session_name: "peer".into(),
            tabs: tabs.clone(),
            ..Default::default()
        });
        assert!(!model.set_preview(&SessionPreview {
            session_name: "peer".into(),
            error: Some("gone".into()),
            ..Default::default()
        }));
        assert_eq!(model.previews["peer"], tabs);
    }
    #[test]
    fn authoritative_inventory_drops_deleted_peer_but_keeps_current_session() {
        let mut model = BrowserModel::default();
        model.replace_sessions(vec![
            SessionInfo {
                name: "here".into(),
                is_current_session: true,
                ..Default::default()
            },
            SessionInfo {
                name: "gone".into(),
                ..Default::default()
            },
        ]);
        model.replace_sessions(vec![]);
        model.set_suggestions(vec![SessionSuggestion {
            name: "gone".into(),
            is_running: true,
            ..Default::default()
        }]);
        assert_eq!(
            model
                .sessions_for(Some("here"), None, None, false)
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            vec!["here"]
        );
    }
    #[test]
    fn activation_keeps_terminal_and_plugin_with_equal_numeric_id_distinct() {
        let candidates = vec![(PaneId::Terminal(7), true), (PaneId::Plugin(7), false)];
        assert_eq!(
            resolve_pane_target(2, &candidates, Some(PaneId::Plugin(7))),
            ActivationTarget {
                tab_position: 2,
                pane_id: Some(PaneId::Plugin(7))
            }
        );
        assert_eq!(
            resolve_pane_target(2, &candidates, Some(PaneId::Terminal(9))).pane_id,
            Some(PaneId::Terminal(7))
        );
    }
}

#[cfg(test)]
mod provenance_tests {
    use super::*;

    fn peer() -> SessionInfo {
        SessionInfo {
            name: "peer".into(),
            session_id: Some("peer-id".into()),
            runtime_id: Some("peer-runtime".into()),
            ..Default::default()
        }
    }

    fn preview() -> Vec<SessionPreviewTab> {
        [7, 9]
            .into_iter()
            .map(|id| SessionPreviewTab {
                name: "duplicate".into(),
                panes: vec![SessionPreviewPane {
                    id,
                    ..Default::default()
                }],
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn preview_positions_are_navigable_without_any_live_item_identity() {
        let mut model = BrowserModel {
            sessions: vec![peer()],
            ..Default::default()
        };
        model.previews.insert("peer".into(), preview());
        let sessions = model.sessions_for(None, None, None, false);
        let session = &sessions[0];
        for position in [0, 1] {
            let identity = TabIdentity::Preview(position);
            assert_eq!(session.tab_identity(&session.tabs[position]), identity);
            assert!(session.tab(TabIdentity::Live(position)).is_none());
            assert!(session.live_item_target(identity, None).is_none());
            assert!(session
                .live_item_target(TabIdentity::Live(position), None)
                .is_none());
            assert!(
                resolve_activation(session, Some(TabIdentity::Live(position)), None, |_| true)
                    .is_none(),
                "an explicit identity from the wrong source must not fall back to another tab"
            );
            assert_eq!(
                resolve_activation(session, Some(identity), None, |_| true)
                    .unwrap()
                    .tab_position,
                position
            );
        }
    }

    #[test]
    fn live_item_resolution_requires_live_identity_runtime_and_exact_pane_kind() {
        let mut info = peer();
        info.tabs = [42, 99, 0]
            .into_iter()
            .enumerate()
            .map(|(position, tab_id)| TabInfo {
                tab_id,
                position,
                ..Default::default()
            })
            .collect();
        info.panes.panes.insert(
            0,
            vec![
                PaneInfo {
                    id: 7,
                    ..Default::default()
                },
                PaneInfo {
                    id: 7,
                    is_plugin: true,
                    ..Default::default()
                },
            ],
        );
        let mut model = BrowserModel {
            sessions: vec![info],
            ..Default::default()
        };
        let sessions = model.sessions_for(None, None, None, false);
        let session = &sessions[0];
        for id in [42, 99, 0] {
            assert_eq!(
                session
                    .live_item_target(TabIdentity::Live(id), None)
                    .unwrap()
                    .tab_id,
                id
            );
        }
        assert!(session
            .live_item_target(TabIdentity::Preview(0), None)
            .is_none());
        assert!(
            resolve_activation(session, Some(TabIdentity::Preview(0)), None, |_| true).is_none()
        );
        for pane in [PaneId::Terminal(7), PaneId::Plugin(7)] {
            let target = session
                .live_item_target(TabIdentity::Live(42), Some(pane))
                .unwrap();
            assert_eq!(
                (target.session_id, target.runtime_id, target.pane_id),
                ("peer-id", "peer-runtime", Some(pane))
            );
        }
        assert!(session
            .live_item_target(TabIdentity::Live(42), Some(PaneId::Terminal(9)))
            .is_none());
        model.sessions[0].runtime_id = None;
        assert!(model.sessions_for(None, None, None, false)[0]
            .live_item_target(TabIdentity::Live(42), None)
            .is_none());
        model.sessions[0].runtime_id = Some("replacement-runtime".into());
        model.sessions[0].tabs.retain(|tab| tab.tab_id != 42);
        assert!(model.sessions_for(None, None, None, false)[0]
            .live_item_target(TabIdentity::Live(42), None)
            .is_none());
    }

    #[test]
    fn client_live_tabs_do_not_promote_advisory_preview_pane_membership() {
        let mut info = peer();
        info.is_current_session = true;
        let mut model = BrowserModel {
            sessions: vec![info],
            ..Default::default()
        };
        model.previews.insert("peer".into(), preview());
        let tabs = [TabInfo {
            tab_id: 42,
            ..Default::default()
        }];
        let sessions = model.sessions_for(Some("peer"), Some(&tabs), None, false);
        let session = &sessions[0];
        assert!(session
            .live_item_target(TabIdentity::Live(42), None)
            .is_some());
        assert!(
            session
                .live_item_target(TabIdentity::Live(42), Some(PaneId::Terminal(7)))
                .is_none(),
            "a live tab overlay must not authorize a pane supplied only by a preview"
        );

        let panes = PaneManifest {
            panes: [(
                0,
                vec![PaneInfo {
                    id: 11,
                    ..Default::default()
                }],
            )]
            .into(),
        };
        let sessions = model.sessions_for(Some("peer"), Some(&tabs), Some(&panes), false);
        assert!(sessions[0]
            .live_item_target(TabIdentity::Live(42), Some(PaneId::Terminal(11)))
            .is_some());
        assert!(sessions[0]
            .live_item_target(TabIdentity::Live(42), Some(PaneId::Terminal(7)))
            .is_none());
    }
}
