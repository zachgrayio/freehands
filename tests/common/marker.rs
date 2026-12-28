// Subscribe before checking the predicate so a rename between setup and
// the first await cannot be missed. Events are hints, not the condition.
pub(crate) async fn wait_for_file(path: &std::path::Path) -> anyhow::Result<()> {
    use notify::{RecursiveMode, Watcher};
    if path.try_exists()? {
        return Ok(());
    }
    let parent = path.parent().expect("fixture directory");
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let send = move |event| {
        let _ = tx.send(event);
    };
    let mut watcher = notify::recommended_watcher(send.clone())?;
    // Linux shares its inotify watch quota with IDEs and other builds. Keep
    // the same event-driven predicate if the kernel refuses another watch.
    let mut fallback;
    if let Err(error) = watcher.watch(parent, RecursiveMode::NonRecursive) {
        if !matches!(error.kind, notify::ErrorKind::MaxFilesWatch) {
            return Err(error.into());
        }
        let config =
            notify::Config::default().with_poll_interval(std::time::Duration::from_millis(50));
        fallback = notify::PollWatcher::new(send, config)?;
        fallback.watch(parent, RecursiveMode::NonRecursive)?;
    }
    while !path.try_exists()? {
        rx.recv()
            .await
            .ok_or_else(|| anyhow::anyhow!("watcher closed for {}", path.display()))??;
    }
    Ok(())
}
