//! Tessera logging utility functions.

use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, prelude::*, SeekFrom},
    path::Path,
    sync::{mpsc, OnceLock},
    time::SystemTime,
};

use log::LevelFilter;

use log4rs::append::rolling_file::{
    policy::compound::{
        roll::fixed_window::FixedWindowRoller, trigger::size::SizeTrigger, CompoundPolicy,
    },
    RollingFileAppender,
};
use log4rs::config::{Appender, Config, Logger, Root};
use log4rs::encode::pattern::PatternEncoder;

use crate::consts::{TESSERA_TMP_DIR, TESSERA_TMP_LOG_DIR, TESSERA_TMP_LOG_FILE};
use crate::shared::set_permissions;

const LOG_MAX_BYTES: u64 = 1024 * 1024 * 16; // 16 MiB per log
const TERMINAL_LOG_MAX_BYTES: u64 = 4 * 1024 * 1024;
const TERMINAL_LOG_STREAMS: usize = 16;
const TERMINAL_LOG_QUEUE_DEPTH: usize = 32;
const TERMINAL_LOG_RECORD_BYTES: usize = 64 * 1024;

type TerminalRecord = (i32, Vec<u8>);
static TERMINAL_LOG_QUEUE: OnceLock<Option<mpsc::SyncSender<TerminalRecord>>> = OnceLock::new();

pub fn configure_logger() {
    atomic_create_dir(&TESSERA_TMP_DIR).unwrap();
    atomic_create_dir(&TESSERA_TMP_LOG_DIR).unwrap();
    atomic_create_file(&TESSERA_TMP_LOG_FILE).unwrap();

    let trigger = SizeTrigger::new(LOG_MAX_BYTES);
    let roller = FixedWindowRoller::builder()
        .build(
            TESSERA_TMP_LOG_DIR
                .join(format!("{}.log.old.{{}}", crate::distribution::name()))
                .to_str()
                .unwrap(),
            1,
        )
        .unwrap();

    // {n} means platform dependent newline
    // module is padded to exactly 25 bytes and thread is padded to be between 10 and 15 bytes.
    let file_pattern = "{highlight({level:<6})} |{module:<25.25}| {date(%Y-%m-%d %H:%M:%S.%3f)} [{thread:<10.15}] {file}:{line}: {message} {n}";

    // default tessera appender, should be used across most of the codebase.
    let log_file = RollingFileAppender::builder()
        .encoder(Box::new(PatternEncoder::new(file_pattern)))
        .build(
            &*TESSERA_TMP_LOG_FILE,
            Box::new(CompoundPolicy::new(Box::new(trigger), Box::new(roller))),
        )
        .unwrap();

    // Set the default logging level to info and write to the application log.
    let config = Config::builder()
        .appender(Appender::builder().build("logFile", Box::new(log_file)))
        // reduce the verbosity of isahc, otherwise it logs on every failed web request
        .logger(
            Logger::builder()
                .appender("logFile")
                .build("isahc", LevelFilter::Error),
        )
        .logger(Logger::builder().build("notify", LevelFilter::Error))
        .build(Root::builder().appender("logFile").build(LevelFilter::Info))
        .unwrap();

    let _ = log4rs::init_config(config).unwrap();
}

pub fn atomic_create_file(file_name: &Path) -> io::Result<()> {
    let _ = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(file_name)?;
    set_permissions(file_name, 0o600)
}

pub fn atomic_create_dir(dir_name: &Path) -> io::Result<()> {
    let result = if let Err(e) = fs::create_dir(dir_name) {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            Ok(())
        } else {
            Err(e)
        }
    } else {
        Ok(())
    };
    if result.is_ok() {
        set_permissions(dir_name, 0o700)?;
    }
    result
}

