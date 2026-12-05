//! Compile the standard-library MCP fixture once per integration test binary.
//!
//! The fixture source is `mcp_server.rs`; `rustc` builds it into `CARGO_TARGET_TMPDIR`, so the
//! tests spawn a real command without adding a binary that ships with Freehand.

use std::path::PathBuf;
use std::process::Command;
use std::sync::LazyLock;

pub fn server() -> PathBuf {
    static BINARY: LazyLock<PathBuf> = LazyLock::new(|| {
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcp_server.rs");
        let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        std::fs::create_dir_all(&directory).expect("fixture output directory");
        let binary = directory.join(format!("mcp-server-fixture-{}", std::process::id()));
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let output = Command::new(rustc)
            .args(["--edition=2021", "-C", "debuginfo=0"])
            .arg(&source)
            .arg("-o")
            .arg(&binary)
            .output()
            .expect("run rustc for the MCP fixture");
        assert!(
            output.status.success(),
            "rustc failed for {}:\n{}",
            source.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        binary
    });
    BINARY.clone()
}
