//! Standalone stager for the release CLI archives: verify `SHA256SUMS-cli.txt`, extract the one
//! `freehand` member from each `freehand-<version>-<triple>.tar.gz`, check the ELF machine, and write
//! the wheel asset tree plus its manifest. No Python is involved.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use flate2::read::GzDecoder;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tar::Archive;

const ARCHES: [(&str, &str, &str); 2] = [
    (
        "x86_64",
        "x86_64-unknown-linux-gnu",
        "freehand-linux-x86_64",
    ),
    (
        "aarch64",
        "aarch64-unknown-linux-gnu",
        "freehand-linux-aarch64",
    ),
];
const ELF_MACHINE: [(&str, u16); 2] = [("x86_64", 62), ("aarch64", 183)];

#[derive(Debug)]
struct Args {
    release_dir: Option<PathBuf>,
    archives: BTreeMap<String, PathBuf>,
    checksums: Option<PathBuf>,
    out: PathBuf,
    pin: PathBuf,
    version: Option<String>,
    source_revision: Option<String>,
    source_checkout: Option<PathBuf>,
    check: bool,
}

fn usage() -> ! {
    eprintln!(
        "usage: freehand-harbor-stage (--release-dir DIR [--version V] | --x86_64-archive A --aarch64-archive A --checksums C) \
         --out ASSETS --source-revision SHA [--source-checkout DIR] [--pin native.json]\n       \
         freehand-harbor-stage --check --out ASSETS [--release-dir DIR] [--source-revision SHA]"
    );
    std::process::exit(2)
}

fn parse_args() -> Args {
    let mut args = Args {
        release_dir: None,
        archives: BTreeMap::new(),
        checksums: None,
        out: PathBuf::new(),
        pin: PathBuf::from("native.json"),
        version: None,
        source_revision: None,
        source_checkout: None,
        check: false,
    };
    let mut values = std::env::args().skip(1);
    while let Some(flag) = values.next() {
        let mut value = || values.next().unwrap_or_else(|| usage());
        match flag.as_str() {
            "--release-dir" => args.release_dir = Some(value().into()),
            "--x86_64-archive" => {
                args.archives.insert("x86_64".into(), value().into());
            }
            "--aarch64-archive" => {
                args.archives.insert("aarch64".into(), value().into());
            }
            "--checksums" => args.checksums = Some(value().into()),
            "--out" => args.out = value().into(),
            "--pin" => args.pin = value().into(),
            "--version" => args.version = Some(value()),
            "--source-revision" => args.source_revision = Some(value()),
            "--source-checkout" => args.source_checkout = Some(value().into()),
            "--check" => args.check = true,
            "-h" | "--help" => usage(),
            other => {
                eprintln!("unknown argument: {other}");
                usage();
            }
        }
    }
    if args.out.as_os_str().is_empty() {
        usage();
    }
    args
}

fn main() {
    if let Err(error) = run(parse_args()) {
        eprintln!("freehand-harbor-stage: {error}");
        std::process::exit(1);
    }
}

