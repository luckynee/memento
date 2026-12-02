use super::*;
use std::thread;

#[test]
fn auto_gc_stamp_limits_each_project_without_spawning() {
    let temp = tempfile::tempdir().unwrap();
    assert!(auto_gc_stamp(temp.path(), "first", 100).unwrap());
    assert!(!auto_gc_stamp(temp.path(), "first", 86499).unwrap());
    assert!(auto_gc_stamp(temp.path(), "first", 86500).unwrap());
    assert!(auto_gc_stamp(temp.path(), "second", 101).unwrap());
}

#[test]
fn pending_marker_waits_and_removes_stale_state() {
    let temp = tempfile::tempdir().unwrap();
    let marker = pending_marker(temp.path(), "claude-code", "session/one");
    assert!(marker.starts_with(temp.path().join("pending")));
    assert_ne!(
        marker,
        pending_marker(temp.path(), "claude-code", "session_2fone")
    );
    write_pending_marker(&marker).unwrap();
    assert!(!wait_for_pending_marker(&marker, Duration::from_millis(120)).unwrap());
    let removal = marker.clone();
    let thread = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        fs::remove_file(removal).unwrap();
    });
    let started = Instant::now();
    assert!(wait_for_pending_marker(&marker, Duration::from_secs(2)).unwrap());
    assert!(started.elapsed() >= Duration::from_millis(100));
    thread.join().unwrap();
    fs::write(&marker, b"1").unwrap();
    assert!(wait_for_pending_marker(&marker, Duration::from_secs(1)).unwrap());
    assert!(!marker.exists());
    let first = marker.with_file_name(format!(
        "{}.1-1",
        marker.file_name().unwrap().to_string_lossy()
    ));
    let second = marker.with_file_name(format!(
        "{}.1-2",
        marker.file_name().unwrap().to_string_lossy()
    ));
    write_pending_marker(&first).unwrap();
    write_pending_marker(&second).unwrap();
    fs::remove_file(&first).unwrap();
    assert!(!wait_for_pending_marker(&marker, Duration::from_millis(10)).unwrap());
    fs::write(&first, b"1").unwrap();
    assert!(!wait_for_pending_marker(&marker, Duration::from_millis(10)).unwrap());
    assert!(!first.exists());
    fs::remove_file(&second).unwrap();
    assert!(wait_for_pending_marker(&marker, Duration::from_millis(10)).unwrap());
}
