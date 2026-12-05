//! The CI gate: docs-only routing, the single required check result, and Chrome bundle preparation.
//! Kept in Rust so native CI needs no Python interpreter, pip install or uv environment.

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

pub const CHECKS: [&str; 4] = ["scope", "quality", "native", "native-browser"];
const DOCUMENTATION_FILES: [&str; 5] = [
    "LICENSE",
    "CHANGELOG.md",
    "CONTRIBUTING.md",
    "CODE_OF_CONDUCT.md",
    "SECURITY.md",
];
const DOCUMENTATION_EXTENSIONS: [&str; 7] = ["md", "png", "jpg", "jpeg", "svg", "webp", "gif"];

pub fn documentation(path: &str) -> bool {
    let mut parts = path.split('/');
    let first = parts.next().unwrap_or_default();
    if parts.next().is_none() {
        return DOCUMENTATION_FILES.contains(&first)
            || (first.starts_with("README")
                && Path::new(first).extension().is_some_and(|ext| ext == "md"));
    }
    first == "docs"
        && Path::new(path)
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
            .is_some_and(|extension| DOCUMENTATION_EXTENSIONS.contains(&extension.as_str()))
}

pub fn full_checks(
    event_name: &str,
    reference: &str,
    workflow: &str,
    event: &Value,
    changed: impl FnOnce(&str) -> Result<Vec<String>, String>,
) -> bool {
    if workflow != "CI" || !matches!(event_name, "push" | "pull_request") {
        return true;
    }
    if event_name == "push" && reference != "refs/heads/main" {
        return true;
    }
    let base = if event_name == "pull_request" {
        event
            .pointer("/pull_request/base/sha")
            .and_then(Value::as_str)
    } else {
        event.get("before").and_then(Value::as_str)
    };
    let Some(base) = base.filter(|base| valid_base(base)) else {
        return true;
    };
    match changed(base) {
        Ok(paths) => paths.is_empty() || !paths.iter().all(|path| documentation(path)),
        Err(_) => true,
    }
}

fn valid_base(base: &str) -> bool {
    base.len() == 40
        && !base.bytes().all(|byte| byte == b'0')
        && base
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn changed_files(base: &str) -> Result<Vec<String>, String> {
    // No rename detection: moving source code into docs is still a source-code deletion, not a docs-only change.
    let output = Command::new("git")
        .args([
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            base,
            "HEAD",
            "--",
        ])
        .stderr(Stdio::null())
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!("git diff failed: {}", output.status));
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect())
}

pub fn failures(needs: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    let expected: BTreeSet<&str> = CHECKS.iter().copied().collect();
    let actual: BTreeSet<&str> = needs
        .as_object()
        .map(|object| object.keys().map(String::as_str).collect())
        .unwrap_or_default();
    if actual != expected {
        errors.push("Missing or unexpected check results".to_owned());
    }
    let full = needs
        .pointer("/scope/outputs/full")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !matches!(full, "true" | "false") {
        errors.push("Change scope was not determined".to_owned());
    }
    for name in CHECKS {
        let result = needs
            .get(name)
            .and_then(|check| check.get("result"))
            .and_then(Value::as_str)
            .unwrap_or("missing");
        let allowed = if full == "false" && !matches!(name, "scope" | "quality") {
            matches!(result, "success" | "skipped")
        } else {
            result == "success"
        };
        if !allowed {
            errors.push(format!("{name}: {result}"));
        }
    }
    errors
}

