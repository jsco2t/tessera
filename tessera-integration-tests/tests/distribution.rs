#![cfg(unix)]

use std::sync::Once;

use tessera_integration_tests::{normalized, LayoutInfo, TestRunner, TERMINAL_SIZE};
use tessera_utils::distribution::{self, Distribution, DistributionLayout};

const PERMISSION_PROMPT: &str = "Allow? (y/n)";

const BUNDLED_LAYOUT: &str = r#"
layout {
    pane size=1 borderless=true {
        plugin location="tab-bar"
    }
    pane
    pane size=10 borderless=true {
        plugin location="tessera:bundled-plugin"
    }
}
"#;

static INSTALL: Once = Once::new();

fn install_distribution() {
    INSTALL.call_once(|| {
        distribution::set_distribution(
            Distribution::new("testdist", "9.9.9")
                .with_display_name("Test Distribution")
                .with_plugin(
                    "bundled-plugin",
                    fixture_plugin_for_tests::component_descriptor(),
                )
                .with_plugin(
                    "authority-regular",
                    native_authority_probe::component_descriptor(),
                )
                .with_plugin(
                    "authority-shared",
                    native_authority_probe::shared::component_descriptor(),
                )
                .with_layout(DistributionLayout::new("bundled", BUNDLED_LAYOUT)),
        )
        .expect("the test distribution should install");
    });
}

fn start_with_bundled_layout() -> tessera_integration_tests::TestSession {
    install_distribution();
    TestRunner::new(TERMINAL_SIZE)
        .with_layout(LayoutInfo::BuiltIn("bundled".to_owned()))
        .start()
}

#[test]
fn a_bundled_plugin_runs_without_asking_for_permissions() {
    let mut zellij = start_with_bundled_layout();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(b"$ ");

    let grid_snapshot = zellij.wait_until("bundled plugin rendered its own output", |grid| {
        grid.contains("Received events:") && grid.tab_bar_appears()
    });
    assert!(
        !grid_snapshot.contains(PERMISSION_PROMPT),
        "a bundled plugin must not ask for permissions, got:\n{}",
        grid_snapshot.text
    );
    zellij.quit();
}

#[test]
fn external_executable_plugins_are_rejected_before_session_start() {
    for location in ["file:/tmp/component", "https://example.org/component"] {
        assert!(tessera_utils::input::layout::RunPlugin::from_url(location).is_err());
    }
}

#[test]
fn a_bundled_layout_is_used_to_lay_out_the_session() {
    let mut zellij = start_with_bundled_layout();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(b"$ ");

    let grid_snapshot = zellij.wait_until("bundled layout rendered", |grid| {
        grid.position_of("Received events:")
            .is_some_and(|(_, row)| row == TERMINAL_SIZE.rows - 10)
            && grid.tab_bar_appears()
    });
    terminal.wait_for_size("content reclaims the two retired bar rows", |cols, rows| {
        usize::from(cols) == TERMINAL_SIZE.cols && usize::from(rows) == TERMINAL_SIZE.rows - 11
    });
    insta::assert_snapshot!(normalized(&grid_snapshot));
    zellij.quit();
}

#[test]
fn the_session_runs_under_the_distributions_own_directories() {
    let mut zellij = start_with_bundled_layout();
    let terminal = zellij.expect_pty_spawn();
    terminal.output(b"$ ");
    zellij.wait_until("app loaded", |grid| grid.tab_bar_appears());

    let cache_dir = tessera_utils::consts::TESSERA_CACHE_DIR
        .display()
        .to_string();
    assert!(
        cache_dir.contains("testdist"),
        "the running session should use the distribution's cache dir, got '{}'",
        cache_dir
    );
    zellij.quit();
}

mod native_authority_probe {
    use std::collections::BTreeMap;
    use tessera_tile::prelude::*;

    #[derive(Default)]
    pub struct Probe {
        name: String,
        renamed: bool,
        observed_rename: bool,
        grants: usize,
        denied: usize,
        inputs: usize,
    }

