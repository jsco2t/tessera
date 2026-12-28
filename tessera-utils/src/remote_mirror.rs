use crate::data::PaneAddress;
#[cfg(windows)]
use crate::ipc::IpcReceiverWithContext;
use crate::ipc::{ClientToServerMsg, IpcReceiveError, IpcSenderWithContext, ServerToClientMsg};
use crate::pane_mirror::{
    LocalSocketConnector, MirrorAttach, MirrorConnector, MirrorEventSink, MirrorTransport,
    MirrorTransportEvent, SourceMessage, ViewerMessage, MIRROR_CONNECT_TIMEOUT,
};
use crate::remote::clean_remote_text;
use crate::ssh::{self, PeerRequest};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// Allows a full screen at the maximum mirror dimensions plus its render metadata.
const MAX_MIRROR_PACKET: usize = 16 * 1024 * 1024;
const MAX_DIAGNOSTIC_BYTES: usize = 16 * 1024;

#[derive(Debug, Default, Clone, Copy)]
pub struct RemoteMirrorConnector;

struct RemoteMirrorTransport {
    outgoing: Option<UnboundedSender<ViewerMessage>>,
}

impl MirrorTransport for RemoteMirrorTransport {
    fn send(&self, message: ViewerMessage) -> bool {
        self.outgoing
            .as_ref()
            .is_some_and(|outgoing| outgoing.send(message).is_ok())
    }

    fn close(&mut self) {
        if let Some(outgoing) = self.outgoing.take() {
            let _ = outgoing.send(ViewerMessage::Detach);
        }
    }
}

impl Drop for RemoteMirrorTransport {
    fn drop(&mut self) {
        self.close();
    }
}

impl MirrorConnector for RemoteMirrorConnector {
    fn connect(
        &self,
        address: &PaneAddress,
        attach: MirrorAttach,
        sink: MirrorEventSink,
    ) -> Box<dyn MirrorTransport> {
        let (outgoing, receiver) = unbounded_channel();
        let server_url = address
            .host
            .as_ref()
            .map(|host| host.0.clone())
            .unwrap_or_default();
        let session = address.session.clone();
        let worker_sink = sink.clone();
        let thread = std::thread::Builder::new()
            .name("ssh_pane_mirror".to_owned())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => {
                        runtime.block_on(run(&server_url, session, attach, receiver, worker_sink))
                    },
                    Err(error) => {
                        worker_sink(MirrorTransportEvent::ConnectFailed(error.to_string()))
                    },
                }
            });
        if let Err(error) = thread {
            sink(MirrorTransportEvent::ConnectFailed(error.to_string()));
        }
        Box::new(RemoteMirrorTransport {
            outgoing: Some(outgoing),
        })
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RoutingConnector;

impl MirrorConnector for RoutingConnector {
    fn connect(
        &self,
        address: &PaneAddress,
        attach: MirrorAttach,
        sink: MirrorEventSink,
    ) -> Box<dyn MirrorTransport> {
        if address.is_local() {
            LocalSocketConnector.connect(address, attach, sink)
        } else {
            RemoteMirrorConnector.connect(address, attach, sink)
        }
    }
}

