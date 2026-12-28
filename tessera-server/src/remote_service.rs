use crate::plugins::PluginInstruction;
use crate::screen::ScreenInstruction;
use crate::thread_bus::ThreadSenders;
use crate::ClientId;
use std::collections::BTreeMap;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use tessera_utils::attention::{AttentionItem, SessionAttention};
use tessera_utils::data::Event;
use tessera_utils::remote::{
    clean_remote_text, RemoteCommand, RemoteConnections, RemoteHost, RemoteOutcome,
    RemoteServerInfo, RemoteServerStatus, MAX_REMOTE_ITEMS_PER_SESSION, MAX_REMOTE_SESSIONS,
};
use tessera_utils::ssh::{self, PeerRequest, PeerResponse};

const REMOTE_POLL_INTERVAL: Duration = Duration::from_secs(5);
const REMOTE_WORKERS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RemoteJob {
    Clients(usize),
    Command {
        client_id: ClientId,
        command: RemoteCommand,
    },
    Exit,
}

enum ServiceMessage {
    Job(RemoteJob),
    Polled(Vec<PolledRemote>),
    Tested(RemoteOutcome),
    AttentionResult(Result<(), String>),
}

struct PolledRemote {
    alias: String,
    info: RemoteServerInfo,
    attention: Vec<(String, SessionAttention)>,
}

impl PolledRemote {
    fn new(alias: String) -> Self {
        Self {
            info: RemoteServerInfo {
                host: RemoteHost::new(format!("ssh://{alias}"), &alias),
                ..Default::default()
            },
            alias,
            attention: Vec::new(),
        }
    }
}

pub struct RemoteServiceHandle {
    sender: Sender<ServiceMessage>,
}

impl RemoteServiceHandle {
    pub fn send(&self, job: RemoteJob) -> Result<(), ()> {
        self.sender.send(ServiceMessage::Job(job)).map_err(|_| ())
    }
}

pub fn spawn_remote_service(senders: ThreadSenders) -> RemoteServiceHandle {
    let (sender, receiver) = channel();
    let own_sender = sender.clone();
    let _ = thread::Builder::new()
        .name("ssh_remotes".to_owned())
        .spawn(move || RemoteService::new(senders, own_sender).run(receiver));
    RemoteServiceHandle { sender }
}

struct RemoteService {
    senders: ThreadSenders,
    sender: Sender<ServiceMessage>,
    clients: usize,
    next_poll: Option<Instant>,
    polling: bool,
    refresh_requested: bool,
    remotes: BTreeMap<String, PolledRemote>,
    notice: Option<String>,
    outcome: Option<RemoteOutcome>,
    test_result: Option<RemoteOutcome>,
    next_outcome: u64,
    last_connections: Option<RemoteConnections>,
    last_attention: Vec<(RemoteHost, String, SessionAttention)>,
    last_problems: Vec<String>,
}

impl RemoteService {
    fn new(senders: ThreadSenders, sender: Sender<ServiceMessage>) -> Self {
        Self {
            senders,
            sender,
            clients: 0,
            next_poll: None,
            polling: false,
            refresh_requested: false,
            remotes: BTreeMap::new(),
            notice: None,
            outcome: None,
            test_result: None,
            next_outcome: 0,
            last_connections: None,
            last_attention: Vec::new(),
            last_problems: Vec::new(),
        }
    }

    fn run(&mut self, receiver: Receiver<ServiceMessage>) {
        loop {
            let message = match self.next_poll {
                Some(next) => receiver.recv_timeout(next.saturating_duration_since(Instant::now())),
                None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(ServiceMessage::Job(RemoteJob::Exit)) | Err(RecvTimeoutError::Disconnected) => {
                    return;
                },
                Ok(message) => self.handle(message),
                Err(RecvTimeoutError::Timeout) => {},
            }
            if self.next_poll.is_some_and(|next| Instant::now() >= next) {
                self.start_poll();
            }
        }
    }

    fn handle(&mut self, message: ServiceMessage) {
        match message {
            ServiceMessage::Job(RemoteJob::Clients(count)) => {
                let was_idle = self.clients == 0;
                self.clients = count;
                if count > 0 && was_idle {
                    self.request_refresh();
                }
            },
            ServiceMessage::Job(RemoteJob::Command { command, .. }) => self.command(command),
            ServiceMessage::Job(RemoteJob::Exit) => {},
            ServiceMessage::Polled(remotes) => {
                self.polling = false;
                self.sync_registry();
                for remote in remotes {
                    if let Some(current) = self.remotes.get_mut(&remote.alias) {
                        *current = remote;
                    }
                }
                self.publish(false);
                if std::mem::take(&mut self.refresh_requested) {
                    self.next_poll = Some(Instant::now());
                } else if self.clients > 0 {
                    self.next_poll = Some(Instant::now() + REMOTE_POLL_INTERVAL);
                }
            },
            ServiceMessage::Tested(outcome) => {
                self.test_result = Some(outcome);
                self.publish(false);
            },
            ServiceMessage::AttentionResult(Ok(())) => self.request_refresh(),
            ServiceMessage::AttentionResult(Err(error)) => {
                self.notice = Some(error);
                self.publish(false);
            },
        }
    }

