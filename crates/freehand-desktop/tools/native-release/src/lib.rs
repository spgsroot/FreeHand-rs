//! Native desktop release publishing: verify the exact signed artifact matrix, build the
//! Tauri update manifest and create one draft GitHub release without overwriting an existing one.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine;
use semver::Version;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub const RELEASES: &str = "https://github.com/spgsroot/FreeHand-rs/releases/download";
pub const REPO: &str = "spgsroot/FreeHand-rs";
pub const CHECKSUMS: &str = "SHA256SUMS-native.txt";
pub const CLI_CHECKSUMS: &str = "SHA256SUMS-cli.txt";
pub const MANIFEST: &str = "latest.json";
pub const CLI_TARGETS: [&str; 4] = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
];

#[derive(Debug)]
pub struct Failure(pub String);

impl Failure {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Failure {}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}

type Result<T> = std::result::Result<T, Failure>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Preview,
    Stable,
}

impl Channel {
    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "preview" => Ok(Self::Preview),
            "stable" => Ok(Self::Stable),
            _ => Err(Failure::new("Invalid update channel")),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Preview => "preview",
            Self::Stable => "stable",
        }
    }
}

pub fn settings(version: &str, channel: Channel, mac_signed: bool) -> Result<Version> {
    let parsed = Version::parse(version).map_err(|_| Failure::new("Invalid release version"))?;
    if parsed.to_string() != version {
        return Err(Failure::new("Release version must be canonical SemVer"));
    }
    if channel == Channel::Stable && (!mac_signed || !parsed.pre.is_empty()) {
        return Err(Failure::new(
            "Stable releases require signed macOS builds and a stable version",
        ));
    }
    Ok(parsed)
}

fn installer_names(version: &str) -> Vec<String> {
    vec![
        format!("Freehand-{version}-arm64.dmg"),
        format!("Freehand-{version}.dmg"),
        format!("Freehand-{version}.AppImage"),
        format!("freehand-desktop_{version}_amd64.deb"),
        format!("freehand-desktop-{version}.x86_64.rpm"),
    ]
}

/// Package names that must be present. A signing key adds the update bundle signatures; a signed
/// macOS release requires both Mac architectures.
fn expected_names(version: &str, mac_signed: bool, updater_signed: bool) -> BTreeSet<String> {
    let mut names: BTreeSet<String> = installer_names(version).into_iter().collect();
    if updater_signed {
        names.insert(format!("Freehand-{version}.AppImage.sig"));
        if mac_signed {
            names.insert(format!("Freehand-{version}-arm64.app.tar.gz"));
            names.insert(format!("Freehand-{version}-arm64.app.tar.gz.sig"));
            names.insert(format!("Freehand-{version}.app.tar.gz"));
            names.insert(format!("Freehand-{version}.app.tar.gz.sig"));
        }
        names.insert(MANIFEST.to_owned());
    }
    names.insert(CHECKSUMS.to_owned());
    names
}

fn collect(root: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut files = BTreeMap::new();
    walk(root, &mut files)?;
    Ok(files)
}

fn walk(directory: &Path, files: &mut BTreeMap<String, PathBuf>) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            return Err(Failure::new("A release asset must not be a symlink"));
        }
        if metadata.is_dir() {
            walk(&path, files)?;
            continue;
        }
        if !metadata.is_file() {
            return Err(Failure::new("A release asset must be a regular file"));
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| Failure::new("Invalid release asset name"))?
            .to_owned();
        if files.insert(name.clone(), path).is_some() {
            return Err(Failure::new(format!("Duplicate release asset: {name}")));
        }
    }
    Ok(())
}

fn decode_signature(signature: &str) -> Result<minisign_verify::Signature> {
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(signature.trim())
        .map_err(|_| Failure::new("Invalid updater signature encoding"))?;
    let text =
        String::from_utf8(decoded).map_err(|_| Failure::new("Invalid updater signature text"))?;
    minisign_verify::Signature::decode(&text).map_err(|_| Failure::new("Invalid updater signature"))
}