fn run(args: Args) -> Result<(), String> {
    let pin = read_pin(&args.pin)?;
    let version = args
        .version
        .clone()
        .or_else(|| {
            pin.get("version")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .ok_or_else(|| "native.json has no version and --version was not given".to_owned())?;
    let crate_version = env!("CARGO_PKG_VERSION");
    if version != crate_version {
        return Err(format!(
            "release version {version} does not match the adapter version {crate_version}"
        ));
    }
    if args.check {
        return check(&args, &pin, &version);
    }
    let source_revision = args.source_revision.clone().ok_or_else(|| {
        "--source-revision is required (the integration release checkout SHA)".to_owned()
    })?;
    verify_revision(&source_revision, args.source_checkout.as_deref())?;
    stage(&args, &pin, &version, &source_revision)
}

fn read_pin(path: &Path) -> Result<Value, String> {
    let raw = fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let pin: Value = serde_json::from_slice(&raw)
        .map_err(|error| format!("invalid pin {}: {error}", path.display()))?;
    if !pin.is_object() {
        return Err(format!("pin {} is not an object", path.display()));
    }
    Ok(pin)
}

fn verify_revision(revision: &str, checkout: Option<&Path>) -> Result<(), String> {
    if revision.len() != 40 || !revision.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "source revision {revision:?} is not a 40-hex commit SHA"
        ));
    }
    if let Some(checkout) = checkout {
        let output = Command::new("git")
            .arg("-C")
            .arg(checkout)
            .args(["rev-parse", "HEAD"])
            .output()
            .map_err(|error| format!("cannot run git in {}: {error}", checkout.display()))?;
        if !output.status.success() {
            return Err(format!("git rev-parse failed in {}", checkout.display()));
        }
        let head = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if head != revision {
            return Err(format!(
                "source checkout {} is at {head}, not the recorded {revision}",
                checkout.display()
            ));
        }
    }
    Ok(())
}

fn stage(args: &Args, pin: &Value, version: &str, revision: &str) -> Result<(), String> {
    let checksums = resolve_checksums(args)?;
    let checksum_map = read_checksums(&checksums)?;
    let mut manifest_targets = Map::new();
    let bin_dir = args.out.join("bin");
    fs::create_dir_all(&bin_dir)
        .map_err(|error| format!("cannot create {}: {error}", bin_dir.display()))?;
    for (arch, triple, file) in ARCHES {
        let archive = resolve_archive(args, version, arch, triple)?;
        let archive_name = archive
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("bad archive name: {}", archive.display()))?;
        let expected_name = format!("freehand-{version}-{triple}.tar.gz");
        if archive_name != expected_name {
            return Err(format!(
                "archive {} does not match the release contract {expected_name}",
                archive.display()
            ));
        }
        let archive_sha = verify_checksum(&checksums, &checksum_map, archive_name, &archive)?;
        let bytes = extract_freehand(&archive)?;
        let machine = elf_machine(&bytes)?;
        if machine != elf_machine_for(arch) {
            return Err(format!(
                "{archive_name}: ELF machine {machine}, expected {} for {arch}",
                elf_machine_for(arch)
            ));
        }
        let destination = bin_dir.join(file);
        fs::write(&destination, &bytes)
            .map_err(|error| format!("cannot write {}: {error}", destination.display()))?;
        set_executable(&destination)?;
        manifest_targets.insert(
            arch.into(),
            json!({
                "file": file,
                "triple": triple,
                "archive": archive_name,
                "archive_sha256": archive_sha,
                "sha256": sha256_bytes(&bytes),
            }),
        );
    }
    let manifest = json!({
        "schema": 1,
        "name": pin.get("name").and_then(Value::as_str).unwrap_or("freehand"),
        "version": version,
        "source_revision": revision,
        "release": {
            "archive": pin.pointer("/release/archive").and_then(Value::as_str)
                .unwrap_or("freehand-{version}-{triple}.tar.gz"),
            "checksums": pin.pointer("/release/checksums").and_then(Value::as_str)
                .unwrap_or("SHA256SUMS-cli.txt"),
        },
        "targets": manifest_targets,
    });
    let manifest_path = args.out.join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("cannot write {}: {error}", manifest_path.display()))?;
    println!(
        "staged {} {} from {revision} -> {}",
        version,
        manifest_targets
            .keys()
            .cloned()
            .collect::<Vec<_>>()
            .join(","),
        args.out.display()
    );
    Ok(())
}

fn resolve_checksums(args: &Args) -> Result<PathBuf, String> {
    if let Some(path) = &args.checksums {
        return Ok(path.clone());
    }
    let dir = args
        .release_dir
        .as_ref()
        .ok_or_else(|| "--release-dir or --checksums is required".to_owned())?;
    Ok(dir.join("SHA256SUMS-cli.txt"))
}

