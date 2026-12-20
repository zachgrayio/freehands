//! Stream JSON into staged files. A digest lets the normal edit check read
//! unchanged files with bounded memory, without parsing a second transcript.
use super::Fallback;
use crate::storage::publish;
use anyhow::Result;
use serde::{Serialize, Serializer};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, BufWriter, Read, Seek, Write},
    path::Path,
};
use tempfile::NamedTempFile;

pub(super) type Fingerprint = [u8; 32];

pub(super) fn changed(path: &Path, saved: Option<Fingerprint>) -> io::Result<Option<Vec<u8>>> {
    let mut file = File::open(path)?;
    if let Some(saved) = saved {
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut hash)?;
        if saved == Fingerprint::from(hash.finalize()) {
            return Ok(None);
        }
        file.rewind()?;
    }
    read_file(file).map(Some)
}
pub(super) fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    read_file(File::open(path)?)
}
fn read_file(file: File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    const MAX: u64 = 32 << 20;
    file.take(MAX + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Edited transcript exceeds 32 MiB",
        ));
    }
    Ok(bytes)
}

#[derive(Serialize)]
struct Document<'a> {
    items: Items<'a>,
}
struct Items<'a>(&'a [Value], &'a [Value]);
impl Serialize for Items<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().chain(self.1))
    }
}

struct Writer<'a> {
    file: &'a mut File,
    mirror: Option<&'a mut File>,
    hash: Sha256,
}
impl Write for Writer<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write_all(buf)?;
        if let Some(mirror) = &mut self.mirror {
            mirror.write_all(buf)?;
        }
        self.hash.update(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()?;
        if let Some(mirror) = &mut self.mirror {
            mirror.flush()?;
        }
        Ok(())
    }
}

fn encode(writer: impl Write, items: Items<'_>) -> Result<()> {
    let mut buffered = BufWriter::new(writer);
    serde_json::to_writer_pretty(&mut buffered, &Document { items })?;
    buffered.flush()?;
    Ok(())
}

pub(super) enum Checkpoint {
    Pending(NamedTempFile),
    Full {
        good: NamedTempFile,
        live: NamedTempFile,
        hash: Fingerprint,
    },
}

impl Checkpoint {
    pub(super) fn stage(dir: &Path, items: &[Value], fallback: Option<&Fallback>) -> Result<Self> {
        let mut live = NamedTempFile::new_in(dir)?;
        let mut good = NamedTempFile::new_in(dir)?;
        let mirror = if let Some(old) = fallback {
            encode(good.as_file_mut(), Items(&old.prefix, &items[old.tail..]))?;
            None
        } else {
            Some(good.as_file_mut())
        };
        let mut writer = Writer {
            file: live.as_file_mut(),
            mirror,
            hash: Sha256::new(),
        };
        encode(&mut writer, Items(items, &[]))?;
        let hash = writer.hash.finalize().into();
        Ok(Self::Full { good, live, hash })
    }
    pub(super) fn commit(self, dir: &Path) -> Result<Option<Fingerprint>> {
        // The recovery file must be durable before publishing the live file.
        let (good, live, hash) = match self {
            Self::Pending(delta) => {
                publish(&dir.join(super::pending::FILE), delta)?;
                return Ok(None);
            }
            Self::Full { good, live, hash } => (good, live, hash),
        };
        publish(&dir.join("last_good.json"), good)?;
        publish(&dir.join("transcript.json"), live)?;
        super::pending::clear(dir)?;
        Ok(Some(hash))
    }
}

#[test]
fn oversized_checkpoint_is_rejected_by_direct_and_edit_readers() -> io::Result<()> {
    let file = NamedTempFile::new()?;
    file.as_file().set_len((32 << 20) + 1)?;
    assert_eq!(
        read(file.path()).expect_err("over limit").kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(
        changed(file.path(), None).expect_err("over limit").kind(),
        io::ErrorKind::InvalidData
    );
    Ok(())
}
