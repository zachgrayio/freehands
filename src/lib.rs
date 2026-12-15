pub mod agent;
pub mod auth;
pub mod mcp;
pub mod session;
pub mod shell;
mod transport;
pub mod workspace;

use anyhow::Result;
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn atomic(path: &Path, data: &impl serde::Serialize) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    serde_json::to_writer_pretty(&mut tmp, data)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

pub fn config(home: &Path) -> Result<Value> {
    let file = home.join("config.json");
    if !file.try_exists()? {
        return Ok(serde_json::json!({}));
    }
    Ok(serde_json::from_reader(fs::File::open(file)?)?)
}
pub fn lock(path: &Path) -> Result<fs::File> {
    let f = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    f.try_lock()?;
    Ok(f)
}
pub fn configure(home: &Path, update: impl FnOnce(&mut Value)) -> Result<()> {
    let _guard = lock(&home.join("config.lock"))?;
    let mut data = config(home)?;
    update(&mut data);
    atomic(&home.join("config.json"), &data)
}
