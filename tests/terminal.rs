//! Offline checks for the ported integrated terminal: a fixture shell in a real PTY, its session,
//! environment and window, character-based cursors, exit reporting and group teardown. No real
//! user shell or profile runs; the fixture is a small `/bin/sh` script.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use freehand::web::terminal::{Error, MAX_INPUT_BYTES, Terminal};

const WAIT: Duration = Duration::from_secs(5);

struct Fixture {
    #[allow(dead_code)]
    root: tempfile::TempDir,
    work: PathBuf,
    script: PathBuf,
    winch_log: PathBuf,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().expect("temp root");
    let work = root.path().join("work");
    fs::create_dir_all(&work).expect("work folder");
    let winch_log = root.path().join("winch.log");
    let script = root.path().join("fixture-shell");
    let body = format!(
        r#"#!/bin/sh
stty -echo 2>/dev/null
trap 'trapped=1; printf "winch %s\n" "$(stty size)" >> "{log}"' WINCH
trap 'trapped=1; printf "interrupted\n"' INT
printf 'env TERM=%s COLORTERM=%s cwd=%s\n' "$TERM" "$COLORTERM" "$PWD"
printf 'fixture ready\n'
while :; do
  trapped=
  if ! IFS= read -r line; then
    # A trapped signal can interrupt read rather than restart it (notably in dash).
    [ -n "$trapped" ] && continue
    break
  fi
  case "$line" in
    exit) exit 0 ;;
    size) stty size ;;
    spawn) sleep 300 & printf 'child=%s\n' "$!" ;;
    hold) /bin/sh -c 'trap "exit 130" INT; printf "foreground ready\n"; exec sleep 300' ;;
    *) printf 'echo:%s\n' "$line" ;;
  esac
done
"#,
        log = winch_log.display()
    );
    fs::write(&script, body).expect("fixture script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("executable fixture");
    Fixture {
        root,
        work,
        script,
        winch_log,
    }
}

fn output_until(terminal: &Terminal, needle: &str, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        let snapshot = terminal.read(0);
        if snapshot.output.contains(needle) {
            return snapshot.output;
        }
        assert!(
            snapshot.exit.is_none(),
            "terminal exited ({:?}) before {needle:?}; output:\n{}",
            snapshot.exit,
            snapshot.output
        );
        assert!(
            Instant::now() < deadline,
            "expected {needle:?}; output:\n{}",
            snapshot.output
        );
        sleep(Duration::from_millis(20));
    }
}

fn file_until(path: &Path, needle: &str, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        let text = fs::read_to_string(path).unwrap_or_default();
        if text.contains(needle) {
            return text;
        }
        assert!(Instant::now() < deadline, "expected {needle:?} in {text:?}");
        sleep(Duration::from_millis(20));
    }
}

