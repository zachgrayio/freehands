use std::process::Command;
#[test]
fn user_config_roundtrip_preserves_existing_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    std::fs::write(&path, r#"{"context_window":8192}"#).unwrap();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_freehand"))
            .arg("--home")
            .arg(dir.path())
            .arg("mcp")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    run(&["add", "local", "--", "example", "--arg"]);
    run(&["add", "docs", "--url", "https://example.org/mcp"]);
    assert!(run(&["list"]).contains("docs"));
    run(&["remove", "docs"]);
    assert_eq!(run(&["list"]).trim(), "local");
    assert!(std::fs::read_to_string(path).unwrap().contains("8192"));
}
