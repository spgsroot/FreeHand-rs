//! Host-side staging: pick the Linux Freehand binary for the container architecture, write
//! `config.json`/`task.md`/`prompt.md`, and build the in-container install/run commands.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub const ENV_NOTE: &str =
    "<environment>\ncwd: /app (the task's container; you are {user})\n</environment>\n\n";
pub const DEFAULT_ROOT: &str = "/freehand";
pub const ROOT_CANDIDATES: [&str; 3] = [
    "$HOME/.freehand/session",
    "/tmp/.freehand/session",
    "/var/tmp/.freehand/session",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_lowercase().as_str() {
            "x86_64" | "amd64" => Ok(Self::X86_64),
            "aarch64" | "arm64" => Ok(Self::Aarch64),
            other => Err(format!(
                "freehand setup failed: unsupported container architecture {other:?} (expected x86_64/amd64 or aarch64/arm64)"
            )),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }

    fn env_suffix(self) -> &'static str {
        match self {
            Self::X86_64 => "X86_64",
            Self::Aarch64 => "AARCH64",
        }
    }

    fn archive_name(self) -> String {
        format!("freehand-linux-{}", self.name())
    }
}

/// Where the Linux binary comes from. The exact file name is part of the contract with the
/// native release: `freehand-linux-x86_64` / `freehand-linux-aarch64`.
pub fn select_binary(
    arch: Arch,
    env: &HashMap<String, String>,
    package_root: &Path,
    asset_root: Option<&Path>,
) -> Result<PathBuf, String> {
    let exact = env
        .get("FREEHAND_HARBOR_BIN")
        .filter(|value| !value.is_empty());
    if let Some(path) = exact {
        return require_file(Path::new(path), "FREEHAND_HARBOR_BIN");
    }
    let key = format!("FREEHAND_HARBOR_BIN_{}", arch.env_suffix());
    if let Some(path) = env.get(&key).filter(|value| !value.is_empty()) {
        return require_file(Path::new(path), &key);
    }
    let name = arch.archive_name();
    let candidates = [
        env.get("FREEHAND_HARBOR_BIN_DIR")
            .filter(|value| !value.is_empty())
            .map(|dir| Path::new(dir).join(&name)),
        asset_root.map(|root| root.join("bin").join(&name)),
        Some(package_root.join("bin").join(&name)),
    ];
    let tried: Vec<String> = candidates
        .iter()
        .flatten()
        .map(|path| path.display().to_string())
        .collect();
    for candidate in candidates.iter().flatten() {
        if candidate.is_file() {
            if asset_root.is_some_and(|root| candidate.starts_with(root)) {
                verify_asset(asset_root.unwrap_or(Path::new("")), arch, candidate)?;
            }
            return Ok(candidate.clone());
        }
    }
    Err(format!(
        "freehand: no Linux {} binary staged for the task container; set FREEHAND_HARBOR_BIN to a Linux \
         Freehand binary, or FREEHAND_HARBOR_BIN_DIR / FREEHAND_HARBOR_BIN_{} to a directory holding {name}; tried: {}",
        arch.name(),
        arch.env_suffix(),
        tried.join(", ")
    ))
}

/// When a packaged asset set carries `manifest.json`, the staged CLI is pinned to its SHA-256.
fn verify_asset(root: &Path, arch: Arch, path: &Path) -> Result<(), String> {
    let manifest = root.join("manifest.json");
    let raw = match fs::read(&manifest) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(format!(
                "freehand: cannot read the packaged native manifest {}: {error}",
                manifest.display()
            ));
        }
    };
    let manifest: Value = serde_json::from_slice(&raw).map_err(|error| {
        format!(
            "freehand: invalid native manifest {}: {error}",
            manifest.display()
        )
    })?;
    let expected = manifest
        .get("targets")
        .and_then(|targets| targets.get(arch.name()))
        .and_then(|target| target.get("sha256"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            format!(
                "freehand: native manifest has no sha256 for {}",
                arch.name()
            )
        })?;
    let actual = sha256(path)?;
    if actual != expected {
        return Err(format!(
            "freehand: packaged {} does not match the pinned sha256 (expected {expected}, got {actual})",
            path.display()
        ));
    }
    Ok(())
}