    fn sync_registry(&mut self) -> bool {
        let aliases = match ssh::list_remotes() {
            Ok(aliases) => aliases,
            Err(error) => {
                self.notice = Some(clean_remote_text(&error.to_string()));
                return false;
            },
        };
        self.remotes.retain(|alias, _| aliases.contains(alias));
        for alias in aliases {
            self.remotes
                .entry(alias.clone())
                .or_insert_with(|| PolledRemote::new(alias));
        }
        true
    }

    fn request_refresh(&mut self) {
        if self.polling {
            self.refresh_requested = true;
        } else {
            self.next_poll = Some(Instant::now());
        }
    }

    fn start_poll(&mut self) {
        self.next_poll = None;
        if !self.sync_registry() || self.remotes.is_empty() {
            self.publish(false);
            if self.clients > 0 {
                self.next_poll = Some(Instant::now() + REMOTE_POLL_INTERVAL);
            }
            return;
        }
        let aliases: Vec<String> = self.remotes.keys().cloned().collect();
        self.publish(false);
        let sender = self.sender.clone();
        self.polling = thread::Builder::new()
            .name("ssh_remote_poll".to_owned())
            .spawn(move || {
                let _ = sender.send(ServiceMessage::Polled(poll_remotes(aliases)));
            })
            .is_ok();
    }

    fn command(&mut self, command: RemoteCommand) {
        match command {
            RemoteCommand::Refresh => {
                self.sync_registry();
                self.publish(true);
                self.request_refresh();
            },
            RemoteCommand::AddServer { alias } => {
                let outcome = ssh::add_remote(&alias)
                    .map(|()| format!("Added SSH alias {alias}."))
                    .map_err(|error| error.to_string());
                self.finish(format!("ssh://{alias}"), outcome);
            },
            RemoteCommand::ForgetServer { url } => {
                let outcome = ssh::alias_from_url(&url).and_then(ssh::remove_remote);
                let outcome = outcome
                    .map(|_| format!("Removed {} from Tessera.", clean_remote_text(&url)))
                    .map_err(|error| error.to_string());
                self.finish(url, outcome);
            },
            RemoteCommand::TestServer { url } => {
                self.next_outcome += 1;
                let id = self.next_outcome;
                let sender = self.sender.clone();
                let original = url.clone();
                let spawn = thread::Builder::new()
                    .name("ssh_remote_test".to_owned())
                    .spawn(move || {
                        let result = ssh::alias_from_url(&url)
                            .and_then(|alias| ssh::query(alias, &PeerRequest::Inventory))
                            .map_err(|error| error.to_string())
                            .and_then(|response| match response {
                                PeerResponse::Inventory { .. } => {
                                    Ok("SSH discovery connected.".to_owned())
                                },
                                _ => Err("The SSH peer did not return a session list.".to_owned()),
                            });
                        let _ = sender.send(ServiceMessage::Tested(outcome(id, url, result)));
                    });
                if let Err(error) = spawn {
                    self.test_result = Some(outcome(id, original, Err(error.to_string())));
                    self.publish(false);
                }
            },
            RemoteCommand::Attention { url, action } => {
                let sender = self.sender.clone();
                let spawn = thread::Builder::new()
                    .name("ssh_remote_attention".to_owned())
                    .spawn(move || {
                        let result = ssh::alias_from_url(&url)
                            .and_then(|alias| ssh::query(alias, &PeerRequest::Attention(action)))
                            .map_err(|error| clean_remote_text(&error.to_string()))
                            .and_then(|response| match response {
                                PeerResponse::Applied => Ok(()),
                                _ => {
                                    Err("The SSH peer did not confirm the Status action."
                                        .to_owned())
                                },
                            });
                        let _ = sender.send(ServiceMessage::AttentionResult(result));
                    });
                if let Err(error) = spawn {
                    self.notice = Some(clean_remote_text(&error.to_string()));
                    self.publish(false);
                }
            },
        }
    }

    fn finish(&mut self, url: String, result: Result<String, String>) {
        self.next_outcome += 1;
        let outcome = outcome(self.next_outcome, url, result);
        self.notice = Some(outcome.message.clone());
        self.outcome = Some(outcome);
        self.sync_registry();
        self.publish(false);
        self.request_refresh();
    }

    fn publish(&mut self, force: bool) {
        let mut attention = Vec::new();
        let mut problems = Vec::new();
        for remote in self.remotes.values() {
            let host = &remote.info.host;
            match remote.info.status {
                RemoteServerStatus::Online => {
                    attention.extend(
                        remote.attention.iter().map(|(name, attention)| {
                            (host.clone(), name.clone(), attention.clone())
                        }),
                    );
                },
                RemoteServerStatus::Connecting => {},
                status => problems.push(format!("{} {}", host.label(), status.label())),
            }
        }
        if attention != self.last_attention || problems != self.last_problems {
            self.last_attention = attention.clone();
            self.last_problems = problems.clone();
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::RemoteAttentionUpdate(
                    attention, problems,
                ));
        }