fn resolve_archive(
    args: &Args,
    version: &str,
    arch: &str,
    triple: &str,
) -> Result<PathBuf, String> {
    if let Some(path) = args.archives.get(arch) {
        return Ok(path.clone());
    }
    let dir = args
        .release_dir
        .as_ref()
        .ok_or_else(|| format!("no --{arch}-archive and no --release-dir"))?;
    Ok(dir.join(format!("freehand-{version}-{triple}.tar.gz")))
}

fn read_checksums(path: &Path) -> Result<BTreeMap<String, String>, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(hash), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        map.insert(name.trim_start_matches('*').to_owned(), hash.to_lowercase());
    }
    Ok(map)
}

fn verify_checksum(
    checksums: &Path,
    map: &BTreeMap<String, String>,
    name: &str,
    archive: &Path,
) -> Result<String, String> {
    let expected = map
        .get(name)
        .ok_or_else(|| format!("{} has no entry for {name}", checksums.display()))?;
    let actual = sha256_file(archive)?;
    if &actual != expected {
        return Err(format!(
            "{name}: SHA-256 mismatch in {} (expected {expected}, got {actual})",
            checksums.display()
        ));
    }
    Ok(actual)
}

fn extract_freehand(archive: &Path) -> Result<Vec<u8>, String> {
    let file = fs::File::open(archive)
        .map_err(|error| format!("cannot open {}: {error}", archive.display()))?;
    let decoder = GzDecoder::new(file);
    let mut tar = Archive::new(decoder);
    let mut found: Option<Vec<u8>> = None;
    let entries = tar
        .entries()
        .map_err(|error| format!("cannot read {}: {error}", archive.display()))?;
    for entry in entries {
        let mut entry =
            entry.map_err(|error| format!("bad tar member in {}: {error}", archive.display()))?;
        let path = entry
            .path()
            .map_err(|error| format!("bad tar path in {}: {error}", archive.display()))?
            .into_owned();
        safe_member(&path, archive)?;
        if path.file_name().and_then(|name| name.to_str()) == Some("freehand") {
            if found.is_some() {
                return Err(format!(
                    "{} has more than one freehand member",
                    archive.display()
                ));
            }
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).map_err(|error| {
                format!("cannot read freehand from {}: {error}", archive.display())
            })?;
            found = Some(bytes);
        }
    }
    found.ok_or_else(|| format!("{} has no freehand member", archive.display()))
}

fn safe_member(path: &Path, archive: &Path) -> Result<(), String> {
    if path.is_absolute()
        || path.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!(
            "{} contains an unsafe member: {}",
            archive.display(),
            path.display()
        ));
    }
    Ok(())
}

fn elf_machine_for(arch: &str) -> u16 {
    ELF_MACHINE
        .iter()
        .find(|(name, _)| *name == arch)
        .map(|(_, machine)| *machine)
        .unwrap_or(0)
}