fn sha256(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|error| {
        format!(
            "freehand: cannot read {} for hashing: {error}",
            path.display()
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = std::io::Read::read(&mut file, &mut buffer)
            .map_err(|error| format!("freehand: cannot hash {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn require_file(path: &Path, source: &str) -> Result<PathBuf, String> {
    if !path.is_file() {
        return Err(format!(
            "freehand: {source} points at {}, which is not a file",
            path.display()
        ));
    }
    if fs::metadata(path)
        .map(|meta| meta.len() == 0)
        .unwrap_or(true)
    {
        return Err(format!(
            "freehand: {source} points at {}, which is empty",
            path.display()
        ));
    }
    Ok(path.to_path_buf())
}

pub fn task_markdown(user: &str, instruction: &str) -> String {
    format!(
        "{}{}\n",
        ENV_NOTE.replace("{user}", user),
        instruction.trim()
    )
}

/// A staged upload tree, deleted when the adapter drops it.
pub struct Stage {
    stage: String,
    dir: PathBuf,
    uploads: Vec<(PathBuf, String)>,
}

impl Stage {
    pub fn create(
        root: &str,
        user: &str,
        instruction: &str,
        config: &Map<String, Value>,
        prompt_path: &Path,
        binary: &Path,
    ) -> Result<Self, String> {
        let prompt = fs::read(prompt_path).map_err(|error| {
            format!(
                "freehand: cannot read the packaged prompt {}: {error}",
                prompt_path.display()
            )
        })?;
        let dir = unique_temp_dir()?;
        let stage = format!("{root}.stage");
        let result = (|| -> Result<Vec<(PathBuf, String)>, String> {
            let config_path = dir.join("config.json");
            let task_path = dir.join("task.md");
            let staged_prompt = dir.join("prompt.md");
            let staged_binary = dir.join("freehand");
            fs::write(&config_path, config_json(config)?)
                .map_err(|error| format!("freehand: cannot stage config.json: {error}"))?;
            fs::write(&task_path, task_markdown(user, instruction))
                .map_err(|error| format!("freehand: cannot stage task.md: {error}"))?;
            fs::write(&staged_prompt, prompt)
                .map_err(|error| format!("freehand: cannot stage prompt.md: {error}"))?;
            fs::copy(binary, &staged_binary)
                .map_err(|error| format!("freehand: cannot stage {}: {error}", binary.display()))?;
            set_mode(&config_path, 0o644)?;
            set_mode(&task_path, 0o644)?;
            set_mode(&staged_prompt, 0o644)?;
            set_mode(&staged_binary, 0o755)?;
            Ok(vec![
                (staged_binary, format!("{stage}/freehand")),
                (staged_prompt, format!("{stage}/prompt.md")),
                (config_path, format!("{stage}/config.json")),
                (task_path, format!("{stage}/task.md")),
            ])
        })();
        match result {
            Ok(uploads) => Ok(Self {
                stage,
                dir,
                uploads,
            }),
            Err(error) => {
                let _ = fs::remove_dir_all(&dir);
                Err(error)
            }
        }
    }

    pub fn uploads(&self) -> Vec<(String, String)> {
        self.uploads
            .iter()
            .map(|(local, remote)| (local.display().to_string(), remote.clone()))
            .collect()
    }

    pub fn stage_path(&self) -> &str {
        &self.stage
    }

    pub fn cleanup(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn config_json(config: &Map<String, Value>) -> Result<String, String> {
    let mut text = serde_json::to_string_pretty(&Value::Object(config.clone()))
        .map_err(|error| format!("freehand: cannot serialize config.json: {error}"))?;
    text.push('\n');
    Ok(text)
}

fn unique_temp_dir() -> Result<PathBuf, String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let base = std::env::temp_dir();
    for _ in 0..100 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!(
            "freehand-harbor-{}-{nanos}-{serial}",
            std::process::id()
        ));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "freehand: cannot create a staging directory: {error}"
                ));
            }
        }
    }
    Err("freehand: could not create a unique staging directory".into())
}

fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|error| {
            format!(
                "freehand: cannot set mode {mode:o} on {}: {error}",
                path.display()
            )
        })?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

pub fn user_command() -> &'static str {
    "id -un 2>/dev/null || id -u"
}

pub fn arch_command() -> &'static str {
    "uname -m"
}

pub fn root_probe_command(root: &str) -> String {
    let mut candidates = vec![root.to_owned()];
    for candidate in ROOT_CANDIDATES {
        if !candidates.iter().any(|existing| existing == candidate) {
            candidates.push(candidate.to_owned());
        }
    }
    let probes: Vec<String> = candidates
        .iter()
        .map(|candidate| {
            let assignment = if candidate.starts_with('$') {
                format!("\"{candidate}\"")
            } else {
                shell_quote(candidate)
            };
            format!(
                "r={assignment}; mkdir -p \"$r/log\" \"$r/.state\" \"$r/bin\" 2>/dev/null && \
                 touch \"$r/.state/.w\" 2>/dev/null && {{ rm -f \"$r/.state/.w\"; echo \"$r\"; exit 0; }}"
            )
        })
        .collect();
    format!("sh -c {}", shell_quote(&probes.join("; ")))
}

