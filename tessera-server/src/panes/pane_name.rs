#[derive(Clone, PartialEq, Eq)]
pub(super) struct PaneName {
    value: String,
    follows_layout: bool,
    was_edited: bool,
}

impl PaneName {
    pub(super) fn explicit(value: String) -> Self {
        Self {
            value,
            follows_layout: false,
            was_edited: false,
        }
    }

    pub(super) fn generated(value: &str) -> Self {
        Self {
            value: value.to_owned(),
            follows_layout: true,
            was_edited: false,
        }
    }

    pub(super) fn follows_layout(&self) -> bool {
        self.follows_layout
    }

    pub(super) fn was_edited(&self) -> bool {
        self.was_edited
    }

    pub(super) fn update_from_layout(&mut self, title: &str) -> bool {
        if self.follows_layout {
            self.value.clear();
            self.value.push_str(title);
        }
        self.follows_layout
    }

    pub(super) fn edit(&mut self, input: &str) {
        self.follows_layout = false;
        self.was_edited = true;
        match input {
            "\0" => self.value.clear(),
            "\u{007f}" | "\u{0008}" => {
                tessera_utils::graphemes::pop_cluster(&mut self.value);
            },
            text => self.value.push_str(text),
        }
    }

    pub(super) fn renamed_from(input: &[u8]) -> Self {
        Self {
            value: tessera_utils::shared::clean_string_from_control_and_linebreak(
                &String::from_utf8_lossy(input),
            ),
            follows_layout: false,
            was_edited: true,
        }
    }

    pub(super) fn restore(&mut self, previous: &Self) {
        if self != previous {
            // A periodic save can observe a title while a rename is in progress.
            let was_edited = self.was_edited || previous.was_edited;
            *self = previous.clone();
            self.was_edited = was_edited;
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    pub(super) fn as_str(&self) -> &str {
        &self.value
    }

    pub(super) fn custom_title(&self) -> Option<String> {
        (!self.is_empty()).then(|| self.value.clone())
    }
}
