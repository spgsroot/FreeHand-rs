use std::fs;
use std::io;
use std::path::Path;

use serde_json::{Value, json};

use super::progress;

pub const SYSTEM_PROMPT: &str = include_str!("../freehand/prompt.md");
const FALLBACK_PROMPT: &str = "You are a coding agent.\n";

const DESCRIPTION: &str = concat!(
    "Required: a clear, concise description of what this command does, in active voice and in the ",
    "person's language. Never use words like 'complex' or 'risk'; just describe what it does. ",
    "Use plain words, not internal reasoning. Do not echo the command's text, flags or file paths: ",
    "the person often reads this description without seeing the command. ",
    "For simple commands (git, npm, standard CLI tools), keep it brief (about 5–10 English words, ",
    "or similarly concise in the person's language): ",
    "ls → 'List files in current directory'; git status → 'Show working tree status'; ",
    "npm install → 'Install package dependencies'. ",
    "For commands harder to parse at a glance (pipes, obscure flags, etc.), add enough context to ",
    "clarify what they do: find . -name '*.tmp' -delete → 'Find and delete temporary files recursively'; ",
    "git reset --hard origin/main → 'Discard all local changes and match remote main'; ",
    "curl -s url | jq '.data[]' → 'Fetch JSON from URL and extract data array elements'.",
);

pub fn tool_specs(user: &str) -> [Value; 1] {
    [json!({
        "type": "function",
        "name": "bash",
        "description": format!(concat!(
            "Run a bash command (bash -lc) as {} in the workdir from config.json. Returns combined stdout+stderr and the ",
            "exit code; the process group is killed after timeout_s seconds (default from config.json). For a job that ",
            "should keep running, start it detached and log to a file: nohup CMD > LOG 2>&1 &  then read LOG later."
        ), user),
        "parameters": {
            "type": "object",
            "properties": {
                "command": {"type": "string"},
                "timeout_s": {"type": "integer", "description": "seconds before the command is killed"},
                "description": {"type": "string", "description": DESCRIPTION},
            },
            "required": ["command", "description"],
            "additionalProperties": false,
        },
    })]
}

/// The session file stays editable: only the dispatched prompt has placeholders and opt-in instructions resolved.
pub fn load(session: &Path, image_part: &str, progress_updates: bool) -> io::Result<String> {
    let path = session.join("prompt.md");
    let source = match fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::write(&path, FALLBACK_PROMPT)?;
            return Ok(render(
                FALLBACK_PROMPT,
                session,
                image_part,
                progress_updates,
            ));
        }
        Err(error) => return Err(error),
    };
    Ok(render(&source, session, image_part, progress_updates))
}

fn render(source: &str, session: &Path, image_part: &str, progress_updates: bool) -> String {
    let mut prompt = source
        .replace(
            "{transcript_path}",
            &session.join("transcript.json").to_string_lossy(),
        )
        .replace("{image_part}", image_part);
    if progress_updates {
        prompt.push_str(progress::PROMPT);
    }
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendered_responses_prompt_and_tool_schema_match_the_legacy_exchange()
    -> Result<(), Box<dyn std::error::Error>> {
        let captured: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/legacy_profile/cli/provider_requests.json"
        )))?;
        let path = Path::new("/fixture/home/sessions/20260101-000000-abc123");
        let rendered = render(SYSTEM_PROMPT, path, "an input_image part", false);
        assert_eq!(rendered, captured[0]["instructions"]);
        assert_eq!(
            serde_json::to_value(tool_specs("fixture-user"))?,
            captured[0]["tools"]
        );
        Ok(())
    }

    #[test]
    fn loading_an_edit_replaces_the_prompt_without_persisting_optional_instructions()
    -> io::Result<()> {
        let session = tempfile::tempdir()?;
        let path = session.path();
        assert_eq!(load(path, "an image", false)?, FALLBACK_PROMPT);
        let source = "Session image: {image_part}.\n";
        let prompt_path = path.join("prompt.md");
        fs::write(&prompt_path, source)?;

        let with_progress = load(path, "an image", true)?;
        assert!(with_progress.starts_with("Session image: an image.\n"));
        assert!(with_progress.contains("## Progress updates"));
        assert_eq!(load(path, "an image", false)?, "Session image: an image.\n");
        assert_eq!(fs::read_to_string(prompt_path)?, source);
        Ok(())
    }
}
