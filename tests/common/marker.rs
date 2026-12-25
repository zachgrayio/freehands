// Subscribe before checking the predicate so a rename between setup and
// the first await cannot be missed. Events are hints, not the condition.
pub(crate) async fn wait_for_file(path: &std::path::Path) -> anyhow::Result<()> {
    use notify::{RecursiveMode, Watcher};
    if path.try_exists()? {
        return Ok(());
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut watcher = notify::recommended_watcher(move |event| {
        let _ = tx.send(event);
    })?;
    watcher.watch(
        path.parent().expect("fixture directory"),
        RecursiveMode::NonRecursive,
    )?;
    while !path.try_exists()? {
        rx.recv()
            .await
            .ok_or_else(|| anyhow::anyhow!("watcher closed for {}", path.display()))??;
    }
    Ok(())
}
