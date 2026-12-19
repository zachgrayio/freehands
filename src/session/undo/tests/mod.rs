//! Behavioral counterparts of freehand/tests/test_snapshots.py and the
//! repository and lock regression suites. Exercise real Git, not a fake tree.
use super::*;
use crate::session::Mode;

mod attribution;
mod commands;
// Each case owns a fresh workspace so the runner can schedule real Git
// worktrees, submodules and ordinary repositories independently.
mod nested_repositories;
mod repository;
mod restore;
mod safety;
mod transitions;

struct Project {
    _tmp: tempfile::TempDir,
    session: Session,
    repo: Snapshots,
}
impl Project {
    fn new() -> Result<Self> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("work");
        fs::create_dir(&root)?;
        let session = Session::open(
            tmp.path(),
            &root,
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        let repo = Snapshots::new(&session)?;
        Ok(Self {
            _tmp: tmp,
            session,
            repo,
        })
    }
    fn path(&self, name: &str) -> PathBuf {
        self.repo.root.join(name)
    }
    fn write(&self, name: &str, data: impl AsRef<[u8]>) {
        fs::write(self.path(name), data).expect("write test fixture file")
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name))
            .expect("read test fixture file")
            .replace("\r\n", "\n")
    }
    async fn start(&self) -> Result<Turn> {
        self.repo.clone().checkpoint("test").await
    }
    async fn undo(&self) -> Result<()> {
        let plan = self.repo.preview(None).await?;
        self.repo.undo(&plan, false).await?;
        Ok(())
    }
}

async fn project_git(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(git::run(dir, None, args).await?)?)
}
async fn commit_file(dir: &Path, text: &str) -> Result<()> {
    fs::write(dir.join("tracked"), text)?;
    project_git(dir, &["add", "tracked"]).await?;
    project_git(dir, &["commit", "-qm", "fixture"]).await?;
    Ok(())
}
async fn init(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    project_git(dir, &["init", "-q"]).await?;
    Ok(())
}
