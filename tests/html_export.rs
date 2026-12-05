//! HTML export checks: the committed legacy profile plus synthetic journals for unsafe content,
//! media, the output cap, rewinds and context notes. No model API or real profile is involved.

use std::fs;
use std::path::{Path, PathBuf};

use freehand::storage::html_export::export_html;
use serde_json::{Value, json};

fn put(path: &Path, value: &Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, format!("{value}\n")).unwrap();
}

fn session(root: &Path, id: &str, record: Value) -> PathBuf {
    let dir = root.join(id);
    fs::create_dir_all(&dir).unwrap();
    put(&dir.join("session.json"), &record);
    dir
}

fn journal(dir: &Path, events: &[Value]) {
    let body: Vec<String> = events.iter().map(Value::to_string).collect();
    fs::create_dir_all(dir.join("log")).unwrap();
    fs::write(
        dir.join("log").join("journal.jsonl"),
        body.join("\n") + "\n",
    )
    .unwrap();
}

fn legacy_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/legacy_profile/home/sessions/20260101-000000-abc123")
}

#[test]
fn legacy_profile_exports_as_one_standalone_file() {
    let page = export_html(&legacy_dir()).unwrap();
    assert!(page.starts_with(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">"
    ));
    assert!(page.contains("<title>Create the fixture note. · Freehand</title>"));
    assert!(page.contains("<h1>Create the fixture note.</h1>"));
    assert!(page.contains(
        "<div class=\"meta\">fixture-model · high · /fixture/project · started 2026-01-01 00:00</div>"
    ));
    for chip in [
        "<div class=\"stat\"><b>2</b>Model calls</div>",
        "<div class=\"stat\"><b>1</b>Tool calls</div>",
        "<div class=\"stat\"><b>2,001</b>Input tokens</div>",
        "<div class=\"stat\"><b>90%</b>Cached</div>",
        "<div class=\"stat\"><b>100</b>Output tokens</div>",
        "<div class=\"stat\"><b>unknown</b>Cost</div>",
        "<div class=\"stat\"><b>0</b>Context edits</div>",
    ] {
        assert!(page.contains(chip), "missing {chip}");
    }
    assert!(page.contains(
        "<details class=\"tool \"><summary><span class=\"dot\">●</span>\
<span class=\"name\">Bash</span><span class=\"arg\">printf &#x27;hello from legacy fixture\\n&#x27; &gt; \
note.txt</span><span class=\"side\">exit 0 · 0.1s</span></summary>"
    ));
    assert!(page.contains(
        "<pre class=\"out\"><code>$ printf &#x27;hello from legacy fixture\\n&#x27; &gt; note.txt</code></pre>"
    ));
    assert!(page.contains("<div class=\"entry reply\"><p>Recorded the note.</p>\n</div>"));
    assert!(page.contains("<footer>Exported from Freehand 0.1.2 on 2026-"));
    assert!(page.contains("· session 20260101-000000-abc123</footer>"));
    // Offline and inert: the fixture's API base is not linked, and no script is emitted.
    assert!(!page.contains("http://127.0.0.1:18080"));
    assert!(!page.contains("<script"));
    assert!(!page.contains("<link "));

    let root = tempfile::tempdir().unwrap();
    let output = root.path().join("legacy.html");
    fs::write(&output, &page).unwrap();
    assert_eq!(fs::metadata(&output).unwrap().len(), page.len() as u64);
}

