//! Exercise the layout/download boundary without Internet access or a plugin cache.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tessera_utils::data::LayoutInfo;
use tessera_utils::input::config::{Config, ConfigError};
use tessera_utils::input::layout::{Layout, Run};

struct HttpFixture {
    url: String,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl HttpFixture {
    fn new(responses: Vec<Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/layout.kdl", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let worker = thread::spawn(move || {
            for response in responses {
                let deadline = Instant::now() + Duration::from_secs(10);
                let mut stream = loop {
                    if stopped.load(Ordering::Acquire) {
                        return;
                    }
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(Instant::now() < deadline, "layout request never arrived");
                            thread::sleep(Duration::from_millis(1));
                        },
                        Err(error) => panic!("accept layout request: {error}"),
                    }
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                    let read = stream.read(&mut buffer).unwrap();
                    assert_ne!(read, 0, "incomplete HTTP request");
                    request.extend_from_slice(&buffer[..read]);
                    assert!(request.len() < 16 * 1024);
                }
                assert!(request.starts_with(b"GET /"));
                stream.write_all(&response).unwrap();
            }
        });
        Self {
            url,
            stop,
            worker: Some(worker),
        }
    }
}

impl Drop for HttpFixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

fn response(body: &[u8]) -> Vec<u8> {
    let mut result = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    result.extend_from_slice(body);
    result
}

#[test]
fn url_layout_follows_redirects_and_decodes_a_large_chunked_unicode_body() {
    let body = format!("// {}\nlayout {{ pane; }}", "界".repeat(30_000));
    let mut chunked =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
    // Deliberately split UTF-8 characters across HTTP chunks.
    for chunk in body.as_bytes().chunks(1001) {
        chunked.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        chunked.extend_from_slice(chunk);
        chunked.extend_from_slice(b"\r\n");
    }
    chunked.extend_from_slice(b"0\r\n\r\n");
    let server = HttpFixture::new(vec![
        b"HTTP/1.1 302 Found\r\nLocation: /redirected.kdl\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        chunked,
    ]);
    assert_eq!(Layout::stringified_from_url(&server.url).unwrap(), body);
}

#[test]
fn url_layout_merges_configuration_prunes_retired_chrome_and_suspends_commands() {
    let body = br#"
        mouse_mode false
        layout {
            tab name="downloaded" {
                pane { plugin location="tessera:compact-bar"; }
                pane command="echo" { args "hello"; }
            }
        }
    "#;
    let server = HttpFixture::new(vec![response(body)]);
    let mut base = Config::default();
    base.options.scroll_buffer_size = Some(4321);
    let (layout, config) = Layout::from_url(&server.url, base).unwrap();
    assert_eq!(config.options.mouse_mode, Some(false));
    assert_eq!(config.options.scroll_buffer_size, Some(4321));
    assert_eq!(layout.tabs[0].0.as_deref(), Some("downloaded"));
    let panes = &layout.tabs[0].1.children;
    assert_eq!(
        panes.len(),
        1,
        "retired chrome must not replace the command"
    );
    let Some(Run::Command(command)) = &panes[0].run else {
        panic!("downloaded command is preserved");
    };
    assert_eq!(command.command.to_str(), Some("echo"));
    assert_eq!(command.args, ["hello"]);
    assert!(command.hold_on_start, "URL commands require confirmation");
}

#[test]
fn url_layout_info_suspends_commands_in_the_default_template() {
    let body = br#"layout { pane command="echo" { args "template"; }; }"#;
    let server = HttpFixture::new(vec![response(body)]);
    let (layout, _) = Layout::from_layout_info_with_config(
        &None,
        &LayoutInfo::Url(server.url.clone()),
        Some(Config::default()),
    )
    .unwrap();
    let panes = &layout.template.unwrap().0.children;
    let Some(Run::Command(command)) = &panes[0].run else {
        panic!("URL template command is preserved");
    };
    assert!(command.hold_on_start);
}

#[test]
fn url_layout_reports_invalid_utf8_as_a_download_error() {
    let server = HttpFixture::new(vec![response(&[0xff, 0xfe])]);
    assert!(matches!(
        Layout::from_url(&server.url, Config::default()),
        Err(ConfigError::DownloadError(_))
    ));
}

#[test]
fn url_layout_reports_an_interrupted_response_as_a_download_error() {
    let server = HttpFixture::new(vec![
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort".to_vec(),
    ]);
    assert!(matches!(
        Layout::from_url(&server.url, Config::default()),
        Err(ConfigError::DownloadError(_))
    ));
}

#[test]
fn url_layout_reports_an_exaggerated_content_length_as_a_download_error() {
    let server = HttpFixture::new(vec![
        b"HTTP/1.1 200 OK\r\nContent-Length: 9223372036854775807\r\nConnection: close\r\n\r\nshort"
            .to_vec(),
    ]);
    assert!(matches!(
        Layout::from_url(&server.url, Config::default()),
        Err(ConfigError::DownloadError(_))
    ));
}

#[test]
fn url_layout_parse_failure_preserves_the_source_url() {
    let server = HttpFixture::new(vec![response(b"layout { unknown_property; }")]);
    let error = Layout::from_url(&server.url, Config::default()).unwrap_err();
    assert!(!matches!(error, ConfigError::DownloadError(_)));
    assert!(format!("{error:?}").contains(&server.url));
}
