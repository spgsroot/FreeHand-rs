fn main() {
    if let Err(error) = freehand_desktop::run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