fn process_exists(pid: u32) -> bool {
    if unsafe { libc::kill(pid as libc::pid_t, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn gone(pid: u32, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while process_exists(pid) {
        assert!(Instant::now() < deadline, "process {pid} still exists");
        sleep(Duration::from_millis(20));
    }
}

fn value_after<'a>(text: &'a str, prefix: &str) -> &'a str {
    text.lines()
        .find_map(|line| line.strip_prefix(prefix))
        .unwrap_or_else(|| panic!("no {prefix:?} line in {text:?}"))
        .trim()
}

#[test]
fn a_fixture_shell_runs_in_a_session_with_the_web_environment() {
    let fixture = fixture();
    let terminal =
        Terminal::open_with(&fixture.work, "owner-a", &fixture.script).expect("open terminal");
    assert_eq!(terminal.owner(), "owner-a");
    assert_eq!(terminal.id().len(), 32);
    assert!(terminal.id().bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(terminal.cwd(), fixture.work.to_string_lossy());
    assert!(terminal.running());
    assert_eq!(terminal.name(), "");

    let output = output_until(&terminal, "fixture ready", WAIT);
    assert!(output.contains("TERM=xterm-256color"), "{output}");
    assert!(output.contains("COLORTERM=truecolor"), "{output}");
    let resolved = fs::canonicalize(&fixture.work).expect("resolve work folder");
    assert!(
        output.contains(&format!("cwd={}", resolved.display())),
        "{output}"
    );

    // `stty size` only answers when fd 0 is the session's controlling terminal.
    terminal.write("size\r").expect("write");
    output_until(&terminal, " 100", WAIT);

    terminal.set_name("build");
    let snapshot = terminal.read(0);
    assert_eq!(snapshot.owner, "owner-a");
    assert_eq!(snapshot.name, "build");
    assert_eq!(snapshot.exit, None);
    assert_eq!(snapshot.cursor, snapshot.output.chars().count());
    assert!(!snapshot.reset);

    let tail = terminal.read(snapshot.cursor);
    assert_eq!((tail.output.as_str(), tail.reset), ("", false));
    let last = terminal.read(snapshot.cursor - 1);
    assert_eq!((last.output.chars().count(), last.reset), (1, false));

    terminal.write("echo:hello\r").expect("write");
    output_until(&terminal, "echo:echo:hello", WAIT);
}

#[test]
fn resizing_changes_the_window_and_signals_the_foreground_group() {
    let fixture = fixture();
    let terminal =
        Terminal::open_with(&fixture.work, "owner-b", &fixture.script).expect("open terminal");
    output_until(&terminal, "fixture ready", WAIT);

    terminal.resize(40, 120).expect("resize");
    file_until(&fixture.winch_log, "winch 40 120", WAIT);

    // `terminals.py` clamps the window to at least 2 rows by 10 columns.
    terminal.resize(0, 1).expect("clamped resize");
    file_until(&fixture.winch_log, "winch 2 10", WAIT);
}

#[test]
fn a_normal_exit_is_reported_and_the_child_is_reaped() {
    let fixture = fixture();
    let terminal =
        Terminal::open_with(&fixture.work, "owner-c", &fixture.script).expect("open terminal");
    output_until(&terminal, "fixture ready", WAIT);
    let pid = terminal.pid();

    terminal.write("exit\r").expect("write");
    let deadline = Instant::now() + WAIT;
    loop {
        let snapshot = terminal.read(0);
        if let Some(code) = snapshot.exit {
            assert_eq!(code, 0);
            break;
        }
        assert!(Instant::now() < deadline, "the terminal did not exit");
        sleep(Duration::from_millis(20));
    }
    gone(pid, WAIT);
    assert!(!terminal.running());
    assert!(matches!(terminal.write("x"), Err(Error::Exited)));
}

#[test]
fn closing_hangs_up_the_whole_process_group() {
    let fixture = fixture();
    let terminal =
        Terminal::open_with(&fixture.work, "owner-d", &fixture.script).expect("open terminal");
    output_until(&terminal, "fixture ready", WAIT);
    let shell = terminal.pid();
    terminal.write("spawn\r").expect("write");
    let output = output_until(&terminal, "child=", WAIT);
    let child: u32 = value_after(&output, "child=").parse().expect("child pid");

    terminal.close();
    assert!(terminal.read(0).exit.is_some());
    gone(shell, WAIT);
    gone(child, WAIT);
    assert!(matches!(terminal.write("x"), Err(Error::Exited)));
}

#[test]
fn input_is_limited_to_64_kb() {
    let fixture = fixture();
    let terminal =
        Terminal::open_with(&fixture.work, "owner-e", &fixture.script).expect("open terminal");
    output_until(&terminal, "fixture ready", WAIT);
    let paste = "x".repeat(MAX_INPUT_BYTES + 1);
    assert!(matches!(terminal.write(&paste), Err(Error::TooLarge)));
}

#[test]
fn an_interrupt_reaches_the_foreground_process_group() {
    let fixture = fixture();
    let terminal =
        Terminal::open_with(&fixture.work, "owner-g", &fixture.script).expect("open terminal");
    output_until(&terminal, "fixture ready", WAIT);

    terminal.write("hold\r").expect("start foreground command");
    output_until(&terminal, "foreground ready", WAIT);
    terminal.write("\x03").expect("interrupt");
    output_until(&terminal, "interrupted", WAIT);
    terminal.write("after\r").expect("write");
    output_until(&terminal, "echo:after", WAIT);
}

#[test]
fn a_character_costs_one_cursor_position_not_its_bytes() {
    let fixture = fixture();
    let terminal =
        Terminal::open_with(&fixture.work, "owner-f", &fixture.script).expect("open terminal");
    output_until(&terminal, "fixture ready", WAIT);
    let before = terminal.read(0).cursor;

    terminal.write("π\r").expect("write");
    output_until(&terminal, "echo:π", WAIT);
    let snapshot = terminal.read(before);
    assert_eq!(snapshot.output, "echo:π\r\n");
    assert_eq!(snapshot.cursor - before, "echo:π\r\n".chars().count());
    assert!(snapshot.output.len() > snapshot.cursor - before);
    assert_eq!(terminal.read(snapshot.cursor - 1).output, "\n");
}
