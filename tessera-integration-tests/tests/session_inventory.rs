#![cfg(unix)]

use tessera_integration_tests::{TestRunner, TERMINAL_SIZE};

#[test]
fn legacy_internal_session_artifacts_stay_out_of_public_session_lists() {
    let background = TestRunner::new(TERMINAL_SIZE)
        .skip_concurrency_slot()
        .start_in_background();
    for name in [".zj-panel", ".old-app-thing", "exited"] {
        let folder = tessera_utils::consts::session_info_folder_for_session(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("session-layout.kdl"), "layout {\n    pane\n}\n").unwrap();
    }
    // Give every legacy save a row in this socket namespace. Even owned
    // internal artifacts must stay out of every public list.
    let index = tessera_utils::session_index::SessionIndex::open_default().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for name in [".zj-panel", ".old-app-thing", "exited"] {
        index.ensure_row(name, now).unwrap();
    }
    let by_mtime = tessera_utils::sessions::get_sessions_sorted_by_mtime().unwrap();
    assert!(by_mtime.contains(&background.session_name().to_owned()));
    assert!(
        !by_mtime.iter().any(|name| name.starts_with('.')),
        "{:?}",
        by_mtime
    );
    let resurrectable: Vec<String> = tessera_utils::sessions::get_resurrectable_sessions()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert!(resurrectable.contains(&"exited".to_owned()));
    assert!(
        !resurrectable.iter().any(|name| name.starts_with('.')),
        "{:?}",
        resurrectable
    );
    let names = tessera_utils::sessions::get_resurrectable_session_names();
    assert!(names.contains(&"exited".to_owned()));
    assert!(
        !names.iter().any(|name| name.starts_with('.')),
        "{:?}",
        names
    );
}