#[test]
fn unsafe_html_stays_text_and_replies_render_markdown() {
    let home = tempfile::tempdir().unwrap();
    let dir = session(home.path(), "unsafe", json!({"cwd": "/work"}));
    journal(
        &dir,
        &[
            json!({"kind": "user", "text": concat!(
                "<context>\nenv\n</context>\n\n",
                "what is <here>? <script>alert('x')</script>"
            )}),
            json!({"kind": "assistant",
                   "text": "All **good** and <script>alert(1)</script> and [x](javascript:alert(1))"}),
        ],
    );
    let page = export_html(&dir).unwrap();
    assert!(page.contains(
        "<div class=\"you\">what is &lt;here&gt;? &lt;script&gt;alert(&#x27;x&#x27;)&lt;/script&gt;</div>"
    ));
    assert!(page.contains("<strong>good</strong>"));
    assert!(page.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(
        !page.contains("env\n"),
        "the context block is not a message"
    );
    assert!(!page.contains("<script"));
    assert!(!page.contains("href=\"javascript:"));
    assert!(!page.contains("[x](javascript"));
}

#[test]
fn bash_output_is_capped_and_only_supported_images_are_embedded() {
    let home = tempfile::tempdir().unwrap();
    let dir = session(home.path(), "media", json!({"cwd": home.path()}));
    let images = dir.join("images");
    fs::create_dir_all(&images).unwrap();
    fs::write(images.join("0001.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    fs::write(images.join("0002.txt"), b"not an image").unwrap();
    let output = dir.join("log").join("outputs").join("t001.txt");
    fs::create_dir_all(output.parent().unwrap()).unwrap();
    let lines: Vec<String> = (0..1000).map(|line| format!("line {line}")).collect();
    fs::write(&output, format!("$ echo many\n{}\n", lines.join("\n"))).unwrap();
    let picture = images.join("0001.png");
    journal(
        &dir,
        &[
            json!({"kind": "user", "text": "look", "images": 2}),
            json!({"kind": "tool_call", "tool": "bash", "args": json!({"command": "echo many"}).to_string()}),
            json!({"kind": "tool_result", "tool": "bash", "exit_code": 1, "killed": false,
                   "duration_s": 0.5, "output": output.to_string_lossy()}),
            json!({"kind": "tool_call", "tool": "view_image", "args": {"path": picture.to_string_lossy()}}),
            json!({"kind": "tool_result", "tool": "view_image", "path": picture.to_string_lossy(), "ok": true}),
        ],
    );
    let page = export_html(&dir).unwrap();
    assert!(page.contains("… 600 lines …"));
    assert!(page.contains("line 0\nline 1"));
    assert!(page.contains("line 999"));
    assert!(!page.contains("line 500\n"));
    assert!(page.contains("<span class=\"side\">exit 1 · 0.5s</span>"));
    assert!(page.contains("class=\"tool bad\""));
    assert_eq!(page.matches("<img class=\"att\"").count(), 2);
    assert!(page.contains("alt=\"0001.png\" src=\"data:image/png;base64,"));
    assert!(!page.contains("0002.txt"));
    assert!(page.contains("<span class=\"arg\">media/images/0001.png</span>"));
}

#[test]
fn a_rewind_removes_what_came_after_and_keeps_the_rest_in_order() {
    let home = tempfile::tempdir().unwrap();
    let dir = session(home.path(), "rewind", json!({"cwd": "/work"}));
    journal(
        &dir,
        &[
            json!({"kind": "user", "text": "First question"}),
            json!({"kind": "assistant", "text": "answer one"}),
            json!({"kind": "user", "text": "Second question"}),
            json!({"kind": "assistant", "text": "answer two"}),
            json!({"kind": "rewind", "users": 1}),
            json!({"kind": "user", "text": "Third question"}),
            json!({"kind": "assistant", "text": "answer three"}),
        ],
    );
    let page = export_html(&dir).unwrap();
    for kept in [
        "First question",
        "answer one",
        "Third question",
        "answer three",
    ] {
        assert!(page.contains(kept), "missing {kept}");
    }
    for taken in ["Second question", "<p>answer two</p>"] {
        assert!(!page.contains(taken), "rewind kept {taken}");
    }
    let order: Vec<usize> = [
        "First question",
        "answer one",
        "Third question",
        "answer three",
    ]
    .iter()
    .map(|text| page.find(text).unwrap())
    .collect();
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn patches_show_relative_paths_and_context_notes_keep_their_counts() {
    let home = tempfile::tempdir().unwrap();
    let cwd = home.path().join("project");
    let dir = session(home.path(), "notes", json!({"cwd": cwd}));
    let patch = format!(
        "*** Begin Patch\n*** Update File: {}/src/a.rs\n+new line\n-old line\n@@ fn x\n context\n\
*** Add File: /outside/b.rs\n+add line\n*** End Patch",
        cwd.display()
    );
    journal(
        &dir,
        &[
            json!({"kind": "tool_call", "tool": "apply_patch", "args": json!({"patch": patch}).to_string()}),
            json!({"kind": "tool_result", "tool": "apply_patch", "ok": true}),
            json!({"kind": "transcript_edit", "when": "between turns", "items_before": 9, "items_after": 3,
                   "tokens_before": 48200, "tokens_after_est": 9600, "images_before": 0, "images_after": 2}),
            json!({"kind": "compaction", "tokens_before": 2001, "estimated_tokens_after": 100}),
            json!({"kind": "compaction_failed", "error": "summary failed"}),
            json!({"kind": "interrupt"}),
            json!({"kind": "refusal"}),
        ],
    );
    let page = export_html(&dir).unwrap();
    assert!(page.contains("<span class=\"arg\">src/a.rs, /outside/b.rs</span>"));
    assert!(page.contains("<span class=\"side\">+2 −1</span>"));
    assert!(page.contains("<div class=\"d\">-old line</div>"));
    assert!(page.contains(
        "<div class=\"note\">✂ You edited the context: 48.2K → ≈9.6K tokens (-80%) · \
+2 images</div>"
    ));
    assert!(page.contains(
        "<div class=\"note\">Context compacted: 2,001 → ~100 tokens; original transcript archived</div>"
    ));
    assert!(page.contains("<div class=\"note\">Context compaction skipped: summary failed</div>"));
    assert!(page.contains("<div class=\"note\">Interrupted</div>"));
    assert!(page.contains("<div class=\"note\">The model declined to continue</div>"));
}

#[test]
fn truncated_replies_are_restored_and_cut_finishes_are_marked() {
    let home = tempfile::tempdir().unwrap();
    let dir = session(home.path(), "cuts", json!({"cwd": "/work"}));
    let cut = "很长的回答。".repeat(700);
    let cut: String = cut.chars().take(4000).collect();
    let whole = format!("{cut}尾");
    journal(
        &dir,
        &[
            json!({"kind": "assistant", "text": cut}),
            json!({"kind": "tool_call", "tool": "finish", "args": "{\"summary\": \"".to_owned() + &"y".repeat(5000)}),
        ],
    );
    put(
        &dir.join("transcript.json"),
        &json!({"items": [{"role": "assistant", "content": [{"text": whole}]}]}),
    );
    let page = export_html(&dir).unwrap();
    assert!(page.contains(&whole));
    assert!(
        page.contains("<p class=\"note\">… the rest of this reply was not kept in the log</p>")
    );
}