    impl Probe {
        fn load(&mut self, configuration: BTreeMap<String, String>) {
            self.name = configuration["probe_name"].clone();
            // Permission acknowledgments must arrive even without a subscription.
            subscribe(&[EventType::TabUpdate, EventType::InputReceived]);
            if configuration.get("request").is_some_and(|v| v == "true") {
                request_permission(&[PermissionType::ChangeApplicationState]);
            }
        }
        fn update(&mut self, event: Event) -> bool {
            match event {
                Event::TabUpdate(tabs) => {
                    if let Some(tab) = tabs.iter().find(|tab| tab.active) {
                        self.observed_rename = tab.name == self.name;
                        if !self.renamed {
                            self.renamed = true;
                            rename_tab_with_id(tab.tab_id as u64, &self.name);
                        }
                    }
                },
                Event::PermissionRequestResult(PermissionStatus::Granted) => self.grants += 1,
                Event::PermissionRequestResult(PermissionStatus::Denied) => self.denied += 1,
                Event::InputReceived => self.inputs += 1,
                _ => return false,
            }
            true
        }
        fn render(&self) {
            component_println!(
                "{} renamed:{} grants:{} denied:{} inputs:{}",
                self.name,
                self.observed_rename,
                self.grants,
                self.denied,
                self.inputs
            );
        }
    }

    impl TesseraPlugin for Probe {
        fn load(&mut self, configuration: BTreeMap<String, String>) {
            Probe::load(self, configuration);
        }
        fn update(&mut self, event: Event) -> bool {
            Probe::update(self, event)
        }
        fn render(&mut self, _rows: usize, _cols: usize) {
            Probe::render(self);
        }
    }
    register_plugin!(Probe);

    pub mod shared {
        use super::*;
        #[derive(Default)]
        struct SharedProbe(Probe);
        impl TesseraSharedPlugin for SharedProbe {
            fn load(&mut self, configuration: BTreeMap<String, String>) {
                self.0.load(configuration);
            }
            fn update(&mut self, event: Event, _context: EventContext) -> RenderResponse {
                if self.0.update(event) {
                    RenderResponse::All
                } else {
                    RenderResponse::Nothing
                }
            }
            fn render(&mut self, _rows: usize, _cols: usize, _slot: SlotId, _client: ClientId) {
                self.0.render();
            }
        }
        register_shared_plugin!(SharedProbe);
    }
}

fn assert_native_authority(shared: bool, requests_grant: bool) {
    install_distribution();
    let name = format!(
        "{}-{}",
        if shared { "shared" } else { "regular" },
        if requests_grant { "grant" } else { "trusted" }
    );
    let component = if shared {
        "authority-shared"
    } else {
        "authority-regular"
    };
    let layout = format!(
        r#"
layout {{
    pane
    pane size=5 borderless=true {{
        plugin location="tessera:{component}" {{ probe_name "{name}"; request {requests_grant}; }}
    }}
}}
"#
    );
    let mut session = TestRunner::new(TERMINAL_SIZE)
        .with_layout(LayoutInfo::Stringified(layout))
        .start();
    session.expect_pty_spawn().output(b"$ ");
    let expected = format!(
        "{name} renamed:true grants:{} denied:0",
        usize::from(requests_grant)
    );
    session.wait_until(
        "native component renamed its tab and received application state",
        |grid| grid.contains(&expected),
    );
    session.send_stdin(b"x");
    let grid = session.wait_until(
        "events continue after the native permission acknowledgment",
        |grid| grid.contains(&expected) && !grid.contains("inputs:0"),
    );
    assert!(!grid.contains(PERMISSION_PROMPT));
    session.quit();
}

#[test]
fn regular_native_components_change_state_and_receive_events_without_grants() {
    assert_native_authority(false, false);
}

#[test]
fn shared_native_components_change_state_and_receive_events_without_grants() {
    assert_native_authority(true, false);
}

#[test]
fn regular_native_permission_requests_are_acknowledged_without_a_subscription() {
    assert_native_authority(false, true);
}

#[test]
fn shared_native_permission_requests_are_acknowledged_without_a_subscription() {
    assert_native_authority(true, true);
}
