use super::*;
#[tokio::test]
async fn timeout_stops_child_and_preserves_output() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let args = Args {
        command: "echo before; sleep 10; echo after".into(),
        description: String::new(),
        timeout_s: Some(1),
    };
    let (text, code) = run(&args, p, p, &p.join("out"), &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(code, 124);
    assert!(text.contains("before"));
    assert!(!text.contains("after"));
}

#[test]
fn rejects_windows_bash_stubs() {
    for p in [
        "C:/Windows/System32/bash.exe",
        "C:/Users/name/WindowsApps/bash.exe",
    ] {
        assert!(is_wsl_stub(Path::new(p)))
    }
    assert!(!is_wsl_stub(Path::new("C:/Git/bin/bash.exe")));
}
#[tokio::test]
async fn preview_preserves_both_ends() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("text");
    for n in [10, 100, 100000] {
        let raw = "a".repeat(n) + &"b".repeat(n);
        tokio::fs::write(&p, &raw).await.unwrap();
        let text = preview(&p, 50).await.unwrap();
        if n == 10 {
            assert_eq!(text, raw)
        } else {
            assert!(text.starts_with(&"a".repeat(25)));
            assert!(text.ends_with(&"b".repeat(25)));
            if n == 100 {
                assert!(text.contains("150 chars truncated"))
            }
        }
    }
}
#[tokio::test]
async fn invalid_timeouts_never_start_a_command() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for secs in [0, 86401] {
        let args = Args {
            command: "echo invalid".into(),
            description: String::new(),
            timeout_s: Some(secs),
        };
        assert!(
            run(&args, p, p, &p.join("out"), &CancellationToken::new())
                .await
                .is_err()
        );
        assert!(!p.join("out").exists())
    }
}
