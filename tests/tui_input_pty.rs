//! Real PTY keystrokes through the probe binary: every fixture sends bytes to a terminal and reads
//! the events and screen that came back. The frontend is unix-only, so this test is too.

#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize)]
struct Fixture {
    name: String,
    #[serde(default)]
    completions: Vec<Candidate>,
    #[serde(default)]
    busy: bool,
    runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Run {
    #[serde(default)]
    draft: String,
    steps: Vec<Step>,
    events: Vec<Value>,
    #[serde(default)]
    screen: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct Candidate {
    insert: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    submit: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Step {
    Text(String),
    Timed {
        send: String,
        #[serde(default)]
        delay_ms: u64,
    },
}

impl Step {
    fn bytes(&self) -> (&str, u64) {
        match self {
            Step::Text(text) => (text, 100),
            Step::Timed { send, delay_ms } => (send, *delay_ms),
        }
    }
}

fn fixture_files() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tui_input");
    let mut files: Vec<PathBuf> = fs::read_dir(root)
        .expect("fixture directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    files.sort();
    assert!(!files.is_empty(), "at least one keystroke fixture");
    files
}

#[test]
fn pty_fixtures() {
    for path in fixture_files() {
        let fixture: Fixture = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        fs::create_dir_all(&work).unwrap();
        let history = root.path().join("history");
        let completions = root.path().join("completions.json");
        if !fixture.completions.is_empty() {
            fs::write(
                &completions,
                serde_json::to_vec_pretty(&fixture.completions).unwrap(),
            )
            .unwrap();
        }

        for (index, run) in fixture.runs.iter().enumerate() {
            let events = root.path().join(format!("events-{index}.jsonl"));
            let screen = run_probe(&fixture, run, &work, &history, &completions, &events);
            let recorded: Vec<Value> = fs::read_to_string(&events)
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str(line).expect("one JSON event per line"))
                .collect();
            assert_eq!(
                recorded, run.events,
                "{} run {index} events; screen:\n{screen}",
                fixture.name
            );
            for expected in &run.screen {
                assert!(
                    screen.contains(expected),
                    "{} run {index} screen misses {expected:?}:\n{screen}",
                    fixture.name
                );
            }
        }
    }
}

fn run_probe(
    fixture: &Fixture,
    run: &Run,
    work: &Path,
    history: &Path,
    completions: &Path,
    events: &Path,
) -> String {
    let pty = native_pty_system();
    let pair = pty
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_tui_input_probe"));
    command.arg("--events");
    command.arg(events);
    command.arg("--history");
    command.arg(history);
    command.arg("--cwd");
    command.arg(work);
    if !fixture.completions.is_empty() {
        command.arg("--completions");
        command.arg(completions);
    }
    if fixture.busy {
        command.arg("--busy");
    }
    if !run.draft.is_empty() {
        command.arg("--draft");
        command.arg(&run.draft);
    }
    command.env("TERM", "xterm-256color");
    let mut child = pair.slave.spawn_command(command).unwrap();
    drop(pair.slave);

    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut writer = pair.master.take_writer().unwrap();
    let collected = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&collected);
    let reader_thread = thread::spawn(move || {
        let mut buffer = [0u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => sink.lock().unwrap().extend_from_slice(&buffer[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });

    wait_for("the prompt", &collected, "›", Duration::from_secs(30));
    for step in &run.steps {
        let (bytes, delay) = step.bytes();
        let before = collected.lock().unwrap().len();
        writer.write_all(bytes.as_bytes()).unwrap();
        writer.flush().unwrap();
        // A draw follows every key; waiting for it keeps the next key off a busy editor.
        wait_for_growth(&collected, before + 1, Duration::from_secs(30));
        thread::sleep(Duration::from_millis(delay));
    }

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "{} exited with {status:?}", fixture.name);
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!(
                "{} did not exit; screen:\n{}",
                fixture.name,
                screen(&collected)
            );
        }
        thread::sleep(Duration::from_millis(20));
    }
    drop(writer);
    drop(pair.master);
    reader_thread.join().unwrap();
    screen(&collected)
}

fn wait_for(what: &str, screen: &Arc<Mutex<Vec<u8>>>, needle: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        if screen
            .lock()
            .unwrap()
            .windows(needle.len())
            .any(|w| w == needle.as_bytes())
        {
            return;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {what}: {:?}", screen.lock().unwrap());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_growth(screen: &Arc<Mutex<Vec<u8>>>, size: usize, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while screen.lock().unwrap().len() < size {
        if Instant::now() >= deadline {
            panic!("the editor did not redraw: {:?}", screen.lock().unwrap());
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn screen(collected: &Arc<Mutex<Vec<u8>>>) -> String {
    String::from_utf8_lossy(&collected.lock().unwrap()).into_owned()
}