pub fn scope() -> Result<(), String> {
    let event: Value = serde_json::from_str(
        &fs::read_to_string(env::var("GITHUB_EVENT_PATH").map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let full = full_checks(
        &env::var("GITHUB_EVENT_NAME").map_err(|error| error.to_string())?,
        &env::var("GITHUB_REF").map_err(|error| error.to_string())?,
        &env::var("GITHUB_WORKFLOW").map_err(|error| error.to_string())?,
        &event,
        changed_files,
    );
    append_env(
        "GITHUB_OUTPUT",
        &format!("full={}\n", if full { "true" } else { "false" }),
    )?;
    println!(
        "{}",
        if full {
            "Full checks required"
        } else {
            "Documentation-only: quick checks are sufficient"
        }
    );
    Ok(())
}

pub fn result() -> Result<bool, String> {
    let needs: Value =
        serde_json::from_str(&env::var("CI_NEEDS").map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    let errors = failures(&needs);
    let mut rows = vec![
        "## CI result".to_owned(),
        String::new(),
        "| Check | Result |".to_owned(),
        "| --- | --- |".to_owned(),
    ];
    rows.extend(CHECKS.iter().map(|name| {
        let result = needs
            .get(*name)
            .and_then(|check| check.get("result"))
            .and_then(Value::as_str)
            .unwrap_or("missing");
        format!("| {name} | {result} |")
    }));
    if needs.pointer("/scope/outputs/full").and_then(Value::as_str) == Some("false") {
        rows.push(String::new());
        rows.push("Documentation-only change: native jobs are intentionally skipped.".to_owned());
    }
    rows.push(String::new());
    rows.extend(if errors.is_empty() {
        vec!["All required checks passed.".to_owned()]
    } else {
        errors.clone()
    });
    let summary = rows.join("\n") + "\n";
    println!("{summary}");
    if let Ok(path) = env::var("GITHUB_STEP_SUMMARY") {
        append_env_path(Path::new(&path), &summary).map_err(|error| error.to_string())?;
    }
    Ok(!errors.is_empty())
}

pub fn chrome() -> Result<(), String> {
    let binary = PathBuf::from(env::var("CHROME_BINARY").map_err(|error| error.to_string())?);
    let platform = env::var("RUNNER_OS").map_err(|error| error.to_string())?;
    let temporary = PathBuf::from(env::var("RUNNER_TEMP").map_err(|error| error.to_string())?);
    let prepared =
        prepare_chrome(&binary, &platform, &temporary).map_err(|error| error.to_string())?;
    append_env(
        "GITHUB_ENV",
        &format!("FREEHAND_CHROME={}\n", prepared.display()),
    )?;
    println!("Test browser: {}", prepared.display());
    Ok(())
}

pub fn prepare_chrome(binary: &Path, platform: &str, temporary: &Path) -> io::Result<PathBuf> {
    let binary = fs::canonicalize(binary)?;
    if platform != "macOS" {
        return Ok(binary);
    }
    let parent = binary
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Chrome has no parent"))?;
    let grandparent = parent.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Chrome has no Contents directory",
        )
    })?;
    if parent.file_name().and_then(|name| name.to_str()) != Some("MacOS")
        || grandparent.file_name().and_then(|name| name.to_str()) != Some("Contents")
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Chrome must be inside Contents/MacOS on macOS",
        ));
    }
    let bundle = grandparent.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Chrome has no application bundle",
        )
    })?;
    if bundle.extension().and_then(|extension| extension.to_str()) == Some("app") {
        return Ok(binary);
    }
    // setup-chrome flattens the bundle; Chrome's renderer requires a real .app parent on macOS.
    let target = temporary.join("Chrome for Testing.app");
    copy_tree(bundle, &target)?;
    Ok(target.join(
        binary
            .strip_prefix(bundle)
            .map_err(|_| io::Error::other("Chrome is outside its bundle"))?,
    ))
}

