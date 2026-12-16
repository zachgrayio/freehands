//! Public state and configuration contracts.
mod credentials;
mod management;
mod sessions;
mod workspace;

#[test]
fn fifo_delivery_and_lifo_recall() {
    let (c, _) = freehand::agent::Control::new();
    for s in ["a", "b", "c"] {
        c.enqueue(s.into())
    }
    assert_eq!(c.recall().unwrap(), "c");
    assert_eq!(c.pop().unwrap(), "a");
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
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("session.json");
    let previous = serde_json::json!({"id":"keep"});
    freehand::atomic(&file, &previous).unwrap();
    assert!(freehand::atomic(&file, &Interrupted).is_err());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&file).unwrap()).unwrap(),
        previous
    );
    assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), 1);
}