async fn run(
    server_url: &str,
    session: String,
    attach: MirrorAttach,
    outgoing: UnboundedReceiver<ViewerMessage>,
    sink: MirrorEventSink,
) {
    let child = (|| {
        let alias = ssh::alias_from_url(server_url).map_err(|error| error.to_string())?;
        ssh::require_remote(alias).map_err(|error| error.to_string())?;
        ssh::validate_session(&session).map_err(|error| error.to_string())?;
        let command = ssh::ssh_command(alias, &PeerRequest::Mirror { session }, false)
            .map_err(|error| error.to_string())?;
        Command::from(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("Could not run OpenSSH: {error}"))
    })();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            sink(MirrorTransportEvent::ConnectFailed(error));
            return;
        },
    };
    let mut input = child.stdin.take().expect("piped SSH mirror input");
    let mut output = child.stdout.take().expect("piped SSH mirror output");
    let diagnostics = child.stderr.take().expect("piped SSH mirror diagnostics");
    let mut diagnostic_task = tokio::spawn(read_diagnostics(diagnostics));

    let initial = tokio::time::timeout(MIRROR_CONNECT_TIMEOUT, async {
        write_packet_async(&mut input, &ViewerMessage::Attach(attach).encode()).await?;
        read_packet_async(&mut output).await?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "SSH peer closed before opening the pane",
            )
        })
    })
    .await;

    let first = match initial {
        Ok(Ok(packet)) => SourceMessage::decode(&packet).map_err(|error| error.to_string()),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("Timed out opening the pane through SSH".to_owned()),
    };
    match first {
        Ok(message) => {
            let closed = matches!(message, SourceMessage::Closed { .. });
            sink(MirrorTransportEvent::Message(message));
            if !closed {
                tokio::select! {
                    event = read_source(output, &sink) => {
                        if let Some(event) = event { sink(event); }
                    },
                    result = write_viewer(input, outgoing) => {
                        if result.is_err() { sink(MirrorTransportEvent::Disconnected); }
                    },
                }
            }
            let _ = child.kill().await;
            diagnostic_task.abort();
        },
        Err(error) => {
            let _ = child.kill().await;
            let diagnostics = match tokio::time::timeout(
                Duration::from_millis(250),
                &mut diagnostic_task,
            )
            .await
            {
                Ok(Ok(diagnostics)) => diagnostics,
                _ => {
                    diagnostic_task.abort();
                    String::new()
                },
            };
            let diagnostic = clean_remote_text(diagnostics.trim());
            let message = if diagnostic.is_empty() {
                error
            } else {
                format!("{error}. {diagnostic}")
            };
            sink(MirrorTransportEvent::ConnectFailed(message));
        },
    }
}

async fn read_diagnostics(mut reader: impl AsyncRead + Unpin) -> String {
    // Drain stderr even after retaining the maximum amount to avoid blocking the peer.
    let mut bytes = Vec::new();
    let mut chunk = [0; 1024];
    while let Ok(count) = reader.read(&mut chunk).await {
        if count == 0 {
            break;
        }
        let keep = count.min(MAX_DIAGNOSTIC_BYTES.saturating_sub(bytes.len()));
        bytes.extend_from_slice(&chunk[..keep]);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

async fn read_source(
    mut output: impl AsyncRead + Unpin,
    sink: &MirrorEventSink,
) -> Option<MirrorTransportEvent> {
    loop {
        let packet = match read_packet_async(&mut output).await {
            Ok(Some(packet)) => packet,
            Ok(None) => return Some(MirrorTransportEvent::Disconnected),
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                return Some(MirrorTransportEvent::Disconnected);
            },
            Err(error) => return Some(MirrorTransportEvent::Unreadable(error.to_string())),
        };
        match SourceMessage::decode(&packet) {
            Ok(message) => {
                let closed = matches!(message, SourceMessage::Closed { .. });
                sink(MirrorTransportEvent::Message(message));
                if closed {
                    return None;
                }
            },
            Err(error) => return Some(MirrorTransportEvent::Unreadable(error.to_string())),
        }
    }
}

async fn write_viewer(
    mut input: impl AsyncWrite + Unpin,
    mut outgoing: UnboundedReceiver<ViewerMessage>,
) -> io::Result<()> {
    loop {
        let message = outgoing.recv().await.unwrap_or(ViewerMessage::Detach);
        let detached = matches!(message, ViewerMessage::Detach);
        let write = tokio::time::timeout(
            MIRROR_CONNECT_TIMEOUT,
            write_packet_async(&mut input, &message.encode()),
        )
        .await;
        if detached {
            return Ok(());
        }
        write
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "SSH mirror write timed out"))??;
    }
}

fn packet_size(header: [u8; 4]) -> io::Result<usize> {
    let size = u32::from_be_bytes(header) as usize;
    if !(1..=MAX_MIRROR_PACKET).contains(&size) {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid SSH mirror packet size",
        ))
    } else {
        Ok(size)
    }
}

fn packet_header(packet: &[u8]) -> io::Result<[u8; 4]> {
    let header = u32::try_from(packet.len())
        .unwrap_or(u32::MAX)
        .to_be_bytes();
    packet_size(header)?;
    Ok(header)
}

async fn read_packet_async(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0; 4];
    if reader.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..]).await?;
    let mut packet = vec![0; packet_size(header)?];
    reader.read_exact(&mut packet).await?;
    Ok(Some(packet))
}

