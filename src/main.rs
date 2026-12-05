use std::error::Error;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local};
use clap::{Parser, Subcommand};
use freehand::mcp;
use freehand::runtime::providers::copilot;
use freehand::runtime::responses_turn::{self, CompactionEvent, Event, Outcome, Turn, Usage};
use freehand::runtime::{
    Cancel, auth as runtime_auth, benchmark, config,
    user_hooks::{TurnStatus, UserHooks},
};
use freehand::storage::session_lock;
use freehand::storage::transcript;
use freehand::storage::{
    auth, history, home, html_export, project::Project, session_start, sessions, settings,
    snapshots, write_private,
};
use freehand::title;
use freehand::tui::commands::{self, Outcome as CommandOutcome};
use freehand::tui::input::{InputEditor, InputEvent, InputHistory, run_terminal_with};
use freehand::tui::{render, screen};
use serde_json::{Map, Value, json};

mod cli_auth;
mod cli_check;
mod cli_maintenance;
mod cli_models;
mod cli_stats;
mod cli_trace;
mod update;

/// What a headless run in an untrusted folder is told before it starts (`cli.UNTRUSTED_HEADLESS`).
const UNTRUSTED_HEADLESS: &str = "This folder is not trusted, so its AGENTS.md and project skills are left out. To \
                                   load them, run `freehand` here once and trust the folder.";

#[derive(Parser)]
#[command(version, about, subcommand_precedence_over_arg = true)]
struct Cli {
    /// Run TASK without the interactive UI; activity goes to stderr, the final summary to stdout.
    /// `-p -` reads TASK from standard input.
    #[arg(short = 'p', long = "print", value_name = "TASK")]
    task: Option<String>,
    /// With -p: print one JSON event per line on stdout, then the result.
    #[arg(long)]
    json: bool,
    /// Continue the most recent session in this directory (with -p: TASK is its next message).
    #[arg(short = 'c', long = "continue")]
    cont: bool,
    /// Resume a session by ID (prefix), or pick one from this directory.
    #[arg(long, value_name = "SESSION", num_args = 0..=1, default_missing_value = "")]
    resume: Option<String>,
    /// With --resume or -c: go on in a copy, leaving the session as it was.
    #[arg(long, visible_alias = "fork-session")]
    fork: bool,
    /// Model for this session.
    #[arg(long)]
    model: Option<String>,
    /// Reasoning effort for this session.
    #[arg(long, value_name = "EFFORT", value_parser = ["low", "medium", "high", "xhigh", "max"])]
    effort: Option<String>,
    /// The model API to use for a new session.
    #[arg(
        long,
        value_name = "PROVIDER",
        value_parser = clap::builder::PossibleValuesParser::new(
            config::PROVIDERS.iter().map(|provider| provider.name)
        )
    )]
    provider: Option<String>,
    /// API base URL, e.g. https://openrouter.ai/api/v1 for --provider openai-chat.
    #[arg(long)]
    api_base: Option<String>,
    /// Environment variable that holds the API key.
    #[arg(long)]
    api_key_env: Option<String>,
    /// The session's first message.
    #[arg(value_name = "MESSAGE")]
    first: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Continue with ChatGPT, or save an API key for a service.
    Login {
        /// chatgpt, or a service whose key is saved.
        #[arg(value_name = "SERVICE", default_value = "chatgpt", value_parser = cli_auth::service_choices())]
        service: String,
        /// Save the key under this environment variable's name instead.
        #[arg(long, value_name = "NAME")]
        key_env: Option<String>,
        /// Make this the provider of new sessions.
        #[arg(long = "default")]
        make_default: bool,
        /// Register another ChatGPT account.
        #[arg(long)]
        new_account: bool,
        /// Local callback port (default 1455).
        #[arg(long, default_value_t = freehand::runtime::auth::DEFAULT_PORT)]
        port: u16,
        /// Print the sign-in link instead of opening a browser.
        #[arg(long)]
        no_browser: bool,
    },
    /// Revoke the ChatGPT sign-in, or remove a saved API key.
    Logout {
        /// chatgpt, or a service whose key is removed.
        #[arg(value_name = "SERVICE", default_value = "chatgpt", value_parser = cli_auth::service_choices())]
        service: String,
        /// Remove the key saved under this environment variable's name.
        #[arg(long, value_name = "NAME")]
        key_env: Option<String>,
    },
    /// Show the sign-in and saved API keys, without showing any secret.
    Status,
    /// List the models a credential can use, or sync the model catalog.
    Models {
        /// Provider to list (default: the provider of new sessions).
        #[arg(long, value_name = "PROVIDER", value_parser = clap::builder::PossibleValuesParser::new(
            config::PROVIDERS.iter().map(|provider| provider.name)
        ))]
        provider: Option<String>,
        /// Refresh context windows and pricing from the model catalog.
        #[arg(long)]
        sync: bool,
        /// Override the catalog JSON URL for --sync.
        #[arg(long, value_name = "URL")]
        catalog_url: Option<String>,
    },
    #[command(hide = true)]
    Benchmark { session: PathBuf },
    /// List or export saved sessions.
    Sessions {
        #[command(subcommand)]
        action: Option<SessionAction>,
        /// List sessions from every directory.
        #[arg(long, global = true)]
        all: bool,
        #[arg(
            long,
            global = true,
            default_value_t = 30,
            allow_negative_numbers = true
        )]
        limit: isize,
    },
    /// List the skills a session here is told about.
    Skills,
    /// Upgrade this native installation from the latest published release.
    Update,
    /// MCP servers: list, add, remove; `tools` and `call` reach one from a command.
    Mcp {
        #[command(subcommand)]
        action: Option<mcp::cli::Action>,
    },
    /// The interface in a browser window, served to this machine only.
    Web {
        /// Port on 127.0.0.1 (default: any free one).
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Print the address instead of opening a browser.
        #[arg(long)]
        no_open: bool,
        /// Use or start the background server and print its address as JSON.
        #[arg(long)]
        background: bool,
        #[arg(long, hide = true)]
        daemon: bool,
        /// Print the address as one JSON line and open nothing.
        #[arg(long)]
        json: bool,
    },
    /// What each model call of a session was sent and got back.
    Trace {
        /// Session ID or unique prefix (default: the latest session here).
        id: Option<String>,
        /// Print request N exactly as it was sent.
        #[arg(long)]
        request: Option<i64>,
        /// Rebuild every request and check it against its recorded hash.
        #[arg(long)]
        verify: bool,
        /// With --request: write to this file instead of stdout.
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Live check of a provider or sign-in with a tiny agent run.
    Check {
        /// Service preset, e.g. gemini or deepseek.
        #[arg(value_name = "SERVICE", value_parser = clap::builder::PossibleValuesParser::new(
            config::SERVICES.iter().map(|service| service.id)
        ))]
        service: Option<String>,
        /// The model API to check.
        #[arg(long, value_name = "PROVIDER", value_parser = clap::builder::PossibleValuesParser::new(
            config::PROVIDERS.iter().map(|provider| provider.name)
        ))]
        provider: Option<String>,
        /// API base URL.
        #[arg(long)]
        api_base: Option<String>,
        /// Environment variable that holds the API key.
        #[arg(long)]
        api_key_env: Option<String>,
        /// Model slug (default: the preset, or the model list's first entry).
        #[arg(long)]
        model: Option<String>,
        /// Reasoning effort for the tiny run.
        #[arg(long, default_value = "low", value_parser = ["low", "medium", "high"])]
        effort: String,
    },
    /// Reclaim disk space under the profile (old trash, orphan traces, snapshots).
    Gc {
        /// Clean trash and outputs older than this many days.
        #[arg(long, default_value_t = 30.0)]
        days: f64,
        /// Show what would be removed without deleting anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Token use: Freehand sessions, and Codex and Claude Code from their local logs.
    Stats {
        /// Period in days.
        #[arg(long, default_value_t = 7.0)]
        days: f64,
        /// One row per tool and model.
        #[arg(long)]
        by_model: bool,
    },
    /// Offline environment and security self-check (no API calls).
    Doctor,
}