fn decode_key(public_key: &str) -> Result<minisign_verify::PublicKey> {
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(public_key.trim())
        .map_err(|_| Failure::new("Invalid updater public key encoding"))?;
    let text =
        String::from_utf8(decoded).map_err(|_| Failure::new("Invalid updater public key text"))?;
    minisign_verify::PublicKey::decode(&text)
        .map_err(|_| Failure::new("Invalid updater public key"))
}

fn signature_version(signature: &minisign_verify::Signature) -> Option<Version> {
    signature
        .trusted_comment()
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"))
        .and_then(|version| Version::parse(version.trim_start_matches('v')).ok())
}

fn read_signature(path: &Path) -> Result<String> {
    Ok(fs::read_to_string(path)?.trim().to_owned())
}

fn verify_artifact(
    artifact: &Path,
    signature_path: &Path,
    public_key: &str,
    version: &str,
) -> Result<String> {
    let signature_text = read_signature(signature_path)?;
    let signature = decode_signature(&signature_text)?;
    let key = decode_key(public_key)?;
    let mut bytes = Vec::new();
    fs::File::open(artifact)?.read_to_end(&mut bytes)?;
    key.verify(&bytes, &signature, true)
        .map_err(|_| Failure::new("Updater signature does not match the artifact"))?;
    let signed_version = signature_version(&signature)
        .ok_or_else(|| Failure::new("Updater signature does not name its version"))?;
    if signed_version != Version::parse(version).map_err(|_| Failure::new("Invalid version"))? {
        return Err(Failure::new("Updater signature names another version"));
    }
    Ok(signature_text)
}

fn platform_entry(version: &str, name: &str, signature: &str) -> Value {
    json!({
        "url": format!("{RELEASES}/v{version}/{name}"),
        "signature": signature,
    })
}

fn manifest(
    version: &str,
    channel: Channel,
    mac_signed: bool,
    files: &BTreeMap<String, PathBuf>,
    public_key: &str,
) -> Result<Value> {
    let mut platforms = Map::new();
    let mut add = |keys: [&str; 2], name: &str| -> Result<()> {
        let artifact = files
            .get(name)
            .ok_or_else(|| Failure::new(format!("Missing updater asset: {name}")))?;
        let signature_path = files
            .get(&format!("{name}.sig"))
            .ok_or_else(|| Failure::new(format!("Missing updater signature: {name}.sig")))?;
        let signature = verify_artifact(artifact, signature_path, public_key, version)?;
        let entry = platform_entry(version, name, &signature);
        for key in keys {
            platforms.insert(key.to_owned(), entry.clone());
        }
        Ok(())
    };
    if mac_signed {
        add(
            ["darwin-aarch64-app", "darwin-aarch64"],
            &format!("Freehand-{version}-arm64.app.tar.gz"),
        )?;
        add(
            ["darwin-x86_64-app", "darwin-x86_64"],
            &format!("Freehand-{version}.app.tar.gz"),
        )?;
    }
    add(
        ["linux-x86_64-appimage", "linux-x86_64"],
        &format!("Freehand-{version}.AppImage"),
    )?;
    Ok(json!({
        "version": version,
        "notes": format!("Freehand desktop {} build.", channel.name()),
        "platforms": platforms,
        "freehandUpdateChannel": channel.name(),
        "freehandMacSigned": mac_signed,
    }))
}

fn sha256(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    let mut file = fs::File::open(path)?;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn input_names(version: &str, mac_signed: bool, updater_signed: bool) -> BTreeSet<String> {
    let mut names = expected_names(version, mac_signed, updater_signed);
    names.remove(MANIFEST);
    names.remove(CHECKSUMS);
    names
}

fn expected_map(version: &str, mac_signed: bool, public_key: Option<&str>) -> BTreeSet<String> {
    expected_names(version, mac_signed, public_key.is_some())
}

fn cli_names(version: &str) -> BTreeSet<String> {
    CLI_TARGETS
        .iter()
        .map(|target| format!("freehand-{version}-{target}.tar.gz"))
        .collect()
}

fn validate_matrix(
    files: &BTreeMap<String, PathBuf>,
    version: &str,
    mac_signed: bool,
    public_key: Option<&str>,
    cli: bool,
) -> Result<()> {
    let mut expected = expected_map(version, mac_signed, public_key);
    if cli {
        expected.extend(cli_names(version));
        expected.insert(CLI_CHECKSUMS.to_owned());
    }
    let actual: BTreeSet<String> = files.keys().cloned().collect();
    if actual != expected {
        let missing: Vec<_> = expected.difference(&actual).cloned().collect();
        let unexpected: Vec<_> = actual.difference(&expected).cloned().collect();
        return Err(Failure::new(format!(
            "Release directory must contain exactly the native assets \
             (missing: {missing:?}, unexpected: {unexpected:?})"
        )));
    }
    let Some(public_key) = public_key else {
        return Ok(());
    };
    let _ = manifest(version, Channel::Preview, mac_signed, files, public_key)?;
    Ok(())
}

pub struct MergeOptions<'a> {
    pub input: &'a Path,
    pub output: &'a Path,
    pub version: &'a str,
    pub channel: Channel,
    pub mac_signed: bool,
    pub public_key: Option<&'a str>,
}

