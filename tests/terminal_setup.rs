//! An unsuccessful terminal setup must not consume a pair of PTY descriptors, as
//! `tests/test_terminal_startup_cleanup.py` checks for the Python original. A shell that cannot be
//! started fails after the PTY pair is open; the descriptors are owned values, so both close.

use std::fs;

use freehand::web::terminal::Terminal;

fn descriptors() -> usize {
    fs::read_dir("/dev/fd")
        .expect("the process descriptor table")
        .count()
}

#[test]
fn a_failed_terminal_setup_releases_both_pty_descriptors() {
    let root = tempfile::tempdir().expect("temp root");
    let missing = root.path().join("missing-shell");
    let before = descriptors();
    for _ in 0..64 {
        assert!(
            Terminal::open_with(root.path(), "owner", &missing).is_err(),
            "a missing shell must fail the setup"
        );
    }
    let after = descriptors();
    assert!(
        after <= before,
        "terminal setup leaked {} descriptors",
        after as i64 - before as i64
    );
}