#[derive(Subcommand)]
enum SessionAction {
    /// List saved sessions (the default).
    List,
    /// Export a saved session.
    Export {
        /// Session ID or unique prefix.
        id: Option<String>,
        /// Write to this file instead of stdout.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Write a self-contained HTML page instead of Markdown.
        #[arg(long)]
        html: bool,
    },
    /// Delete a saved session.
    Rm {
        /// Session ID or unique prefix.
        id: Option<String>,
        /// Do not ask for confirmation.
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            if error.is::<settings::Error>() {
                ExitCode::from(2)
            } else if error
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::Interrupted)
            {
                ExitCode::from(130)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

struct SessionSelection {
    resume: Option<String>,
    cont: bool,
    fork: bool,
    overrides: Map<String, Value>,
}

fn run(cli: Cli) -> Result<ExitCode, Box<dyn Error>> {
    if let Some(command) = cli.command {
        return run_command(command);
    }
    if let Some(first) = &cli.first
        && cli.task.is_some()
    {
        // The original's argparse error exits 2; the task must be given once.
        eprintln!("give the task once: after -p, or as {first:?} without -p");
        return Ok(ExitCode::from(2));
    }
    let overrides = overrides(&cli);
    if overrides.get("provider").and_then(Value::as_str) == Some(config::CHAT)
        && !(overrides.contains_key("api_base") && overrides.contains_key("model"))
    {
        eprintln!(
            "--provider openai-chat needs --api-base and --model (for example --api-base \
             https://openrouter.ai/api/v1 --model <model id> --api-key-env OPENROUTER_API_KEY)."
        );
        return Ok(ExitCode::from(2));
    }
    let home = profile()?;
    let cwd = std::env::current_dir()?;
    let selection = SessionSelection {
        resume: cli.resume,
        cont: cli.cont,
        fork: cli.fork,
        overrides,
    };
    let code = command_runtime()?.block_on(async {
        match cli.task {
            Some(task) => run_print(&home, &cwd, task, cli.json, selection).await,
            None => run_interactive(&home, &cwd, cli.first, selection).await,
        }
    })?;
    Ok(from_code(code))
}

/// The flags that change one session's effective config without becoming profile defaults.
fn overrides(cli: &Cli) -> Map<String, Value> {
    let mut overrides = Map::new();
    for (key, value) in [
        ("model", &cli.model),
        ("reasoning_effort", &cli.effort),
        ("provider", &cli.provider),
        ("api_base", &cli.api_base),
        ("api_key_env", &cli.api_key_env),
    ] {
        if let Some(value) = value.as_ref().filter(|value| !value.is_empty()) {
            overrides.insert(key.to_owned(), json!(value));
        }
    }
    if overrides.contains_key("api_key_env") {
        overrides.insert("auth".to_owned(), json!("api_key"));
    }
    overrides
}

/// Apply the temporary flags to a resumed session in memory only. The provider, its address and
/// the key variable are ignored there because the transcript is in that provider's format; model
/// and effort apply to this run without being written back.
fn apply_overrides(config: &mut Map<String, Value>, overrides: &Map<String, Value>, resumed: bool) {
    if resumed {
        let ignored: Vec<String> = ["provider", "api_base", "api_key_env"]
            .iter()
            .filter(|key| overrides.contains_key(**key))
            .map(|key| format!("--{}", key.replace('_', "-")))
            .collect();
        if !ignored.is_empty() {
            eprintln!("Ignored for a resumed session: {}.", ignored.join(", "));
        }
    }
    for (key, value) in overrides {
        if resumed
            && matches!(
                key.as_str(),
                "provider" | "api_base" | "api_key_env" | "auth"
            )
        {
            continue;
        }
        config.insert(key.clone(), value.clone());
    }
}

/// A new session holding a copy of `source`: config, prompt, transcript, rewind records, images,
/// snapshots and journal, with its own id and a `(branch)` title. `source` is left as it was.
async fn fork_session(home: &Path, source: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let _source_lock = session_lock::acquire(&source.join(".state"))?;
    let session = sessions::load(source)?;
    let cwd = session
        .meta
        .cwd
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or(std::env::current_dir()?);
    let target = session_start::create(
        home,
        session_start::Options {
            interactive: session.interactive(),
            project: session.meta.project_path().is_some(),
            ..session_start::Options::new(&cwd)
        },
    )
    .await?
    .dir;
    for name in ["config.json", "prompt.md", "snapshots.json"] {
        let from = source.join(name);
        if from.is_file() {
            std::fs::copy(&from, target.join(name))?;
        }
    }
    for name in ["images", "snapshots.git"] {
        let from = source.join(name);
        if from.is_dir() {
            copy_tree(&from, &target.join(name))?;
        }
    }
    std::fs::create_dir_all(target.join("log"))?;
    let journal = source.join("log").join("journal.jsonl");
    if journal.is_file() {
        std::fs::copy(&journal, target.join("log").join("journal.jsonl"))?;
    }
    let messages = source.join("messages.json");
    if messages.is_file() {
        std::fs::copy(&messages, target.join("messages.json"))?;
    }

    let mut meta = match std::fs::read(source.join(".state").join("meta.json")) {
        Ok(bytes) => serde_json::from_slice::<Map<String, Value>>(&bytes).unwrap_or_default(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(error) => return Err(error.into()),
    };
    if let Some(transcript) = transcript::read_edit(source)? {
        let fingerprint = transcript::save(&target, &transcript.items, true)?;
        meta.insert("transcript_sha".to_owned(), json!(fingerprint.sha256));
    }
    meta.insert("status".to_owned(), json!("idle"));
    meta.insert("finish_summary".to_owned(), Value::Null);
    write_private(
        &target.join(".state").join("meta.json"),
        &serde_json::to_vec(&meta)?,
    )?;

    let title = if session.title.is_empty() {
        "Untitled".to_owned()
    } else {
        session.title.clone()
    };
    let title = if title.ends_with("(branch)") {
        title
    } else {
        format!("{title} (branch)")
    };
    sessions::set_title(&target, &title)?;
    Ok(target)
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn run_command(command: Command) -> Result<ExitCode, Box<dyn Error>> {
    match command {
        Command::Login {
            service,
            key_env,
            make_default,
            new_account,
            port,
            no_browser,
        } => {
            let code = command_runtime()?.block_on(cli_auth::login(
                &profile()?,
                cli_auth::LoginArgs {
                    service,
                    key_env,
                    make_default,
                    new_account,
                    port,
                    no_browser,
                },
            ))?;
            Ok(from_code(code))
        }
        Command::Logout { service, key_env } => {
            let code = command_runtime()?.block_on(cli_auth::logout(
                &profile()?,
                &service,
                key_env.as_deref(),
            ))?;
            Ok(from_code(code))
        }
        Command::Status => Ok(from_code(cli_auth::status(&profile()?)?)),
        Command::Models {
            provider,
            sync,
            catalog_url,
        } => {
            let home = profile()?;
            let code = if sync {
                cli_models::sync(&home, catalog_url.as_deref())?
            } else {
                let cwd = std::env::current_dir()?;
                command_runtime()?.block_on(cli_models::list(&home, &cwd, provider.as_deref()))?
            };
            Ok(from_code(code))
        }
        Command::Benchmark { session } => {
            run_benchmark(&session)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Sessions {
            action: Some(SessionAction::List) | None,
            all,
            limit,
        } => {
            list_sessions(&profile()?, all, limit, io::stdout().lock())?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Sessions {
            action: Some(SessionAction::Export { id, output, html }),
            ..
        } => {
            export_session(
                &profile()?,
                id.as_deref(),
                output.as_deref(),
                html,
                io::stdout().lock(),
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Sessions {
            action: Some(SessionAction::Rm { id, yes }),
            ..
        } => {
            let home = profile()?;
            let mut stdin = io::stdin().lock();
            let mut out = io::stdout().lock();
            let mut err = io::stderr().lock();
            let code = cli_maintenance::sessions_rm(
                &home,
                id.as_deref(),
                yes,
                &mut stdin,
                &mut out,
                &mut err,
            )?;
            Ok(from_code(code))
        }
        Command::Skills => {
            list_skills(&profile()?, io::stdout().lock())?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Update => {
            update::run()?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Mcp { action } => Ok(ExitCode::from(mcp::cli::run(
            action,
            io::stdout().lock(),
            io::stderr().lock(),
        ))),
        Command::Web {
            port,
            no_open,
            background,
            daemon,
            json,
        } => {
            run_web(port, no_open, background, daemon, json)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Trace {
            id,
            request,
            verify,
            output,
        } => {
            let cwd = std::env::current_dir()?;
            let mut out = io::stdout().lock();
            let mut err = io::stderr().lock();
            let code = cli_trace::trace(
                &profile()?,
                &cwd,
                cli_trace::Args {
                    id: id.as_deref(),
                    request,
                    verify,
                    output: output.as_deref(),
                    out: &mut out,
                    err: &mut err,
                },
            )?;
            Ok(from_code(code))
        }
        Command::Check {
            service,
            provider,
            api_base,
            api_key_env,
            model,
            effort,
        } => {
            let cwd = std::env::current_dir()?;
            let mut out = io::stdout().lock();
            let mut err = io::stderr().lock();
            let code = command_runtime()?.block_on(cli_check::check(
                &profile()?,
                &cwd,
                cli_check::Args {
                    service,
                    provider,
                    api_base,
                    api_key_env,
                    model,
                    effort,
                },
                &mut out,
                &mut err,
            ))?;
            Ok(from_code(code))
        }
        Command::Gc { days, dry_run } => {
            let mut out = io::stdout().lock();
            let code = cli_maintenance::gc(&profile()?, days, dry_run, &mut out)?;
            Ok(from_code(code))
        }
        Command::Stats { days, by_model } => {
            let mut out = io::stdout().lock();
            let code = cli_stats::stats(&profile()?, days, by_model, &mut out)?;
            Ok(from_code(code))
        }
        Command::Doctor => {
            let cwd = std::env::current_dir()?;
            let mut out = io::stdout().lock();
            let code = cli_maintenance::doctor(&profile()?, &cwd, &mut out)?;
            Ok(from_code(code))
        }
    }
}

fn profile() -> Result<PathBuf, Box<dyn Error>> {
    let home = home()?;
    settings::read(&home)?;
    Ok(home)
}

fn command_runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

fn from_code(code: i32) -> ExitCode {
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// Headless: one task, activity on stderr, the model's final reply on stdout. With `cont` or `resume`
/// the task is the next message of an earlier session; `-` reads the task from standard input.
async fn run_print(
    home: &Path,
    cwd: &Path,
    task: String,
    as_json: bool,
    selection: SessionSelection,
) -> Result<i32, Box<dyn Error>> {
    let SessionSelection {
        resume,
        cont,
        fork,
        overrides,
    } = selection;
    let task = if task.trim() == "-" {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text)?;
        text
    } else {
        task
    };
    let task = task.trim().to_owned();
    if task.is_empty() {
        eprintln!("No task: give it after -p, or use `-p -` and write it to standard input.");
        return Ok(2);
    }

    let mut dir = None;
    let mut resumed = false;
    if let Some(prefix) = resume.as_deref().filter(|prefix| !prefix.is_empty()) {
        match sessions::resolve(home, prefix)? {
            Some(found) => {
                dir = Some(found);
                resumed = true;
            }
            None => {
                eprintln!("No single session matches {prefix:?} (see `freehand sessions --all`).");
                return Ok(2);
            }
        }
    } else if cont || resume.is_some() {
        match sessions::resolve_cwd(home, cwd, false)? {
            Some(found) => {
                dir = Some(found);
                resumed = true;
            }
            None => eprintln!("No earlier session in this directory; starting a new one."),
        }
    }

    let new_session = dir.is_none();
    let mut dir = match dir {
        Some(dir) => dir,
        None => {
            let project = discover_project(cwd).await;
            if project.trust(home) != Some(true) && project_has_content(&project) {
                eprintln!("{UNTRUSTED_HEADLESS}");
            }
            session_start::create(
                home,
                session_start::Options {
                    overrides: Some(overrides.clone()),
                    ..session_start::Options::new(cwd)
                },
            )
            .await?
            .dir
        }
    };
    if fork && !new_session {
        let source = dir;
        dir = fork_session(home, &source).await?;
        eprintln!("Forked {} into {}.", session_id(&source), session_id(&dir));
    }
    let mut config = config::load_config(&dir)?;
    if !new_session {
        apply_overrides(&mut config, &overrides, true);
    }
    let hooks = open_hooks(home, &dir, &config, cwd);
    let mut stdout = io::stdout().lock();
    // A resumed run announces the session before it touches it, as `ui.run_headless` did; a new
    // session only does so once a credentials check leaves it on disk.
    if as_json && !new_session {
        emit_json(&mut stdout, &session_event(&dir, resumed))?;
    }
    if let Some(problem) = credential_problem(home, &config) {
        if new_session {
            let _ = std::fs::remove_dir_all(&dir);
        }
        eprintln!("{problem}");
        if as_json {
            let mut result = json!({"type": "result", "status": "error", "summary": problem});
            if !new_session {
                result["session"] = json!(dir.display().to_string());
            }
            emit_json(&mut stdout, &result)?;
        }
        return Ok(2);
    }

    let _session_lock = session_lock::acquire(&dir.join(".state"))?;
    let mut meta = Meta::load(&dir)?;
    let user = json!({"kind": "user", "text": task});
    session_start::append_first_input(home, &dir, &session_start::Input::text(task)).await?;
    meta.journal.record(user)?;
    if as_json && new_session {
        emit_json(&mut stdout, &session_event(&dir, resumed))?;
    }

    let api_key = resolved_key(home, &config);
    meta.set_auth(&config, api_key.is_some());
    let mut stderr = io::stderr().lock();
    let auth_base = runtime_auth::auth_base();
    let request = Turn {
        session: &dir,
        config: &config,
        start_turn: meta.turn(),
        api_key: api_key.as_deref(),
        home,
        auth_base: &auth_base,
        steering: None,
        hooks: Some(hooks.clone()),
    };
    let result = turn(request, |event| {
        match json_event(&event) {
            Some(value) if as_json => emit_json(&mut stdout, &value)?,
            _ if !as_json => show_activity(&event, &mut stderr)?,
            _ => {}
        }
        meta.observe(&event)
    })
    .await;

    let (status, summary, code) = match result {
        Ok(report) => match report.outcome {
            Outcome::Done { reply } => ("done", reply, 0),
            Outcome::Refused { message, .. } => ("stopped_refusal", message, 0),
            Outcome::Cancelled => ("interrupted", String::new(), 130),
            Outcome::StoppedMaxTurns { limit } => {
                ("stopped_max_turns", format!("max_turns={limit} reached"), 0)
            }
        },
        Err(error) => {
            let status = error.status();
            (
                status,
                redact(error.to_string(), api_key.as_deref()),
                i32::from(status != "context_full"),
            )
        }
    };
    meta.finish(status, &summary)?;
    if as_json {
        emit_json(
            &mut stdout,
            &json!({
                "type": "result",
                "status": status,
                "summary": summary,
                "session": dir.display().to_string(),
                "model": config.get("model").cloned().unwrap_or(Value::Null),
                "usage": meta.usage(),
            }),
        )?;
    } else {
        if !summary.is_empty() {
            if code == 0 {
                writeln!(stdout, "{summary}")?;
            } else {
                eprintln!("{summary}");
            }
        }
        eprintln!("{status} · session {}", dir.display());
    }
    Ok(code)
}

/// The default mode: a real terminal, one persisted message at a time, resumable by id or here.
async fn run_interactive(
    home: &Path,
    cwd: &Path,
    first: Option<String>,
    selection: SessionSelection,
) -> Result<i32, Box<dyn Error>> {
    let SessionSelection {
        resume,
        cont,
        fork,
        overrides,
    } = selection;
    if !io::stdin().is_terminal() {
        eprintln!(
            "The interactive session needs a terminal; use `freehand -p \"<task>\"` for scripts."
        );
        return Ok(2);
    }

    let mut dir = None;
    if let Some(prefix) = resume.as_deref().filter(|prefix| !prefix.is_empty()) {
        match sessions::resolve(home, prefix)? {
            Some(found) => dir = Some(found),
            None => eprintln!("No single session matches {prefix:?}."),
        }
    } else if cont || resume.is_some() {
        let found = sessions::for_cwd(home, cwd, true)?;
        if found.is_empty() {
            eprintln!("No earlier session in this directory; starting a new one.");
        } else if cont || found.len() == 1 {
            dir = Some(found[0].dir.clone());
        } else {
            dir = pick_session(&found)?;
            if dir.is_none() {
                eprintln!("Starting a new session.");
            }
        }
    }

    let resumed = dir.is_some();
    if fork && let Some(source) = dir.take() {
        dir = Some(fork_session(home, &source).await?);
        eprintln!(
            "Forked {} into {}.",
            session_id(&source),
            session_id(dir.as_deref().expect("a fork directory"))
        );
    }
    if dir.is_none() {
        let project = discover_project(cwd).await;
        if project.trust(home).is_none() && ask_trust(home, &project)?.is_none() {
            return Ok(0);
        }
        dir = Some(
            session_start::create(
                home,
                session_start::Options {
                    interactive: true,
                    overrides: Some(overrides.clone()),
                    ..session_start::Options::new(cwd)
                },
            )
            .await?
            .dir,
        );
    }
    let mut dir = dir.expect("a session directory is chosen above");
    let mut config = config::load_config(&dir)?;
    if resumed {
        apply_overrides(&mut config, &overrides, true);
    }
    let mut hooks = open_hooks(home, &dir, &config, cwd);
    if let Some(problem) = credential_problem(home, &config) {
        eprintln!("{problem}");
        return Ok(2);
    }

    let mut editor = InputEditor::new(InputHistory::load(home.join("history"), cwd)?);
    editor.set_completer(commands::SlashCompleter);
    let appearance = settings::load(home);
    editor.set_vim(
        appearance
            .get("editor_mode")
            .and_then(Value::as_str)
            .is_some_and(|mode| mode == "vim"),
    );
    editor.set_mouse(
        appearance
            .get("mouse")
            .and_then(Value::as_bool)
            .unwrap_or(true),
    );
    let screen_session = screen::enter()?;
    render::refresh_auto(home);
    let mut shown_items = render::transcript_items(&dir).len();
    let mut next = first;
    let mut titling = std::collections::HashSet::new();
    loop {
        let message = match next.take() {
            Some(text) => text,
            None => match read_message(&mut editor, &dir)? {
                Some(text) => text,
                None => break,
            },
        };
        if let Some(error) = editor.take_storage_error() {
            screen::warn(format_args!("History not saved: {error}"));
        }
        if message.trim().is_empty() {
            continue;
        }
        screen::say(format_args!("› {message}"));
        if message.starts_with('/') {
            let (next_dir, resumed) =
                match commands::dispatch(home, cwd, &dir, &mut config, &message).await? {
                    CommandOutcome::Continue => continue,
                    CommandOutcome::Quit => break,
                    CommandOutcome::Vim(on) => {
                        editor.set_vim(on);
                        continue;
                    }
                    CommandOutcome::Mouse(on) => {
                        editor.set_mouse(on);
                        continue;
                    }
                    CommandOutcome::Draft(text) => {
                        shown_items = render::transcript_items(&dir).len();
                        editor.set_draft(&text);
                        continue;
                    }
                    CommandOutcome::NewSession => {
                        let session = session_start::create(
                            home,
                            session_start::Options {
                                interactive: true,
                                overrides: Some(overrides.clone()),
                                ..session_start::Options::new(cwd)
                            },
                        )
                        .await?;
                        screen::say(format_args!("New session {}", session_id(&session.dir)));
                        (session.dir, false)
                    }
                    CommandOutcome::ForkSession => match fork_session(home, &dir).await {
                        Ok(forked) => {
                            screen::say(format_args!(
                                "Forked {} into {}.",
                                session_id(&dir),
                                session_id(&forked)
                            ));
                            (forked, false)
                        }
                        Err(error)
                            if matches!(error.downcast_ref(), Some(session_lock::Error::Busy)) =>
                        {
                            eprintln!("{error}");
                            continue;
                        }
                        Err(error) => return Err(error),
                    },
                    CommandOutcome::Resume(resumed) => {
                        screen::say(format_args!("Resumed session {}", session_id(&resumed)));
                        (resumed, true)
                    }
                    CommandOutcome::Login {
                        service,
                        key_env,
                        make_default,
                    } => {
                        cli_auth::login(
                            home,
                            cli_auth::LoginArgs {
                                service,
                                key_env,
                                make_default,
                                new_account: false,
                                port: freehand::runtime::auth::DEFAULT_PORT,
                                no_browser: false,
                            },
                        )
                        .await?;
                        continue;
                    }
                    CommandOutcome::Logout { service, key_env } => {
                        cli_auth::logout(home, &service, key_env.as_deref()).await?;
                        continue;
                    }
                };
            config = config::load_config(&next_dir)?;
            if resumed {
                apply_overrides(&mut config, &overrides, true);
            }
            hooks = open_hooks(home, &next_dir, &config, cwd);
            dir = next_dir;
            shown_items = render::transcript_items(&dir).len();
            continue;
        }
        if let Some(problem) = credential_problem(home, &config) {
            eprintln!("{problem}");
            editor.set_draft(&message);
            continue;
        }
        let api_key = resolved_key(home, &config);
        let _session_lock = match session_lock::acquire(&dir.join(".state")) {
            Ok(lock) => lock,
            Err(error @ session_lock::Error::Busy) => {
                screen::warn(format_args!("{error}"));
                editor.set_draft(&message);
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let mut meta = Meta::load(&dir)?;
        meta.set_auth(&config, api_key.is_some());
        let workdir = config
            .get("workdir")
            .and_then(Value::as_str)
            .map_or(cwd, Path::new);
        let checkpoints = snapshots::Snapshots::new(home, &dir, workdir);
        let commit = match checkpoints.checkpoint(&commands::label(&message)) {
            Ok(commit) => commit,
            Err(error) => {
                screen::warn(format_args!("File checkpoint unavailable: {error}"));
                None
            }
        };
        let user = json!({"kind": "user", "text": message});
        session_start::append_first_input(home, &dir, &session_start::Input::text(message)).await?;
        meta.journal.record(user)?;
        if let Some(commit) = &commit {
            session_start::set_last_commit(&dir, commit)?;
        }
        let palette = render::palette(home);
        let auth_base = runtime_auth::auth_base();
        let request = Turn {
            session: &dir,
            config: &config,
            start_turn: meta.turn(),
            api_key: api_key.as_deref(),
            home,
            auth_base: &auth_base,
            steering: None,
            hooks: Some(hooks.clone()),
        };
        let started = Instant::now();
        let result = turn(request, |event| {
            show_reply(&event, &palette)?;
            meta.observe(&event)
        })
        .await;
        let elapsed = started.elapsed().as_secs_f64();
        let (status, summary, hook_status) = match result {
            Ok(report) => match report.outcome {
                Outcome::Done { .. } => ("idle", String::new(), TurnStatus::Replied),
                Outcome::Refused { message, .. } => ("stopped_refusal", message, TurnStatus::Error),
                Outcome::Cancelled => {
                    meta.journal.record(json!({"kind": "interrupt"}))?;
                    ("idle", String::new(), TurnStatus::Interrupted)
                }
                Outcome::StoppedMaxTurns { limit } => (
                    "stopped_max_turns",
                    format!("max_turns={limit} reached"),
                    TurnStatus::Error,
                ),
            },
            Err(error) => (
                error.status(),
                redact(error.to_string(), api_key.as_deref()),
                TurnStatus::Error,
            ),
        };
        if status != "idle" && !summary.is_empty() {
            screen::warn(format_args!("{summary}"));
        }
        meta.finish(status, &summary)?;
        hooks.post_turn(hook_status, elapsed);
        if let Some(commit) = &commit
            && let Ok(diff) = checkpoints.diff(commit, None, 0, "")
        {
            let _ = checkpoints.finish(commit, &diff.to);
        }
        show_new_reasoning(home, &dir, &mut shown_items);
        screen::redraw();
        if hook_status == TurnStatus::Replied && !titling.contains(&dir) && title::enabled(home) {
            titling.insert(dir.clone());
            title::spawn_auto_title(
                home.to_path_buf(),
                dir.clone(),
                config.clone(),
                api_key.clone(),
            );
        }
    }
    drop(screen_session);
    eprintln!("Session saved · freehand -c resumes it here");
    Ok(0)
}

/// Open a session's profile hooks and run `on_session_start`, as the legacy interfaces did on
/// open and resume. The workdir matches the one the Bash tool uses.
fn open_hooks(home: &Path, dir: &Path, config: &Map<String, Value>, fallback: &Path) -> UserHooks {
    let workdir = config
        .get("workdir")
        .and_then(Value::as_str)
        .map_or(fallback, Path::new);
    let mut hooks = UserHooks::new(home, dir, workdir);
    hooks.on_session_start();
    hooks
}

/// Run one turn with a fresh cancel signal: Ctrl-C stops the request or the Bash process, and the
/// caller decides whether to prompt again. `send_blocking` work stays inside the current-thread runtime.
async fn turn(
    request: Turn<'_>,
    observe: impl FnMut(Event) -> io::Result<()>,
) -> Result<responses_turn::Report, responses_turn::Error> {
    let cancel = Cancel::new();
    let signal = cancel.clone();
    let watcher = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            signal.cancel();
        }
    });
    let result = responses_turn::run_turn(request, &cancel, observe).await;
    watcher.abort();
    result
}

fn read_message(editor: &mut InputEditor, dir: &Path) -> io::Result<Option<String>> {
    loop {
        match run_terminal_with(editor, &mut |_| {})? {
            InputEvent::Submit(text) => {
                editor.set_draft("");
                screen::cache_input(editor);
                return Ok(Some(text));
            }
            InputEvent::Exit => return Ok(None),
            InputEvent::Rewind => {
                screen::say(format_args!("{}", commands::rewind_list(dir)));
                editor.set_draft("/rewind ");
            }
            InputEvent::Cancel | InputEvent::Interrupt | InputEvent::None => {}
        }
    }
}

/// The trust decision a new session records, in place of the original's select menu: the same
/// `projects` entry, the same "back out" on Escape, and the same untrusted default for anything else.
fn ask_trust(home: &Path, project: &Project) -> Result<Option<bool>, Box<dyn Error>> {
    println!("Do you trust the files in this folder?");
    println!("{}", project.key().display());
    println!(
        "Either way, commands run with your permissions: Freehand has no sandbox. Use a container for code you \
         do not trust."
    );
    let mut editor = InputEditor::new(InputHistory::in_memory());
    editor.set_prompt("Trust this folder? [y/N] ");
    let trusted = match run_terminal_with(&mut editor, &mut |_| {})? {
        InputEvent::Submit(text) => Some(text.trim().to_ascii_lowercase().starts_with('y')),
        _ => None,
    };
    if let Some(trusted) = trusted {
        project.set_trust(home, trusted)?;
    }
    Ok(trusted)
}

fn pick_session(found: &[sessions::Session]) -> io::Result<Option<PathBuf>> {
    println!("Resume a session");
    for (index, session) in found.iter().enumerate() {
        let calls = session
            .state
            .get("model_calls")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        println!(
            "{}. {}  {}  {calls} calls  {}",
            index + 1,
            session.id,
            when(session.updated),
            if session.title.is_empty() {
                "(no title)"
            } else {
                &session.title
            }
        );
    }
    println!("Esc starts a new session");
    let mut editor = InputEditor::new(InputHistory::in_memory());
    editor.set_prompt("Resume which? [1-N] ");
    match run_terminal_with(&mut editor, &mut |_| {})? {
        InputEvent::Submit(text) => {
            let index = text
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1));
            Ok(index
                .and_then(|index| found.get(index))
                .map(|session| session.dir.clone()))
        }
        _ => Ok(None),
    }
}

fn activity_line(event: &Event) -> Option<String> {
    match event {
        Event::ToolCall {
            name, arguments, ..
        } => Some(format!("· {}", tool_line(name, arguments))),
        Event::Retry {
            reason,
            wait,
            attempt,
            ..
        } => Some(format!(
            "· {reason}; retry {attempt} in {:.1}s",
            wait.as_secs_f64()
        )),
        Event::TransportFallback { .. } => {
            Some("· Falling back from WebSockets to HTTPS transport.".to_owned())
        }
        Event::Compaction {
            event: CompactionEvent::Start { .. },
            ..
        } => Some("· Compacting context…".to_owned()),
        Event::Compaction { event, .. } => event.note().map(|note| format!("· {note}")),
        _ => None,
    }
}

fn show_activity(event: &Event, out: &mut impl Write) -> io::Result<()> {
    if let Some(line) = activity_line(event) {
        writeln!(out, "{line}")?;
        out.flush()?;
    }
    Ok(())
}

fn show_reply(event: &Event, palette: &render::Palette) -> io::Result<()> {
    if let Event::Reply { text, .. } = event {
        screen::append(&render::reply(text, palette));
        if !text.ends_with('\n') {
            screen::append("\n");
        }
    } else if let Event::ToolCall {
        name, arguments, ..
    } = event
    {
        screen::say(format_args!(
            "{}",
            render::tool(&tool_line(name, arguments), palette)
        ));
    } else if let Some(line) = activity_line(event) {
        screen::say(format_args!("{line}"));
    }
    Ok(())
}

fn show_new_reasoning(home: &Path, dir: &Path, shown_items: &mut usize) {
    let items = render::transcript_items(dir);
    let start = if items.len() < *shown_items {
        0
    } else {
        *shown_items
    };
    let mode = render::thinking_mode(home);
    let palette = render::palette(home);
    for line in render::reasoning(&items[start..], &mode, &palette) {
        screen::say(format_args!("{line}"));
    }
    *shown_items = items.len();
}

fn tool_line(name: &Option<String>, arguments: &Value) -> String {
    let name = name.as_deref().unwrap_or("tool");
    let detail = arguments
        .get("command")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| clip(&arguments.to_string(), 200));
    format!("{name}: {}", clip(&detail, 200))
}

fn clip(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let end = text
        .char_indices()
        .nth(limit.saturating_sub(1))
        .map_or(text.len(), |(index, _)| index);
    format!("{}…", &text[..end])
}

fn json_event(event: &Event) -> Option<Value> {
    match event {
        Event::ModelCall { turn } => Some(json!({"type": "model_call", "turn": turn})),
        Event::Reply { text, .. } => Some(json!({"type": "text", "delta": text})),
        Event::ToolCall {
            name, arguments, ..
        } => Some(json!({"type": "tool_start", "name": name, "args": arguments})),
        Event::ToolResult { name, output, .. } => {
            Some(json!({"type": "tool_end", "name": name, "result": output.text()}))
        }
        Event::Retry { .. } => event.retry_fields().map(|mut fields| {
            fields["type"] = json!("retry");
            fields
        }),
        Event::TransportFallback { detail } => Some(json!({"type": "transport_fallback",
            "message": "Falling back from WebSockets to HTTPS transport.", "detail": detail})),
        Event::Steered { texts, .. } => Some(json!({"type": "steered", "texts": texts})),
        Event::Compaction { turn, event } => event.fields().map(|(kind, mut fields)| {
            fields["type"] = json!(kind);
            fields["turn"] = json!(turn);
            fields
        }),
        Event::Auth { .. }
        | Event::Usage { .. }
        | Event::Refusal { .. }
        | Event::TranscriptSaved { .. } => None,
    }
}

fn emit_json(out: &mut impl Write, value: &Value) -> io::Result<()> {
    writeln!(out, "{value}")?;
    out.flush()
}

/// Explain a missing credential before starting a turn or persisting an input.
fn credential_problem(home: &Path, config: &Map<String, Value>) -> Option<String> {
    let name = config
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or(config::RESPONSES);
    if name == config::COPILOT {
        if !copilot::available() {
            return Some(copilot::INSTALL.to_owned());
        }
        return (!copilot::ready()).then(|| {
            "Not signed in with GitHub Copilot. Run `freehand login copilot`.".to_owned()
        });
    }
    let provider = config::PROVIDERS
        .iter()
        .find(|provider| provider.name == name)?;
    let mode = config.get("auth").and_then(Value::as_str).unwrap_or("auto");
    let env = config
        .get("api_key_env")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(provider.api_key_env);
    if mode == "none" || name == config::CHAT {
        return None;
    }
    let base = config
        .get("api_base")
        .and_then(Value::as_str)
        .unwrap_or(provider.api_base);
    if base.trim_end_matches('/') != provider.api_base.trim_end_matches('/') {
        return None;
    }
    if mode == "chatgpt" {
        return (!auth::Store::new(home).has_login().unwrap_or(false))
            .then(|| "Not signed in with ChatGPT. Run `freehand login`.".to_owned());
    }
    if name == config::RESPONSES && runtime_auth::plan_signs(config, &auth::Store::new(home)) {
        return None;
    }
    if key_present(home, env) {
        return None;
    }
    if name == config::ANTHROPIC {
        return Some(format!(
            "No Anthropic API key. Save one with `freehand login anthropic`, or set {env}.\n\
             (Claude subscriptions cannot be used; Claude models need an API key.)"
        ));
    }
    Some(format!(
        "Not signed in. One of these sets Freehand up:\n  \
         freehand login             sign in with ChatGPT (uses your Plus or Pro plan)\n  \
         freehand login openai      save an OpenAI API key (or set {env})\n  \
         freehand login anthropic   save an Anthropic API key and use Claude models"
    ))
}

/// The key the environment or `auth.json` has for the configured variable, in that order.
fn resolved_key(home: &Path, config: &Map<String, Value>) -> Option<String> {
    if config.get("provider").and_then(Value::as_str) == Some(config::COPILOT)
        || config.get("auth").and_then(Value::as_str) == Some("none")
    {
        return None;
    }
    let env = config.get("api_key_env").and_then(Value::as_str)?;
    if env.is_empty() {
        return None;
    }
    std::env::var(env)
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            auth::Store::new(home)
                .api_keys()
                .ok()
                .and_then(|keys| keys.get(env).cloned())
                .filter(|value| !value.is_empty())
        })
}

fn key_present(home: &Path, env: &str) -> bool {
    std::env::var(env)
        .map(|value| !value.is_empty())
        .unwrap_or(false)
        || auth::Store::new(home)
            .api_keys()
            .unwrap_or_default()
            .get(env)
            .is_some_and(|value| !value.is_empty())
}

fn redact(text: String, key: Option<&str>) -> String {
    match key {
        Some(key) if !key.is_empty() => text.replace(key, "[redacted]"),
        _ => text,
    }
}

async fn discover_project(cwd: &Path) -> Project {
    match Project::discover(cwd).await {
        Ok(project) => project,
        Err(_) => Project {
            cwd: std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf()),
            git_root: None,
        },
    }
}

/// Whether an untrusted folder holds what trust would load: an instruction file from the project
/// root down, or a project skill. Headless asks nobody, so this only decides whether to say so.
fn project_has_content(project: &Project) -> bool {
    let root = project.key();
    let mut dirs: Vec<&Path> = project
        .cwd
        .ancestors()
        .take_while(|dir| dir.starts_with(root))
        .collect();
    dirs.reverse();
    if dirs
        .iter()
        .any(|dir| dir.join("AGENTS.md").is_file() || dir.join("CLAUDE.md").is_file())
    {
        return true;
    }
    std::iter::once(root)
        .chain((project.cwd != root).then_some(project.cwd.as_path()))
        .any(|base| {
            [".agents/skills", ".freehand/skills"].iter().any(|name| {
                std::fs::read_dir(base.join(name))
                    .ok()
                    .is_some_and(|mut entries| {
                        entries.any(|entry| {
                            entry.is_ok_and(|entry| entry.path().join("SKILL.md").is_file())
                        })
                    })
            })
        })
}

fn session_event(dir: &Path, resumed: bool) -> Value {
    json!({
        "type": "session",
        "schema": 1,
        "id": session_id(dir),
        "path": dir.display().to_string(),
        "version": env!("CARGO_PKG_VERSION"),
        "resumed": resumed,
    })
}

fn session_id(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn when(updated: f64) -> String {
    DateTime::from_timestamp_secs(updated.floor() as i64)
        .map(|time| {
            time.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

/// `.state/meta.json`: the counters the session list and a later run resume from. Only fields this
/// command counts are written; anything else the profile holds is kept.
struct Meta {
    path: PathBuf,
    values: Map<String, Value>,
    journal: history::JournalWriter,
}

impl Meta {
    fn load(dir: &Path) -> io::Result<Self> {
        let path = dir.join(".state").join("meta.json");
        let mut values = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<Map<String, Value>>(&bytes).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} is not a JSON object ({error})", path.display()),
                )
            })?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Map::new(),
            Err(error) => return Err(error),
        };
        values.entry("t0").or_insert_with(|| json!(now()));
        values
            .entry("version")
            .or_insert_with(|| json!(env!("CARGO_PKG_VERSION")));
        values.entry("cost_known").or_insert_with(|| json!(false));
        values.entry("cost_usd").or_insert_with(|| json!(0.0));
        Ok(Self {
            path,
            values,
            journal: history::JournalWriter::open(dir)?,
        })
    }

    fn turn(&self) -> u64 {
        self.values.get("turn").and_then(Value::as_u64).unwrap_or(0)
    }

    fn set_auth(&mut self, config: &Map<String, Value>, api_key: bool) {
        let kind = if config.get("provider").and_then(Value::as_str) == Some(config::COPILOT) {
            "copilot"
        } else if api_key {
            "api_key"
        } else {
            "none"
        };
        self.values.insert("auth".to_owned(), json!(kind));
    }

    fn observe(&mut self, event: &Event) -> io::Result<()> {
        match event {
            Event::ModelCall { turn } => {
                self.values.insert("turn".to_owned(), json!(turn));
            }
            Event::Usage { usage, .. } => {
                self.bump("model_calls", 1);
                for (key, value) in usage_counts(*usage) {
                    self.bump(key, value);
                }
                self.values
                    .insert("last_context_tokens".to_owned(), json!(usage.input_tokens));
                self.persist()?;
            }
            Event::Auth { kind } => {
                self.values.insert("auth".to_owned(), json!(kind));
            }
            Event::Compaction {
                event: CompactionEvent::Usage { usage, .. },
                ..
            } => {
                self.bump("model_calls", 1);
                for (key, value) in usage_counts(*usage) {
                    self.bump(key, value);
                }
                self.persist()?;
            }
            Event::Compaction { turn, event } => {
                if let Some((kind, mut fields)) = event.fields() {
                    fields["kind"] = json!(kind);
                    fields["turn"] = json!(turn);
                    self.journal.record(fields)?;
                }
            }
            Event::Retry {
                status: Some(429) | Some(500..=599),
                wait,
                ..
            } => {
                self.bump("throttle_waits", 1);
                let total = self
                    .values
                    .get("throttle_wait_s")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                self.values.insert(
                    "throttle_wait_s".to_owned(),
                    json!(total + wait.as_secs_f64()),
                );
                self.persist()?;
            }
            Event::ToolCall {
                turn,
                name,
                arguments,
                ..
            } => {
                self.bump("tool_calls", 1);
                self.journal
                    .record(json!({"kind": "tool_call", "turn": turn, "tool": name,
                    "args": arguments.to_string()}))?;
            }
            Event::TranscriptSaved { sha256 } => {
                self.values
                    .insert("transcript_sha".to_owned(), json!(sha256));
            }
            Event::Reply { turn, text } => {
                self.journal
                    .record(json!({"kind": "assistant", "turn": turn, "text": text}))?;
            }
            Event::ToolResult {
                turn,
                output: responses_turn::ToolOutput::Bash(run),
                ..
            } => {
                self.journal
                    .record(json!({"kind": "tool_result", "turn": turn, "tool": "bash",
                    "output": run.output_path, "exit_code": run.exit_code, "killed": run.killed,
                    "duration_s": run.duration_s, "chars": run.chars}))?;
            }
            Event::ToolResult { .. }
            | Event::Refusal { .. }
            | Event::Retry { .. }
            | Event::TransportFallback { .. }
            | Event::Steered { .. } => {}
        }
        Ok(())
    }

    fn finish(&mut self, status: &str, summary: &str) -> io::Result<()> {
        self.values.insert("status".to_owned(), json!(status));
        self.values
            .insert("finish_summary".to_owned(), json!(summary));
        if status == "interrupted" {
            self.journal.record(json!({"kind": "interrupt"}))?;
        }
        self.journal
            .record(json!({"kind": "turn_end", "status": status, "summary": summary}))?;
        self.persist()
    }

    fn usage(&self) -> Value {
        let mut usage = Map::new();
        for key in [
            "model_calls",
            "tool_calls",
            "input_tokens",
            "cached_tokens",
            "cache_write_tokens",
            "output_tokens",
            "cost_usd",
        ] {
            usage.insert(
                key.to_owned(),
                self.values.get(key).cloned().unwrap_or(Value::Null),
            );
        }
        Value::Object(usage)
    }

    fn bump(&mut self, key: &str, amount: u64) {
        let total = self
            .values
            .get(key)
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .saturating_add(amount);
        self.values.insert(key.to_owned(), json!(total));
    }

    fn persist(&mut self) -> io::Result<()> {
        let elapsed = self
            .values
            .get("t0")
            .and_then(Value::as_f64)
            .map_or(0.0, |start| now() - start);
        self.values.insert(
            "elapsed_s".to_owned(),
            json!((elapsed * 10.0).round() / 10.0),
        );
        write_private(&self.path, &serde_json::to_vec(&self.values)?)
    }
}

fn usage_counts(usage: Usage) -> [(&'static str, u64); 5] {
    [
        ("input_tokens", usage.input_tokens),
        ("cached_tokens", usage.cached_tokens),
        ("cache_write_tokens", usage.cache_write_tokens),
        ("output_tokens", usage.output_tokens),
        ("reasoning_tokens", usage.reasoning_tokens),
    ]
}

fn run_benchmark(session: &Path) -> Result<(), Box<dyn Error>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let cancel = Cancel::new();
            let signal = cancel.clone();
            tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    signal.cancel();
                }
            });
            benchmark::run(session, &cancel).await
        })
}