        let connections = RemoteConnections {
            servers: self
                .remotes
                .values()
                .map(|remote| remote.info.clone())
                .collect(),
            notice: self.notice.clone(),
            outcome: self.outcome.clone(),
            test_result: self.test_result.clone(),
        };
        if force || self.last_connections.as_ref() != Some(&connections) {
            self.last_connections = Some(connections.clone());
            let _ = self.senders.send_to_plugin(PluginInstruction::Update(vec![(
                None,
                None,
                Event::RemoteConnectionsUpdate(connections),
            )]));
        }
    }
}

fn outcome(id: u64, url: String, result: Result<String, String>) -> RemoteOutcome {
    let ok = result.is_ok();
    RemoteOutcome {
        id,
        url,
        ok,
        message: clean_remote_text(&result.unwrap_or_else(|error| error)),
    }
}

fn poll_remotes(aliases: Vec<String>) -> Vec<PolledRemote> {
    let workers = REMOTE_WORKERS.min(aliases.len());
    let queue = Mutex::new(aliases.into_iter());
    let results = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(alias) = queue.lock().ok().and_then(|mut queue| queue.next()) {
                    let remote = poll_remote(alias);
                    if let Ok(mut results) = results.lock() {
                        results.push(remote);
                    }
                }
            });
        }
    });
    results.into_inner().unwrap_or_default()
}

fn visible_session_name(name: &str) -> bool {
    ssh::validate_session(name).is_ok() && clean_remote_text(name) == name
}

fn poll_remote(alias: String) -> PolledRemote {
    let mut polled = PolledRemote::new(alias);
    match ssh::query(&polled.alias, &PeerRequest::Inventory) {
        Ok(PeerResponse::Inventory {
            sessions,
            attention,
        }) => {
            polled.info.status = RemoteServerStatus::Online;
            polled.info.sessions = sessions
                .into_iter()
                .take(MAX_REMOTE_SESSIONS)
                .filter(|session| visible_session_name(&session.name))
                .map(|session| session.cleaned())
                .collect();
            polled.attention = attention
                .into_iter()
                .take(MAX_REMOTE_SESSIONS)
                .filter(|(name, _)| visible_session_name(name))
                .map(|(name, attention)| (name, clean_attention(attention)))
                .collect();
        },
        Ok(_) => {
            polled.info.status = RemoteServerStatus::Offline;
            polled.info.last_error = Some("The SSH peer did not return a session list.".to_owned());
        },
        Err(error) => {
            polled.info.status = error.status();
            polled.info.last_error = Some(clean_remote_text(&error.to_string()));
        },
    }
    polled
}

fn clean_item(mut item: AttentionItem) -> AttentionItem {
    item.tab_name = clean_remote_text(&item.tab_name);
    item.pane_title = clean_remote_text(&item.pane_title);
    let attention = &mut item.attention;
    attention.text = clean_remote_text(&attention.text);
    attention.detail.app = attention.detail.app.as_deref().map(clean_remote_text);
    attention.detail.title = attention.detail.title.as_deref().map(clean_remote_text);
    attention.detail.body = attention.detail.body.as_deref().map(clean_remote_text);
    if let Some(command) = attention.detail.command.as_mut() {
        command.text = clean_remote_text(&command.text);
    }
    if let Some(remembered) = attention.remembered.as_mut() {
        remembered.text = clean_remote_text(&remembered.text);
    }
    attention.detail.progress = attention.detail.progress.map(|p| p.min(100));
    item
}

pub fn clean_attention(mut attention: SessionAttention) -> SessionAttention {
    attention.items = attention
        .items
        .into_iter()
        .take(MAX_REMOTE_ITEMS_PER_SESSION)
        .map(clean_item)
        .collect();
    attention.top = attention.top.map(clean_item);
    attention
}

#[cfg(test)]
mod tests {
    use super::*;
    use tessera_utils::attention::{AttentionStatus, PaneAttention};
    use tessera_utils::data::PaneId;

    #[test]
    fn remote_attention_is_cleaned_and_bounded() {
        let item = AttentionItem {
            pane_id: PaneId::Terminal(1),
            tab_id: 0,
            tab_name: "t\u{1b}]0;evil\u{7}ab".to_owned(),
            pane_title: "p\u{202E}x".to_owned(),
            attention: PaneAttention {
                status: AttentionStatus::NeedsYou,
                text: "hi\u{1b}[2J".to_owned(),
                ..Default::default()
            },
        };
        let attention = SessionAttention {
            items: vec![item; MAX_REMOTE_ITEMS_PER_SESSION + 5],
            ..Default::default()
        };
        let cleaned = clean_attention(attention);
        assert_eq!(cleaned.items.len(), MAX_REMOTE_ITEMS_PER_SESSION);
        assert_eq!(cleaned.items[0].tab_name, "t]0;evilab");
        assert_eq!(cleaned.items[0].pane_title, "px");
        assert_eq!(cleaned.items[0].attention.text, "hi[2J");
    }
}