fn copy_tree(source: &Path, target: &Path) -> io::Result<()> {
    fs::create_dir_all(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        let metadata = fs::symlink_metadata(&from)?;
        if metadata.file_type().is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(fs::read_link(&from)?, &to)?;
        } else if metadata.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn append_env(name: &str, value: &str) -> Result<(), String> {
    let path = env::var(name).map_err(|error| error.to_string())?;
    append_env_path(Path::new(&path), value).map_err(|error| error.to_string())
}

fn append_env_path(path: &Path, value: &str) -> io::Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(value.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn documentation_matches_the_existing_routing_contract() {
        for path in [
            "README.md",
            "README.zh-CN.md",
            "CONTRIBUTING.md",
            "CHANGELOG.md",
            "LICENSE",
            "docs/releasing.md",
            "docs/images/preview.png",
            "docs/中文说明.md",
        ] {
            assert!(documentation(path), "{path}");
        }
        for path in [
            "src/freehand/ui.py",
            "src/freehand/prompt.md",
            "desktop/README.md",
            ".github/workflows/ci.yml",
            "tests/test_ci.py",
            "pyproject.toml",
            "uv.lock",
            "AGENTS.md",
            "docs/script.py",
            "docs/site.js",
            "docs/package.json",
            "README.py",
            "new-file",
        ] {
            assert!(!documentation(path), "{path}");
        }
    }

    #[test]
    fn docs_only_changes_route_to_quick_checks_while_all_other_inputs_fall_back_full() {
        let event =
            json!({"before": "a".repeat(40), "pull_request": {"base": {"sha": "a".repeat(40)}}});
        assert!(!full_checks(
            "push",
            "refs/heads/main",
            "CI",
            &event,
            |_| { Ok(vec!["README.md".to_owned(), "docs/releasing.md".to_owned()]) }
        ));
        assert!(full_checks("push", "refs/heads/main", "CI", &event, |_| {
            Ok(vec![
                "README.md".to_owned(),
                "src/freehand/ui.py".to_owned(),
            ])
        }));
        assert!(full_checks(
            "push",
            "refs/heads/main",
            "CI",
            &event,
            |_| Ok(Vec::new())
        ));
        assert!(full_checks("push", "refs/heads/main", "CI", &event, |_| {
            Err("git".to_owned())
        }));
        assert!(full_checks(
            "push",
            "refs/heads/main",
            "Release checks",
            &event,
            |_| Ok(vec![])
        ));
        assert!(full_checks("push", "refs/tags/v1.0", "CI", &event, |_| Ok(
            vec![]
        )));
        assert!(full_checks(
            "push",
            "refs/heads/main",
            "CI",
            &json!({"before": "0".repeat(40)}),
            |_| { Ok(vec!["README.md".to_owned()]) }
        ));
        assert!(full_checks(
            "pull_request",
            "refs/heads/main",
            "CI",
            &json!({"pull_request": {}}),
            |_| { Ok(vec!["README.md".to_owned()]) }
        ));
    }

    fn needs(full: &str) -> Value {
        json!({
            "scope": {"result": "success", "outputs": {"full": full}},
            "quality": {"result": "success"},
            "native": {"result": "success"},
            "native-browser": {"result": "success"},
        })
    }

    #[test]
    fn result_gate_accepts_complete_runs_and_rejects_every_incomplete_check() {
        assert!(failures(&needs("true")).is_empty());
        let mut docs = needs("false");
        docs["native"] = json!({"result": "skipped"});
        docs["native-browser"] = json!({"result": "skipped"});
        assert!(failures(&docs).is_empty());
        for name in ["scope", "quality", "native", "native-browser"] {
            let mut failed = needs("true");
            failed[name] = json!({"result": "failure"});
            assert!(
                failures(&failed)
                    .iter()
                    .any(|error| error.starts_with(name)),
                "{name}"
            );
        }
        let mut missing = needs("true");
        missing.as_object_mut().unwrap().remove("native-browser");
        assert!(failures(&missing).contains(&"Missing or unexpected check results".to_owned()));
        assert!(!failures(&json!({})).is_empty());
    }

    #[test]
    fn prepare_chrome_copies_a_flattened_macos_bundle_with_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("Chrome");
        let binary = bundle.join("Contents/MacOS/Google Chrome for Testing");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::write(&binary, "fake executable").unwrap();
        let resources = bundle.join("Contents/Resources");
        fs::create_dir_all(&resources).unwrap();
        fs::write(resources.join("version"), "test version").unwrap();
        std::os::unix::fs::symlink("version", resources.join("current")).unwrap();
        let prepared = prepare_chrome(&binary, "macOS", &root.path().join("runner")).unwrap();
        assert_eq!(
            prepared.ancestors().nth(3).unwrap().file_name().unwrap(),
            "Chrome for Testing.app"
        );
        assert_eq!(fs::read_to_string(&prepared).unwrap(), "fake executable");
        assert!(
            prepared
                .ancestors()
                .nth(2)
                .unwrap()
                .join("Resources/current")
                .is_symlink()
        );
    }

    #[test]
    fn prepare_chrome_leaves_linux_and_existing_app_bundles_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("Chrome.app/Contents/MacOS/Chrome");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::write(&binary, "fake").unwrap();
        let resolved = fs::canonicalize(&binary).unwrap();
        assert_eq!(
            prepare_chrome(&binary, "macOS", &root.path().join("runner")).unwrap(),
            resolved
        );
        assert_eq!(
            prepare_chrome(&binary, "Linux", &root.path().join("runner")).unwrap(),
            resolved
        );
        assert!(!root.path().join("runner").exists());
    }
}
