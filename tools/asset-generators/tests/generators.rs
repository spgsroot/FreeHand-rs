//! Golden and committed-asset checks for the offline generators.
//!
//! The model `expected/` files were produced by the Python/Node reference generators; the file-icon
//! Rust and page assets are rendered from the same synthetic manifest. Comparisons stay byte for
//! byte without any network or JavaScript execution.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use asset_generators::{file_icons, model_icons, model_metadata, read_json};
use serde_json::Value;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn temp_dir(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "freehand-asset-generators-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn model_metadata_matches_the_python_reference() {
    let (bytes, catalog) = read_json(&fixture("catalog.json")).unwrap();
    let rendered = model_metadata::render(&bytes, &catalog).unwrap();
    assert_eq!(
        rendered,
        std::fs::read(fixture("expected/model-metadata.json")).unwrap()
    );
}

#[test]
fn model_icons_match_the_python_reference() {
    let (_, catalog) = read_json(&fixture("catalog.json")).unwrap();
    let (_, manifest) = read_json(&fixture("icons.json")).unwrap();
    let manifest: model_icons::Manifest = serde_json::from_value(manifest).unwrap();
    let rendered = model_icons::render(&catalog, &manifest, "2026-01-02").unwrap();
    assert_eq!(
        rendered,
        std::fs::read(fixture("expected/model-icons.json")).unwrap()
    );
}

#[test]
fn file_icons_match_the_reference_goldens() {
    let (_, manifest) = read_json(&fixture("file-icons.json")).unwrap();
    let manifest: file_icons::Manifest = serde_json::from_value(manifest).unwrap();
    let (css, rust) = file_icons::render(&manifest).unwrap();
    assert_eq!(
        css,
        std::fs::read_to_string(fixture("expected/file-icons.css")).unwrap()
    );
    assert_eq!(
        rust,
        std::fs::read_to_string(fixture("expected/file-icons.rs")).unwrap()
    );
}

#[test]
fn cli_writes_assets_and_leaves_existing_output_on_error() {
    let binary = env!("CARGO_BIN_EXE_freehand-asset-generators");
    let directory = temp_dir("cli");
    let output = directory.join("metadata.json");
    let empty = directory.join("empty.json");
    std::fs::write(&empty, "{}").unwrap();
    std::fs::write(&output, "keep me").unwrap();

    let failed = Command::new(binary)
        .args(["model-metadata", "--catalog"])
        .arg(&empty)
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert_eq!(std::fs::read(&output).unwrap(), b"keep me");

    let catalog = fixture("catalog.json");
    let success = Command::new(binary)
        .args(["model-metadata", "--catalog"])
        .arg(&catalog)
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        success.status.success(),
        "{}",
        String::from_utf8_lossy(&success.stderr)
    );
    assert_eq!(
        std::fs::read(&output).unwrap(),
        std::fs::read(fixture("expected/model-metadata.json")).unwrap()
    );

    let css = directory.join("file-icons.css");
    let rust = directory.join("file_icons.rs");
    let file_manifest = fixture("file-icons.json");
    let success = Command::new(binary)
        .args(["file-icons", "--manifest"])
        .arg(&file_manifest)
        .arg("--css")
        .arg(&css)
        .arg("--rust")
        .arg(&rust)
        .output()
        .unwrap();
    assert!(success.status.success());
    assert_eq!(
        std::fs::read_to_string(&css).unwrap(),
        std::fs::read_to_string(fixture("expected/file-icons.css")).unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(&rust).unwrap(),
        std::fs::read_to_string(fixture("expected/file-icons.rs")).unwrap()
    );

    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn the_committed_model_metadata_is_canonical() {
    let path = repository().join("src/freehand/model-metadata.json");
    let bytes = std::fs::read(&path).unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let object = value.as_object().unwrap();
    let source = object["source"].as_str().unwrap();
    let sha256 = object["sha256"].as_str().unwrap();
    assert_eq!(sha256.len(), 64);
    let mut models = BTreeMap::new();
    for (name, value) in object["models"].as_object().unwrap() {
        let entry: BTreeMap<String, Value> = value
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        assert_eq!(
            model_metadata::clean(value.as_object().unwrap()),
            entry,
            "{name} has fields the cleaner would not keep"
        );
        models.insert(name.clone(), entry);
    }
    assert!(models.len() > 3900);
    assert_eq!(
        model_metadata::render_document(&models, sha256, source).unwrap(),
        bytes
    );
}

#[test]
fn the_committed_model_icons_resolve_like_the_web_table() {
    let path = repository().join("src/freehand/model-icons.json");
    let bytes = std::fs::read(&path).unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let mut canonical = serde_json::to_string(&value).unwrap();
    canonical.push('\n');
    assert_eq!(
        canonical.as_bytes(),
        bytes,
        "the committed icon asset is not canonical"
    );
    let index = model_icons::IconIndex::from_asset(&value).unwrap();
    for (model, expected) in [
        ("claude-opus-4-5", "claude-color"),
        ("claude-opus-9-1", "claude-color"),
        (
            "acme-dev-anthropic-claude-opus-4-5-20260101",
            "claude-color",
        ),
        (
            "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
            "claude-color",
        ),
        ("gpt-5.2", "openai"),
        ("gpt-6.1-codex", "openai"),
        ("acme-gpt-6.1-sol", "openai"),
        ("o3-mini", "openai"),
        ("gpt-oss-120b", "openai"),
        ("llama-3.3-70b-versatile", "meta-color"),
        ("grok-4", "grok"),
        ("qwen3-coder-plus", "qwen-color"),
        ("mistral-large-latest", "mistral-color"),
        ("openrouter/anthropic/claude-opus-4.5", "claude-color"),
        ("totally-unknown-model", ""),
        ("", ""),
    ] {
        assert_eq!(index.icon_for(model), expected, "{model}");
    }

    let icons: BTreeSet<&str> = object_strings(&value, "icons");
    let svg = value["svg"].as_object().unwrap();
    assert_eq!(icons, svg.keys().map(String::as_str).collect());
    assert!(value["version"].as_str().is_some_and(|v| !v.is_empty()));
    assert!(
        value["catalog"]
            .as_str()
            .is_some_and(|catalog| catalog.starts_with("models.dev, "))
    );
    for (slug, body) in svg {
        let body = body.as_str().unwrap();
        let lowered = body.to_ascii_lowercase();
        assert!(lowered.starts_with("<svg"), "{slug}");
        assert!(
            !["<script", "javascript:", "<foreignobject"]
                .into_iter()
                .any(|needle| lowered.contains(needle)),
            "{slug}"
        );
        assert!(
            !lowered.split_ascii_whitespace().any(|word| {
                word.split_once('=').is_some_and(|(attribute, _)| {
                    attribute.strip_prefix("on").is_some_and(|suffix| {
                        !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_lowercase())
                    })
                })
            }),
            "{slug}"
        );
    }
}

fn object_strings<'a>(value: &'a Value, key: &str) -> BTreeSet<&'a str> {
    value[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap())
        .collect()
}
