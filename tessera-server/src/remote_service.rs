use crate::plugins::{ComponentLifetime, PluginId, PluginInstruction};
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
    clean_remote_text, RemoteCommand, RemoteConnections, RemoteHost, RemoteOperationResult,
    RemoteServerInfo, RemoteServerStatus, MAX_REMOTE_ITEMS_PER_SESSION, MAX_REMOTE_SESSIONS,
    SSH_DISCOVERY_REQUIRES_UPGRADE,
};
use tessera_utils::ssh::{self, PeerRequest, PeerResponse, RemoteRegistration};
use uuid::Uuid;

const REMOTE_POLL_INTERVAL: Duration = Duration::from_secs(5);
const REMOTE_WORKERS: usize = 4;

pub(crate) type RemoteSessionNamesById = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RemoteJob {
    Clients(usize),
    Command {
        requester: RemoteRequester,
        command: RemoteCommand,
    },
    Exit,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RemoteRequester {
    pub plugin_id: PluginId,
    pub client_id: ClientId,
    pub lifetime: ComponentLifetime,
}

enum ServiceMessage {
    Job(RemoteJob),
    Polled(PolledRemote),
    PollFinished,
    Tested {
        requester: RemoteRequester,
        request_id: Uuid,
        result: Result<String, String>,
    },
    AttentionResult(Result<(), String>),
}

struct PolledRemote {
    registration: RemoteRegistration,
    info: RemoteServerInfo,
    attention: Vec<(String, SessionAttention)>,
}

impl PolledRemote {
    fn new(registration: RemoteRegistration) -> Self {
        let alias = &registration.alias;
        Self {
            info: RemoteServerInfo {
                host: RemoteHost::new(format!("ssh://{alias}"), alias),
                ..Default::default()
            },
            registration,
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
    last_connections: Option<RemoteConnections>,
    last_attention: Vec<(RemoteHost, String, SessionAttention)>,
    last_problems: Vec<String>,
    last_session_names_by_id: RemoteSessionNamesById,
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
            last_connections: None,
            last_attention: Vec::new(),
            last_problems: Vec::new(),
            last_session_names_by_id: BTreeMap::new(),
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
            ServiceMessage::Job(RemoteJob::Command { requester, command }) => {
                self.command(requester, command);
            },
            ServiceMessage::Job(RemoteJob::Exit) => {},
            ServiceMessage::Polled(remote) => {
                if self.sync_registry() {
                    self.apply_polled(remote);
                } else {
                    self.publish(false);
                }
            },
            ServiceMessage::PollFinished => {
                self.polling = false;
                self.schedule_next_poll();
            },
            ServiceMessage::Tested {
                requester,
                request_id,
                result,
            } => {
                self.reply(requester, request_id, result);
            },
            ServiceMessage::AttentionResult(Ok(())) => self.request_refresh(),
            ServiceMessage::AttentionResult(Err(error)) => {
                self.notice = Some(error);
                self.publish(false);
            },
        }
    }

    fn apply_polled(&mut self, remote: PolledRemote) {
        let current = self.remotes.get_mut(&remote.registration.alias);
        if let Some(current) = current.filter(|current| current.registration == remote.registration)
        {
            *current = remote;
        }
        self.publish(false);
    }

    fn sync_registry(&mut self) -> bool {
        let registrations = match ssh::list_remote_registrations() {
            Ok(registrations) => registrations,
            Err(error) => {
                self.notice = Some(clean_remote_text(&error.to_string()));
                return false;
            },
        };
        let mut previous = std::mem::take(&mut self.remotes);
        self.remotes = registrations
            .into_iter()
            .map(|registration| {
                let alias = registration.alias.clone();
                let remote = previous
                    .remove(&alias)
                    .filter(|remote| remote.registration == registration)
                    .unwrap_or_else(|| PolledRemote::new(registration));
                (alias, remote)
            })
            .collect();
        true
    }

    fn request_refresh(&mut self) {
        if self.polling {
            self.refresh_requested = true;
        } else {
            self.next_poll = Some(Instant::now());
        }
    }

    fn refresh_registry(&mut self, force: bool) {
        self.sync_registry();
        self.publish(force);
        self.request_refresh();
    }

    fn schedule_next_poll(&mut self) {
        if std::mem::take(&mut self.refresh_requested) {
            self.next_poll = Some(Instant::now());
        } else if self.clients > 0 {
            self.next_poll = Some(Instant::now() + REMOTE_POLL_INTERVAL);
        }
    }

    fn start_poll(&mut self) {
        self.next_poll = None;
        if !self.sync_registry() || self.remotes.is_empty() {
            self.publish(false);
            self.schedule_next_poll();
            return;
        }
        let registrations = self
            .remotes
            .values()
            .map(|remote| remote.registration.clone())
            .collect();
        self.publish(false);
        let sender = self.sender.clone();
        match thread::Builder::new()
            .name("ssh_remote_poll".to_owned())
            .spawn(move || {
                poll_remotes(registrations, &sender);
                let _ = sender.send(ServiceMessage::PollFinished);
            }) {
            Ok(_) => self.polling = true,
            Err(error) => {
                log::warn!("Could not start SSH discovery: {error}");
                self.schedule_next_poll();
            },
        }
    }

    fn command(&mut self, requester: RemoteRequester, command: RemoteCommand) {
        match command {
            RemoteCommand::Refresh => self.refresh_registry(true),
            RemoteCommand::AddServer { alias, request_id } => {
                let result = ssh::add_remote(&alias)
                    .map(|()| format!("Added SSH alias {alias}."))
                    .map_err(|error| error.to_string());
                if result.is_ok() {
                    self.notice = None;
                }
                self.refresh_registry(false);
                self.reply(requester, request_id, result);
            },
            RemoteCommand::ForgetServer { url } => {
                let message = match ssh::alias_from_url(&url).and_then(ssh::remove_remote) {
                    Ok(_) => format!("Removed {url} from Tessera."),
                    Err(error) => error.to_string(),
                };
                self.notice = Some(clean_remote_text(&message));
                self.refresh_registry(false);
            },
            RemoteCommand::TestServer { url, request_id } => {
                let sender = self.sender.clone();
                let worker_requester = requester.clone();
                let spawn = thread::Builder::new()
                    .name("ssh_remote_test".to_owned())
                    .spawn(move || {
                        let result = ssh::alias_from_url(&url)
                            .and_then(ssh::query_inventory)
                            .map_err(|error| error.to_string())
                            .and_then(|response| match response {
                                (PeerResponse::Inventory { .. }, true) => {
                                    Ok("SSH discovery connected.".to_owned())
                                },
                                (PeerResponse::Inventory { .. }, false) => {
                                    Ok(SSH_DISCOVERY_REQUIRES_UPGRADE.to_owned())
                                },
                                _ => Err("The SSH peer did not return a session list.".to_owned()),
                            });
                        let _ = sender.send(ServiceMessage::Tested {
                            requester: worker_requester,
                            request_id,
                            result,
                        });
                    });
                if let Err(error) = spawn {
                    self.reply(requester, request_id, Err(error.to_string()));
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

    fn reply(&self, requester: RemoteRequester, request_id: Uuid, result: Result<String, String>) {
        let event = Event::RemoteOperationResult(RemoteOperationResult {
            request_id,
            ok: result.is_ok(),
            message: clean_remote_text(&result.unwrap_or_else(|error| error)),
        });
        let _ = self
            .senders
            .send_to_plugin(PluginInstruction::FromComponent {
                lifetime: requester.lifetime,
                instruction: Box::new(PluginInstruction::Update(vec![(
                    Some(requester.plugin_id),
                    Some(requester.client_id),
                    event,
                )])),
            });
    }

    fn publish(&mut self, force: bool) {
        let mut attention = Vec::new();
        let mut problems = Vec::new();
        let mut session_names_by_id = BTreeMap::new();
        for remote in self.remotes.values() {
            let host = &remote.info.host;
            match remote.info.status {
                RemoteServerStatus::Online => {
                    attention.extend(
                        remote.attention.iter().map(|(name, attention)| {
                            (host.clone(), name.clone(), attention.clone())
                        }),
                    );
                    session_names_by_id.insert(
                        host.url.clone(),
                        remote
                            .info
                            .sessions
                            .iter()
                            .filter_map(|session| {
                                let id = session.session_id.as_ref()?;
                                Some((id.clone(), session.name.clone()))
                            })
                            .collect(),
                    );
                },
                RemoteServerStatus::Connecting => {},
                status => problems.push(format!("{} {}", host.label(), status.label())),
            }
        }
        if attention != self.last_attention
            || problems != self.last_problems
            || session_names_by_id != self.last_session_names_by_id
        {
            self.last_attention = attention.clone();
            self.last_problems = problems.clone();
            self.last_session_names_by_id = session_names_by_id.clone();
            let _ = self
                .senders
                .send_to_screen(ScreenInstruction::RemoteAttentionUpdate(
                    attention,
                    problems,
                    session_names_by_id,
                ));
        }

        let connections = RemoteConnections {
            servers: self
                .remotes
                .values()
                .map(|remote| remote.info.clone())
                .collect(),
            notice: self.notice.clone(),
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

fn poll_remotes(registrations: Vec<RemoteRegistration>, sender: &Sender<ServiceMessage>) {
    let workers = REMOTE_WORKERS.min(registrations.len());
    let queue = Mutex::new(registrations.into_iter());
    thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            match thread::Builder::new().spawn_scoped(scope, || {
                while let Some(registration) = queue.lock().ok().and_then(|mut queue| queue.next())
                {
                    if sender
                        .send(ServiceMessage::Polled(poll_remote(registration)))
                        .is_err()
                    {
                        break;
                    }
                }
            }) {
                Ok(handle) => handles.push(handle),
                Err(error) => log::warn!("Could not start an SSH discovery worker: {error}"),
            }
        }
        for handle in handles {
            if handle.join().is_err() {
                log::warn!("An SSH discovery worker panicked");
            }
        }
    });
}

fn visible_session_name(name: &str) -> bool {
    ssh::validate_session(name).is_ok() && clean_remote_text(name) == name
}

fn poll_remote(registration: RemoteRegistration) -> PolledRemote {
    let mut polled = PolledRemote::new(registration);
    match ssh::query_inventory(&polled.registration.alias) {
        Ok((
            PeerResponse::Inventory {
                sessions,
                attention,
            },
            with_session_ids,
        )) => {
            polled.info.status = RemoteServerStatus::Online;
            if !with_session_ids {
                polled.info.last_error = Some(SSH_DISCOVERY_REQUIRES_UPGRADE.to_owned());
            }
            polled.info.sessions = sessions
                .into_iter()
                .take(MAX_REMOTE_SESSIONS)
                .filter(|session| visible_session_name(&session.name))
                .map(|mut session| {
                    if !with_session_ids
                        || session
                            .session_id
                            .as_deref()
                            .is_some_and(|id| ssh::validate_session_id(id).is_err())
                    {
                        session.session_id = None;
                    }
                    session.cleaned()
                })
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
    use tessera_utils::channels::{self, SenderWithContext};
    use tessera_utils::data::PaneId;
    use tessera_utils::remote::RemoteSessionSummary;

    #[test]
    fn one_completed_reply_publishes_the_host_sessions_and_attention() {
        let (plugin_sender, plugin_updates) = channels::unbounded();
        let (screen_sender, screen_updates) = channels::unbounded();
        let senders = ThreadSenders {
            to_plugin: Some(SenderWithContext::new(plugin_sender)),
            to_screen: Some(SenderWithContext::new(screen_sender)),
            ..Default::default()
        };
        let mut service = RemoteService::new(senders, channel().0);
        for (id, alias) in [(1, "fast"), (2, "slow")] {
            service.remotes.insert(
                alias.to_owned(),
                PolledRemote::new(RemoteRegistration {
                    alias: alias.to_owned(),
                    id,
                }),
            );
        }
        service.polling = true;
        let mut completed = PolledRemote::new(service.remotes["fast"].registration.clone());
        completed.info.status = RemoteServerStatus::Online;
        completed.info.sessions.push(RemoteSessionSummary {
            name: "work".to_owned(),
            session_id: Some("0123456789ab".to_owned()),
            ..Default::default()
        });
        completed.attention.push((
            "work".to_owned(),
            SessionAttention {
                status: AttentionStatus::NeedsYou,
                ..Default::default()
            },
        ));
        let expected = completed.info.clone();
        let attention = completed.attention[0].1.clone();

        service.apply_polled(completed);

        let (plugin_instruction, _) = plugin_updates.try_recv().unwrap();
        let PluginInstruction::Update(events) = plugin_instruction else {
            panic!("a completed host must update Sessions");
        };
        assert_eq!(
            events,
            vec![(
                None,
                None,
                Event::RemoteConnectionsUpdate(RemoteConnections {
                    servers: vec![expected.clone(), service.remotes["slow"].info.clone()],
                    notice: None,
                })
            )]
        );
        let (screen_instruction, _) = screen_updates.try_recv().unwrap();
        let ScreenInstruction::RemoteAttentionUpdate(items, problems, names_by_id) =
            screen_instruction
        else {
            panic!("a completed host must update Status");
        };
        assert_eq!(names_by_id[&expected.host.url]["0123456789ab"], "work");
        assert_eq!(items, vec![(expected.host, "work".to_owned(), attention)]);
        assert!(problems.is_empty());
        assert_eq!(
            service.remotes["slow"].info.status,
            RemoteServerStatus::Connecting
        );
        assert!(service.polling);
    }

    #[test]
    fn reverse_order_test_results_keep_their_client_request_and_lifetime() {
        let (plugin_sender, updates) = channels::unbounded();
        let senders = ThreadSenders {
            to_plugin: Some(SenderWithContext::new(plugin_sender)),
            ..Default::default()
        };
        let mut service = RemoteService::new(senders, channel().0);
        let first_request = Uuid::new_v4();
        let second_request = Uuid::new_v4();
        for (client_id, request_id, result, ok, message) in [
            (
                2,
                second_request,
                Err("fixture failure".to_owned()),
                false,
                "fixture failure",
            ),
            (
                1,
                first_request,
                Ok("fixture success".to_owned()),
                true,
                "fixture success",
            ),
        ] {
            let lifetime = ComponentLifetime::default();
            service.handle(ServiceMessage::Tested {
                requester: RemoteRequester {
                    plugin_id: 12,
                    client_id,
                    lifetime: lifetime.clone(),
                },
                request_id,
                result,
            });
            let (instruction, _) = updates.try_recv().unwrap();
            assert!(instruction.clone().for_active_component().is_some());
            lifetime.invalidate();
            assert!(instruction.clone().for_active_component().is_none());
            let PluginInstruction::FromComponent {
                lifetime: actual,
                instruction,
            } = instruction
            else {
                panic!("a Test connection result must be bound to its component lifetime");
            };
            assert!(actual.same_instance(&lifetime));
            let PluginInstruction::Update(events) = *instruction else {
                panic!("a Test connection result must deliver a plugin event");
            };
            assert_eq!(
                events,
                vec![(
                    Some(12),
                    Some(client_id),
                    Event::RemoteOperationResult(RemoteOperationResult {
                        request_id,
                        ok,
                        message: message.to_owned(),
                    })
                )]
            );
        }
        assert!(updates.is_empty());
        assert!(service.last_connections.is_none());
    }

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