/// Queue best-effort terminal diagnostics without waiting for filesystem I/O.
pub fn debug_to_file(message: &[u8], terminal_id: i32) -> io::Result<()> {
    let queue = TERMINAL_LOG_QUEUE
        .get_or_init(|| {
            let (send, receive) = mpsc::sync_channel::<TerminalRecord>(TERMINAL_LOG_QUEUE_DEPTH);
            std::thread::Builder::new()
                .name("terminal-debug-log".to_owned())
                .spawn(move || {
                    for (terminal_id, bytes) in receive {
                        let _ = write_terminal_log(
                            &TESSERA_TMP_LOG_DIR,
                            crate::distribution::name(),
                            terminal_id,
                            &bytes,
                            TERMINAL_LOG_MAX_BYTES,
                            TERMINAL_LOG_STREAMS,
                        );
                    }
                })
                .ok()
                .map(|_| send)
        })
        .as_ref()
        .ok_or_else(|| io::Error::other("The terminal debug log worker is unavailable"))?;
    enqueue_terminal_log(queue, terminal_id, message)
}

fn enqueue_terminal_log(
    queue: &mpsc::SyncSender<TerminalRecord>,
    terminal_id: i32,
    message: &[u8],
) -> io::Result<()> {
    let message = &message[message.len().saturating_sub(TERMINAL_LOG_RECORD_BYTES)..];
    queue
        .try_send((terminal_id, message.to_vec()))
        .map_err(|error| {
            let kind = match error {
                mpsc::TrySendError::Full(_) => io::ErrorKind::WouldBlock,
                mpsc::TrySendError::Disconnected(_) => io::ErrorKind::BrokenPipe,
            };
            io::Error::from(kind)
        })
}

/// Call from maintenance workers so existing diagnostic logs age out even
/// when debug output is turned off.
pub fn maintain_terminal_debug_logs() -> io::Result<()> {
    let directory = &*TESSERA_TMP_LOG_DIR;
    if !directory.try_exists()? {
        return Ok(());
    }
    let _lock = terminal_log_lock(directory)?;
    prune_terminal_logs(
        directory,
        crate::distribution::name(),
        TERMINAL_LOG_MAX_BYTES,
        TERMINAL_LOG_STREAMS,
        None,
    )
}

fn terminal_log_lock(directory: &Path) -> io::Result<File> {
    let path = directory.join(".terminal-debug.lock");
    let _ = regular_file(&path)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    set_permissions(&path, 0o600)?;
    lock.lock()?;
    Ok(lock)
}

fn regular_file(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata)),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a regular log file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn terminal_log_id(name: &str, prefix: &str) -> Option<i32> {
    let file = name.strip_prefix(prefix)?;
    let file = file.strip_suffix(".old").unwrap_or(file);
    let raw_id = file.strip_suffix(".log")?;
    let id: i32 = raw_id.parse().ok()?;
    (id.to_string() == raw_id).then_some(id)
}

fn prune_terminal_logs(
    directory: &Path,
    distribution: &str,
    file_limit: u64,
    stream_limit: usize,
    preserve: Option<i32>,
) -> io::Result<()> {
    let prefix = format!("{distribution}-");
    let mut streams = BTreeMap::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|name| terminal_log_id(name, &prefix))
        else {
            continue;
        };
        let metadata = entry.metadata()?;
        if metadata.is_file() {
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            streams
                .entry(id)
                .and_modify(|latest: &mut SystemTime| *latest = (*latest).max(modified))
                .or_insert(modified);
        }
    }
    if let Some(id) = preserve {
        streams.insert(id, SystemTime::now());
    }
    let mut streams = streams.into_iter().collect::<Vec<_>>();
    streams.sort_unstable_by_key(|&(id, last_used)| (preserve == Some(id), last_used, id));
    for (newest_first, (id, _)) in streams.into_iter().rev().enumerate() {
        for suffix in ["log", "log.old"] {
            let path = directory.join(format!("{prefix}{id}.{suffix}"));
            let Some(metadata) = regular_file(&path).ok().flatten() else {
                continue;
            };
            if newest_first >= stream_limit {
                fs::remove_file(path)?;
            } else if metadata.len() > file_limit {
                truncate_to_tail(directory, &path, file_limit)?;
            }
        }
    }
    Ok(())
}