fn list_skills(home: &Path, mut out: impl Write) -> Result<(), Box<dyn Error>> {
    let cwd = std::env::current_dir()?;
    let project = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(Project::discover(&cwd))?;
    let trusted = project.trust(home) == Some(true);
    let dirs = freehand::storage::context::skill_dirs(home, &project, trusted);
    let skills = freehand::storage::context::skills(&dirs);
    if skills.is_empty() {
        writeln!(
            out,
            "No skills. A skill is a directory with a SKILL.md that opens with `name:` and `description:`, in:"
        )?;
        for dir in dirs {
            writeln!(out, "  {}", dir.display())?;
        }
    }
    for skill in skills {
        let end = skill
            .description
            .char_indices()
            .nth(100)
            .map_or(skill.description.len(), |(i, _)| i);
        writeln!(
            out,
            "{}  {}\n    {}",
            skill.name,
            &skill.description[..end],
            skill.path.display()
        )?;
    }
    if !trusted {
        writeln!(
            out,
            "This folder is not trusted, so its own skills are left out."
        )?;
    }
    Ok(())
}

fn export_session(
    profile: &Path,
    id: Option<&str>,
    output: Option<&Path>,
    html: bool,
    mut out: impl Write,
) -> Result<(), Box<dyn Error>> {
    let session = id
        .filter(|id| !id.is_empty())
        .map(|id| sessions::resolve(profile, id))
        .transpose()?
        .flatten();
    let Some(session) = session else {
        let id = id.map_or_else(|| "None".to_owned(), |id| format!("'{id}'"));
        return Err(io::Error::other(format!(
            "No single session matches {id} (see `freehand sessions`)."
        ))
        .into());
    };
    let html = html
        || output
            .and_then(Path::extension)
            .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"));
    let rendered = if html {
        html_export::export_html(&session)?
    } else {
        history::export_markdown(&session)?
    };
    if let Some(output) = output {
        std::fs::write(output, rendered)?;
        writeln!(out, "Exported to {}", output.display())?;
    } else {
        writeln!(out, "{rendered}")?;
    }
    Ok(())
}

