//! Integration tests for MCP CLI configuration commands.
#[path = "common/host.rs"]
mod host;
use std::process::Command;
#[test]
fn user_config_roundtrip_preserves_existing_settings() {
    let dir = tempfile::tempdir().expect("failed to create temp test dir");
    let path = dir.path().join("config.json");
    std::fs::write(&path, r#"{"context_window":8192}"#)
        .expect("failed to write initial config.json");
    let run = |args: &[&str]| {
        let out = Command::new(crate::host::executable())
            .arg("--home")
            .arg(dir.path())
            .arg("mcp")
            .args(args)
            .output()
            .expect("failed to execute freehands mcp command");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("command stdout should be valid UTF-8")
    };
    run(&["add", "local", "--", "example", "--arg"]);
    run(&["add", "docs", "--url", "https://example.org/mcp"]);
    assert!(run(&["list"]).contains("docs"));
    run(&["remove", "docs"]);
    assert_eq!(run(&["list"]).trim(), "local");
    assert!(
        std::fs::read_to_string(path)
            .expect("failed to read config.json")
            .contains("8192")
    );
}
