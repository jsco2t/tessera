use kdl::KdlDocument;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

const GENERATIONS: &str = ".pane-snapshots";
const LAST_REFERENCED: &str = ".last-referenced";
const READER_GRACE: Duration = Duration::from_secs(5 * 60);

type LayoutSnapshot = (String, BTreeMap<String, String>);

/// Shared by the PTY and periodic writer under one per-session mutex.
pub(crate) struct SavedLayoutWriter {
    path: PathBuf,
    pending: Option<LayoutSnapshot>,
}

impl SavedLayoutWriter {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            pending: None,
        }
    }

    pub(crate) fn queue(&mut self, snapshot: LayoutSnapshot) {
        self.pending = Some(snapshot);
    }

    pub(crate) fn save(&mut self, snapshot: &LayoutSnapshot) -> io::Result<()> {
        write_saved_layout_with(&self.path, &snapshot.0, &snapshot.1, replace_session_file)?;
        self.pending = None;
        Ok(())
    }

    pub(crate) fn flush(&mut self) -> io::Result<bool> {
        let Some(snapshot) = &self.pending else {
            return Ok(false);
        };
        write_saved_layout_with(&self.path, &snapshot.0, &snapshot.1, replace_session_file)?;
        self.pending = None;
        Ok(true)
    }
}

pub(crate) fn replace_session_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Missing session directory"))?;
    fs::create_dir_all(directory)?;
    let mut pending = tempfile::NamedTempFile::new_in(directory)?;
    pending.write_all(contents)?;
    // Publish a complete replacement while allowing existing readers to finish.
    fs::rename(pending.into_temp_path(), path)
}

fn pane_entries(document: &mut KdlDocument, visit: &mut impl FnMut(&mut kdl::KdlEntry)) {
    for node in document.nodes_mut() {
        if let Some(entry) = node.get_mut("contents_file") {
            visit(entry);
        }
        if let Some(children) = node.children_mut() {
            pane_entries(children, visit);
        }
    }
}

fn generation_name(file: &str) -> Option<&str> {
    let (generation, _) = file
        .strip_prefix(GENERATIONS)?
        .strip_prefix('/')?
        .split_once('/')?;
    Uuid::parse_str(generation).ok()?;
    Some(generation)
}

fn mark_previous_generation(layout: &str, generations: &Path) -> io::Result<Option<String>> {
    if !layout.contains(GENERATIONS) {
        return Ok(None);
    }
    let mut document = layout.parse::<KdlDocument>().map_err(io::Error::other)?;
    let mut previous = None;
    pane_entries(&mut document, &mut |entry| {
        if let Some(generation) = entry.value().as_string().and_then(generation_name) {
            previous = Some(generation.to_owned());
        }
    });
    if let Some(previous) = &previous {
        let marker = generations.join(previous).join(LAST_REFERENCED);
        if fs::symlink_metadata(&marker).is_ok_and(|metadata| metadata.is_file()) {
            fs::OpenOptions::new()
                .write(true)
                .open(marker)?
                .set_modified(std::time::SystemTime::now())?;
        }
    }
    Ok(previous)
}

fn set_generation(
    document: &mut KdlDocument,
    generation: &str,
    contents: &BTreeMap<String, String>,
) {
    pane_entries(document, &mut |entry| {
        if let Some(name) = entry
            .value()
            .as_string()
            .filter(|name| contents.contains_key(*name))
        {
            let value = kdl::KdlValue::String(format!("{GENERATIONS}/{generation}/{name}"));
            entry.set_value_repr(value.to_string());
            entry.set_value(value);
        }
    });
}

fn prune_generations(generations: &Path, current: Option<&str>) -> io::Result<()> {
    if !fs::symlink_metadata(generations).is_ok_and(|metadata| metadata.is_dir()) {
        return Ok(());
    }
    let entries = match fs::read_dir(generations) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if !entry.file_type()?.is_dir()
            || !name
                .to_str()
                .is_some_and(|name| Some(name) != current && Uuid::parse_str(name).is_ok())
        {
            continue;
        }
        let generation = entry.path();
        let modified = fs::symlink_metadata(generation.join(LAST_REFERENCED))
            .or_else(|_| entry.metadata())?
            .modified()?;
        if modified.elapsed().is_ok_and(|age| age >= READER_GRACE) {
            fs::remove_dir_all(generation)?;
        }
    }
    Ok(())
}

