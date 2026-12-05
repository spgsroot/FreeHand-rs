use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::process::Command;
use tokio::time::timeout;

use super::settings;

/// The physical working directory and the repository identity used for project trust.
pub struct Project {
    pub cwd: PathBuf,
    pub git_root: Option<PathBuf>,
}

impl Project {
    pub async fn discover(cwd: &Path) -> io::Result<Self> {
        let cwd = fs::canonicalize(cwd)?;
        let mut git = Command::new("git");
        git.args(["-c", "core.fsmonitor=false", "rev-parse", "--show-toplevel"])
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let git_root = match timeout(Duration::from_secs(5), git.output()).await {
            Ok(Ok(out)) if out.status.success() => std::str::from_utf8(&out.stdout)
                .ok()
                .map(str::trim)
                .filter(|root| !root.is_empty())
                .map(PathBuf::from),
            _ => None,
        };
        Ok(Self { cwd, git_root })
    }

    pub fn key(&self) -> &Path {
        self.git_root.as_deref().unwrap_or(&self.cwd)
    }

    pub fn trust(&self, home: &Path) -> Option<bool> {
        let settings = settings::load(home);
        match settings
            .get("projects")?
            .get(self.key().to_str()?)?
            .as_str()?
        {
            "trusted" => Some(true),
            "untrusted" => Some(false),
            _ => None,
        }
    }

    pub fn set_trust(&self, home: &Path, trusted: bool) -> settings::Result<()> {
        let key = self.key().to_string_lossy();
        settings::update(home, |settings| {
            let projects = settings
                .entry("projects")
                .or_insert_with(|| Value::Object(Map::new()));
            if !projects.is_object() {
                *projects = Value::Object(Map::new());
            }
            projects[key.as_ref()] = Value::from(if trusted { "trusted" } else { "untrusted" });
            Ok(())
        })
    }

    /// Person instructions always apply. Project files load in outer-to-inner order only after consent.
    pub fn instructions(&self, home: &Path, include_project: bool) -> Vec<Instruction> {
        self.instructions_with_trust(home, include_project, self.trust(home) == Some(true))
    }

    /// The same list when the caller already holds the consent decision, as a session records it
    /// in `config.json` at creation.
    pub(crate) fn instructions_with_trust(
        &self,
        home: &Path,
        include_project: bool,
        trusted: bool,
    ) -> Vec<Instruction> {
        let mut found = Vec::new();
        let user = home.join("AGENTS.md");
        if user.is_file() {
            found.push(Instruction::User(user));
        }
        if include_project && trusted {
            let dirs: Vec<_> = self
                .cwd
                .ancestors()
                .take_while(|dir| dir.starts_with(self.key()))
                .collect();
            for dir in dirs.into_iter().rev() {
                if let Some(path) = ["AGENTS.md", "CLAUDE.md"]
                    .into_iter()
                    .map(|name| dir.join(name))
                    .find(|path| path.is_file())
                {
                    found.push(Instruction::Project(path));
                }
            }
        }
        found
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Instruction {
    User(PathBuf),
    Project(PathBuf),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn project_instruction_order_and_trust_follow_the_repository()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let path = root.path().canonicalize()?;
        let home = path.join("profile");
        let repo = path.join("repository");
        let inner = repo.join("src");
        fs::create_dir(&home)?;
        fs::create_dir_all(&inner)?;
        let status = Command::new("git")
            .args(["init", "-q", "--template="])
            .current_dir(&repo)
            .status()
            .await?;
        assert!(status.success());
        let user = home.join("AGENTS.md");
        let outer = repo.join("CLAUDE.md");
        let closer = inner.join("AGENTS.md");
        for file in [
            &user,
            &outer,
            &closer,
            &inner.join("CLAUDE.md"),
            &path.join("AGENTS.md"),
        ] {
            fs::write(file, "fixture instructions\n")?;
        }
        let project = Project::discover(&inner).await?;
        assert_eq!(project.key(), repo);
        assert_eq!(project.trust(&home), None);
        assert_eq!(
            project.instructions(&home, true),
            [Instruction::User(user.clone())]
        );

        project.set_trust(&home, true)?;
        assert_eq!(Project::discover(&repo).await?.trust(&home), Some(true));
        assert_eq!(
            project.instructions(&home, true),
            [
                Instruction::User(user.clone()),
                Instruction::Project(outer),
                Instruction::Project(closer)
            ]
        );
        assert_eq!(
            project.instructions(&home, false),
            [Instruction::User(user.clone())]
        );

        Project::discover(&repo).await?.set_trust(&home, false)?;
        assert_eq!(project.trust(&home), Some(false));
        assert_eq!(project.instructions(&home, true), [Instruction::User(user)]);
        Ok(())
    }
}
