use std::collections::HashMap;
use std::env;
use std::ffi::CStr;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read};
use std::mem::MaybeUninit;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::project::{Instruction, Project};
use crate::mcp;

pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// The person's skills, then the trusted repository's and working directory's skills.
pub fn skill_dirs(home: &Path, project: &Project, include_project: bool) -> Vec<PathBuf> {
    skill_dirs_with_trust(
        home,
        project,
        include_project,
        project.trust(home) == Some(true),
    )
}

fn skill_dirs_with_trust(
    home: &Path,
    project: &Project,
    include_project: bool,
    trusted: bool,
) -> Vec<PathBuf> {
    let mut dirs = vec![home.join("skills")];
    if include_project && trusted {
        let root = project.key();
        for base in
            std::iter::once(root).chain((project.cwd != root).then_some(project.cwd.as_path()))
        {
            dirs.extend([base.join(".agents/skills"), base.join(".freehand/skills")]);
        }
    }
    dirs
}

/// Later directories override a skill without moving it from its first position.
pub fn skills(dirs: &[PathBuf]) -> Vec<Skill> {
    let mut ordered: Vec<Skill> = Vec::new();
    let mut index = HashMap::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<_> = entries
            .flatten()
            .map(|entry| entry.path().join("SKILL.md"))
            .collect();
        files.sort_unstable();
        for path in files {
            if !path.is_file() {
                continue;
            }
            let Ok(text) = read_prefix(&path, 8000) else {
                continue;
            };
            let text = before_char(&text, 8000).unwrap_or(&text);
            let (mut name, description) = front_matter(text);
            if name.is_empty() {
                let Some(parent) = path.parent().and_then(Path::file_name) else {
                    continue;
                };
                name = parent.to_string_lossy().into_owned();
            }
            let mut description = description.split_whitespace().collect::<Vec<_>>().join(" ");
            if let Some((end, _)) = description.char_indices().nth(500) {
                description.truncate(end);
            }
            let slot = *index.entry(name.clone()).or_insert(ordered.len());
            let skill = Skill {
                name,
                description,
                path,
            };
            if let Some(previous) = ordered.get_mut(slot) {
                *previous = skill;
            } else {
                ordered.push(skill);
            }
        }
    }
    ordered
}

/// The same context prefix once per session, before the person's first message.
pub fn render(
    home: &Path,
    project: &Project,
    settings: &Map<String, Value>,
    include_project: bool,
) -> io::Result<String> {
    render_with_trust(
        home,
        project,
        settings,
        include_project,
        project.trust(home) == Some(true),
    )
}

/// Render with consent already decided, as a session records it in `config.json` when it starts.
/// The project's files and skills are still read from the project's own working directory, so a
/// worktree can be trusted through its main project and loaded through the worktree.
pub fn render_with_trust(
    home: &Path,
    project: &Project,
    settings: &Map<String, Value>,
    include_project: bool,
    trusted: bool,
) -> io::Result<String> {
    let mut out = format!(
        "<context>\n<environment>\n{}\n</environment>\n",
        environment(project)
    );
    for instruction in project.instructions_with_trust(home, include_project, trusted) {
        let (tag, path) = match instruction {
            Instruction::User(path) => ("user_instructions", path),
            Instruction::Project(path) => ("project_instructions", path),
        };
        let text = read_prefix(&path, 40_000)?;
        let truncated;
        let text = match before_char(&text, 40_000) {
            Some(prefix) => {
                truncated = format!("{prefix}\n…[truncated; full file: {}]", path.display());
                truncated.as_str()
            }
            None => &text,
        };
        let _ = writeln!(
            out,
            "<{tag} path=\"{}\">\n{}\n</{tag}>",
            path.display(),
            text.trim()
        );
    }
    let listed = skills(&skill_dirs_with_trust(
        home,
        project,
        include_project,
        trusted,
    ));
    if !listed.is_empty() {
        out.push_str("<skills>\nInstructions the person keeps for particular kinds of task, one file each. Read a \
                      file when your task matches its description.\n");
        for skill in listed {
            let _ = writeln!(
                out,
                "- {}: {} ({})",
                skill.name,
                skill.description,
                skill.path.display()
            );
        }
        out.push_str("</skills>\n");
    }
    let servers = mcp::servers(settings);
    if !servers.is_empty() {
        let command = own_command()?;
        let _ = writeln!(
            out,
            "<mcp_servers>\nMCP servers the person has set up, reached from bash: \
            `{command} mcp tools <server>` lists a server's tools, `{command} mcp tools <server> <tool>` shows one with \
            its input schema, and `{command} mcp call <server> <tool> '<JSON arguments>'` calls it."
        );
        for name in servers.keys() {
            let _ = writeln!(out, "- {name}");
        }
        out.push_str("</mcp_servers>\n");
    }
    out.push_str("</context>\n\n");
    Ok(out)
}

fn before_char(text: &str, count: usize) -> Option<&str> {
    text.char_indices().nth(count).map(|(i, _)| &text[..i])
}

fn read_prefix(path: &Path, chars: u64) -> io::Result<String> {
    let mut buffer = Vec::new();
    File::open(path)?
        .take(4 * (chars + 1))
        .read_to_end(&mut buffer)?;
    let text = match String::from_utf8(buffer) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    };
    Ok(if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    })
}

