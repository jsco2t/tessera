mod action_picker;
mod bindings_list;
mod blocks_screen;
mod contrast;
mod help;
mod keybindings_screen;
mod keys_screen;
mod list_editor;
mod mousebindings_screen;
mod page;
mod plugin_settings;
mod settings;
mod settings_screen;
mod theme_preview;
mod theme_sample;
mod themes_screen;
mod ui_components;

use tessera_tile::prelude::*;

use keys_screen::KeysScreen;
use settings_screen::SettingsScreen;
use ui_components::set_close_directly;

use std::collections::BTreeMap;

#[derive(Default)]
enum Screen {
    #[default]
    Loading,
    SetupWizard(Box<KeysScreen>),
    Settings(Box<SettingsScreen>),
}

#[derive(Default)]
struct State {
    screen: Screen,
}

const WIZARD_EVENTS: [EventType; 6] = [
    EventType::Key,
    EventType::Mouse,
    EventType::Timer,
    EventType::FailedToWriteConfigToDisk,
    EventType::ConfigWasWrittenToDisk,
    EventType::AvailableKeybindPresets,
];

register_plugin!(State);

impl TesseraPlugin for State {
    fn load(&mut self, configuration: BTreeMap<String, String>) {
        let is_setup_wizard = configuration
            .get("is_setup_wizard")
            .map(|v| v == "true")
            .unwrap_or(false);
        let own_plugin_id = get_plugin_ids().plugin_id;
        if is_setup_wizard {
            subscribe(&WIZARD_EVENTS);
            set_close_directly(true);
            let mut keys = KeysScreen::new(true);
            keys.set_snapshot(&read_config());
            self.screen = Screen::SetupWizard(Box::new(keys));
            rename_plugin_pane(own_plugin_id, "Keyboard setup");
            resize_focused_pane(Resize::Increase);
            resize_focused_pane(Resize::Increase);
            resize_focused_pane(Resize::Increase);
        } else {
            subscribe(&[
                EventType::Key,
                EventType::Mouse,
                EventType::Timer,
                EventType::FailedToWriteConfigToDisk,
                EventType::ConfigWasWrittenToDisk,
                EventType::ConfigChangesDropped,
                EventType::ModeUpdate,
                EventType::AvailableKeybindPresets,
                EventType::ConfigFileChangedSinceRead,
                EventType::BeforeClose,
                EventType::Visible,
                EventType::PromptResult,
                EventType::PluginSettingsEntries,
            ]);
            set_close_directly(false);
            let mut settings_screen = SettingsScreen::new();
            if let Some(page) = configuration
                .get("page")
                .and_then(|page| settings::Category::from_slug(page))
            {
                settings_screen.open_at(page);
            }
            self.screen = Screen::Settings(Box::new(settings_screen));
            rename_plugin_pane(own_plugin_id, "Settings");
            if let Some(coordinates) = FloatingPaneCoordinates::new(
                Some("10%".to_owned()),
                Some("10%".to_owned()),
                Some("80%".to_owned()),
                Some("80%".to_owned()),
                None,
                None,
            ) {
                change_floating_panes_coordinates(vec![(
                    PaneId::Plugin(own_plugin_id),
                    coordinates,
                )]);
            }
        }
    }
    fn update(&mut self, event: Event) -> bool {
        match &mut self.screen {
            Screen::Loading => false,
            Screen::SetupWizard(setup) => {
                let should_render = match event {
                    Event::AvailableKeybindPresets(presets, errors) => {
                        setup.set_presets(presets, errors);
                        true
                    },
                    Event::Key(key) => setup.handle_key(key),
                    Event::Mouse(mouse) => setup.handle_mouse(mouse),
                    Event::Timer(_) => setup.handle_timer(),
                    Event::ConfigWasWrittenToDisk => setup.config_written(),
                    Event::FailedToWriteConfigToDisk(path) => setup.config_write_failed(path),
                    _ => false,
                };
                if setup.take_needs_refresh() {
                    setup.set_snapshot(&read_config());
                }
                should_render
            },
            Screen::Settings(settings_screen) => match event {
                Event::ModeUpdate(mode_info) => {
                    settings_screen.update_mode_info(mode_info);
                    true
                },
                Event::Key(key) => settings_screen.handle_key(key),
                Event::Mouse(mouse) => settings_screen.handle_mouse(mouse),
                Event::Timer(_) => settings_screen.handle_timer(),
                Event::ConfigWasWrittenToDisk => {
                    settings_screen.config_written();
                    true
                },
                Event::FailedToWriteConfigToDisk(config_file_path) => {
                    settings_screen.config_write_failed(config_file_path);
                    true
                },
                Event::ConfigChangesDropped(dropped) => {
                    settings_screen.changes_dropped(dropped);
                    true
                },
                Event::AvailableKeybindPresets(presets, errors) => {
                    settings_screen.update_keybind_presets(presets, errors);
                    true
                },
                Event::PluginSettingsEntries(entries) => {
                    settings_screen.update_plugin_settings_entries(entries);
                    true
                },
                Event::ConfigFileChangedSinceRead => {
                    settings_screen.config_file_changed_since_read();
                    true
                },
                Event::PromptResult(request_id, result) => {
                    settings_screen.prompt_result(request_id, result)
                },
                Event::BeforeClose => {
                    settings_screen.before_close();
                    false
                },
                Event::Visible(false) => {
                    settings_screen.hidden();
                    true
                },
                _ => false,
            },
        }
    }
    fn render(&mut self, rows: usize, cols: usize) {
        page::clear_overlays();
        match &mut self.screen {
            Screen::Loading => {},
            Screen::SetupWizard(setup) => {
                let width = 72.min(cols);
                let height = 18.min(rows);
                let x = cols.saturating_sub(width) / 2;
                let y = rows.saturating_sub(height) / 2;
                setup.render(x, y, width, height);
                setup.render_overlays(rows, cols);
            },
            Screen::Settings(settings_screen) => settings_screen.render(rows, cols),
        }
    }
}

#[cfg(test)]
#[path = "../../native_test_host.rs"]
mod test_host;