fn elf_machine(bytes: &[u8]) -> Result<u16, String> {
    if bytes.len() < 20 || bytes[..4] != *b"\x7fELF" {
        return Err("staged CLI is not an ELF file".into());
    }
    if bytes[4] != 2 || bytes[5] != 1 {
        return Err("staged CLI is not a 64-bit little-endian ELF".into());
    }
    Ok(u16::from_le_bytes([bytes[18], bytes[19]]))
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        fs::File::open(path).map_err(|error| format!("cannot hash {}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("cannot hash {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn sha256_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn set_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("cannot chmod {}: {error}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn check(args: &Args, pin: &Value, version: &str) -> Result<(), String> {
    let manifest_path = args.out.join("manifest.json");
    let raw = fs::read(&manifest_path)
        .map_err(|error| format!("cannot read {}: {error}", manifest_path.display()))?;
    let manifest: Value = serde_json::from_slice(&raw)
        .map_err(|error| format!("invalid {}: {error}", manifest_path.display()))?;
    let manifest_version = manifest
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if manifest_version != version {
        return Err(format!("manifest version {manifest_version} != {version}"));
    }
    let revision = manifest
        .get("source_revision")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if revision.len() != 40 || !revision.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "manifest source_revision {revision:?} is not a 40-hex SHA"
        ));
    }
    if let Some(expected) = &args.source_revision
        && expected != revision
    {
        return Err(format!(
            "manifest source_revision {revision} != requested {expected}"
        ));
    }
    for (arch, _triple, file) in ARCHES {
        let path = args.out.join("bin").join(file);
        let bytes =
            fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let expected = manifest
            .pointer(&format!("/targets/{arch}/sha256"))
            .and_then(Value::as_str)
            .ok_or_else(|| format!("manifest has no sha256 for {arch}"))?;
        if sha256_bytes(&bytes) != expected {
            return Err(format!(
                "{} does not match the manifest sha256",
                path.display()
            ));
        }
        if elf_machine(&bytes) != Ok(elf_machine_for(arch)) {
            return Err(format!("{} has the wrong ELF machine", path.display()));
        }
        if let Some(dir) = &args.release_dir {
            let archive_name = manifest
                .pointer(&format!("/targets/{arch}/archive"))
                .and_then(Value::as_str)
                .ok_or_else(|| format!("manifest has no archive for {arch}"))?;
            let archive = dir.join(archive_name);
            let expected_archive = manifest
                .pointer(&format!("/targets/{arch}/archive_sha256"))
                .and_then(Value::as_str)
                .ok_or_else(|| format!("manifest has no archive sha256 for {arch}"))?;
            if sha256_file(&archive)? != expected_archive {
                return Err(format!(
                    "{} does not match the manifest archive sha256",
                    archive.display()
                ));
            }
        }
    }
    let _ = pin;
    println!("staged artifacts match {} ({revision})", args.out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tar::Builder;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "freehand-harbor-stage-{}-{name}",
            std::process::id()
        ))
    }

    fn archive_with(member: &str, bytes: &[u8]) -> PathBuf {
        let path = temp_path("archive.tar.gz");
        let file = fs::File::create(&path).unwrap();
        let encoder = GzEncoder::new(file, Compression::default());
        let mut builder = Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, member, bytes).unwrap();
        builder.finish().unwrap();
        builder.into_inner().unwrap().finish().unwrap();
        path
    }

    #[test]
    fn extracts_the_single_freehand_member() -> Result<(), Box<dyn std::error::Error>> {
        let path = archive_with(
            "freehand-0.1.2-x86_64-unknown-linux-gnu/freehand",
            b"\x7fELFxxxx",
        );
        let bytes = extract_freehand(&path)?;
        assert_eq!(bytes, b"\x7fELFxxxx");
        let _ = fs::remove_file(path);
        Ok(())
    }

    #[test]
    fn parses_checksum_lines_and_checks_the_elf_machine() -> Result<(), Box<dyn std::error::Error>>
    {
        let path = temp_path("SHA256SUMS-cli.txt");
        fs::write(
            &path,
            "a2ae0f57d359f9e7a6c1a33b39028bfc463b31a2a7e9d76f745b42cb0eb0994d  freehand-0.1.2-x86_64-unknown-linux-gnu.tar.gz\n",
        )?;
        let map = read_checksums(&path)?;
        assert_eq!(map.len(), 1);
        assert_eq!(
            map.get("freehand-0.1.2-x86_64-unknown-linux-gnu.tar.gz")
                .map(String::as_str),
            Some("a2ae0f57d359f9e7a6c1a33b39028bfc463b31a2a7e9d76f745b42cb0eb0994d")
        );
        let _ = fs::remove_file(path);
        assert_eq!(
            elf_machine(&[
                0x7f, b'E', b'L', b'F', 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 62, 0
            ])?,
            62
        );
        Ok(())
    }
}