fn truncate_to_tail(directory: &Path, path: &Path, file_limit: u64) -> io::Result<()> {
    let mut source = File::open(path)?;
    source.seek(SeekFrom::End(-(file_limit as i64)))?;
    let mut output = tempfile::NamedTempFile::new_in(directory)?;
    io::copy(&mut source.take(file_limit), &mut output)?;
    output.persist(path)?;
    Ok(())
}

fn write_terminal_log(
    directory: &Path,
    distribution: &str,
    terminal_id: i32,
    message: &[u8],
    file_limit: u64,
    stream_limit: usize,
) -> io::Result<()> {
    let _lock = terminal_log_lock(directory)?;
    let path = directory.join(format!("{distribution}-{terminal_id}.log"));
    let previous = directory.join(format!("{distribution}-{terminal_id}.log.old"));
    let message = &message[message.len().saturating_sub(file_limit as usize)..];
    match regular_file(&path)? {
        Some(metadata) => {
            if metadata.len().saturating_add(message.len() as u64) > file_limit {
                if regular_file(&previous)?.is_some() {
                    fs::remove_file(&previous)?;
                }
                fs::rename(&path, &previous)?;
                if metadata.len() > file_limit {
                    truncate_to_tail(directory, &previous, file_limit)?;
                }
            }
        },
        None => prune_terminal_logs(
            directory,
            distribution,
            file_limit,
            stream_limit,
            Some(terminal_id),
        )?,
    }

    let mut file = OpenOptions::new().append(true).create(true).open(&path)?;
    set_permissions(&path, 0o600)?;
    file.write_all(message)
}

#[cfg(test)]
mod terminal_log_tests {
    use super::*;

    #[test]
    fn terminal_debug_logs_roll_without_exceeding_the_per_file_limit() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        write_terminal_log(path, "test", 33, b"abcd", 4, 16).unwrap();
        write_terminal_log(path, "test", 33, b"efg", 4, 16).unwrap();
        assert_eq!(fs::read(path.join("test-33.log")).unwrap(), b"efg");
        assert_eq!(fs::read(path.join("test-33.log.old")).unwrap(), b"abcd");
        write_terminal_log(path, "test", 33, b"hijkl", 4, 16).unwrap();
        assert_eq!(fs::read(path.join("test-33.log")).unwrap(), b"ijkl");
        assert_eq!(fs::read(path.join("test-33.log.old")).unwrap(), b"efg");
    }

    #[test]
    fn terminal_debug_logging_reclaims_old_streams_and_leaves_other_files_alone() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        fs::write(path.join("test-1.log"), b"old").unwrap();
        fs::write(path.join("test-1.log.old"), b"older").unwrap();
        fs::write(path.join("test.log"), b"normal log").unwrap();
        fs::write(path.join("test-project.log"), b"unrelated").unwrap();
        write_terminal_log(path, "test", 2, b"new", 4, 1).unwrap();
        assert!(!path.join("test-1.log").exists());
        assert!(!path.join("test-1.log.old").exists());
        assert_eq!(fs::read(path.join("test-2.log")).unwrap(), b"new");
        assert_eq!(fs::read(path.join("test.log")).unwrap(), b"normal log");
        assert_eq!(
            fs::read(path.join("test-project.log")).unwrap(),
            b"unrelated"
        );
    }

    #[test]
    fn a_full_debug_queue_does_not_stall_the_terminal_producer() {
        let (queue, backlog) = std::sync::mpsc::sync_channel(1);
        enqueue_terminal_log(&queue, 1, b"already queued").unwrap();
        let (completions, finished) = std::sync::mpsc::channel();
        let producer = std::thread::spawn(move || {
            completions
                .send(enqueue_terminal_log(&queue, 1, b"overflow"))
                .unwrap();
        });
        let result = finished.recv_timeout(std::time::Duration::from_secs(1));
        drop(backlog);
        producer.join().unwrap();
        assert_eq!(
            result.unwrap().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
}