pub(crate) fn front_matter(text: &str) -> (String, String) {
    let mut lines = text.lines();
    let mut name = String::new();
    let mut description = String::new();
    if lines.next().is_none_or(|line| line.trim() != "---") {
        return (name, description);
    }
    let mut key = "";
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        if !key.is_empty() && line.starts_with([' ', '\t']) {
            let target = match key {
                "name" => &mut name,
                "description" => &mut description,
                _ => continue,
            };
            if !target.is_empty() && !line.trim().is_empty() {
                target.push(' ');
            }
            target.push_str(line.trim());
        } else if let Some((field, value)) = line.split_once(':') {
            let field = field.trim();
            if field.is_empty() || field.starts_with('#') {
                continue;
            }
            key = field;
            let value = value.trim();
            let value = if matches!(value, ">" | "|" | ">-" | "|-") {
                ""
            } else {
                value.trim_matches(['\'', '"'])
            };
            match key {
                "name" => name = value.to_owned(),
                "description" => description = value.to_owned(),
                _ => {}
            }
        }
    }
    (name, description)
}

fn environment(project: &Project) -> String {
    let mut name = env::consts::OS.to_owned();
    let mut release = String::new();
    let mut machine = env::consts::ARCH.to_owned();
    let mut uts = MaybeUninit::<libc::utsname>::uninit();
    // uname initializes fixed-size, NUL-terminated fields when it succeeds.
    if unsafe { libc::uname(uts.as_mut_ptr()) } == 0 {
        let uts = unsafe { uts.assume_init() };
        let field = |value: &[libc::c_char]| {
            unsafe { CStr::from_ptr(value.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        };
        name = field(&uts.sysname);
        release = field(&uts.release);
        machine = field(&uts.machine);
    }
    #[cfg(target_os = "macos")]
    if name == "Darwin" {
        name = "macOS".to_owned();
        let mut text = [0u8; 64];
        let mut size = text.len();
        let result = unsafe {
            libc::sysctlbyname(
                c"kern.osproductversion".as_ptr(),
                text.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if result == 0
            && let Ok(value) = CStr::from_bytes_until_nul(&text[..size])
        {
            release = value.to_string_lossy().into_owned();
        }
    }
    let shell = env::var_os("SHELL")
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| "sh".into());
    let shell = Path::new(&shell)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let mut out = format!(
        "cwd: {}\nos: {name} {release} ({machine})\nshell: {shell} (commands run in bash -lc)\ndate: {}",
        project.cwd.display(),
        chrono::Local::now().format("%Y-%m-%d")
    );
    if let Some(root) = &project.git_root {
        let _ = write!(out, "\ngit repository: {}", root.display());
    }
    out
}

fn own_command() -> io::Result<String> {
    let exe = env::current_exe()?;
    let found = env::var_os("PATH").and_then(|path| {
        env::split_paths(&path)
            .map(|dir| dir.join("freehand"))
            .find(|path| {
                path.metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            })
    });
    if found
        .and_then(|path| path.canonicalize().ok())
        .zip(exe.canonicalize().ok())
        .is_some_and(|(a, b)| a == b)
    {
        return Ok("freehand".to_owned());
    }
    let exe = exe.to_string_lossy();
    if exe
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&byte))
    {
        Ok(exe.into_owned())
    } else {
        Ok(format!("'{}'", exe.replace('\'', "'\"'\"'")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn context_preserves_trust_precedence_limits_and_mcp_names()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let home = dir.path().join("home");
        let root = dir.path().join("repo");
        let cwd = root.join("nested");
        let project = Project {
            cwd: cwd.clone(),
            git_root: Some(root.clone()),
        };
        let personal_skill = home.join("skills/release/SKILL.md");
        fs::create_dir_all(personal_skill.parent().unwrap())?;
        fs::write(
            &personal_skill,
            "---\nname: release\ndescription: >\n  Build and tag.\n  Upload.\n---\nbody",
        )?;
        let project_skill = cwd.join(".agents/skills/project/SKILL.md");
        fs::create_dir_all(project_skill.parent().unwrap())?;
        fs::write(
            &project_skill,
            "---\nname: release\ndescription: 'Use the project release workflow'\n---\nbody",
        )?;
        fs::write(home.join("AGENTS.md"), "person rules\r\n")?;
        fs::write(root.join("AGENTS.md"), "repository rules")?;
        let instructions = cwd.join("CLAUDE.md");
        fs::write(
            &instructions,
            format!("{}never in context", "é".repeat(40_000)),
        )?;
        let config = json!({"mcp_servers": {"local-only": {"command": "do not include command"}, "nope": {}}});
        let settings = config.as_object().unwrap();
        let untrusted = render(&home, &project, settings, true)?;
        assert!(untrusted.contains("person rules\n</user_instructions>"));
        assert!(!untrusted.contains("repository rules"));
        assert!(untrusted.contains("- release: Build and tag. Upload."));
        assert!(!untrusted.contains("project release workflow"));
        assert!(untrusted.contains("\n- local-only\n</mcp_servers>"));
        assert!(!untrusted.contains("do not include command"));
        assert!(!untrusted.contains("nope"));
        project.set_trust(&home, true)?;
        let trusted = render(&home, &project, settings, true)?;
        assert!(trusted.find("person rules").unwrap() < trusted.find("repository rules").unwrap());
        assert!(trusted.contains(&format!(
            "\n…[truncated; full file: {}]",
            instructions.display()
        )));
        assert!(!trusted.contains("never in context"));
        assert!(trusted.contains("- release: Use the project release workflow"));
        assert!(!trusted.contains("Build and tag."));
        let opted_out = render(&home, &project, settings, false)?;
        assert_eq!(
            opted_out.split_once("</environment>").unwrap().1,
            untrusted.split_once("</environment>").unwrap().1
        );
        Ok(())
    }
}