pub fn merge(options: MergeOptions<'_>) -> Result<()> {
    settings(options.version, options.channel, options.mac_signed)?;
    if options.output.exists() {
        return Err(Failure::new("Output directory must not already exist"));
    }
    let files = collect(options.input)?;
    let expected = input_names(
        options.version,
        options.mac_signed,
        options.public_key.is_some(),
    );
    let actual: BTreeSet<String> = files.keys().cloned().collect();
    if actual != expected {
        let missing: Vec<_> = expected.difference(&actual).cloned().collect();
        let unexpected: Vec<_> = actual.difference(&expected).cloned().collect();
        return Err(Failure::new(format!(
            "Input must contain exactly the native assets \
             (missing: {missing:?}, unexpected: {unexpected:?})"
        )));
    }
    let manifest = options
        .public_key
        .map(|key| {
            manifest(
                options.version,
                options.channel,
                options.mac_signed,
                &files,
                key,
            )
        })
        .transpose()?;

    fs::create_dir_all(options.output)?;
    for name in &expected {
        let source = files
            .get(name)
            .ok_or_else(|| Failure::new(format!("Missing release asset: {name}")))?;
        fs::copy(source, options.output.join(name))?;
    }
    if let Some(manifest) = manifest {
        fs::write(
            options.output.join(MANIFEST),
            format!(
                "{}\n",
                serde_json::to_string_pretty(&manifest)
                    .map_err(|_| Failure::new("Invalid update manifest"))?
            ),
        )?;
    }
    let mut checksums = String::new();
    let mut names: Vec<_> = fs::read_dir(options.output)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect::<Result<Vec<_>>>()?;
    names.sort();
    for name in names {
        checksums.push_str(&format!(
            "{}  {name}\n",
            sha256(&options.output.join(&name))?
        ));
    }
    fs::write(options.output.join(CHECKSUMS), checksums)?;
    Ok(())
}

pub struct PublishOptions<'a> {
    pub directory: &'a Path,
    pub version: &'a str,
    pub channel: Channel,
    pub mac_signed: bool,
    pub commit: &'a str,
    pub repo: &'a str,
    pub gh: &'a str,
    pub public_key: Option<&'a str>,
    pub cli: bool,
}

