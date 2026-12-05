use std::fs;
use std::process::Command;

#[test]
fn skills_keep_project_entries_out_until_the_folder_is_trusted() {
    let profile = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let cwd = folder.path().canonicalize().unwrap();
    let run = || {
        let output = Command::new(env!("CARGO_BIN_EXE_freehand"))
            .env("FREEHAND_HOME", profile.path())
            .current_dir(&cwd)
            .arg("skills")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    for (parent, name) in [
        (profile.path().join("skills"), "personal"),
        (cwd.join(".agents/skills"), "project"),
    ] {
        let skill = parent.join(name);
        fs::create_dir_all(&skill).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Help with {name}.\n---\n"),
        )
        .unwrap();
    }
    let before = run();
    assert!(before.contains("personal  Help with personal."));
    assert!(!before.contains("project  Help with project."));
    assert!(before.contains("This folder is not trusted"));
    fs::write(
        profile.path().join("config.json"),
        serde_json::json!({"projects": {cwd.to_str().unwrap(): "trusted"}}).to_string(),
    )
    .unwrap();
    let after = run();
    assert!(after.contains("personal  Help with personal."));
    assert!(after.contains("project  Help with project."));
    assert!(!after.contains("This folder is not trusted"));
}
