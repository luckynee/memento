use crate::cross_harness::cursors::save_atomic;
use crate::cross_harness::install::install;
use crate::cross_harness::{Harness, InstallArgs};
use serde_json::Value;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::{fs, thread};
#[cfg(unix)]
#[test]
fn install_preserves_modes_and_locks_concurrent_merges() {
    use std::sync::{Arc, Barrier};

    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join(".codex");
    fs::create_dir(&directory).unwrap();
    let path = directory.join("hooks.json");
    fs::write(&path, br#"{"other":true}"#).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    let barrier = Arc::new(Barrier::new(3));
    let mut threads = Vec::new();
    for executable in ["/bin/first", "/bin/second"] {
        let home = temp.path().to_path_buf();
        let barrier = barrier.clone();
        threads.push(thread::spawn(move || {
            let args = InstallArgs {
                harness: Harness::Codex,
                project: None,
                user: true,
                dry_run: false,
                subagent_memory: None,
            };
            barrier.wait();
            install(&args, &home, Path::new(executable)).unwrap();
        }));
    }
    barrier.wait();
    for thread in threads {
        thread.join().unwrap();
    }
    let value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let handlers = value["hooks"]["Stop"].as_array().unwrap();
    assert_eq!(handlers.len(), 2);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(
        fs::metadata(path.with_extension("json.bak"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o640
    );
    let new = directory.join("new.json");
    save_atomic(&new, b"{}").unwrap();
    assert_eq!(
        fs::metadata(new).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