async fn write_packet_async(
    writer: &mut (impl AsyncWrite + Unpin),
    packet: &[u8],
) -> io::Result<()> {
    writer.write_all(&packet_header(packet)?).await?;
    writer.write_all(packet).await?;
    writer.flush().await
}

fn read_packet(reader: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0; 4];
    if reader.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..])?;
    let mut packet = vec![0; packet_size(header)?];
    reader.read_exact(&mut packet)?;
    Ok(Some(packet))
}

fn write_packet(writer: &mut impl Write, packet: &[u8]) -> io::Result<()> {
    writer.write_all(&packet_header(packet)?)?;
    writer.write_all(packet)?;
    writer.flush()
}

/// Bridge the remote SSH subprocess to the ordinary authenticated user's local IPC.
pub fn serve_ssh_mirror(endpoint: &Path) -> Result<(), String> {
    bridge_mirror(endpoint, io::stdin(), io::stdout().lock()).map_err(|error| error.to_string())
}

fn bridge_mirror(
    endpoint: &Path,
    mut input: impl Read + Send + 'static,
    mut output: impl Write,
) -> io::Result<()> {
    let attach = match read_packet(&mut input)? {
        Some(packet) => match ViewerMessage::decode(&packet) {
            Ok(ViewerMessage::Attach(mut attach)) => {
                // Viewer session names are scoped to their own host.
                attach.viewer_sessions.clear();
                ViewerMessage::Attach(attach)
            },
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Expected an SSH mirror attach",
                ))
            },
        },
        None => return Ok(()),
    };
    #[cfg(windows)]
    let (socket, reply_socket) = crate::pipe_pairs::connect_pair(endpoint)?;
    #[cfg(not(windows))]
    let socket = crate::consts::ipc_connect(endpoint)?;
    let mut sender = IpcSenderWithContext::<ClientToServerMsg>::new(socket);
    #[cfg(windows)]
    let mut receiver = IpcReceiverWithContext::<ServerToClientMsg>::new(reply_socket);
    #[cfg(not(windows))]
    let mut receiver = sender.get_receiver::<ServerToClientMsg>();

    send_viewer(&mut sender, attach)?;
    std::thread::Builder::new()
        .name("ssh_mirror_input".to_owned())
        .spawn(move || loop {
            let message = match read_packet(&mut input) {
                Ok(Some(packet)) => match ViewerMessage::decode(&packet) {
                    Ok(message) => message,
                    Err(_) => ViewerMessage::Detach,
                },
                _ => ViewerMessage::Detach,
            };
            if matches!(message, ViewerMessage::Attach(_)) {
                continue;
            }
            let detached = matches!(message, ViewerMessage::Detach);
            if send_viewer(&mut sender, message).is_err() || detached {
                return;
            }
        })?;

    loop {
        match receiver.try_recv_server_msg() {
            Ok((ServerToClientMsg::PaneMirror { payload }, _)) => {
                let closed = matches!(
                    SourceMessage::decode(&payload),
                    Ok(SourceMessage::Closed { .. })
                );
                write_packet(&mut output, &payload)?;
                if closed {
                    return Ok(());
                }
            },
            Err(IpcReceiveError::Disconnected) => return Ok(()),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Unexpected SSH mirror response",
                ))
            },
        }
    }
}

