use super::keybind_utils::{KeybindProcessor, TooltipEntry};
use tessera_tile::graphemes::display_width;
use tessera_tile::prelude::*;

struct NormalComponent {
    entry: TooltipEntry,
    x: usize,
    is_first: bool,
}

impl NormalComponent {
    fn key_text(&self) -> String {
        if self.is_first {
            format!("{} ", self.entry.keys)
        } else {
            format!(" {} ", self.entry.keys)
        }
    }
}

pub struct TooltipRenderer<'a> {
    mode_info: &'a ModeInfo,
    origin: (usize, usize),
}

impl<'a> TooltipRenderer<'a> {
    pub fn new(mode_info: &'a ModeInfo) -> Self {
        Self {
            mode_info,
            origin: (0, 0),
        }
    }

    pub fn at(mut self, x: usize, y: usize) -> Self {
        self.origin = (x, y);
        self
    }

    fn entries(&self, mode: InputMode) -> Vec<TooltipEntry> {
        KeybindProcessor::get_tooltip_entries(self.mode_info, mode)
    }

    fn normal_components(&self, mode: InputMode) -> (Vec<NormalComponent>, usize) {
        let mut running_x = 0;
        let mut components = Vec::new();
        let mut max_columns = 0;
        for (index, entry) in self.entries(mode).into_iter().enumerate() {
            let is_first = index == 0;
            let key_len = display_width(&entry.keys);
            let description_len = display_width(&entry.description);
            let line_length = if is_first {
                key_len + description_len
            } else {
                key_len + 1 + description_len
            };
            components.push(NormalComponent {
                entry,
                x: running_x,
                is_first,
            });
            running_x += line_length + 5;
            max_columns = max_columns.max(running_x);
        }
        (components, max_columns)
    }

    fn table_widths(entries: &[TooltipEntry]) -> (usize, usize) {
        let mut key_width = 0;
        let mut action_width = 0;
        for entry in entries {
            key_width = key_width.max(display_width(&entry.keys));
            action_width = action_width.max(display_width(&format!("- {}", entry.description)));
        }
        (key_width, action_width)
    }

    pub fn render(&self, rows: usize, cols: usize) {
        let current_mode = self.mode_info.mode;

        if current_mode == InputMode::Normal {
            let (components, tooltip_columns) = self.normal_components(current_mode);
            let base_x = cols.saturating_sub(tooltip_columns) / 2;
            let base_y = rows.saturating_sub(1) / 2;
            let (origin_x, origin_y) = self.origin;

            for component in components {
                let key_text = component.key_text();
                let text_width = display_width(&key_text);
                let ribbon_content_width = display_width(&component.entry.description);
                let ribbon_total_width = ribbon_content_width + 4;
                let total_element_width = text_width + ribbon_total_width + 1;
                let x = component.x;

                if base_x + x + total_element_width > cols {
                    let remaining_space = cols.saturating_sub(base_x + x);
                    let ellipsis = Text::from("...").opaque();
                    crate::output::emit(&serialize_text_with_coordinates(
                        &ellipsis,
                        origin_x + base_x + x,
                        origin_y + base_y,
                        Some(remaining_space),
                        None,
                    ));
                    break;
                }

                let text = Text::from(key_text).color_all(3);
                let ribbon = Text::from(component.entry.description);
                crate::output::emit(&serialize_text_with_coordinates(
                    &text.opaque(),
                    origin_x + base_x + x,
                    origin_y + base_y,
                    None,
                    None,
                ));
                crate::output::emit(&serialize_ribbon_with_coordinates(
                    &ribbon,
                    origin_x + base_x + x + text_width,
                    origin_y + base_y,
                    None,
                    None,
                ));
            }
        } else {
            let (table, tooltip_rows, tooltip_columns) = self.other_mode_tooltip(current_mode);
            let base_x = cols.saturating_sub(tooltip_columns) / 2;
            let base_y = rows.saturating_sub(tooltip_rows) / 2;
            crate::output::emit(&serialize_table_with_coordinates(
                &table,
                self.origin.0 + base_x,
                self.origin.1 + base_y,
                None,
                None,
            ));
        }
    }

    pub fn calculate_dimensions(&self, current_mode: InputMode) -> (usize, usize) {
        match current_mode {
            InputMode::Normal => {
                let (_, tooltip_cols) = self.normal_components(current_mode);
                (1, tooltip_cols)
            },
            _ => {
                let (_, tooltip_rows, tooltip_cols) = self.other_mode_tooltip(current_mode);
                (tooltip_rows + 1, tooltip_cols)
            },
        }
    }

    fn other_mode_tooltip(&self, current_mode: InputMode) -> (Table, usize, usize) {
        let entries = self.entries(current_mode);

        let mut table = Table::new().add_row(vec![" ".to_owned(); 2]);
        let mut row_count = 1;

        if entries.is_empty() {
            let tooltip_text = match self.mode_info.mode {
                InputMode::EnterSearch => "Entering search term...".to_owned(),
                InputMode::RenameTab => "Renaming tab...".to_owned(),
                InputMode::RenamePane => "Renaming pane...".to_owned(),
                InputMode::RenameSession => "Renaming session...".to_owned(),
                _ => {
                    format!("{:?}", self.mode_info.mode)
                },
            };
            let total_width = display_width(&tooltip_text);
            table = table.add_styled_row(vec![Text::from(tooltip_text).color_all(0)]);
            row_count += 1;
            (table, row_count, total_width)
        } else {
            let (key_width, action_width) = Self::table_widths(&entries);
            for entry in entries.iter() {
                let description = Text::from(format!("- {}", entry.description));
                let key = Text::from(entry.keys.clone()).color_all(3);
                table = table.add_styled_row(vec![key, description]);
                row_count += 1;
            }

            let total_width = key_width + action_width + 1;
            (table, row_count, total_width)
        }
    }
}