fn list_sessions(
    profile: &Path,
    all: bool,
    limit: isize,
    mut out: impl Write,
) -> Result<(), Box<dyn Error>> {
    let mut rows = sessions::all_sessions(profile)?;
    if !all {
        let cwd = std::env::current_dir()?;
        rows.retain(|row| row.cwd().is_some_and(|path| Path::new(path) == cwd));
    }
    if rows.is_empty() {
        let message = if all {
            "No sessions yet."
        } else {
            "No sessions here yet."
        };
        writeln!(out, "{message}")?;
        return Ok(());
    }
    let count = if limit < 0 {
        rows.len().saturating_sub(limit.unsigned_abs())
    } else {
        limit as usize
    };
    for row in rows.iter().take(count) {
        let when = DateTime::from_timestamp_secs(row.updated.floor() as i64)
            .ok_or_else(|| io::Error::other("session update timestamp out of range"))?
            .with_timezone(&Local);
        let calls = row
            .state
            .get("model_calls")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let tokens = row
            .state
            .get("input_tokens")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            / 1e6;
        let title = if row.title().is_empty() {
            "(untitled)"
        } else {
            row.title()
        };
        let end = title
            .char_indices()
            .nth(60)
            .map_or(title.len(), |(end, _)| end);
        write!(
            out,
            "{}  {}  {calls:>4} calls  {tokens:>6.2}M in  {}",
            row.id,
            when.format("%Y-%m-%d %H:%M"),
            &title[..end]
        )?;
        if all {
            write!(out, "  {}", row.cwd().unwrap_or("None"))?;
        }
        writeln!(out)?;
    }
    Ok(())
}

fn run_web(
    port: u16,
    no_open: bool,
    background: bool,
    daemon: bool,
    json: bool,
) -> Result<(), Box<dyn Error>> {
    use freehand::web;
    let cwd = std::env::current_dir()?;
    if daemon {
        web::daemon::serve(&cwd)?;
        return Ok(());
    }
    if background {
        println!("{}", serde_json::to_string(&web::daemon::ensure(&cwd)?)?);
        return Ok(());
    }
    let server = web::make_server(&cwd, port).map_err(|error| {
        io::Error::other(format!("Could not listen on 127.0.0.1:{port} ({error})."))
    })?;
    let url = server.address();
    web::daemon::serve_until_signal(server, || {
        if json {
            println!(
                "{}",
                serde_json::json!({"url": url, "version": web::VERSION})
            );
        } else {
            println!(
                "Freehand {} is at {url}\nIt answers this machine only, and only someone with this address. \
                 Ctrl-C stops it.",
                web::VERSION
            );
            if !no_open {
                let program = if cfg!(target_os = "macos") {
                    "/usr/bin/open"
                } else {
                    "xdg-open"
                };
                let _ = std::process::Command::new(program)
                    .arg(url)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
            }
        }
    })?;
    Ok(())
}