fn send_viewer(
    sender: &mut IpcSenderWithContext<ClientToServerMsg>,
    message: ViewerMessage,
) -> io::Result<()> {
    sender
        .send_client_msg(ClientToServerMsg::PaneMirror {
            payload: message.encode(),
        })
        .map_err(|error| io::Error::other(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{HostId, MirrorClosedReason, PaneId};
    use crate::pane_mirror::{capabilities, MirrorInput, PANE_MIRROR_VERSION};
    use crate::pane_size::Size;

    #[test]
    fn ssh_remote_mirror_rejects_a_retired_remote_address() {
        let address = PaneAddress {
            host: Some(HostId("https://retired.invalid".to_owned())),
            session: "work".to_owned(),
            pane_id: PaneId::Terminal(1),
        };
        let (sender, events) = std::sync::mpsc::channel();
        let _transport = RoutingConnector.connect(
            &address,
            MirrorAttach::new(address.pane_id, Size::default()),
            std::sync::Arc::new(move |event| {
                let _ = sender.send(event);
            }),
        );
        let event = events.recv_timeout(MIRROR_CONNECT_TIMEOUT).unwrap();
        assert!(
            matches!(&event, MirrorTransportEvent::ConnectFailed(error) if error.contains("SSH target")),
            "{event:?}",
        );
    }

    #[tokio::test]
    async fn ssh_mirror_packets_accept_split_transport_reads_and_reject_oversize() {
        let packet = ViewerMessage::Detach.encode();
        let (mut sender, mut receiver) = tokio::io::duplex(1);
        let sent = tokio::spawn(async move {
            write_packet_async(&mut sender, &packet).await.unwrap();
        });
        let packet = read_packet_async(&mut receiver).await.unwrap().unwrap();
        assert_eq!(ViewerMessage::decode(&packet), Ok(ViewerMessage::Detach));
        sent.await.unwrap();
        assert!(read_packet_async(&mut receiver).await.unwrap().is_none());

        let oversized = ((MAX_MIRROR_PACKET + 1) as u32).to_be_bytes();
        assert_eq!(
            read_packet_async(&mut oversized.as_slice())
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[cfg(unix)]
    #[test]
    fn ssh_peer_relays_an_exact_local_mirror_and_clears_cross_host_names() {
        use interprocess::local_socket::traits::Listener;
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("mirror.sock");
        let listener = crate::consts::ipc_bind(&socket).unwrap();
        let pane = PaneId::Terminal(3);
        let size = Size { cols: 80, rows: 24 };
        let attach = MirrorAttach {
            viewer_sessions: vec!["local-only-name".to_owned()],
            ..MirrorAttach::new(pane, size)
        };
        let bytes = ViewerMessage::Input(MirrorInput::Bytes(b"hello".to_vec()));
        let mut from_ssh = Vec::new();
        for message in [
            ViewerMessage::Attach(attach.clone()),
            bytes.clone(),
            ViewerMessage::Detach,
        ] {
            write_packet(&mut from_ssh, &message.encode()).unwrap();
        }
        let server = std::thread::spawn(move || {
            let socket = listener.accept().unwrap();
            let mut reader = crate::ipc::IpcReceiverWithContext::<ClientToServerMsg>::new(socket);
            reader
                .set_read_timeout(Some(MIRROR_CONNECT_TIMEOUT))
                .unwrap();
            let mut writer = reader.get_sender::<ServerToClientMsg>();
            let received = {
                let mut name_free_attach = attach;
                name_free_attach.viewer_sessions.clear();
                [
                    ViewerMessage::Attach(name_free_attach),
                    bytes,
                    ViewerMessage::Detach,
                ]
            };
            for expected in received {
                match reader.try_recv_client_msg().unwrap().0 {
                    ClientToServerMsg::PaneMirror { payload } => {
                        assert_eq!(ViewerMessage::decode(&payload).unwrap(), expected);
                    },
                    _ => panic!("unexpected IPC request"),
                }
            }
            for message in [
                SourceMessage::Attached {
                    version: PANE_MIRROR_VERSION,
                    capabilities: capabilities(),
                    pane_size: size,
                },
                SourceMessage::closed(MirrorClosedReason::PaneClosed),
            ] {
                writer
                    .send_server_msg(ServerToClientMsg::PaneMirror {
                        payload: message.encode(),
                    })
                    .unwrap();
            }
        });
        let mut to_ssh = Vec::new();
        bridge_mirror(&socket, io::Cursor::new(from_ssh), &mut to_ssh).unwrap();
        server.join().unwrap();
        let mut replies = io::Cursor::new(to_ssh);
        let first = SourceMessage::decode(&read_packet(&mut replies).unwrap().unwrap()).unwrap();
        assert!(matches!(first, SourceMessage::Attached { pane_size, .. } if pane_size == size));
        let close = SourceMessage::decode(&read_packet(&mut replies).unwrap().unwrap()).unwrap();
        assert!(matches!(
            close,
            SourceMessage::Closed {
                reason: MirrorClosedReason::PaneClosed,
                ..
            }
        ));
    }
}
