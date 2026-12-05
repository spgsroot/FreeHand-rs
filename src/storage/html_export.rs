//! A session as one self-contained HTML page: the Rust port of `export.export_html`.
//!
//! The page is built from the typed replay (`history::timeline`), so rewinds and restored legacy
//! cuts are already applied. Attached and viewed images are embedded as data URLs, which keeps the
//! document readable offline. Replies are Markdown rendered in Rust with raw HTML escaped, the
//! configuration Python's `MarkdownIt("commonmark", html=False)` uses. No JavaScript is emitted:
//! tool output folds through the browser's native `<details>`.
//!
//! One deliberate difference: a link whose URL Python's MarkdownIt rejects renders its text rather
//! than its source. Both are inert; the URL never reaches an attribute here either.

use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::Local;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd, html};
use serde_json::{Map, Value};

use super::history::{Args, Entry, Tool};
use super::sessions;

/// The cap `export_html` puts on the lines one command's output may take.
pub const MAX_OUTPUT_LINES: usize = 400;

const CSS: &str = r#"
:root { --bg:#ffffff; --fg:#1f2328; --dim:#6e7781; --card:#f6f8fa; --line:#d8dee4; --accent:#0e8a7e; --ok:#1a7f37;
  --err:#cf222e; --add:#dafbe1; --del:#ffebe9; --code:#eff1f3; --you:#eef6f5; }
@media (prefers-color-scheme: dark) { :root { --bg:#0d1117; --fg:#e6edf3; --dim:#8b949e; --card:#161b22; --line:#30363d;
  --accent:#4fd1c5; --ok:#4eba65; --err:#ff6b6b; --add:#12301d; --del:#3d1a20; --code:#1f242c; --you:#122624; } }
* { box-sizing:border-box; }
body { margin:0; background:var(--bg); color:var(--fg); font:15px/1.6 -apple-system,BlinkMacSystemFont,"Segoe UI",
  Helvetica,Arial,sans-serif; }
main { max-width:880px; margin:0 auto; padding:40px 20px 80px; }
header h1 { font-size:24px; line-height:1.3; margin:0 0 8px; }
.meta { color:var(--dim); font-size:13px; }
.stats { display:flex; flex-wrap:wrap; gap:8px; margin:16px 0 32px; }
.stat { background:var(--card); border:1px solid var(--line); border-radius:8px; padding:6px 12px; font-size:13px; }
.stat b { display:block; font-size:16px; }
.entry { margin:18px 0; }
.you { background:var(--you); border-left:3px solid var(--accent); border-radius:6px; padding:10px 14px;
  white-space:pre-wrap; overflow-wrap:anywhere; }
.label { font-size:12px; color:var(--dim); text-transform:uppercase; letter-spacing:.04em; margin-bottom:4px; }
.reply > :first-child { margin-top:0; } .reply > :last-child { margin-bottom:0; }
.reply pre, pre.out { background:var(--code); border-radius:6px; padding:10px 12px; overflow-x:auto; font-size:13px;
  line-height:1.45; }
code { font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace; font-size:.92em; }
.reply :not(pre) > code { background:var(--code); padding:1px 5px; border-radius:4px; }
.reply table { border-collapse:collapse; } .reply td, .reply th { border:1px solid var(--line); padding:4px 10px; }
details.tool { border:1px solid var(--line); border-radius:8px; background:var(--card); }
details.tool > summary { cursor:pointer; padding:8px 12px; list-style:none; display:flex; gap:8px; align-items:baseline;
  font-size:14px; }
details.tool > summary::-webkit-details-marker { display:none; }
details.tool[open] > summary { border-bottom:1px solid var(--line); }
.dot { color:var(--ok); } .bad .dot { color:var(--err); }
.name { font-weight:600; } .arg { font-family:ui-monospace,Menlo,monospace; font-size:13px; overflow:hidden;
  text-overflow:ellipsis; white-space:nowrap; flex:1; min-width:0; }
  .side { color:var(--dim); font-size:12px; white-space:nowrap; }
details.tool .body { padding:4px 12px 12px; }
pre.out { margin:8px 0 0; white-space:pre-wrap; overflow-wrap:anywhere; }
.diff { font-family:ui-monospace,Menlo,monospace; font-size:13px; line-height:1.45; overflow-x:auto; margin-top:8px; }
.diff div { white-space:pre; padding:0 8px; } .diff .a { background:var(--add); } .diff .d { background:var(--del); }
.diff .f { color:var(--dim); padding-top:6px; }
.note { color:var(--dim); font-size:13px; text-align:center; margin:22px 0; }
.note::before, .note::after { content:"—"; margin:0 8px; color:var(--line); }
.done { border-left:3px solid var(--ok); padding:2px 14px; }
img.att { max-width:100%; border-radius:6px; border:1px solid var(--line); margin-top:8px; display:block; }
footer { color:var(--dim); font-size:12px; margin-top:48px; text-align:center; }
"#;

/// The whole session as a self-contained page. A missing or unreadable session record still gives
/// a page, as Python's `session.info` falls back to an empty record.
pub fn export_html(dir: &Path) -> sessions::Result<String> {
    let session = sessions::load(dir)?;
    let name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let title = if session.title.is_empty() {
        name.clone()
    } else {
        session.title.clone()
    };
    let config = read_object(&dir.join("config.json")).unwrap_or_default();
    let cwd = PathBuf::from(
        session
            .meta
            .cwd
            .as_deref()
            .filter(|cwd| !cwd.is_empty())
            .unwrap_or("/"),
    );
    let mut images = stored_images(dir).into_iter();
    let mut out: Vec<String> = Vec::new();

    for entry in super::history::timeline(dir) {
        match entry {
            Entry::User {
                text,
                queued,
                images: count,
                ..
            } => {
                let mut pictures = String::new();
                for _ in 0..count.max(0) {
                    if let Some(path) = images.next() {
                        pictures.push_str(&image(&path));
                    }
                }
                let label = if queued {
                    "You · sent while the model worked"
                } else {
                    "You"
                };
                out.push(format!(
                    "<div class=\"entry\"><div class=\"label\">{label}</div><div class=\"you\">{}</div>\
{pictures}</div>",
                    escape(&text)
                ));
            }
            Entry::Shared { text } => out.push(format!(
                "<div class=\"entry\"><div class=\"label\">You · shared output</div>\
<pre class=\"out\">{}</pre></div>",
                escape(&text)
            )),
            Entry::Assistant { text, .. } => out.push(format!(
                "<div class=\"entry reply\">{}</div>",
                markdown(&text)
            )),
            Entry::Tool(call) => {
                if let Some(tool) = render_tool(&call, &cwd) {
                    out.push(format!("<div class=\"entry\">{tool}</div>"));
                }
            }
            Entry::Finish {
                summary, partial, ..
            } => {
                let cut = if partial {
                    "<p class=\"note\">… the rest of this reply was not kept in the log</p>"
                } else {
                    ""
                };
                out.push(format!(
                    "<div class=\"entry done reply\">{}{cut}</div>",
                    markdown(&summary)
                ));
            }
            Entry::Edit(edit) => {
                let viewed = edit.viewed.as_ref().and_then(Value::as_array);
                if let Some(items) = viewed.filter(|items| !items.is_empty()) {
                    let note = viewed_note(items);
                    out.push(format!(
                        "<div class=\"entry\">{}</div>",
                        card("", "View", &note, "", "")
                    ));
                } else {
                    let who = if edit.you {
                        "You edited the context"
                    } else {
                        "The model edited its context"
                    };
                    out.push(format!(
                        "<div class=\"note\">✂ {who}: {}</div>",
                        escape(&edit_note(&edit))
                    ));
                }
            }
            Entry::Compaction {
                tokens_before,
                estimated_tokens_after,
                error,
                ..
            } => {
                let note = compaction_note(error.as_ref(), tokens_before, estimated_tokens_after);
                out.push(format!("<div class=\"note\">{}</div>", escape(&note)));
            }
            Entry::Interrupt { .. } => out.push("<div class=\"note\">Interrupted</div>".to_owned()),
            Entry::Refusal { .. } => {
                out.push("<div class=\"note\">The model declined to continue</div>".to_owned());
            }
            Entry::Reasoning { .. }
            | Entry::Changes { .. }
            | Entry::TurnEnd { .. }
            | Entry::Step { .. } => {}
        }
    }

    let model = text_or_empty(config.get("model"));
    let effort = text_or_empty(config.get("reasoning_effort"));
    let cwd_text = session.meta.cwd.as_deref().unwrap_or("");
    let started: String = session
        .meta
        .created
        .as_deref()
        .unwrap_or("")
        .replace('T', " ")
        .chars()
        .take(16)
        .collect();
    let head = format!(
        "<header><h1>{}</h1><div class=\"meta\">{} · {} · {} · started {}</div></header>{}",
        escape(&title),
        escape(&model),
        escape(&effort),
        escape(cwd_text),
        escape(&started),
        stats(&session.state),
    );
    let exported = Local::now().format("%Y-%m-%d %H:%M");
    Ok(format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>{} · Freehand</title><style>{CSS}</style></head><body><main>{head}{}<footer>Exported from Freehand {} \
on {exported} · session {}</footer></main></body></html>\n",
        escape(&title),
        out.join("\n"),
        env!("CARGO_PKG_VERSION"),
        escape(&name),
    ))
}

/// `export_html`'s summary chips, present only when the session recorded any state.
fn stats(meta: &Map<String, Value>) -> String {
    if meta.is_empty() {
        return String::new();
    }
    let input = int_of(meta.get("input_tokens"));
    let cached = if input == 0 {
        "–".to_owned()
    } else {
        format!(
            "{:.0}%",
            100.0 * int_of(meta.get("cached_tokens")) as f64 / input as f64
        )
    };
    let chatgpt = meta.get("auth").and_then(Value::as_str) == Some("chatgpt");
    let cost = if meta
        .get("cost_known")
        .is_none_or(|value| truthy(Some(value)))
    {
        format!(
            "{}${:.2}",
            if chatgpt { "≈" } else { "" },
            number_of(meta.get("cost_usd"))
        )
    } else {
        "unknown".to_owned()
    };
    let rows = [
        ("Model calls", text_of(meta.get("model_calls"), "0")),
        ("Tool calls", text_of(meta.get("tool_calls"), "0")),
        ("Input tokens", thousands(input)),
        ("Cached", cached),
        (
            "Output tokens",
            thousands(int_of(meta.get("output_tokens"))),
        ),
        (
            if chatgpt {
                "Cost at API prices"
            } else {
                "Cost"
            },
            cost,
        ),
        ("Context edits", text_of(meta.get("transcript_edits"), "0")),
    ];
    let mut out = String::from("<div class=\"stats\">");
    for (label, value) in rows {
        out.push_str(&format!(
            "<div class=\"stat\"><b>{}</b>{}</div>",
            escape(&value),
            escape(label)
        ));
    }
    out.push_str("</div>");
    out
}

/// A tool call's card, or nothing for a tool this page does not show.
fn render_tool(tool: &Tool, cwd: &Path) -> Option<String> {
    match tool.tool.as_str() {
        "bash" => Some(bash(tool)),
        "apply_patch" => Some(patch(tool, cwd)),
        "view_image" => Some(view(tool, cwd)),
        _ => None,
    }
}

fn bash(tool: &Tool) -> String {
    let result = tool.result.as_ref();
    let command = arg_or_truncated(&tool.args, "command");
    let ok = result.is_some_and(|result| {
        result.get("exit_code").is_some_and(is_zero) && !truthy(result.get("killed"))
    });
    let side = match result {
        Some(result) => {
            let base = if truthy(result.get("killed")) {
                "killed (timeout)".to_owned()
            } else {
                format!("exit {}", text_of(result.get("exit_code"), "None"))
            };
            match result.get("duration_s") {
                Some(Value::Null) | None => base,
                _ => format!("{base} · {}s", text_of(result.get("duration_s"), "")),
            }
        }
        None => "interrupted".to_owned(),
    };
    let mut lines: Vec<String> = output(tool)
        .trim_end_matches('\n')
        .lines()
        .map(str::to_owned)
        .collect();
    if lines.len() > MAX_OUTPUT_LINES {
        let half = MAX_OUTPUT_LINES / 2;
        let dropped = lines.len() - MAX_OUTPUT_LINES;
        let tail = lines.split_off(lines.len() - half);
        lines.truncate(half);
        lines.push(format!("… {dropped} lines …"));
        lines.extend(tail);
    }
    let mut body = format!(
        "<pre class=\"out\"><code>$ {}</code></pre>",
        escape(&command)
    );
    if !lines.is_empty() {
        body.push_str(&format!(
            "<pre class=\"out\">{}</pre>",
            escape(&lines.join("\n"))
        ));
    }
    let arg = if command.is_empty() {
        ""
    } else {
        command.lines().next().unwrap_or("")
    };
    card(if ok { "" } else { "bad" }, "Bash", arg, &side, &body)
}

fn patch(tool: &Tool, cwd: &Path) -> String {
    let result = tool.result.as_ref();
    let patch = arg_or_truncated(&tool.args, "patch");
    let files: Vec<String> = match result
        .and_then(|result| result.get("files"))
        .and_then(Value::as_array)
        .filter(|files| !files.is_empty())
    {
        Some(files) => files
            .iter()
            .map(|file| rel(file.as_str().unwrap_or(""), cwd))
            .collect(),
        None => patch
            .lines()
            .filter_map(file_of_patch_line)
            .map(|file| rel(&file, cwd))
            .collect(),
    };
    let adds = patch.lines().filter(|line| line.starts_with('+')).count();
    let dels = patch.lines().filter(|line| line.starts_with('-')).count();
    let ok = !matches!(
        result.and_then(|result| result.get("ok")),
        Some(Value::Bool(false))
    );
    let mut body = diff(&patch);
    if !ok {
        body.push_str(&format!(
            "<pre class=\"out\">{}</pre>",
            escape(&text_of(result.and_then(|result| result.get("error")), ""))
        ));
    }
    card(
        if ok { "" } else { "bad" },
        "Edit",
        &files.join(", "),
        &format!("+{adds} −{dels}"),
        &body,
    )
}

fn view(tool: &Tool, cwd: &Path) -> String {
    let result = tool.result.as_ref();
    let path = result
        .and_then(|result| result.get("path"))
        .filter(|path| truthy(Some(path)))
        .or_else(|| tool.args.get("path").filter(|path| truthy(Some(path))))
        .map_or_else(String::new, |path| text_of(Some(path), ""));
    let path = if path.is_empty() {
        PathBuf::from(".")
    } else {
        PathBuf::from(&path)
    };
    let ok = !matches!(
        result.and_then(|result| result.get("ok")),
        Some(Value::Bool(false))
    );
    let body = if ok { image(&path) } else { String::new() };
    card(
        if ok { "" } else { "bad" },
        "View",
        &rel(&path.display().to_string(), cwd),
        "",
        &body,
    )
}

/// The tool `<details>` markup shared by the cards.
fn card(class: &str, name: &str, arg: &str, side: &str, body: &str) -> String {
    format!(
        "<details class=\"tool {class}\"><summary><span class=\"dot\">●</span>\
<span class=\"name\">{}</span><span class=\"arg\">{}</span><span class=\"side\">{}</span></summary>\
<div class=\"body\">{body}</div></details>",
        escape(name),
        escape(arg),
        escape(side)
    )
}

/// The command's output file without the `$ command` line it starts with.
fn output(tool: &Tool) -> String {
    let Some(path) = tool
        .result
        .as_ref()
        .and_then(|result| result.get("output"))
        .and_then(Value::as_str)
    else {
        return String::new();
    };
    let Ok(bytes) = fs::read(path) else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if let Some(command) = tool.args.get("command").and_then(Value::as_str)
        && let Some(rest) = text.strip_prefix(&format!("$ {command}\n"))
    {
        return rest.to_owned();
    }
    text.split_once('\n')
        .map_or_else(|| text.clone(), |(_, rest)| rest.to_owned())
}

/// The diff rows for `apply_patch`'s patch text.
fn diff(patch: &str) -> String {
    let mut out = String::from("<div class=\"diff\">");
    for line in patch.lines() {
        if line == "*** Begin Patch" || line == "*** End Patch" {
            continue;
        }
        let class = if line.starts_with("***") || line.starts_with("@@") {
            "f"
        } else if line.starts_with('+') {
            "a"
        } else if line.starts_with('-') {
            "d"
        } else {
            ""
        };
        let escaped = escape(line);
        out.push_str(&format!(
            "<div class=\"{class}\">{}</div>",
            if escaped.is_empty() {
                " ".to_owned()
            } else {
                escaped
            }
        ));
    }
    out.push_str("</div>");
    out
}

fn file_of_patch_line(line: &str) -> Option<String> {
    ["*** Update File:", "*** Add File:", "*** Delete File:"]
        .iter()
        .find_map(|prefix| line.strip_prefix(prefix))
        .map(|path| path.trim().to_owned())
}

/// `"a.png"` as an inline data URL; unsupported or oversized media is dropped, not linked.
fn image(path: &Path) -> String {
    let Ok(data) = fs::read(path) else {
        return String::new();
    };
    let mime = image_mime(&data);
    if mime.is_empty() || data.len() > 8_000_000 {
        return String::new();
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!(
        "<img class=\"att\" alt=\"{}\" src=\"data:{mime};base64,{}\">",
        escape(&name),
        STANDARD.encode(&data)
    )
}

/// The images kept with the session, in the order they were sent.
fn stored_images(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir.join("images")) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    paths
}

/// Supported image MIME sniffed from the leading bytes, or `""` when the payload is not one.
fn image_mime(data: &[u8]) -> &'static str {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if data.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        "image/gif"
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(&b"WEBP"[..]) {
        "image/webp"
    } else {
        ""
    }
}

/// A path inside the session's cwd shown relative to it; anything else stays as stored.
fn rel(path: &str, cwd: &Path) -> String {
    let path_buf = Path::new(path);
    if path_buf.is_absolute()
        && let Ok(rest) = path_buf.strip_prefix(cwd)
    {
        return if rest.as_os_str().is_empty() {
            ".".to_owned()
        } else {
            rest.to_string_lossy().into_owned()
        };
    }
    path.to_owned()
}

/// Markdown to HTML without raw HTML: `html: false` escaping and the two extensions the page uses.
fn markdown(text: &str) -> String {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    let mut links: Vec<bool> = Vec::new();
    let mut images: Vec<bool> = Vec::new();
    let mut events: Vec<Event<'_>> = Vec::new();
    for event in Parser::new_ext(text, options) {
        match event {
            // MarkdownIt(html=False) wraps a raw block in a paragraph of escaped text.
            Event::Html(raw) => {
                events.push(Event::Start(Tag::Paragraph));
                events.push(Event::Text(raw.trim_end_matches('\n').to_owned().into()));
                events.push(Event::End(TagEnd::Paragraph));
            }
            Event::InlineHtml(raw) => events.push(Event::Text(raw)),
            // MarkdownIt's strikethrough renders `<s>`; pulldown-cmark picks `<del>`.
            Event::Start(Tag::Strikethrough) => events.push(Event::InlineHtml("<s>".into())),
            Event::End(TagEnd::Strikethrough) => events.push(Event::InlineHtml("</s>".into())),
            Event::Start(tag) => match &tag {
                Tag::Link { dest_url, .. } => {
                    let skip = !safe_url(dest_url);
                    links.push(skip);
                    if !skip {
                        events.push(Event::Start(tag));
                    }
                }
                Tag::Image { dest_url, .. } => {
                    let skip = !safe_url(dest_url);
                    images.push(skip);
                    if !skip {
                        events.push(Event::Start(tag));
                    }
                }
                _ => events.push(Event::Start(tag)),
            },
            Event::End(end) => match end {
                TagEnd::Link => {
                    if !links.pop().unwrap_or(false) {
                        events.push(Event::End(end));
                    }
                }
                TagEnd::Image => {
                    if !images.pop().unwrap_or(false) {
                        events.push(Event::End(end));
                    }
                }
                _ => events.push(Event::End(end)),
            },
            other => events.push(other),
        }
    }
    let mut out = String::new();
    html::push_html(&mut out, events.into_iter());
    out
}

/// `markdown_it`'s validateLink: script, local and unrecognized `data:` URLs are not links.
fn safe_url(url: &str) -> bool {
    let url = url.trim().to_lowercase();
    if url.starts_with("vbscript:") || url.starts_with("javascript:") || url.starts_with("file:") {
        return false;
    }
    if url.starts_with("data:") {
        return [
            "data:image/gif;",
            "data:image/png;",
            "data:image/jpeg;",
            "data:image/webp;",
        ]
        .iter()
        .any(|good| url.starts_with(good));
    }
    true
}

/// `ui.compaction_note`: the compaction outcome, or why it was skipped.
fn compaction_note(
    error: Option<&Value>,
    tokens_before: Option<i64>,
    estimated_tokens_after: Option<i64>,
) -> String {
    if truthy(error) {
        return format!("Context compaction skipped: {}", text_of(error, ""));
    }
    format!(
        "Context compacted: {} → ~{} tokens; original transcript archived",
        thousands(tokens_before.unwrap_or(0)),
        thousands(estimated_tokens_after.unwrap_or(0))
    )
}

/// `ui.edit_note`: what a context edit did, in tokens, or in items before usage is known.
fn edit_note(edit: &super::history::Edit) -> String {
    let before_tokens = edit.tokens_before.unwrap_or(0);
    let mut note = match edit.tokens_after_est {
        Some(after) if before_tokens != 0 => format!(
            "{} → ≈{} tokens ({:+.0}%)",
            kfmt(before_tokens as f64),
            kfmt(after as f64),
            100.0 * (after - before_tokens) as f64 / before_tokens as f64
        ),
        _ => format!(
            "{} → {} items",
            text_of(edit.before.as_ref(), "None"),
            text_of(edit.after.as_ref(), "None")
        ),
    };
    let images = edit.images_after - edit.images_before;
    if images != 0 {
        note.push_str(&format!(
            " · {images:+} image{}",
            if images.unsigned_abs() == 1 { "" } else { "s" }
        ));
    }
    note
}

/// `ui.viewed_note`: "2 images · 1400×954, 12 KB".
fn viewed_note(viewed: &[Value]) -> String {
    let sizes: Vec<String> = viewed
        .iter()
        .map(|image| match image.get("w").and_then(Value::as_f64) {
            Some(width) if width != 0.0 => format!(
                "{}×{}",
                text_of(image.get("w"), ""),
                text_of(image.get("h"), "")
            ),
            _ => format!("{} KB", text_of(image.get("kb"), "0")),
        })
        .collect();
    let mut shown = sizes.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if sizes.len() > 3 {
        shown.push_str(&format!(", +{}", sizes.len() - 3));
    }
    format!(
        "{} image{} · {shown}",
        viewed.len(),
        if viewed.len() == 1 { "" } else { "s" }
    )
}

/// `ui.kfmt`: 48_200 reads "48.2K".
fn kfmt(number: f64) -> String {
    if number >= 1e6 {
        format!("{:.1}M", number / 1e6)
    } else if number >= 1e3 {
        format!("{:.1}K", number / 1e3)
    } else {
        format!("{}", number as i64)
    }
}

fn thousands(number: i64) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    if number < 0 { format!("-{out}") } else { out }
}

