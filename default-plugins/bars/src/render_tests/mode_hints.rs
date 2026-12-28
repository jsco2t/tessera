use super::fixtures::*;
use super::harness::{Bar, Report};
use insta::assert_snapshot;
use tessera_tile::prelude::*;

#[test]
fn hidden_bar_mode_hints_show_tmux_shortcuts() {
    let _host = crate::test_host::bind();
    let mut bar = Bar::mode_hints(Scene::default().with(|scene| scene.mode = InputMode::Tmux));
    let text = bar.text_rows(20, 100).join("\n");
    assert!(text.contains("TMUX"));
    assert!(text.contains("Focus pane left"), "{text}");
}

#[test]
fn mode_hints_in_every_mode() {
    let _host = crate::test_host::bind();
    let mut report = Report::new();
    for theme in [Theme::Rgb, Theme::EightBit] {
        for mode in ALL_MODES {
            let scene = Scene::default().with(|s| {
                s.theme = theme;
                s.mode = mode;
            });
            let mode_info = scene.mode_info();
            let (cols, rows) = crate::mode_hints::wanted_size(&mode_info);
            let mut bar = Bar::mode_hints(scene);
            report.add(
                &format!("{theme:?}, Default, {mode:?}"),
                bar.screen(rows, cols),
            );
        }
    }
    let mut bar = Bar::mode_hints(Scene::default().with(|s| s.mode = InputMode::Pane));
    report.add("too small for content", bar.screen(2, 4));
    report.add("narrow", bar.screen(6, 10));
    assert_snapshot!(report.finish());
}
