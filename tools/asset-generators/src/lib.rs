//! Offline maintenance generators for the model and file-type assets that ship with Freehand.
//!
//! These replace `scripts/model-metadata.py`, `scripts/model-icons.py` and the former Node
//! file-icon extractor. The file-icon command writes the page assets and the native Rust table from
//! the same manifest. Every input is an explicit local JSON file: nothing here reaches the network
//! or executes JavaScript from an upstream package.

use std::path::Path;

use serde_json::Value;

pub mod file_icons;
pub mod model_icons;
pub mod model_metadata;

pub type Result<T, E = String> = std::result::Result<T, E>;

/// Read an input file together with its parsed JSON, keeping the bytes for content hashes.
pub fn read_json(path: &Path) -> Result<(Vec<u8>, Value)> {
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("{} is not valid JSON: {error}", path.display()))?;
    Ok((bytes, value))
}

/// Write a generated asset after its whole content has been built, creating the parent directory.
pub fn write_asset(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    std::fs::write(path, bytes).map_err(|error| format!("{}: {error}", path.display()))
}
