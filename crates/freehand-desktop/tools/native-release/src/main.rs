use std::collections::HashMap;
use std::path::Path;

use native_release::{Channel, Failure, MergeOptions, PublishOptions, REPO};

fn value<'a>(args: &'a HashMap<String, String>, name: &str) -> Result<&'a str, Failure> {
    args.get(name)
        .map(String::as_str)
        .ok_or_else(|| Failure(format!("Missing --{name}")))
}

fn flag(args: &HashMap<String, String>, name: &str) -> Result<bool, Failure> {
    match value(args, name)? {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(Failure(format!("--{name} must be true or false"))),
    }
}

fn optional_flag(args: &HashMap<String, String>, name: &str) -> Result<bool, Failure> {
    match args.get(name) {
        Some(value) if value == "true" => Ok(true),
        Some(value) if value == "false" => Ok(false),
        Some(_) => Err(Failure(format!("--{name} must be true or false"))),
        None => Ok(false),
    }
}

fn parse(args: &[String]) -> Result<HashMap<String, String>, Failure> {
    let mut parsed = HashMap::new();
    let mut index = 0;
    while index < args.len() {
        let key = args[index]
            .strip_prefix("--")
            .ok_or_else(|| Failure(format!("Unexpected argument: {}", args[index])))?;
        let value = args
            .get(index + 1)
            .ok_or_else(|| Failure(format!("Missing value for --{key}")))?;
        parsed.insert(key.to_owned(), value.clone());
        index += 2;
    }
    Ok(parsed)
}

fn run() -> Result<(), Failure> {
    let mut args = std::env::args().skip(1);
    let command = args
        .next()
        .ok_or_else(|| Failure("Expected merge or publish".to_owned()))?;
    let parsed = parse(&args.collect::<Vec<_>>())?;
    let version = value(&parsed, "version")?;
    let channel = Channel::parse(value(&parsed, "channel")?)?;
    let mac_signed = flag(&parsed, "mac-signed")?;
    let cli = optional_flag(&parsed, "cli")?;
    let public_key = parsed
        .get("pubkey")
        .map(String::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty());
    match command.as_str() {
        "merge" => {
            let input = Path::new(value(&parsed, "input")?);
            let output = Path::new(value(&parsed, "output")?);
            native_release::merge(MergeOptions {
                input,
                output,
                version,
                channel,
                mac_signed,
                public_key,
            })?;
            println!("{}", output.display());
        }
        "publish" => {
            let directory = Path::new(value(&parsed, "directory")?);
            let commit = value(&parsed, "commit")?;
            let repo = parsed.get("repo").map(String::as_str).unwrap_or(REPO);
            let gh = parsed.get("gh").map(String::as_str).unwrap_or("gh");
            native_release::publish(PublishOptions {
                directory,
                version,
                channel,
                mac_signed,
                commit,
                repo,
                gh,
                public_key,
                cli,
            })?;
        }
        _ => return Err(Failure("Expected merge or publish".to_owned())),
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
