use std::collections::BTreeSet;
use tessera_tile::prelude::remote::{
    RemoteCommand, RemoteConnections, RemoteOperationResult, RemoteServerInfo, RemoteServerStatus,
    RemoteSessionSummary,
};
use tessera_tile::prelude::*;
use uuid::Uuid;

use crate::panel::truncate_plain;

const DIALOG_MAX_WIDTH: usize = 104;
const DIALOG_MIN_WIDTH: usize = 50;
const FORM_WIDTH: usize = 80;
const FORM_LABEL_WIDTH: usize = 14;
const BUTTON_GAP: usize = 2;
const ROW_INDENT: usize = 2;
pub const MANAGE_KEY: &str = "<Ctrl e>";
pub const MANAGE_HINT: &str = "remote machines: manage SSH hosts";
pub const TITLE: &str = "Remote machines";
pub const ATTACH_HINT: &str = "attach in a new SSH tab";
pub const STALE_SELECTION_HINT: &str = "SSH selection is stale. Ctrl+e refresh";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSessionRef {
    pub url: String,
    pub session: String,
    pub session_id: Option<String>,
}

impl RemoteSessionRef {
    pub fn open(&self, pane: Option<PaneId>) -> Result<(), String> {
        let session_id = self
            .session_id
            .as_deref()
            .ok_or_else(|| "SSH attach needs an ID. Use Ctrl+e.".to_owned())?;
        let command = discovered_ssh_command(&self.url, &self.session, session_id, pane)?;
        open_ssh_tab(&self.url, &self.session, command)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedRemoteSession {
    pub key: String,
    pub url: String,
    pub summary: RemoteSessionSummary,
}

fn key_label(label: &str) -> String {
    label.replace('/', "-")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Page {
    #[default]
    Servers,
}

impl Page {
    const ALL: [Page; 1] = [Page::Servers];
    fn index(&self) -> usize {
        Page::ALL.iter().position(|p| p == self).unwrap_or(0)
    }
    fn description(&self) -> &'static str {
        match self {
            Page::Servers => "SSH machines and their sessions. Enter an alias to attach to a named session or start one.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    Plain,
    Name,
    Dim,
    Good,
    Bad,
}

impl Style {
    fn apply(&self, text: Text, range: std::ops::Range<usize>) -> Text {
        match self {
            Style::Plain => text,
            Style::Name => text.color_range(0, range),
            Style::Dim => text.dim_range(range),
            Style::Good => text.success_color_range(range),
            Style::Bad => text.error_color_range(range),
        }
    }
}

enum Line {
    Heading(String),
    Note(String),
    Problem(String),
    Blank,
    Action(usize, String),
    Row(usize, Vec<(String, Style)>),
}

impl Line {
    fn index(&self) -> Option<usize> {
        match self {
            Line::Action(index, _) | Line::Row(index, _) => Some(*index),
            _ => None,
        }
    }
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![];
    let mut current = String::new();
    for word in text.split_whitespace() {
        let needed = if current.is_empty() {
            word.chars().count()
        } else {
            current.chars().count() + 1 + word.chars().count()
        };
        if needed > width && !current.is_empty() {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Server(String),
    AddServer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Confirm {
    Forget(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Alias,
    Session,
    Add,
    Attach,
    Start,
    Test,
    Forget,
    Cancel,
}

impl Field {
    fn label(self) -> &'static str {
        match self {
            Self::Alias => "SSH alias",
            Self::Session => "Session name",
            _ => "",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Alias => "Use a host or an alias from your OpenSSH configuration.",
            Self::Session => "Enter the exact name of a session on this machine.",
            Self::Add => "Save this alias so its sessions appear here.",
            Self::Attach => "Attach to an existing session in a new local tab.",
            Self::Start => "Start the named session, or reconnect if it already exists.",
            Self::Test => {
                "Check whether background SSH discovery can connect using your SSH credentials."
            },
            Self::Forget => "Remove this alias from Tessera.",
            Self::Cancel => "Return to the list of remote machines.",
        }
    }
}

struct ServerForm {
    url: Option<String>,
    group: FocusGroup<Field>,
    pending_request: Option<Uuid>,
    error: Option<String>,
    test_message: Option<(bool, String)>,
}

impl ServerForm {
    fn add() -> Self {
        let mut group = FocusGroup::new();
        group.add(
            Field::Alias,
            TextInput::empty()
                .placeholder("dev-server")
                .accent_brackets(),
        );
        group.add(Field::Add, Button::new("Add").accent_brackets());
        group.add(Field::Cancel, Button::new("Cancel").accent_brackets());
        group.focus(&Field::Alias);
        Self {
            url: None,
            group,
            pending_request: None,
            error: None,
            test_message: None,
        }
    }

    fn open(server: &RemoteServerInfo) -> Self {
        let mut group = FocusGroup::new();
        group.add(
            Field::Session,
            TextInput::empty().placeholder("work").accent_brackets(),
        );
        group.add(Field::Attach, Button::new("Attach").accent_brackets());
        group.add(Field::Start, Button::new("Start").accent_brackets());
        group.add(
            Field::Test,
            Button::new("Test connection").accent_brackets(),
        );
        group.add(Field::Forget, Button::new("Forget").accent_brackets());
        group.add(Field::Cancel, Button::new("Close").accent_brackets());
        group.focus(&Field::Session);
        Self {
            url: Some(server.host.url.clone()),
            group,
            pending_request: None,
            error: None,
            test_message: None,
        }
    }

    fn text(&self, field: Field) -> String {
        self.group
            .text_input(&field)
            .map(|input| input.get_text().to_owned())
            .unwrap_or_default()
    }

    fn field(&self) -> Field {
        if self.url.is_some() {
            Field::Session
        } else {
            Field::Alias
        }
    }

    fn clear_focused(&mut self) -> bool {
        let field = self.field();
        if self.group.focused_key() == Some(&field) {
            if let Some(input) = self.group.text_input_mut(&field) {
                if !input.get_text().is_empty() {
                    input.clear();
                    self.error = None;
                    return true;
                }
            }
        }
        false
    }

    fn hints(&self) -> Vec<(&'static str, &'static str)> {
        let field = self.field();
        let (action, escape) = if self.group.focused_key() == Some(&field) {
            let escape = if self.text(field).is_empty() {
                "cancel"
            } else {
                "clear"
            };
            let action = if field == Field::Alias {
                "add"
            } else {
                "choose action"
            };
            (action, escape)
        } else {
            ("press", "cancel")
        };
        vec![
            ("<Tab>/<Shift Tab>", "move"),
            ("<Enter>", action),
            ("<Esc>/<Ctrl c>", escape),
        ]
    }
}

pub fn open_remote_session(
    url: &str,
    session: &str,
    create: bool,
    pane: Option<PaneId>,
) -> Result<(), String> {
    let command = ssh_command(url, session, create, pane)?;
    open_ssh_tab(url, session, command)
}

fn open_ssh_tab(url: &str, session: &str, command: CommandToRun) -> Result<(), String> {
    let (tab, pane) = open_command_pane_in_new_tab(command, Default::default());
    let tab = tab.ok_or_else(|| "Could not open an SSH tab in this workspace.".to_owned())?;
    let alias = url.strip_prefix("ssh://").unwrap_or(url);
    let name = format!("{alias}/{session}");
    rename_tab_with_id(tab as u64, &name);
    if let Some(pane) = pane {
        rename_pane_with_id(pane, name);
    }
    Ok(())
}

enum Dialog {
    List,
    Form(Box<ServerForm>),
}

#[derive(Default)]
pub struct Remote {
    pub connections: Option<RemoteConnections>,
    requested: bool,
    dialog: Option<Dialog>,
    selected: usize,
    confirm: Option<(Confirm, ConfirmDialog)>,
    row_lines: Vec<(usize, usize)>,
    registration_notice: Option<String>,
    page: Page,
    menu: Option<SideMenu>,
    menu_focused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogOutcome {
    Kept,
    Closed,
}

impl Remote {
    pub fn request(&mut self) {
        if !self.requested {
            self.requested = true;
            remote_connections(RemoteCommand::Refresh);
        }
    }

    pub fn update(&mut self, connections: RemoteConnections) -> bool {
        if self.connections.as_ref() == Some(&connections) {
            return false;
        }
        if self
            .connections
            .as_ref()
            .is_some_and(|previous| previous.notice != connections.notice)
        {
            self.registration_notice = None;
        }
        self.connections = Some(connections);
        let count = self.rows().len();
        if count > 0 && self.selected >= count {
            self.selected = count - 1;
        }
        true
    }

    pub fn update_operation(&mut self, result: RemoteOperationResult) -> bool {
        let Some(Dialog::Form(form)) = self.dialog.as_mut() else {
            return false;
        };
        if form.pending_request != Some(result.request_id) {
            return false;
        }
        form.pending_request = None;
        if form.url.is_some() {
            form.test_message = Some((result.ok, result.message));
        } else if result.ok {
            self.registration_notice = Some(result.message);
            self.dialog = Some(Dialog::List);
        } else {
            form.error = Some(result.message);
        }
        true
    }

    fn servers(&self) -> &[RemoteServerInfo] {
        self.connections
            .as_ref()
            .map(|c| c.servers.as_slice())
            .unwrap_or(&[])
    }

    pub fn listed_sessions(&self) -> Vec<ListedRemoteSession> {
        let mut used: BTreeSet<String> = BTreeSet::new();
        let mut listed = vec![];
        for server in self
            .servers()
            .iter()
            .filter(|s| s.status == RemoteServerStatus::Online)
        {
            let base = key_label(&server.host.label());
            let mut label = base.clone();
            let mut suffix = 2;
            while used.contains(&label) {
                label = format!("{}-{}", base, suffix);
                suffix += 1;
            }
            used.insert(label.clone());
            for summary in server.sessions.iter() {
                listed.push(ListedRemoteSession {
                    key: format!("{}/{}", label, summary.name),
                    url: server.host.url.clone(),
                    summary: summary.clone(),
                });
            }
        }
        listed
    }

    pub fn servers_needing_attention(&self) -> usize {
        self.servers()
            .iter()
            .filter(|s| {
                matches!(
                    s.status,
                    RemoteServerStatus::Offline
                        | RemoteServerStatus::LoginNeeded
                        | RemoteServerStatus::HostKeyRejected
                )
            })
            .count()
    }

    pub fn is_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub fn open(&mut self) {
        self.open_page(self.page);
        self.menu_focused = true;
    }

    pub fn open_page(&mut self, page: Page) {
        self.dialog = Some(Dialog::List);
        self.confirm = None;
        self.set_page(page);
        self.menu_focused = false;
        remote_connections(RemoteCommand::Refresh);
    }

    fn set_page(&mut self, page: Page) {
        if self.page != page {
            self.selected = 0;
        }
        self.page = page;
        let mut menu = SideMenu::new(Page::ALL.iter().map(|p| self.menu_title(*p)).collect());
        menu.set_selected(page.index());
        self.menu = Some(menu);
    }

    fn menu_title(&self, _page: Page) -> String {
        if self.servers_needing_attention() > 0 {
            format!("Remote servers ⚠ {}", self.servers_needing_attention())
        } else {
            format!("Remote servers ({})", self.servers().len())
        }
    }

    fn close(&mut self) {
        self.dialog = None;
        self.confirm = None;
        self.registration_notice = None;
    }

    fn rows(&self) -> Vec<Row> {
        self.rows_of(self.page)
    }

    fn rows_of(&self, _page: Page) -> Vec<Row> {
        let mut rows: Vec<Row> = self
            .servers()
            .iter()
            .map(|s| Row::Server(s.host.url.clone()))
            .collect();
        rows.push(Row::AddServer);
        rows
    }

    fn server(&self, url: &str) -> Option<&RemoteServerInfo> {
        self.servers().iter().find(|s| s.host.url == url)
    }

    fn ask(&mut self, confirm: Confirm) {
        let Confirm::Forget(url) = &confirm;
        let message = format!(
            "Tessera will remove this alias ({}) and stop listing its sessions.",
            self.server(url)
                .map(|s| s.host.label())
                .unwrap_or_else(|| url.clone())
        );
        self.confirm = Some((
            confirm,
            ConfirmDialog::new("Forget this server?", message)
                .buttons(vec!["Forget", "Cancel"])
                .selected(1)
                .footer_rows(2)
                .opened(),
        ));
    }

    fn confirmed(&mut self, confirm: Confirm) {
        let Confirm::Forget(url) = confirm;
        remote_connections(RemoteCommand::ForgetServer { url });
        self.registration_notice = None;
        self.dialog = Some(Dialog::List);
    }

    fn activate(&mut self) {
        match self.rows().get(self.selected).cloned() {
            Some(Row::Server(url)) => {
                if let Some(server) = self.server(&url) {
                    self.dialog = Some(Dialog::Form(Box::new(ServerForm::open(server))));
                }
            },
            Some(Row::AddServer) => self.dialog = Some(Dialog::Form(Box::new(ServerForm::add()))),
            None => {},
        }
    }

    fn remove_selected(&mut self) {
        if let Some(Row::Server(url)) = self.rows().get(self.selected).cloned() {
            self.ask(Confirm::Forget(url));
        }
    }

    pub fn handle_key(&mut self, key: &KeyWithModifier) -> DialogOutcome {
        if let Some((confirm, dialog)) = self.confirm.as_mut() {
            match dialog.handle_key(key) {
                UiResponse::Submitted(UiValue::Choice { index: 0, .. }) => {
                    let confirm = confirm.clone();
                    self.confirm = None;
                    self.confirmed(confirm);
                },
                UiResponse::Submitted(_) | UiResponse::Cancelled => self.confirm = None,
                _ => {},
            }
            return DialogOutcome::Kept;
        }
        match self.dialog.as_mut() {
            Some(Dialog::List) => self.handle_list_key(key),
            Some(Dialog::Form(_)) => self.handle_form_key(key),
            None => DialogOutcome::Closed,
        }
    }

    fn move_page(&mut self, delta: isize) {
        let count = Page::ALL.len() as isize;
        let next = (self.page.index() as isize + delta).rem_euclid(count) as usize;
        self.set_page(Page::ALL[next]);
    }

    fn handle_list_key(&mut self, key: &KeyWithModifier) -> DialogOutcome {
        let count = self.rows().len();
        let plain = key.has_no_modifiers();
        match key.bare_key {
            BareKey::Esc if plain => {
                self.close();
                return DialogOutcome::Closed;
            },
            BareKey::Char('c') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                self.close();
                return DialogOutcome::Closed;
            },
            BareKey::Char('e') if key.has_only_modifiers(&[KeyModifier::Ctrl]) => {
                self.close();
                return DialogOutcome::Closed;
            },
            BareKey::Tab if plain => self.move_page(1),
            BareKey::Tab if key.has_only_modifiers(&[KeyModifier::Shift]) => self.move_page(-1),
            _ if self.menu_focused => match key.bare_key {
                BareKey::Up if plain => self.move_page(-1),
                BareKey::Down if plain => self.move_page(1),
                BareKey::Right | BareKey::Enter if plain && count > 0 => self.menu_focused = false,
                _ => {},
            },
            BareKey::Left if plain => self.menu_focused = true,
            BareKey::Down if plain => {
                self.selected = (self.selected + 1).min(count.saturating_sub(1))
            },
            BareKey::Up if plain => self.selected = self.selected.saturating_sub(1),
            BareKey::Enter if plain => self.activate(),
            BareKey::Delete if plain => self.remove_selected(),
            _ => {},
        }
        DialogOutcome::Kept
    }

    fn handle_form_key(&mut self, key: &KeyWithModifier) -> DialogOutcome {
        let Some(Dialog::Form(form)) = self.dialog.as_mut() else {
            return DialogOutcome::Kept;
        };
        if key.is_key_without_modifier(BareKey::Esc)
            || key.is_key_with_ctrl_modifier(BareKey::Char('c'))
        {
            if !form.clear_focused() {
                self.dialog = Some(Dialog::List);
            }
            return DialogOutcome::Kept;
        }
        if key.is_key_without_modifier(BareKey::Down) {
            form.group.focus_next();
        } else if key.is_key_without_modifier(BareKey::Up) {
            form.group.focus_prev();
        } else if key.is_key_without_modifier(BareKey::Enter) {
            match form.group.focused_key() {
                Some(Field::Alias) => self.press(Field::Add),
                Some(Field::Session) => {
                    form.group.focus(&Field::Attach);
                },
                _ => {
                    if let FocusEvent::Element {
                        key: field,
                        response: UiResponse::Activated | UiResponse::Submitted(_),
                    } = form.group.handle_key(key)
                    {
                        self.press(field);
                    }
                },
            }
        } else if let FocusEvent::Element {
            key: field,
            response: UiResponse::Activated | UiResponse::Submitted(_),
        } = form.group.handle_key(key)
        {
            self.press(field);
        }
        DialogOutcome::Kept
    }

    fn press(&mut self, field: Field) {
        let Some(Dialog::Form(form)) = self.dialog.as_mut() else {
            return;
        };
        match (field, form.url.clone()) {
            (Field::Cancel, _) => self.dialog = Some(Dialog::List),
            (Field::Add, None) if form.pending_request.is_none() => {
                let alias = form.text(Field::Alias).trim().to_owned();
                if alias.is_empty() {
                    form.error = Some("Enter an SSH alias.".to_owned());
                    form.group.focus(&Field::Alias);
                    return;
                }
                form.error = None;
                self.registration_notice = None;
                let request_id = Uuid::new_v4();
                form.pending_request = Some(request_id);
                remote_connections(RemoteCommand::AddServer { alias, request_id });
            },
            (Field::Attach | Field::Start, Some(url)) => {
                let session = form.text(Field::Session);
                match open_remote_session(&url, &session, field == Field::Start, None) {
                    Ok(()) => {
                        self.close();
                        close_self();
                    },
                    Err(error) => {
                        form.error = Some(error);
                        form.group.focus(&Field::Session);
                    },
                }
            },
            (Field::Test, Some(url)) if form.pending_request.is_none() => {
                form.error = None;
                form.test_message = None;
                let request_id = Uuid::new_v4();
                form.pending_request = Some(request_id);
                remote_connections(RemoteCommand::TestServer { url, request_id });
            },
            (Field::Forget, Some(url)) => self.ask(Confirm::Forget(url)),
            _ => {},
        }
    }

    pub fn paste(&mut self, text: &str) -> bool {
        let Some(Dialog::Form(form)) = self.dialog.as_mut() else {
            return false;
        };
        let Some(field) = form.group.focused_key().copied() else {
            return false;
        };
        let Some(input) = form.group.text_input_mut(&field) else {
            return false;
        };
        for c in text.chars().filter(|c| !c.is_control()) {
            input.insert_char(c);
        }
        true
    }

    pub fn handle_mouse(&mut self, mouse: Mouse) -> DialogOutcome {
        if let Some((confirm, dialog)) = self.confirm.as_mut() {
            match dialog.handle_mouse(mouse) {
                UiResponse::Submitted(UiValue::Choice { index: 0, .. }) => {
                    let confirm = confirm.clone();
                    self.confirm = None;
                    self.confirmed(confirm);
                },
                UiResponse::Submitted(_) => self.confirm = None,
                _ => {},
            }
            return DialogOutcome::Kept;
        }
        match self.dialog.as_mut() {
            Some(Dialog::List) => match mouse {
                Mouse::LeftClick(line, column)
                    if self
                        .menu
                        .as_ref()
                        .and_then(|menu| menu.item_at(line, column))
                        .is_some() =>
                {
                    if let Some(index) = self.menu.as_ref().and_then(|m| m.item_at(line, column)) {
                        self.set_page(Page::ALL[index.min(Page::ALL.len() - 1)]);
                        self.menu_focused = false;
                    }
                },
                Mouse::LeftClick(line, _) => {
                    self.menu_focused = false;
                    if let Some((_, row)) = self
                        .row_lines
                        .iter()
                        .find(|(y, _)| line >= 0 && *y == line as usize)
                        .copied()
                    {
                        if row == self.selected {
                            self.activate();
                        } else {
                            self.selected = row;
                        }
                    }
                },
                Mouse::ScrollDown(_) => {
                    self.selected = (self.selected + 1).min(self.rows().len().saturating_sub(1))
                },
                Mouse::ScrollUp(_) => self.selected = self.selected.saturating_sub(1),
                _ => {},
            },
            Some(Dialog::Form(form)) => {
                if let FocusEvent::Element {
                    key: field,
                    response: UiResponse::Activated,
                } = form.group.handle_mouse(mouse)
                {
                    self.press(field);
                }
            },
            None => return DialogOutcome::Closed,
        }
        DialogOutcome::Kept
    }

    pub fn render(&mut self, rows: usize, cols: usize) {
        match self.dialog.as_ref() {
            Some(Dialog::List) => self.render_list(rows, cols),
            Some(Dialog::Form(_)) => self.render_form(rows, cols),
            None => return,
        }
        if let Some((_, dialog)) = self.confirm.as_mut() {
            dialog.render_centered(rows, cols);
            if let Some(area) = dialog.footer_area() {
                let hints = key_hints(
                    &[
                        ("<Tab>/<Shift Tab>", "move"),
                        ("<Enter>", "choose"),
                        ("<Esc>", "cancel"),
                    ],
                    area.width,
                    area.height,
                );
                render_key_hints(hints, area.x, area.y, area.width);
            }
        }
    }

    fn page_lines(&self, page: Page) -> Vec<Line> {
        let rows = self.rows_of(page);
        let index_of = |wanted: &Row| rows.iter().position(|row| row == wanted);
        let mut lines = vec![];

        lines.push(Line::Heading("Servers".to_owned()));
        for server in self.servers() {
            let (status, style) = match server.status {
                RemoteServerStatus::Online => ("● online".to_owned(), Style::Good),
                RemoteServerStatus::Connecting => {
                    (format!("○ {}", server.status.label()), Style::Dim)
                },
                _ => (format!("⚠ {}", server.status.label()), Style::Bad),
            };
            let sessions = match server.sessions.len() {
                _ if server.status != RemoteServerStatus::Online => String::new(),
                1 => "1 session".to_owned(),
                count => format!("{} sessions", count),
            };
            if let Some(index) = index_of(&Row::Server(server.host.url.clone())) {
                lines.push(Line::Row(
                    index,
                    vec![
                        (server.host.label(), Style::Name),
                        (status, style),
                        (sessions, Style::Plain),
                    ],
                ));
            }
            if let Some(error) = server.last_error.as_ref() {
                lines.push(Line::Problem(error.clone()));
            }
        }
        if self.servers().is_empty() {
            lines.push(Line::Note("None yet.".to_owned()));
        }
        lines.push(Line::Blank);
        if let Some(index) = index_of(&Row::AddServer) {
            lines.push(Line::Action(index, "+ Add a server…".to_owned()));
        }
        lines
    }

    fn row_description(&self, row: &Row) -> String {
        match row {
            Row::Server(_) => {
                "Enter to attach by exact name, start a session, or check the SSH connection."
                    .to_owned()
            },
            Row::AddServer => {
                "Add an SSH host alias so its sessions can appear in the Sessions list.".to_owned()
            },
        }
    }

    fn row_hints(&self) -> Vec<(&'static str, &'static str)> {
        let close = ("<Esc>/<Ctrl c>/<Ctrl e>", "close");
        if self.menu_focused {
            return vec![("<→>/<Enter>", "host list"), close];
        }
        let mut hints = vec![("<↓↑>", "select")];
        match self.rows().get(self.selected) {
            Some(Row::Server(_)) => {
                hints.push(("<Enter>", "open"));
                hints.push(("<Del>", "forget"));
            },
            Some(Row::AddServer) => hints.push(("<Enter>", "add")),
            None => {},
        }
        hints.push(("<←>", "menu"));
        hints.push(close);
        hints
    }

    fn lines_height(lines: &[Line], width: usize) -> usize {
        lines
            .iter()
            .map(|line| match line {
                Line::Note(text) | Line::Problem(text) => {
                    wrap(text, width.saturating_sub(ROW_INDENT)).len().max(1)
                },
                _ => 1,
            })
            .sum()
    }

    fn render_list(&mut self, rows: usize, cols: usize) {
        let titles: Vec<String> = Page::ALL.iter().map(|p| self.menu_title(*p)).collect();
        let width = DIALOG_MAX_WIDTH
            .min(cols.saturating_sub(2))
            .max(DIALOG_MIN_WIDTH.min(cols));
        let menu_width = titles
            .iter()
            .map(|t| t.chars().count() + 4)
            .max()
            .unwrap_or(16)
            .max(16)
            .min(width / 3);
        let content_offset = 2 + menu_width + 2;
        let content_width = width.saturating_sub(content_offset + 2);
        let body = Page::ALL
            .iter()
            .map(|page| {
                wrap(page.description(), content_width).len()
                    + 1
                    + Self::lines_height(&self.page_lines(*page), content_width)
            })
            .max()
            .unwrap_or(0)
            .max(Page::ALL.len());
        let inner = width.saturating_sub(4);
        let hints = key_hints(&self.row_hints(), inner, rows.saturating_sub(9).max(1));
        let height = (body + 8 + hints.len())
            .min(rows.saturating_sub(1))
            .max(12.min(rows));
        let x = cols.saturating_sub(width) / 2;
        let y = rows.saturating_sub(height) / 2;
        render_frame(TITLE, x, y, width, height);
        let hints_y = y + height.saturating_sub(1 + hints.len());
        let description_y = hints_y.saturating_sub(3);
        let notice_y = description_y.saturating_sub(1);
        let body_top = y + 2;
        let body_end = notice_y.saturating_sub(1);

        let mut menu = self
            .menu
            .take()
            .unwrap_or_else(|| SideMenu::new(titles.clone()));
        menu.set_items(titles);
        menu.set_selected(self.page.index());
        menu.set_focused(self.menu_focused);
        menu.render(
            x + 2,
            body_top,
            menu_width,
            body_end.saturating_sub(body_top),
        );
        self.menu = Some(menu);

        let cx = x + content_offset;
        let mut row_y = body_top;
        for line in wrap(self.page.description(), content_width) {
            print_text_with_coordinates(
                Text::from(line.as_str()),
                cx,
                row_y,
                Some(content_width),
                None,
            );
            row_y += 1;
        }
        row_y += 1;

        let lines = self.page_lines(self.page);
        let mut widths: Vec<usize> = vec![];
        for line in lines.iter() {
            if let Line::Row(_, cells) = line {
                for (column, (text, _)) in cells.iter().enumerate() {
                    if widths.len() <= column {
                        widths.push(0);
                    }
                    widths[column] = widths[column].max(text.chars().count());
                }
            }
        }
        let selected_line = lines
            .iter()
            .position(|line| line.index() == Some(self.selected));
        let room = body_end.saturating_sub(row_y);
        let skip = selected_line
            .map(|line| line.saturating_sub(room.saturating_sub(1)))
            .unwrap_or(0);
        self.row_lines.clear();
        let indent = " ".repeat(ROW_INDENT);
        for line in lines.into_iter().skip(skip) {
            if row_y >= body_end {
                break;
            }
            let selected =
                line.index().is_some() && line.index() == Some(self.selected) && !self.menu_focused;
            match line {
                Line::Blank => row_y += 1,
                Line::Heading(title) => {
                    print_text_with_coordinates(
                        Text::from(title.as_str()).color_all(2),
                        cx,
                        row_y,
                        Some(content_width),
                        None,
                    );
                    row_y += 1;
                },
                Line::Note(text) => {
                    row_y = print_wrapped(&text, false, cx, row_y, body_end, content_width)
                },
                Line::Problem(text) => {
                    row_y = print_wrapped(&text, true, cx, row_y, body_end, content_width)
                },
                Line::Action(index, label) => {
                    let shown = pad_to(&format!("{}{}", indent, label), content_width);
                    let mut styled = Text::from(shown.as_str())
                        .color_range(3, ROW_INDENT..ROW_INDENT + label.chars().count());
                    if selected {
                        styled = styled.selected();
                    }
                    print_text_with_coordinates(styled, cx, row_y, Some(content_width), None);
                    self.row_lines.push((row_y, index));
                    row_y += 1;
                },
                Line::Row(index, cells) => {
                    let mut text = indent.clone();
                    let mut ranges = vec![];
                    let last = cells.len().saturating_sub(1);
                    for (column, (cell, style)) in cells.iter().enumerate() {
                        if column > 0 {
                            text.push_str(gap());
                        }
                        let start = text.chars().count();
                        text.push_str(cell);
                        ranges.push((start..text.chars().count(), *style));
                        if column < last {
                            let pad = widths.get(column).copied().unwrap_or(0);
                            text.push_str(&" ".repeat(pad.saturating_sub(cell.chars().count())));
                        }
                    }
                    let shown = pad_to(&text, content_width);
                    let mut styled = Text::from(shown.as_str());
                    for (range, style) in ranges {
                        styled = style.apply(styled, range);
                    }
                    if selected {
                        styled = styled.selected();
                    }
                    print_text_with_coordinates(styled, cx, row_y, Some(content_width), None);
                    self.row_lines.push((row_y, index));
                    row_y += 1;
                },
            }
        }

        if let Some(notice) = self
            .registration_notice
            .as_deref()
            .or_else(|| self.connections.as_ref().and_then(|c| c.notice.as_deref()))
        {
            print_text_with_coordinates(
                Text::from(truncate_plain(notice, inner).as_str()).color_all(3),
                x + 2,
                notice_y,
                Some(inner),
                None,
            );
        }
        let description = if self.menu_focused {
            self.page.description().to_owned()
        } else {
            self.rows()
                .get(self.selected)
                .map(|row| self.row_description(row))
                .unwrap_or_default()
        };
        render_description(&description, x + 2, description_y, inner);
        render_key_hints(hints, x + 2, hints_y, inner);
    }

    fn render_form(&mut self, rows: usize, cols: usize) {
        let server = match self.dialog.as_ref() {
            Some(Dialog::Form(form)) => form
                .url
                .as_deref()
                .and_then(|url| self.server(url))
                .cloned(),
            _ => None,
        };
        let Some(Dialog::Form(form)) = self.dialog.as_mut() else {
            return;
        };
        let width = FORM_WIDTH.min(cols.saturating_sub(2)).max(30.min(cols));
        let inner = width.saturating_sub(4);
        let field = form.field();
        let mut button_rows: Vec<Vec<(Field, usize)>> = vec![Vec::new()];
        let mut used_width = 0;
        for key in form.group.keys() {
            if let Some(button) = form.group.button(&key) {
                let button_width = button.natural_width();
                if used_width > 0 && used_width + BUTTON_GAP + button_width > inner {
                    button_rows.push(Vec::new());
                    used_width = 0;
                }
                if used_width > 0 {
                    used_width += BUTTON_GAP;
                }
                used_width += button_width;
                button_rows.last_mut().unwrap().push((key, button_width));
            }
        }
        let hints = key_hints(
            &form.hints(),
            inner,
            rows.saturating_sub(8 + button_rows.len()).max(1),
        );
        let height = (13 + button_rows.len() + hints.len()).min(rows);
        let x = cols.saturating_sub(width) / 2;
        let y = rows.saturating_sub(height) / 2;
        let title = match server.as_ref() {
            Some(server) => format!("Remote server: {}", server.host.label()),
            None => "Add a remote server".to_owned(),
        };
        render_frame(&title, x, y, width, height);
        form.group.clear_areas();

        let hints_y = y + height.saturating_sub(1 + hints.len());
        let first_button_row = hints_y.saturating_sub(button_rows.len() + 1);
        let available_until = first_button_row;
        let mut row = y + 2;
        if row < available_until {
            let focused = form.group.focused_key() == Some(&field);
            let label = Text::from(field.label());
            let label = if focused { label.color_all(0) } else { label };
            print_text_with_coordinates(label, x + 2, row, Some(FORM_LABEL_WIDTH), None);
            if let Some(input) = form.group.text_input_mut(&field) {
                input.set_show_cursor(focused);
                input.render(
                    x + 2 + FORM_LABEL_WIDTH,
                    row,
                    inner.saturating_sub(FORM_LABEL_WIDTH),
                );
            }
            row += 2;
        }
        if let Some(server) = &server {
            let status = format!("SSH discovery: {}", server.status.label());
            let text = server.last_error.as_deref().unwrap_or(&status);
            row = print_wrapped(
                text,
                server.last_error.is_some(),
                x + 2,
                row,
                available_until,
                inner,
            );
            row += 1;
        }
        let description = form
            .group
            .focused_key()
            .copied()
            .map(Field::description)
            .unwrap_or("");
        row = print_wrapped(description, false, x + 2, row, available_until, inner);
        let status = if let Some(error) = form.error.as_ref() {
            Some((false, error.as_str()))
        } else if form.pending_request.is_some() {
            let message = if form.url.is_some() {
                "Checking SSH connection…"
            } else {
                "Saving SSH alias…"
            };
            Some((true, message))
        } else {
            form.test_message
                .as_ref()
                .map(|(ok, message)| (*ok, message.as_str()))
        };
        if let Some((ok, message)) = status {
            print_wrapped(message, !ok, x + 2, row + 1, available_until, inner);
        }
        for (offset, buttons) in button_rows.into_iter().enumerate() {
            let total = buttons.iter().map(|(_, width)| width).sum::<usize>()
                + BUTTON_GAP * buttons.len().saturating_sub(1);
            let mut button_x = x + 2 + inner.saturating_sub(total) / 2;
            for (field, width) in buttons {
                if let Some(button) = form.group.button_mut(&field) {
                    button.render(button_x, first_button_row + offset);
                    button_x += width + BUTTON_GAP;
                }
            }
        }
        render_key_hints(hints, x + 2, hints_y, inner);
    }

    pub fn handle_timer(&mut self) -> bool {
        match self.dialog.as_mut() {
            Some(Dialog::Form(form)) => form.group.handle_timer(),
            _ => false,
        }
    }

    pub fn tab_entry(&self) -> Vec<(String, bool)> {
        let problems = self.servers_needing_attention();
        let count = self.servers().len();
        let key = "Ctrl e";
        if problems > 0 {
            return vec![
                (
                    format!(
                        "⚠ Remote machines: {} need{} attention  {}",
                        problems,
                        if problems == 1 { "s" } else { "" },
                        key
                    ),
                    true,
                ),
                (format!("⚠ Remote machines  {}", key), true),
                (format!("⚠ Remote ({})", problems), true),
            ];
        }
        if count == 0 {
            return vec![
                (format!("+ Connect another machine  {}", key), false),
                (format!("Remote machines  {}", key), false),
                ("Remote".to_owned(), false),
            ];
        }
        vec![
            (format!("Remote machines ({})  {}", count, key), false),
            (format!("Remote ({})  {}", count, key), false),
            (format!("Remote ({})", count), false),
        ]
    }
}

fn print_wrapped(
    text: &str,
    problem: bool,
    x: usize,
    mut y: usize,
    end: usize,
    width: usize,
) -> usize {
    let indent = " ".repeat(ROW_INDENT);
    for part in wrap(text, width.saturating_sub(ROW_INDENT)) {
        if y >= end {
            break;
        }
        let shown = format!("{}{}", indent, part);
        let styled = Text::from(shown.as_str());
        let styled = if problem {
            styled.error_color_all()
        } else {
            styled.dim_all().italic_all()
        };
        print_text_with_coordinates(styled, x, y, Some(width), None);
        y += 1;
    }
    y
}

fn gap() -> &'static str {
    "   "
}

fn pad_to(text: &str, width: usize) -> String {
    let shown = truncate_plain(text, width);
    let len = shown.chars().count();
    format!("{}{}", shown, " ".repeat(width.saturating_sub(len)))
}

fn render_description(text: &str, x: usize, y: usize, width: usize) {
    for (offset, line) in wrap(text, width).into_iter().take(2).enumerate() {
        print_text_with_coordinates(
            Text::from(line.as_str()).color_all(0),
            x,
            y + offset,
            Some(width),
            None,
        );
    }
}

fn render_frame(title: &str, x: usize, y: usize, width: usize, height: usize) {
    let frame = ConfirmDialog::new(title, "")
        .buttons(Vec::<String>::new())
        .width(width);
    let (_, base_height) = frame.size_for(width);
    let mut frame = frame
        .footer_rows(height.saturating_sub(base_height))
        .opened();
    frame.render(x, y, width, height);
}

fn key_hints(hints: &[(&str, &str)], width: usize, max_lines: usize) -> Vec<String> {
    let hints: Vec<_> = hints
        .iter()
        .map(|&(key, action)| crate::help::hint(key, action))
        .collect();
    crate::help::hint_lines(&hints, width, max_lines)
}

fn render_key_hints(lines: Vec<String>, x: usize, y: usize, width: usize) {
    for (offset, line) in lines.iter().enumerate() {
        print_text_with_coordinates(
            crate::inbox::key_hint_text(line),
            x,
            y + offset,
            Some(width),
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessera_tile::native::{ComponentPaths, Host, HostResponse, HostScope};

    #[derive(Default)]
    struct RegistrationHost(Option<Uuid>);

    impl Host for RegistrationHost {
        fn command(&mut self, command: PluginCommand) -> HostResponse {
            let PluginCommand::RemoteConnections(RemoteCommand::AddServer { alias, request_id }) =
                command
            else {
                panic!("expected an SSH registration command");
            };
            assert_eq!(alias, "same-alias");
            self.0 = Some(request_id);
            HostResponse::None
        }

        fn paths(&self) -> ComponentPaths {
            ComponentPaths::default()
        }

        fn into_any(self: Box<Self>) -> Box<dyn std::any::Any + Send> {
            self
        }
    }

    fn submit_registration(remote: &mut Remote) -> Uuid {
        remote.dialog = Some(Dialog::Form(Box::new(ServerForm::add())));
        assert!(remote.paste("same-alias"));
        let host = HostScope::new(Box::new(RegistrationHost::default()));
        remote.press(Field::Add);
        let (host, _) = host.finish();
        host.into_any()
            .downcast::<RegistrationHost>()
            .unwrap()
            .0
            .unwrap()
    }

    fn assert_registration_ignores_old_reply(old_ok: bool) {
        let mut remote = Remote::default();
        let old_request = submit_registration(&mut remote);
        remote.press(Field::Cancel);
        assert!(matches!(remote.dialog, Some(Dialog::List)));
        let current_request = submit_registration(&mut remote);
        assert_ne!(old_request, current_request);

        assert!(!remote.update_operation(RemoteOperationResult {
            request_id: old_request,
            ok: old_ok,
            message: "old registration reply".to_owned(),
        }));
        let Some(Dialog::Form(form)) = remote.dialog.as_ref() else {
            panic!("old registration success closed the replacement form");
        };
        assert_eq!(form.pending_request, Some(current_request));
        assert_eq!(form.error, None);

        assert!(remote.update_operation(RemoteOperationResult {
            request_id: current_request,
            ok: !old_ok,
            message: "current registration reply".to_owned(),
        }));
        if old_ok {
            let Some(Dialog::Form(form)) = remote.dialog.as_ref() else {
                panic!("current registration failure closed the form");
            };
            assert!(form.pending_request.is_none());
            assert_eq!(form.error.as_deref(), Some("current registration reply"));
        } else {
            assert!(matches!(remote.dialog, Some(Dialog::List)));
            assert_eq!(
                remote.registration_notice.as_deref(),
                Some("current registration reply")
            );
        }
    }

    #[test]
    fn stale_registration_success_keeps_the_retry_pending() {
        assert_registration_ignores_old_reply(true);
    }

    #[test]
    fn stale_registration_failure_keeps_the_retry_pending() {
        assert_registration_ignores_old_reply(false);
    }

    #[test]
    fn ssh_keyboard_hints_show_the_list_and_form_chords() {
        let remote = Remote::default();
        assert!(remote.row_hints().iter().any(|(keys, action)| {
            keys.contains("<Ctrl e>") && keys.contains("<Ctrl c>") && *action == "close"
        }));

        let mut form = ServerForm::add();
        form.group
            .text_input_mut(&Field::Alias)
            .unwrap()
            .set_text("dev");
        let hints = form.hints();
        assert!(hints.iter().any(|(keys, _)| keys.contains("<Shift Tab>")));
        assert!(hints
            .iter()
            .any(|(keys, action)| { keys.contains("<Ctrl c>") && *action == "clear" }));
        let narrow = key_hints(&hints, 26, 3).join("\n");
        assert!(narrow.contains("<Shift Tab>"));
        assert!(narrow.contains("<Ctrl c>"));
    }
}
