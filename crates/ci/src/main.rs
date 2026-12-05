use std::process::ExitCode;

fn main() -> ExitCode {
    let command = std::env::args().nth(1);
    let outcome = match command.as_deref() {
        Some("scope") => freehand_ci::scope().map(|_| false),
        Some("result") => freehand_ci::result(),
        Some("chrome") => freehand_ci::chrome().map(|_| false),
        _ => {
            eprintln!("usage: ci scope|result|chrome");
            return ExitCode::from(2);
        }
    };
    match outcome {
        Ok(false) => ExitCode::SUCCESS,
        Ok(true) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
