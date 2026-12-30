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
    sync::Arc,
};
use tempfile::NamedTempFile;

pub(super) type Fingerprint = [u8; 32];

// A cached digest is only a shortcut for a byte-identical file. Check EOF too:
// tools can replace or rewrite either file without changing its timestamp.
pub(super) fn fingerprint(file: &mut File, mirror: Option<&Mirror>) -> io::Result<Fingerprint> {
    if let Some(mirror) = mirror {
        let mut buffer = [0u8; 32 << 10];
        let mut remaining = mirror.bytes();
        loop {
            let n = match file.read(&mut buffer) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            let chunk = &buffer[..n];
            if chunk.is_empty() {
                if remaining.is_empty() {
                    return Ok(mirror.digest());
                }
                break;
            }
            let Some(rest) = remaining.strip_prefix(chunk) else {
                break;
            };
            remaining = rest;
        }
        file.rewind()?;
    }
    let mut hash = Sha256::new();
    io::copy(file, &mut hash)?;
    Ok(hash.finalize().into())
}

pub(super) fn changed(
    path: &Path,
    saved: Option<Fingerprint>,
    mirror: Option<&Mirror>,
) -> io::Result<Option<Vec<u8>>> {
    let mut file = File::open(path)?;
    if let Some(saved) = saved {
        if saved == fingerprint(&mut file, mirror)? {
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

// Only retained between successive tool batches. The digest stops before
// CLOSE so the next append hashes just the comma and newly encoded items.
pub(super) struct Mirror {
    buffer: memmap2::MmapMut,
    len: usize,
    through: usize,
    hash: Sha256,
}
impl Write for Mirror {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let end = self.len.saturating_add(bytes.len());
        if end > Self::LIMIT {
            return Err(io::ErrorKind::WriteZero.into());
        }
        if end > self.buffer.len() {
            let mut larger = memmap2::MmapMut::map_anon(end.next_power_of_two().min(Self::LIMIT))?;
            larger[..self.len].copy_from_slice(self.bytes());
            self.buffer = larger;
        }
        self.buffer[self.len..end].copy_from_slice(bytes);
        self.len = end;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Mirror {
    const LIMIT: usize = 12 << 20;
    const CLOSE: &[u8] = b"\n  ]\n}";

    // Anonymous only: files edited by a tool may be truncated at any time.
    // Unmap at turn end rather than leaving a large allocation on a worker heap.
    fn new() -> Option<Self> {
        Some(Self {
            // Windows commits the whole section up front. Start small and
            // grow geometrically there; Unix only faults the pages we write.
            buffer: memmap2::MmapMut::map_anon(if cfg!(windows) { 64 << 10 } else { Self::LIMIT })
                .ok()?,
            len: 0,
            through: 0,
            hash: Sha256::new(),
        })
    }
    fn bytes(&self) -> &[u8] {
        &self.buffer[..self.len]
    }
    fn digest(&self) -> Fingerprint {
        self.hash
            .clone()
            .chain_update(Self::CLOSE)
            .finalize()
            .into()
    }

    fn append(mut self, items: &[Value]) -> Option<Self> {
        const OPEN: &[u8] = b"{\n  \"items\": [";
        if self.through == items.len() && self.len != 0 {
            return Some(self);
        }
        if self.through >= items.len() {
            return None;
        }
        let start = self.len.saturating_sub(Self::CLOSE.len());
        // Encode just the tail at the original nesting depth. Any framing
        // change or overflow falls back to the ordinary streaming serializer.
        let tail = Items(&items[self.through..], &[]);
        self.len = start;
        encode(&mut self, tail).ok()?;
        self.buffer[start..self.len].strip_prefix(OPEN)?;
        if start != 0 {
            self.buffer[start] = b',';
            self.buffer
                .copy_within(start + OPEN.len()..self.len, start + 1);
            self.len -= OPEN.len() - 1;
        }
        self.hash
            .update(self.buffer[start..self.len].strip_suffix(Self::CLOSE)?);
        self.through = items.len();
        Some(self)
    }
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
    pub(super) fn append(
        dir: &Path,
        items: &[Value],
        previous: Option<Arc<Mirror>>,
    ) -> Result<(Self, Option<Arc<Mirror>>)> {
        let cache = previous.and_then(Arc::into_inner).or_else(|| {
            // Size is just a hint to avoid attempting an oversized cache on
            // every batch. It is never used as proof of file identity.
            if dir
                .join("transcript.json")
                .metadata()
                .is_ok_and(|m| m.len() > Mirror::LIMIT as u64)
            {
                return None;
            }
            Mirror::new()
        });
        let Some(cache) = cache.and_then(|m| m.append(items)) else {
            return Ok((Self::stage(dir, items, None)?, None));
        };
        let mut live = NamedTempFile::new_in(dir)?;
        let mut good = NamedTempFile::new_in(dir)?;
        live.write_all(cache.bytes())?;
        good.write_all(cache.bytes())?;
        let hash = cache.digest();
        Ok((Self::Full { good, live, hash }, Some(Arc::new(cache))))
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
        changed(file.path(), None, None)
            .expect_err("over limit")
            .kind(),
        io::ErrorKind::InvalidData
    );
    Ok(())
}

#[test]
fn mirror_checks_both_ends_and_eof() -> Result<()> {
    let mirror = Mirror::new()
        .expect("memory map")
        .append(&[serde_json::json!({"text":"z".repeat(140_000)})])
        .expect("cache");
    let file = NamedTempFile::new()?;
    for index in [0, 65536, mirror.len - 1, mirror.len, mirror.len + 1] {
        let mut bytes = mirror.bytes().to_vec();
        match index.cmp(&bytes.len()) {
            std::cmp::Ordering::Less => bytes[index] ^= 1,
            std::cmp::Ordering::Equal => {
                bytes.pop();
            }
            std::cmp::Ordering::Greater => bytes.push(b' '),
        }
        std::fs::write(file.path(), &bytes)?;
        assert!(changed(file.path(), Some(mirror.digest()), Some(&mirror))? == Some(bytes));
    }
    Ok(())
}

#[test]
fn small_mirror_grows_and_reuses_an_unchanged_prefix() -> Result<()> {
    let mut m = Mirror::new().expect("memory map");
    if cfg!(windows) {
        assert_eq!(m.buffer.len(), 64 << 10);
    }
    // Exercise growth on Unix CI too.
    m.buffer = memmap2::MmapMut::map_anon(64 << 10)?;
    let items = [
        serde_json::json!({"text":"small"}),
        serde_json::json!({"text":"z".repeat(160_000)}),
    ];
    let small = m.append(&items[..1]).expect("small");
    let grown = small.append(&items).expect("grown");
    let same = grown.append(&items).expect("no-op save");
    let expected = serde_json::to_vec_pretty(&serde_json::json!({"items":items}))?;
    assert!(same.bytes() == expected);
    assert_eq!(same.digest(), Fingerprint::from(Sha256::digest(expected)));
    Ok(())
}