pub fn pick_root(stdout: &str, stderr: &str) -> Result<String, String> {
    let picked = stdout
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("");
    if picked.is_empty() {
        return Err(format!(
            "freehand setup failed: no writable harness root among {ROOT_CANDIDATES:?} plus the configured root: {}",
            tail(stderr, 400)
        ));
    }
    Ok(picked.to_owned())
}

pub fn setup_command(root: &str) -> String {
    format!(
        "mkdir -p {}/log {}/.state {}/bin",
        shell_quote(root),
        shell_quote(root),
        shell_quote(root)
    )
}

pub fn stage_reset_command(stage: &str) -> String {
    format!("rm -rf {0} && mkdir -p {0}", shell_quote(stage))
}

pub fn install_command(root: &str, stage: &str) -> String {
    let root = shell_quote(root);
    let staged = |name: &str| shell_quote(&format!("{stage}/{name}"));
    format!(
        "set -e; cd {root}; mkdir -p bin log .state; cp {} bin/freehand; \
         cp {} {} {} .; \
         rm -rf {} 2>/dev/null || true; chmod 755 bin/freehand; chmod -R u+rwX .",
        staged("freehand"),
        staged("prompt.md"),
        staged("config.json"),
        staged("task.md"),
        shell_quote(stage)
    )
}

pub fn run_command(root: &str) -> String {
    format!(
        "{} benchmark {}",
        shell_quote(&format!("{root}/bin/freehand")),
        shell_quote(root)
    )
}

pub fn meta_command(root: &str) -> String {
    format!("cat {}/.state/meta.json 2>/dev/null", shell_quote(root))
}

pub fn install_error(root: &str, user: &str, code: i32, stdout: &str, stderr: &str) -> String {
    format!(
        "freehand: could not install the native harness into {root} (agent user {user}, exit {code}): {}",
        tail(&format!("{stdout}{stderr}"), 900)
    )
}

pub fn stage_error(stage: &str, code: i32, stdout: &str, stderr: &str) -> String {
    format!(
        "freehand: could not create the upload stage {stage} (exit {code}): {}",
        tail(&format!("{stdout}{stderr}"), 900)
    )
}

pub fn setup_error(root: &str, code: i32, stdout: &str, stderr: &str) -> String {
    format!(
        "freehand setup failed: cannot create the harness directories under {root} (exit {code}): {}",
        tail(&format!("{stdout}{stderr}"), 900)
    )
}

pub fn summary(model: &str, effort: &str, api_base: &str) -> String {
    format!("model={model} effort={effort} api={api_base}")
}

