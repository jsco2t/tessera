use super::fixtures::*;
use super::harness::{Bar, Report};
use insta::assert_snapshot;
use tessera_tile::prelude::*;

fn layout_scenes() -> Vec<(&'static str, Scene)> {
    vec![
        ("three tabs", Scene::default()),
        (
            "simplified three tabs",
            Scene::default().with(|s| s.simplified_ui = true),
        ),
        (
            "collapsed tabs",
            Scene::default().with(|s| s.tabs = numbered_tabs(12, 6)),
        ),
        (
            "tabs in every state",
            Scene::default().with(|s| s.tabs = tabs_in_every_state(4)),
        ),
        (
            "breadcrumbs",
            Scene::default().with(|s| {
                s.host_fullscreen = true;
                s.session_ancestry = vec!["outer".to_owned()];
            }),
        ),
        (
            "dimmed",
            Scene::default().with(|s| {
                s.session_dimmed = true;
                s.tabs = numbered_tabs(12, 6);
            }),
        ),
        (
            "pane mode",
            Scene::default().with(|s| s.mode = InputMode::Pane),
        ),
        (
            "wide characters",
            Scene::default().with(|s| s.tabs = tabs(&["日本語", "e\u{301}e\u{301}", "abc"], 1)),
        ),
    ]
}

#[test]
fn tab_bar_click_targets_and_regions() {
    let _host = crate::test_host::bind();
    let mut report = Report::new();
    for (title, scene) in layout_scenes() {
        for cols in [120, 60] {
            let mut bar = Bar::tab_bar(scene.clone());
            report.add(
                &format!("{}, width {}", title, cols),
                bar.screen_and_columns(1, cols),
            );
        }
    }
    let mut bar = Bar::tab_bar(Scene::default());
    bar.broadcast(Event::SessionCountsUpdate(SessionCounts {
        running: 1,
        resumable_matching: 0,
    }));
    bar.broadcast(Event::GlobalAttentionUpdate(GlobalAttention::default()));
    bar.send(Event::ActivePaneScroll(Some((2, 9))));
    report.add(
        "session indicator and scroll",
        bar.screen_and_columns(1, 120),
    );
    assert_snapshot!(report.finish());
}
