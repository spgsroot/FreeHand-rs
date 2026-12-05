//! Command-line entry point for the offline asset generators.
//!
//! ```text
//! freehand-asset-generators model-metadata --catalog api.json [--output src/freehand/model-metadata.json]
//! freehand-asset-generators model-icons --catalog api.json --icons icons.json --catalog-date YYYY-MM-DD \
//!     [--output src/freehand/model-icons.json]
//! freehand-asset-generators file-icons --manifest file-icons.json \
//!     [--css src/freehand/web/file-icons.css] [--rust crates/freehand-web/src/file_icons.rs]
//! ```

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;

use asset_generators::file_icons;
use asset_generators::model_icons;
use asset_generators::model_metadata;
use asset_generators::{read_json, write_asset};

const USAGE: &str = "\
usage:
  freehand-asset-generators model-metadata --catalog <api.json> [--output <path>]
  freehand-asset-generators model-icons --catalog <api.json> --icons <icons.json> \
--catalog-date <YYYY-MM-DD> [--output <path>]
  freehand-asset-generators file-icons --manifest <manifest.json> [--css <path>] [--rust <path>]

All inputs are local JSON files; no command reads the network or executes JavaScript.";

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    if args
        .iter()
        .any(|argument| argument == "-h" || argument == "--help")
    {
        println!("{USAGE}");
        return Ok(());
    }
    let Some(command) = args.first().map(String::as_str) else {
        return Err(USAGE.to_owned());
    };
    match command {
        "model-metadata" => {
            let options = Options::parse(&args[1..], &["--catalog", "--output"], &["--catalog"])?;
            let catalog_path = options.path("--catalog")?;
            let output = options
                .get("--output")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("src/freehand/model-metadata.json"));
            let (bytes, catalog) = read_json(&catalog_path)?;
            let rendered = model_metadata::render(&bytes, &catalog)?;
            write_asset(&output, &rendered)?;
            let models = serde_json::from_slice::<serde_json::Value>(&rendered)
                .ok()
                .and_then(|asset| asset.get("models")?.as_object().map(|models| models.len()))
                .unwrap_or(0);
            println!(
                "{}: {} bytes, {} models",
                output.display(),
                rendered.len(),
                models
            );
        }
        "model-icons" => {
            let options = Options::parse(
                &args[1..],
                &["--catalog", "--icons", "--catalog-date", "--output"],
                &["--catalog", "--icons", "--catalog-date"],
            )?;
            let output = options
                .get("--output")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("src/freehand/model-icons.json"));
            let (_, catalog) = read_json(&options.path("--catalog")?)?;
            let (_, manifest) = read_json(&options.path("--icons")?)?;
            let manifest: model_icons::Manifest = serde_json::from_value(manifest)
                .map_err(|error| format!("invalid icon manifest: {error}"))?;
            let rendered =
                model_icons::render(&catalog, &manifest, options.required("--catalog-date")?)?;
            write_asset(&output, &rendered)?;
            let icons = serde_json::from_slice::<serde_json::Value>(&rendered)
                .ok()
                .and_then(|asset| asset.get("icons")?.as_array().map(Vec::len))
                .unwrap_or(0);
            println!(
                "{}: {} bytes, {} icons",
                output.display(),
                rendered.len(),
                icons
            );
        }
        "file-icons" => {
            let options = Options::parse(
                &args[1..],
                &["--manifest", "--css", "--rust"],
                &["--manifest"],
            )?;
            let css = options
                .get("--css")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("src/freehand/web/file-icons.css"));
            let rust = options
                .get("--rust")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("crates/freehand-web/src/file_icons.rs"));
            let (_, manifest) = read_json(&options.path("--manifest")?)?;
            let manifest: file_icons::Manifest = serde_json::from_value(manifest)
                .map_err(|error| format!("invalid file-icon manifest: {error}"))?;
            let (css_text, rust_text) = file_icons::render(&manifest)?;
            write_asset(&css, css_text.as_bytes())?;
            write_asset(&rust, rust_text.as_bytes())?;
            println!(
                "{}: {} bytes; {}: {} bytes",
                css.display(),
                css_text.len(),
                rust.display(),
                rust_text.len()
            );
        }
        other => return Err(format!("unknown command {other:?}\n\n{USAGE}")),
    }
    Ok(())
}

struct Options(HashMap<String, String>);

impl Options {
    fn parse(args: &[String], allowed: &[&str], required: &[&str]) -> Result<Self, String> {
        let mut values = HashMap::new();
        let mut index = 0;
        while index < args.len() {
            let flag = &args[index];
            if !allowed.contains(&flag.as_str()) {
                return Err(format!("unknown option {flag:?}\n\n{USAGE}"));
            }
            let Some(value) = args.get(index + 1) else {
                return Err(format!("{flag} needs a value"));
            };
            if values.insert(flag.clone(), value.clone()).is_some() {
                return Err(format!("{flag} was given twice"));
            }
            index += 2;
        }
        for flag in required {
            if !values.contains_key(*flag) {
                return Err(format!("{flag} is required\n\n{USAGE}"));
            }
        }
        Ok(Self(values))
    }

    fn get(&self, flag: &str) -> Option<&str> {
        self.0.get(flag).map(String::as_str)
    }

    fn required(&self, flag: &str) -> Result<&str, String> {
        self.get(flag).ok_or_else(|| format!("{flag} is required"))
    }

    fn path(&self, flag: &str) -> Result<PathBuf, String> {
        self.required(flag).map(PathBuf::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_reject_unknown_missing_and_duplicate_flags() {
        assert!(Options::parse(&["--catalog".to_owned()], &["--catalog"], &["--catalog"]).is_err());
        assert!(
            Options::parse(&["--nope".to_owned(), "x".to_owned()], &["--catalog"], &[]).is_err()
        );
        assert!(
            Options::parse(
                &[
                    "--catalog".to_owned(),
                    "a".to_owned(),
                    "--catalog".to_owned(),
                    "b".to_owned()
                ],
                &["--catalog"],
                &[]
            )
            .is_err()
        );
    }
}