fn read_object(path: &Path) -> Option<Map<String, Value>> {
    let bytes = fs::read(path).ok()?;
    match serde_json::from_slice::<Value>(&bytes).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn arg_or_truncated(args: &Args, key: &str) -> String {
    for key in [key, "_truncated"] {
        if let Some(value) = args.get(key)
            && truthy(Some(value))
        {
            return text_of(Some(value), "");
        }
    }
    String::new()
}

fn is_zero(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::Bool(flag) => !*flag,
        _ => false,
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

fn text_of(value: Option<&Value>, missing: &str) -> String {
    match value {
        None => missing.to_owned(),
        Some(Value::Null) => "None".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(flag)) => if *flag { "True" } else { "False" }.to_owned(),
        Some(Value::Number(number)) => number.to_string(),
        Some(other) => other.to_string(),
    }
}

fn text_or_empty(value: Option<&Value>) -> String {
    if truthy(value) {
        text_of(value, "")
    } else {
        String::new()
    }
}

fn int_of(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Bool(flag)) => i64::from(*flag),
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|number| number as i64))
            .unwrap_or(0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn number_of(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        _ => 0.0,
    }
}

/// Python's `html.escape`: the generated markup's attributes need the same five replacements.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            ch => out.push(ch),
        }
    }
    out
}
