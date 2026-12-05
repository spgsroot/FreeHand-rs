use std::fs;
use std::path::Path;
use std::process::Command;

fn ci() -> Command {
    Command::new(env!("CARGO_BIN_EXE_ci"))
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .env("GIT_AUTHOR_NAME", "CI fixture")
        .env("GIT_COMMITTER_NAME", "CI fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn scope_writes_the_docs_only_routing_result() {
    let root = tempfile::tempdir().unwrap();
    git(root.path(), &["init"]);
    fs::write(root.path().join("README.md"), "initial\n").unwrap();
    git(root.path(), &["add", "."]);
    git(root.path(), &["commit", "-m", "initial"]);
    let base = git(root.path(), &["rev-parse", "HEAD"]);
    fs::create_dir_all(root.path().join("docs")).unwrap();
    fs::write(root.path().join("docs/releasing.md"), "docs\n").unwrap();
    git(root.path(), &["add", "."]);
    git(root.path(), &["commit", "-m", "docs"]);
    let event = root.path().join("event.json");
    fs::write(&event, format!(r#"{{"before":"{base}"}}"#)).unwrap();
    let output = root.path().join("output");
    let result = ci()
        .current_dir(root.path())
        .arg("scope")
        .env("GITHUB_EVENT_PATH", &event)
        .env("GITHUB_EVENT_NAME", "push")
        .env("GITHUB_REF", "refs/heads/main")
        .env("GITHUB_WORKFLOW", "CI")
        .env("GITHUB_OUTPUT", &output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read_to_string(output).unwrap(), "full=false\n");
}

#[test]
fn result_gate_sets_the_exit_status_and_summary() {
    let root = tempfile::tempdir().unwrap();
    let needs = serde_json::json!({
        "scope": {"result": "success", "outputs": {"full": "true"}},
        "quality": {"result": "success"},
        "native": {"result": "success"},
        "native-browser": {"result": "success"},
    });
    let summary = root.path().join("summary.md");
    let result = ci()
        .arg("result")
        .env("CI_NEEDS", needs.to_string())
        .env("GITHUB_STEP_SUMMARY", &summary)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        fs::read_to_string(&summary)
            .unwrap()
            .contains("All required checks passed.")
    );

    let mut failed = needs.clone();
    failed["native-browser"] = serde_json::json!({"result": "failure"});
    let summary = root.path().join("failed.md");
    let result = ci()
        .arg("result")
        .env("CI_NEEDS", failed.to_string())
        .env("GITHUB_STEP_SUMMARY", &summary)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(
        fs::read_to_string(summary)
            .unwrap()
            .contains("native-browser: failure")
    );
}

#[test]
fn chrome_writes_the_prepared_binary_to_the_job_environment() {
    let root = tempfile::tempdir().unwrap();
    let binary = root.path().join("Chrome/Contents/MacOS/Chrome");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::write(&binary, "fake").unwrap();
    let environment = root.path().join("env");
    let result = ci()
        .arg("chrome")
        .env("CHROME_BINARY", &binary)
        .env("RUNNER_OS", "macOS")
        .env("RUNNER_TEMP", root.path().join("runner"))
        .env("GITHUB_ENV", &environment)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        fs::read_to_string(environment)
            .unwrap()
            .starts_with("FREEHAND_CHROME=")
    );
}