fn write_saved_layout_with(
    path: &Path,
    layout: &str,
    contents: &BTreeMap<String, String>,
    publish: impl FnOnce(&Path, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    if layout.is_empty() {
        return Ok(());
    }
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing saved layout directory"))?;
    let previous = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => fs::read(path)?,
        Ok(_) => return Err(io::Error::other("The saved layout must be a regular file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    let generations = directory.join(GENERATIONS);
    if fs::symlink_metadata(&generations).is_ok_and(|metadata| !metadata.is_dir()) {
        return Err(io::Error::other(
            "Expected a directory for saved pane snapshots",
        ));
    }
    // A reader may already hold the previous layout and still be opening its files.
    // An unreadable manifest can be replaced, but it cannot justify pruning.
    let previous_generation = std::str::from_utf8(&previous)
        .ok()
        .and_then(|previous| mark_previous_generation(previous, &generations).ok());

    let mut published = None;
    if contents.is_empty() {
        if layout.as_bytes() != previous {
            publish(path, layout.as_bytes())?;
        }
    } else {
        let mut document = layout.parse::<KdlDocument>().map_err(io::Error::other)?;
        for name in contents.keys() {
            // The serialized layout uses one ordinary filename per pane.
            tessera_utils::sessions::validate_session_folder_name(name)
                .map_err(io::Error::other)?;
        }
        let unchanged = previous_generation
            .as_ref()
            .and_then(Option::as_deref)
            .filter(|generation| {
                let mut reused = document.clone();
                set_generation(&mut reused, generation, contents);
                reused.to_string().as_bytes() == previous
                    && contents.iter().all(|(name, content)| {
                        fs::read(generations.join(generation).join(name))
                            .is_ok_and(|bytes| bytes == content.as_bytes())
                    })
            });
        if let Some(generation) = unchanged {
            published = Some(generation.to_owned());
        } else {
            let generation = Uuid::new_v4().to_string();
            fs::create_dir_all(&generations)?;
            if !fs::symlink_metadata(&generations)?.is_dir() {
                return Err(io::Error::other(
                    "Expected a directory for saved pane snapshots",
                ));
            }
            let staged = generations.join(&generation);
            fs::create_dir(&staged)?;
            let result = (|| {
                fs::File::create(staged.join(LAST_REFERENCED))?;
                for (name, content) in contents {
                    fs::write(staged.join(name), content)?;
                }
                set_generation(&mut document, &generation, contents);
                // Only this replacement makes the new generation visible to readers.
                publish(path, document.to_string().as_bytes())
            })();
            if result.is_err() {
                let _ = fs::remove_dir_all(staged);
                return result;
            }
            published = Some(generation);
        }
    }
    if previous_generation.is_some() {
        prune_generations(&generations, published.as_deref()).unwrap_or_else(|error| {
            log::warn!(
                "Could not prune saved pane contents in {}: {error}",
                directory.display()
            );
        });
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn a_failed_layout_publish_keeps_the_previous_pane_contents() {
    let temporary = tempfile::tempdir().unwrap();
    let layout_path = temporary.path().join("session-layout.kdl");
    let original = "layout { pane contents_file=\"initial_contents_1\"; }";
    fs::write(&layout_path, original).unwrap();
    let original_contents = temporary.path().join("initial_contents_1");
    fs::write(&original_contents, "previous terminal output").unwrap();

    let replacement = "layout { pane name=\"updated\" contents_file=\"initial_contents_1\"; }";
    let contents = BTreeMap::from([("initial_contents_1".into(), "new terminal output".into())]);
    let result = write_saved_layout_with(&layout_path, replacement, &contents, |_, _| {
        Err(std::io::Error::other("failed to publish"))
    });

    assert!(result.is_err());
    assert_eq!(fs::read_to_string(layout_path).unwrap(), original);
    assert_eq!(
        fs::read_to_string(original_contents).unwrap(),
        "previous terminal output"
    );
}

#[cfg(test)]
#[test]
fn an_explicit_save_supersedes_the_pending_periodic_snapshot() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("session-layout.kdl");
    let mut writer = SavedLayoutWriter::new(path.clone());
    writer.queue(("layout { pane name=\"old\"; }".into(), BTreeMap::new()));
    let latest = "layout { pane contents_file=\"initial_contents_1\"; }";
    let contents = BTreeMap::from([("initial_contents_1".into(), "latest output".into())]);
    writer.save(&(latest.into(), contents)).unwrap();
    assert!(!writer.flush().unwrap());

    let mut document = fs::read_to_string(&path)
        .unwrap()
        .parse::<KdlDocument>()
        .unwrap();
    let mut pane_file = None;
    pane_entries(&mut document, &mut |entry| {
        pane_file = entry.value().as_string().map(str::to_owned);
    });
    let relative_path = pane_file.unwrap();
    assert!(generation_name(&relative_path).is_some());
    assert_eq!(
        fs::read_to_string(temporary.path().join(relative_path)).unwrap(),
        "latest output"
    );
}

#[cfg(test)]
#[test]
fn older_pane_contents_survive_the_reader_grace_and_unchanged_saves_reuse_files() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("session-layout.kdl");
    let mut writer = SavedLayoutWriter::new(path.clone());
    let snapshot = |content: &str| {
        (
            "layout { pane contents_file=\"initial_contents_1\"; }".into(),
            BTreeMap::from([("initial_contents_1".into(), content.to_owned())]),
        )
    };

    writer.save(&snapshot("original")).unwrap();
    let generations = temporary.path().join(GENERATIONS);
    let original = fs::read_dir(&generations)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    writer.save(&snapshot("updated")).unwrap();
    assert_eq!(
        fs::read_to_string(original.join("initial_contents_1")).unwrap(),
        "original"
    );
    let latest = fs::read_to_string(&path).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(original.join(LAST_REFERENCED))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    writer.save(&snapshot("updated")).unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), latest);
    assert!(!original.exists());
    assert_eq!(fs::read_dir(generations).unwrap().count(), 1);
}