pub fn tail(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut start = text.len() - limit;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

/// POSIX single-quote quoting; Harbor paths may contain spaces after a `session_root` override.
pub fn shell_quote(text: &str) -> String {
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@%+,=".contains(c))
    {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn architecture_names_cover_the_distro_spellings() {
        assert_eq!(Arch::parse("x86_64\n").unwrap(), Arch::X86_64);
        assert_eq!(Arch::parse("amd64").unwrap(), Arch::X86_64);
        assert_eq!(Arch::parse("aarch64").unwrap(), Arch::Aarch64);
        assert_eq!(Arch::parse("arm64\n").unwrap(), Arch::Aarch64);
        assert!(Arch::parse("riscv64").is_err());
    }

    #[test]
    fn explicit_binary_wins_then_the_arch_variable_then_the_directory() {
        let tmp = std::env::temp_dir();
        let exact = tmp.join("freehand-exact-test");
        let arch = tmp.join("freehand-arch-test");
        let dir = tmp.join("freehand-dir-test");
        fs::write(&exact, b"exact").unwrap();
        fs::write(&arch, b"arch").unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("freehand-linux-x86_64"), b"dir").unwrap();
        let root = tmp.join("freehand-package-test");
        let selected = select_binary(
            Arch::X86_64,
            &env(&[
                ("FREEHAND_HARBOR_BIN", exact.to_str().unwrap()),
                ("FREEHAND_HARBOR_BIN_X86_64", arch.to_str().unwrap()),
                ("FREEHAND_HARBOR_BIN_DIR", dir.to_str().unwrap()),
            ]),
            &root,
            None,
        )
        .unwrap();
        assert_eq!(selected, exact);
        let selected = select_binary(
            Arch::X86_64,
            &env(&[
                ("FREEHAND_HARBOR_BIN_X86_64", arch.to_str().unwrap()),
                ("FREEHAND_HARBOR_BIN_DIR", dir.to_str().unwrap()),
            ]),
            &root,
            None,
        )
        .unwrap();
        assert_eq!(selected, arch);
        let selected = select_binary(
            Arch::Aarch64,
            &env(&[("FREEHAND_HARBOR_BIN_DIR", dir.to_str().unwrap())]),
            &root,
            None,
        )
        .unwrap_err();
        assert!(selected.contains("freehand-linux-aarch64"));
        let _ = fs::remove_file(exact);
        let _ = fs::remove_file(arch);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn packaged_assets_are_selected_for_the_arch_and_checked_against_the_manifest()
    -> Result<(), Box<dyn std::error::Error>> {
        let root =
            std::env::temp_dir().join(format!("freehand-assets-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let bin = root.join("bin");
        fs::create_dir_all(&bin)?;
        let x86 = bin.join("freehand-linux-x86_64");
        let arm = bin.join("freehand-linux-aarch64");
        fs::write(&x86, b"x86-binary")?;
        fs::write(&arm, b"arm-binary")?;
        let manifest = serde_json::json!({
            "targets": {
                "x86_64": {"file": "freehand-linux-x86_64", "sha256": sha256(&x86)?},
                "aarch64": {"file": "freehand-linux-aarch64", "sha256": sha256(&arm)?},
            }
        });
        fs::write(root.join("manifest.json"), serde_json::to_vec(&manifest)?)?;
        let package = root.join("package");
        let selected = select_binary(Arch::Aarch64, &HashMap::new(), &package, Some(&root))?;
        assert_eq!(selected, arm);
        fs::write(&arm, b"tampered")?;
        let error =
            select_binary(Arch::Aarch64, &HashMap::new(), &package, Some(&root)).unwrap_err();
        assert!(error.contains("sha256"), "{error}");
        let _ = fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn a_missing_binary_lists_the_env_contract() {
        let error = select_binary(
            Arch::X86_64,
            &HashMap::new(),
            Path::new("/no/such/freehand"),
            None,
        )
        .unwrap_err();
        assert!(error.contains("FREEHAND_HARBOR_BIN"));
        assert!(error.contains("FREEHAND_HARBOR_BIN_DIR"));
        assert!(error.contains("freehand-linux-x86_64"));
    }

    #[test]
    fn task_markdown_carries_the_cwd_user_and_trimmed_instruction() {
        let task = task_markdown("bench-user", "  Do the thing.\n\n");
        assert_eq!(
            task,
            "<environment>\ncwd: /app (the task's container; you are bench-user)\n</environment>\n\nDo the thing.\n"
        );
    }

    #[test]
    fn the_probe_keeps_the_configured_root_first_and_skips_duplicates() {
        let command = root_probe_command("/freehand");
        assert!(command.starts_with("sh -c "));
        assert!(command.find("/freehand").unwrap() < command.find("$HOME").unwrap());
        let probe = root_probe_command("/tmp/.freehand/session");
        assert_eq!(
            probe.matches("r=/tmp/.freehand/session;").count(),
            1,
            "{probe}"
        );
        assert!(
            probe.contains("r=\"/tmp/.freehand/session\";")
                || probe.contains("r=/tmp/.freehand/session;"),
            "{probe}"
        );
    }

    #[test]
    fn staging_writes_the_four_uploads_with_predictable_modes() {
        let tmp = std::env::temp_dir().join(format!("freehand-stage-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let prompt = tmp.join("prompt.md");
        let binary = tmp.join("binary");
        fs::write(&prompt, "system prompt\n").unwrap();
        fs::write(&binary, "ELF").unwrap();
        let mut config = Map::new();
        config.insert("stream".into(), json!(false));
        let mut stage = Stage::create(
            "/freehand",
            "bench-user",
            "Fix it.",
            &config,
            &prompt,
            &binary,
        )
        .unwrap();
        let uploads = stage.uploads();
        assert_eq!(uploads.len(), 4);
        assert_eq!(uploads[0].1, "/freehand.stage/freehand");
        assert_eq!(uploads[1].1, "/freehand.stage/prompt.md");
        assert_eq!(uploads[2].1, "/freehand.stage/config.json");
        assert_eq!(uploads[3].1, "/freehand.stage/task.md");
        for (local, _) in &uploads {
            assert!(Path::new(local).is_file(), "{local}");
        }
        let task = fs::read_to_string(&uploads[3].0).unwrap();
        assert!(task.contains("you are bench-user"));
        let command = install_command("/freehand", stage.stage_path());
        assert!(command.contains("cp /freehand.stage/freehand bin/freehand"));
        assert!(run_command("/freehand").ends_with("benchmark /freehand"));
        stage.cleanup();
        assert!(!Path::new(&uploads[0].0).exists());
        let _ = fs::remove_dir_all(tmp);
    }

    #[test]
    fn shell_quoting_survives_spaces_and_quotes() {
        assert_eq!(shell_quote("plain/path"), "plain/path");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn pick_root_uses_the_last_nonempty_probe_line() {
        assert_eq!(
            pick_root("noise\n/tmp/session\n\n", "").unwrap(),
            "/tmp/session"
        );
        let error = pick_root("", "permission denied").unwrap_err();
        assert!(error.contains("no writable harness root"));
        assert!(error.contains("permission denied"));
    }
}
