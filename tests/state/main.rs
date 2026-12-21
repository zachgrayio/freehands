//! Public state and configuration contracts.
mod credentials;
#[path = "../common/host.rs"]
mod host;
mod management;
mod sessions;
mod workspace;

#[test]
fn fifo_delivery_and_lifo_recall() {
    let (c, _) = freehands::agent::Control::new();
    for s in ["a", "b", "c"] {
        c.enqueue(s.into())
    }
    assert_eq!(
        c.recall().expect("recall should pop last enqueued item"),
        "c"
    );
    assert_eq!(c.pop().expect("pop should return first enqueued item"), "a");
    assert_eq!(c.queued(), ["b"]);
}

#[test]
fn interrupted_atomic_save_preserves_last_valid_file() {
    struct Interrupted;
    impl serde::Serialize for Interrupted {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("interrupted"))
        }
    }
    let t = tempfile::tempdir().expect("failed to create temp test dir");
    let file = t.path().join("session.json");
    let previous = serde_json::json!({"id":"keep"});
    freehands::atomic(&file, &previous).expect("initial atomic save should succeed");
    assert!(freehands::atomic(&file, &Interrupted).is_err());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(
            &std::fs::read(&file).expect("failed to read saved session.json")
        )
        .expect("saved session.json should be valid JSON"),
        previous
    );
    assert_eq!(
        std::fs::read_dir(t.path())
            .expect("failed to read temp directory")
            .count(),
        1
    );
}
