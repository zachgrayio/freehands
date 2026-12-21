use super::{Result, import, snapshot_dir};
use freehands::session::{self, Mode, Session, undo::Snapshots};
use std::{fs, path::Path};

#[test]
fn repeated_import_does_not_wait_for_inherited_descriptor() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("session.lock");
    fs::write(&path, [])?;
    let first = super::hold(&path)?;
    let _duplicate = first.0.try_clone()?;
    assert!(super::hold(&path).is_err());
    drop(first);
    let _again = super::hold(&path)?;
    Ok(())
}

async fn saved(home: &Path, dir: &Path) -> Result<Session> {
    let mut s = Session::open(home, dir, Mode::Local, "model".into(), "low".into(), None)?;
    s.meta.title = "Original".into();
    s.begin("original transcript");
    s.save().await?;
    Ok(s)
}

#[tokio::test]
async fn imports_only_rust_and_does_not_resurrect_deleted_sessions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let old = tmp.path().join(".freehand");
    let new = tmp.path().join(".freehands");
    let a = saved(&old, tmp.path()).await?;
    let id = a.meta.id.clone();
    fs::write(old.join("auth.json"), "private")?;
    fs::write(old.join("config.json"), "{\"trusted\":true}")?;
    for name in [
        "20261210-005452-57108a".into(),
        uuid::Uuid::new_v4().to_string(),
    ] {
        let dir = old.join("sessions").join(&name);
        fs::create_dir_all(&dir)?;
        let metadata = serde_json::json!({"cwd": tmp.path(),"id":name,"interactive":true,"project":"example","created":1});
        fs::write(dir.join("session.json"), metadata.to_string())?;
        fs::write(dir.join("transcript.json"), "Python history")?;
    }
    let other = tmp.path().join("other");
    fs::create_dir(&other)?;
    let b = saved(&old, &other).await?;
    let second = b.meta.id.clone();
    drop(b);
    import(&old, &new)?; // a is still open
    assert!(session::resolve(&new, &id).is_err());
    assert_eq!(session::resolve(&new, &second)?.cwd, other);
    drop(a);
    let another = new.join("sessions").join(&second).join("transcript.json");
    fs::write(&another, "newer")?;
    std::thread::scope(|scope| -> Result<()> {
        let one = scope.spawn(|| import(&old, &new));
        import(&old, &new)?;
        one.join().expect("first importer")
    })?;
    assert_eq!(fs::read_to_string(another)?, "newer");
    assert_eq!(fs::read_dir(new.join("sessions"))?.count(), 2);
    assert!(!new.join("auth.json").exists() && !new.join("config.json").exists());
    let copied = new.join("sessions").join(&id);
    assert_eq!(
        fs::read(copied.join("transcript.json"))?,
        fs::read(old.join("sessions").join(&id).join("transcript.json"))?
    );
    fs::remove_dir_all(copied)?;
    import(&old, &new)?;
    assert!(session::resolve(&new, &id).is_err());
    assert_eq!(session::resolve(&old, &id)?.title, "Original");
    Ok(())
}

#[tokio::test]
async fn renamed_checkout_keeps_session_and_undo() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let old = tmp.path().join(".freehand");
    let new = tmp.path().join(".freehands");
    let before = tmp.path().join("freehand_rust");
    let after = tmp.path().join("freehands");
    fs::create_dir_all(before.join("src/bin/freehands"))?;
    fs::write(before.join("src/bin/freehands/main.rs"), "fn main() {}")?;
    fs::write(before.join("tracked"), "original")?;
    {
        let db = git2::Repository::init(&before)?;
        let mut index = db.index()?;
        index.add_path(Path::new("tracked"))?;
        index.write()?;
        let tree = db.find_tree(index.write_tree()?)?;
        let sig = git2::Signature::now("test", "test@localhost")?;
        db.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])?;
    }
    let cwd = freehands::workspace::worktree::Layout::discover(&before)?.current;
    let s = saved(&old, &cwd).await?;
    let id = s.meta.id.clone();
    let turn = Snapshots::new(&s)?.checkpoint("first").await?;
    fs::write(before.join("tracked"), "changed")?;
    turn.finish().await?;
    drop(s);
    let store = snapshot_dir(&old, &cwd)?;
    let alt = store.join("objects/info/alternates");
    // Recreate a legacy shared database. New stores never write alternates.
    fs::write(&alt, format!("{}\n", cwd.join(".git/objects").display()))?;
    let original = fs::read(&alt)?;
    fs::rename(&before, &after)?;
    let root = freehands::workspace::worktree::Layout::discover(&after)?.current;
    // An existing destination store must not be replaced by a deferred import.
    let existing = tmp.path().join("existing");
    let native = snapshot_dir(&existing, &root)?;
    fs::create_dir_all(&native)?;
    fs::write(native.join("HEAD"), "preserve")?;
    import(&old, &existing)?;
    assert_eq!(fs::read(native.join("HEAD"))?, b"preserve");
    let private = existing.join("sessions").join(&id).join("snapshots.git");
    git2::Repository::open(private)?.head()?.peel_to_tree()?;
    import(&old, &new)?;
    assert_eq!(session::resolve(&old, &id)?.cwd, cwd);
    assert_eq!(fs::read(alt)?, original);
    assert_eq!(session::resolve(&new, &id)?.cwd, root);
    let resumed = Session::open(
        &new,
        &root,
        Mode::Local,
        "model".into(),
        "low".into(),
        Some(&id),
    )?;
    let repo = Snapshots::new(&resumed)?;
    repo.undo(&repo.preview(None).await?, false).await?;
    assert_eq!(fs::read(after.join("tracked"))?, b"original");
    Ok(())
}
