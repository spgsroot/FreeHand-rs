use std::fs;
use std::os::unix::fs::PermissionsExt;

use freehand::storage::{workbench_state, write_private};
use serde_json::{Value, json};

#[test]
fn native_workbench_continues_the_legacy_database() -> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let database = home.path().join("workbench.sqlite3");
    write_private(
        &database,
        include_bytes!("fixtures/legacy_profile/home/workbench.sqlite3"),
    )?;

    let state = workbench_state::read(home.path())?;
    let draft_id = "20260101-000000-abc123";
    assert_eq!(state["theme"], "dark");
    assert_eq!(state["sidebar"], "expanded");
    assert_eq!(state["codeWrap"], "on");
    assert_eq!(state["folded"], "true");
    let drafts: Value = serde_json::from_str(&state["freehand.drafts"])?;
    assert_eq!(drafts, json!({draft_id: "draft two"}));

    workbench_state::patch(home.path(), &json!({"theme": "light"}), "tab-a", 2)?;
    for (revision, draft) in [(1, "stale draft"), (5, "draft three"), (4, "stale again")] {
        workbench_state::patch(
            home.path(),
            &json!({"freehand.drafts": {draft_id: draft}}),
            "tab-b",
            revision,
        )?;
    }

    let state = workbench_state::read(home.path())?;
    assert_eq!(state["theme"], "dark");
    let drafts: Value = serde_json::from_str(&state["freehand.drafts"])?;
    assert_eq!(drafts, json!({draft_id: "draft three"}));
    assert_eq!(fs::metadata(database)?.permissions().mode() & 0o777, 0o600);
    Ok(())
}
