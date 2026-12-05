use std::fs;
use std::path::Path;

use freehand::storage::session_start::{self, Input, Options};
use freehand::storage::settings;
use serde_json::Value;

fn record(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join("session.json")).unwrap()).unwrap()
}

fn config(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join("config.json")).unwrap()).unwrap()
}

fn transcript(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(dir.join("transcript.json")).unwrap()).unwrap()
}

#[tokio::test]
async fn a_trusted_project_gets_its_instructions_in_the_first_input_once() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let project = fs::canonicalize(folder.path()).unwrap();
    fs::write(project.join("AGENTS.md"), "Project rules.\n").unwrap();
    settings::update(home.path(), |settings| {
        settings.insert(
            "projects".to_owned(),
            serde_json::json!({project.to_string_lossy(): "trusted"}),
        );
        Ok(())
    })
    .unwrap();

    let started = session_start::create(
        home.path(),
        Options {
            interactive: true,
            web: true,
            ..Options::new(&project)
        },
    )
    .await
    .unwrap();

    assert_eq!(
        fs::read_to_string(started.dir.join("prompt.md")).unwrap(),
        session_start::prompt(true, true)
    );
    assert_eq!(
        record(&started.dir)["project"],
        project.to_string_lossy().as_ref()
    );
    assert_eq!(config(&started.dir)["project_instructions"], true);

    let appended =
        session_start::append_first_input(home.path(), &started.dir, &Input::text("make a file"))
            .await
            .unwrap();
    assert!(appended.context);
    assert!(appended.fingerprint.bytes > 0);

    let items = transcript(&started.dir)["items"]
        .as_array()
        .unwrap()
        .clone();
    let text = items[0]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("<context>\n<environment>"), "{text}");
    assert!(text.contains("<project_instructions path="), "{text}");
    assert!(text.contains("Project rules."), "{text}");
    assert!(text.ends_with("make a file"), "{text}");

    let messages: Value =
        serde_json::from_slice(&fs::read(started.dir.join("messages.json")).unwrap()).unwrap();
    assert_eq!(messages[0]["text"], "make a file");
    assert_eq!(messages[0]["items"], 0);
}

#[tokio::test]
async fn no_project_gets_a_workspace_outside_the_session_and_an_untrusted_context() {
    let home = tempfile::tempdir().unwrap();
    let started = session_start::create(
        home.path(),
        Options {
            cwd: None,
            interactive: true,
            ..Options::default()
        },
    )
    .await
    .unwrap();

    let id = started.meta.id.as_deref().unwrap();
    let expected = fs::canonicalize(home.path().join("workspaces").join(id)).unwrap();
    assert_eq!(started.cwd, expected);
    assert!(started.cwd.is_dir());
    assert_eq!(record(&started.dir)["project"], Value::Null);
    assert_eq!(config(&started.dir)["project_instructions"], false);

    session_start::append_first_input(home.path(), &started.dir, &Input::text("scratch"))
        .await
        .unwrap();
    let items = transcript(&started.dir)["items"]
        .as_array()
        .unwrap()
        .clone();
    let text = items[0]["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("<project_instructions"), "{text}");
    assert!(text.ends_with("scratch"), "{text}");
    assert!(!started.cwd.join("transcript.json").exists());
    assert!(!started.cwd.join("config.json").exists());
}
