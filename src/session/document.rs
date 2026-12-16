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
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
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

pub(super) struct Checkpoint {
    good: NamedTempFile,
    live: Option<(NamedTempFile, Fingerprint)>,
}

impl Checkpoint {
    // Publish only the private checkpoint before executing a batch. A crash
    // leaves the calls available for repair but never exposes them to editing.
    pub(super) fn pending(dir: &Path, items: &[Value]) -> Result<Self> {
        #[derive(Serialize)]
        struct Pending<'a> {
            pending_tools: bool,
            items: &'a [Value],
        }
        let mut good = NamedTempFile::new_in(dir)?;
        let mut writer = BufWriter::new(good.as_file_mut());
        serde_json::to_writer_pretty(
            &mut writer,
            &Pending {
                pending_tools: true,
                items,
            },
        )?;
        writer.flush()?;
        drop(writer);
        Ok(Self { good, live: None })
    }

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
        Ok(Self {
            good,
            live: Some((live, hash)),
        })
    }
    pub(super) fn commit(self, dir: &Path) -> Result<Option<Fingerprint>> {
        // The recovery file must be durable before publishing the live file.
        publish(&dir.join("last_good.json"), self.good)?;
        let Some((live, hash)) = self.live else {
            return Ok(None);
        };
        publish(&dir.join("transcript.json"), live)?;
        Ok(Some(hash))
    }
}
