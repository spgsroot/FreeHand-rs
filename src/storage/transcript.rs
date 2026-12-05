use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::ser::{PrettyFormatter, Serializer};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::write_private;

pub type Item = Map<String, Value>;

const CURRENT: &str = "transcript.json";
const LAST_GOOD: &str = ".state/transcript.last_good.json";

#[derive(Debug, PartialEq, Eq)]
pub struct Fingerprint {
    pub sha256: String,
    pub bytes: usize,
}

impl Fingerprint {
    fn of(raw: &[u8]) -> Self {
        Self {
            sha256: format!("{:x}", Sha256::digest(raw)),
            bytes: raw.len(),
        }
    }
}

pub struct Transcript {
    pub items: Vec<Item>,
    /// A recovered transcript has no fingerprint for the current, invalid file.
    pub fingerprint: Option<Fingerprint>,
}

#[derive(Deserialize)]
struct Envelope {
    items: Vec<Item>,
}

#[derive(Serialize)]
struct EnvelopeRef<'a> {
    items: &'a [Item],
}

/// Read the live file, accepting the bare array form supported for manual edits.
pub fn read_edit(session: &Path) -> io::Result<Option<Transcript>> {
    read(&session.join(CURRENT), true)
}

/// Resume saved state, falling back only when the current file is invalid, not when it is absent.
pub fn resume(session: &Path) -> io::Result<Option<Transcript>> {
    match read(&session.join(CURRENT), false) {
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            let items = last_good(session)?;
            Ok(Some(Transcript {
                items,
                fingerprint: None,
            }))
        }
        result => result,
    }
}

/// Publish the current transcript as the recovery copy, after the caller has committed a switch.
pub fn mark_good(session: &Path) -> io::Result<()> {
    let raw = fs::read(session.join(CURRENT))?;
    write_private(&session.join(LAST_GOOD), &raw)
}

/// The context to restore if a provider rejects an edit.
pub fn last_good(session: &Path) -> io::Result<Vec<Item>> {
    let raw = fs::read(session.join(LAST_GOOD))?;
    decode(&raw, false)
}

fn read(path: &Path, allow_array: bool) -> io::Result<Option<Transcript>> {
    let raw = match fs::read(path) {
        Ok(data) => data,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let items = decode(&raw, allow_array)?;
    Ok(Some(Transcript {
        items,
        fingerprint: Some(Fingerprint::of(&raw)),
    }))
}

fn decode(raw: &[u8], allow_array: bool) -> io::Result<Vec<Item>> {
    match raw.iter().copied().find(|byte| !byte.is_ascii_whitespace()) {
        Some(b'{') => serde_json::from_slice::<Envelope>(raw).map(|file| file.items),
        Some(b'[') if allow_array => serde_json::from_slice(raw),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a transcript object",
            ));
        }
    }
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Save the provider-native items. Unaccepted edits must not replace the recovery copy.
pub fn save(session: &Path, items: &[Item], accepted: bool) -> io::Result<Fingerprint> {
    let mut raw = Vec::new();
    EnvelopeRef { items }.serialize(&mut Serializer::with_formatter(
        &mut raw,
        PrettyFormatter::with_indent(b" "),
    ))?;
    raw.push(b'\n');
    write_private(&session.join(CURRENT), &raw)?;
    if accepted {
        write_private(&session.join(LAST_GOOD), &raw)?;
    }
    Ok(Fingerprint::of(&raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEGACY: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/legacy_profile/home/sessions/20260101-000000-abc123"
    );

    #[test]
    fn reads_legacy_wire_items_and_matches_the_saved_file_digest() -> io::Result<()> {
        let session = Path::new(LEGACY);
        let loaded = resume(session)?.expect("fixture has a transcript");
        let meta: Value =
            serde_json::from_reader(fs::File::open(session.join(".state/meta.json"))?)?;
        let fingerprint = loaded.fingerprint.expect("fixture is valid");
        assert_eq!(fingerprint.sha256, meta["transcript_sha"]);
        assert!(
            loaded
                .items
                .iter()
                .any(|item| item["type"] == "function_call_output")
        );
        Ok(())
    }

    #[test]
    fn unaccepted_edits_do_not_replace_the_recovery_copy() -> io::Result<()> {
        let session = tempfile::tempdir()?;
        let path = session.path();
        let old: Vec<Item> =
            serde_json::from_str(r#"[{"type":"reasoning","encrypted_content":"fixture"}]"#)?;
        let edited: Vec<Item> = serde_json::from_str(r#"[{"role":"user","content":"édité"}]"#)?;
        save(path, &old, true)?;
        let version = save(path, &edited, false)?;
        assert_eq!(last_good(path)?, old);
        let loaded = resume(path)?.expect("valid edit saved");
        assert_eq!(loaded.items, edited);
        assert_eq!(loaded.fingerprint, Some(version));

        fs::write(path.join(CURRENT), br#"{"items":[{"broken": "#)?;
        let recovered = resume(path)?.expect("last good still exists");
        assert_eq!(recovered.items, old);
        assert_eq!(recovered.fingerprint, None);

        fs::remove_file(path.join(CURRENT))?;
        assert!(resume(path)?.is_none());
        Ok(())
    }

    #[test]
    fn accepts_a_bare_edited_array_but_rejects_non_object_items() -> io::Result<()> {
        let session = tempfile::tempdir()?;
        fs::write(session.path().join(CURRENT), b"  \n[{\"role\":\"user\"}]")?;
        let edit = read_edit(session.path())?.expect("bare array is an edit");
        assert_eq!(edit.items[0]["role"], "user");

        fs::write(session.path().join(CURRENT), b"{\"items\":[null]}")?;
        assert!(
            matches!(read_edit(session.path()), Err(error) if error.kind() == io::ErrorKind::InvalidData)
        );
        Ok(())
    }
}