fn gh(program: &str, args: &[String]) -> Result<String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|error| Failure::new(format!("gh failed to start: {error}")))?;
    if !output.status.success() {
        return Err(Failure::new(format!(
            "gh failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    String::from_utf8(output.stdout).map_err(|_| Failure::new("gh returned invalid text"))
}

fn releases(program: &str, repo: &str) -> Result<Vec<Value>> {
    let text = gh(
        program,
        &[
            "api".to_owned(),
            "--paginate".to_owned(),
            "--slurp".to_owned(),
            format!("repos/{repo}/releases?per_page=100"),
        ],
    )?;
    let pages: Value = serde_json::from_str(&text)
        .map_err(|_| Failure::new("Invalid GitHub releases response"))?;
    let mut releases = Vec::new();
    match pages {
        Value::Array(pages) => {
            for page in pages {
                match page {
                    Value::Array(items) => releases.extend(items),
                    item => releases.push(item),
                }
            }
        }
        _ => return Err(Failure::new("Invalid GitHub releases response")),
    }
    Ok(releases)
}

fn tag_commit(program: &str, repo: &str, tag: &str) -> Result<Option<String>> {
    let text = gh(
        program,
        &[
            "api".to_owned(),
            format!("repos/{repo}/git/matching-refs/tags/{tag}"),
        ],
    )?;
    let refs: Value =
        serde_json::from_str(&text).map_err(|_| Failure::new("Invalid tag response"))?;
    let Some(items) = refs.as_array() else {
        return Err(Failure::new("Invalid tag response"));
    };
    let Some(item) = items
        .iter()
        .find(|item| item.get("ref").and_then(Value::as_str) == Some(&format!("refs/tags/{tag}")))
    else {
        return Ok(None);
    };
    let mut object = item
        .get("object")
        .cloned()
        .ok_or_else(|| Failure::new("Invalid tag object"))?;
    for _ in 0..5 {
        let kind = object.get("type").and_then(Value::as_str);
        let sha = object
            .get("sha")
            .and_then(Value::as_str)
            .ok_or_else(|| Failure::new("Invalid tag object"))?;
        if kind == Some("commit") {
            return Ok(Some(sha.to_owned()));
        }
        if kind != Some("tag") {
            return Err(Failure::new("Invalid tag object"));
        }
        let text = gh(
            program,
            &["api".to_owned(), format!("repos/{repo}/git/tags/{sha}")],
        )?;
        let tag_value: Value =
            serde_json::from_str(&text).map_err(|_| Failure::new("Invalid tag object"))?;
        object = tag_value
            .get("object")
            .cloned()
            .ok_or_else(|| Failure::new("Invalid tag object"))?;
    }
    Err(Failure::new("Tag nesting is too deep"))
}

fn manifest_platforms(
    manifest: &Value,
    version: &str,
    channel: Channel,
    mac_signed: bool,
    files: &BTreeMap<String, PathBuf>,
    public_key: &str,
) -> Result<()> {
    if manifest.get("version").and_then(Value::as_str) != Some(version)
        || manifest
            .get("freehandUpdateChannel")
            .and_then(Value::as_str)
            != Some(channel.name())
        || manifest.get("freehandMacSigned").and_then(Value::as_bool) != Some(mac_signed)
    {
        return Err(Failure::new(
            "Update metadata does not match publishing settings",
        ));
    }
    let platforms = manifest
        .get("platforms")
        .and_then(Value::as_object)
        .ok_or_else(|| Failure::new("Invalid update manifest"))?;
    let mut expected = BTreeMap::new();
    if mac_signed {
        let arm = format!("Freehand-{version}-arm64.app.tar.gz");
        expected.insert("darwin-aarch64-app", arm.clone());
        expected.insert("darwin-aarch64", arm);
        let intel = format!("Freehand-{version}.app.tar.gz");
        expected.insert("darwin-x86_64-app", intel.clone());
        expected.insert("darwin-x86_64", intel);
    }
    let linux = format!("Freehand-{version}.AppImage");
    expected.insert("linux-x86_64-appimage", linux.clone());
    expected.insert("linux-x86_64", linux);
    if platforms.len() != expected.len() {
        return Err(Failure::new("Update manifest has unexpected platforms"));
    }
    for (key, name) in expected {
        let entry = platforms
            .get(key)
            .ok_or_else(|| Failure::new(format!("Missing platform: {key}")))?;
        let url = entry
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| Failure::new("Invalid update URL"))?;
        let expected_url = format!("{RELEASES}/v{version}/{name}");
        if url != expected_url {
            return Err(Failure::new("Update URL is not the exact release asset"));
        }
        let signature = entry
            .get("signature")
            .and_then(Value::as_str)
            .ok_or_else(|| Failure::new("Missing update signature"))?;
        let signature_path = files
            .get(&format!("{name}.sig"))
            .ok_or_else(|| Failure::new("Missing update signature file"))?;
        let actual = read_signature(signature_path)?;
        if signature != actual {
            return Err(Failure::new(
                "Update signature does not match the release asset",
            ));
        }
        let artifact = files
            .get(&name)
            .ok_or_else(|| Failure::new("Missing update artifact"))?;
        verify_artifact(artifact, signature_path, public_key, version)?;
    }
    Ok(())
}

fn verify_checksum_file(
    directory: &Path,
    files: &BTreeMap<String, PathBuf>,
    checksum_name: &str,
    expected: &BTreeSet<String>,
) -> Result<()> {
    let text = fs::read_to_string(directory.join(checksum_name))?;
    let mut recorded = BTreeMap::new();
    for line in text.lines() {
        let (hash, name) = line
            .split_once("  ")
            .ok_or_else(|| Failure::new("Invalid checksum line"))?;
        if recorded.insert(name.to_owned(), hash.to_owned()).is_some() {
            return Err(Failure::new(format!("Duplicate checksum: {name}")));
        }
    }
    let actual: BTreeSet<_> = recorded.keys().cloned().collect();
    if &actual != expected {
        return Err(Failure::new(format!(
            "{checksum_name} does not cover the exact assets"
        )));
    }
    for (name, hash) in recorded {
        let path = files
            .get(&name)
            .ok_or_else(|| Failure::new("Checksum names a missing asset"))?;
        if sha256(path)? != hash {
            return Err(Failure::new(format!("Checksum mismatch: {name}")));
        }
    }
    Ok(())
}

fn verify_cli_checksums(
    directory: &Path,
    files: &BTreeMap<String, PathBuf>,
    version: &str,
) -> Result<()> {
    verify_checksum_file(directory, files, CLI_CHECKSUMS, &cli_names(version))
}

pub fn publish(options: PublishOptions<'_>) -> Result<()> {
    settings(options.version, options.channel, options.mac_signed)?;
    if options.commit.len() != 40
        || !options
            .commit
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(Failure::new("A full release commit is required"));
    }
    let files = collect(options.directory)?;
    validate_matrix(
        &files,
        options.version,
        options.mac_signed,
        options.public_key,
        options.cli,
    )?;
    if let Some(public_key) = options.public_key {
        let manifest_text = fs::read_to_string(options.directory.join(MANIFEST))?;
        let manifest: Value = serde_json::from_str(&manifest_text)
            .map_err(|_| Failure::new("Invalid update manifest"))?;
        manifest_platforms(
            &manifest,
            options.version,
            options.channel,
            options.mac_signed,
            &files,
            public_key,
        )?;
    }
    let mut native_checksums =
        expected_map(options.version, options.mac_signed, options.public_key);
    native_checksums.remove(CHECKSUMS);
    verify_checksum_file(options.directory, &files, CHECKSUMS, &native_checksums)?;
    if options.cli {
        verify_cli_checksums(options.directory, &files, options.version)?;
    }
    let tag = format!("v{}", options.version);
    if releases(options.gh, options.repo)?
        .iter()
        .any(|release| release.get("tag_name").and_then(Value::as_str) == Some(&tag))
    {
        return Err(Failure::new(
            "Release already exists; nothing was overwritten",
        ));
    }
    if let Some(sha) = tag_commit(options.gh, options.repo, &tag)?
        && sha != options.commit
    {
        return Err(Failure::new("Existing tag points to another commit"));
    }

    let mut notes = vec![format!(
        "Desktop {} build. Verify installation and upgrades on each target before publishing.",
        options.channel.name()
    )];
    if !options.mac_signed {
        notes.push(
            "macOS previews are ad-hoc signed, not notarized. Install manually; no in-place Mac updates."
                .to_owned(),
        );
    }
    notes.push(
        "Users of 0.1.0/0.1.1 must install a release containing the new updater manually once."
            .to_owned(),
    );

    let mut args = vec!["release".to_owned(), "create".to_owned(), tag.clone()];
    let mut names: Vec<_> = files.keys().cloned().collect();
    names.sort();
    for name in names {
        args.push(options.directory.join(&name).to_string_lossy().into_owned());
    }
    args.extend([
        "--repo".to_owned(),
        options.repo.to_owned(),
        "--draft".to_owned(),
        "--target".to_owned(),
        options.commit.to_owned(),
        "--title".to_owned(),
        format!("Freehand {}", options.version),
        "--notes".to_owned(),
        notes.join("\n\n"),
    ]);
    if options.channel == Channel::Preview {
        args.push("--prerelease".to_owned());
    }
    gh(options.gh, &args)?;
    Ok(())
}
