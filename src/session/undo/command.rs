//! Durable references for display, distinct from selective Undo rights. Never
//! read current workspace contents when rendering or replaying a command.
use super::{Result, Snapshots, ensure, restore, valid_id};
use git2::{ErrorCode, ObjectType, Repository, Tree, TreeEntry};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const MAX_FILES: usize = 128;
const MAX_FILE: usize = 512 << 10;
const MAX_TOTAL: usize = 2 << 20;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct CommandEdits {
    before: String,
    after: String,
    paths: Vec<String>,
    // Path -> deleted. These entries never refer to blobs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    ignored: BTreeMap<String, bool>,
    omitted: usize,
}

pub(crate) struct FileEdit {
    pub path: PathBuf,
    pub deleted: bool,
    pub ignored: bool,
    // None means location only (binary, unsupported mode or over budget).
    pub text: Option<(Option<String>, String)>,
}

impl CommandEdits {
    pub(super) fn new<'a>(
        before: &str,
        after: &str,
        names: impl Iterator<Item = &'a String>,
        targets: &BTreeMap<String, super::ignored::Change>,
    ) -> Option<Self> {
        let mut paths = Vec::new();
        let mut omitted = 0;
        for name in names {
            if paths.len() < MAX_FILES && name.len() <= 4096 && restore::valid(name) {
                paths.push(name.clone());
            } else {
                omitted += 1;
            }
        }
        let ignored: BTreeMap<_, _> = targets
            .iter()
            .take(MAX_FILES - paths.len())
            .map(|(name, change)| (name.clone(), change.deleted()))
            .collect();
        omitted += targets.len() - ignored.len();
        (!paths.is_empty() || !ignored.is_empty() || omitted > 0).then(|| Self {
            before: before.into(),
            after: after.into(),
            paths,
            ignored,
            omitted,
        })
    }
    pub(crate) fn size(&self) -> usize {
        256 + self
            .paths
            .iter()
            .chain(self.ignored.keys())
            .map(|p| p.len() + 10)
            .sum::<usize>()
    }
    pub(crate) fn read(self, snapshots: &Snapshots) -> Result<(Vec<FileEdit>, usize)> {
        valid_id(&self.before)?;
        valid_id(&self.after)?;
        ensure!(self.paths.len() + self.ignored.len() <= MAX_FILES);
        let db = Repository::open_bare(&snapshots.git)?;
        let tree = |id: &str| db.find_commit(super::oid(id)?)?.tree();
        let (before, after) = (tree(&self.before)?, tree(&self.after)?);
        let mut budget = MAX_TOTAL;
        let mut files = vec![];
        for name in self.paths {
            ensure!(restore::valid(&name) && name.len() <= 4096);
            let old = entry(&before, &name)?;
            let new = entry(&after, &name)?;
            ensure!(old.is_some() || new.is_some());
            let text = (|| {
                let old = old
                    .as_ref()
                    .map(|e| text_blob(&db, e, &mut budget))
                    .transpose()?;
                let new = match &new {
                    Some(e) => text_blob(&db, e, &mut budget)?,
                    None => String::new(),
                };
                Ok::<_, anyhow::Error>((old, new))
            })()
            .ok();
            files.push(FileEdit {
                path: snapshots.root.join(name),
                deleted: new.is_none(),
                ignored: false,
                text,
            });
        }
        for (name, deleted) in self.ignored {
            ensure!(restore::valid(&name) && name.len() <= 4096);
            files.push(FileEdit {
                path: snapshots.root.join(name),
                deleted,
                ignored: true,
                text: None,
            });
        }
        Ok((files, self.omitted))
    }
}

fn entry(tree: &Tree<'_>, name: &str) -> Result<Option<TreeEntry<'static>>> {
    match tree.get_path(Path::new(name)) {
        Ok(e) => Ok(Some(e)),
        Err(e) if e.code() == ErrorCode::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn text_blob(db: &Repository, entry: &TreeEntry<'_>, budget: &mut usize) -> Result<String> {
    ensure!(matches!(entry.filemode(), 0o100644 | 0o100755));
    let (size, kind) = db.odb()?.read_header(entry.id())?;
    ensure!(kind == ObjectType::Blob && size <= MAX_FILE.min(*budget));
    *budget -= size;
    let blob = db.find_blob(entry.id())?;
    ensure!(!blob.is_binary() && !blob.content().contains(&0));
    Ok(std::str::from_utf8(blob.content())?.to_owned())
}
