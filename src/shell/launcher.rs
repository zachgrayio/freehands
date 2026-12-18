//! Git for Windows' bin/bash.exe normally starts a second usr/bin/bash.exe.
//! Only bypass the known x64 layout. Keep explicit FREEHANDS_BASH paths literal.
use super::{CommandWrap, PathBuf, Result, bash, command};
#[cfg(windows)]
use std::path::Path;

#[derive(Clone)]
pub(super) struct Bash {
    pub path: PathBuf,
    #[cfg(windows)]
    git_root: Option<PathBuf>,
}

impl Bash {
    pub fn literal(path: PathBuf) -> Self {
        Self {
            path,
            #[cfg(windows)]
            git_root: None,
        }
    }

    pub fn discover() -> Result<Self> {
        Ok(Self::resolve(bash()?))
    }

    pub(super) fn resolve(path: PathBuf) -> Self {
        #[cfg(windows)]
        if let Some(root) = path.parent().and_then(Path::parent)
            && root.is_absolute()
            && path == root.join("bin/bash.exe")
            && root.join("cmd/git.exe").is_file()
            && root.join("mingw64/bin/git.exe").is_file()
            && root.join("usr/bin/msys-2.0.dll").is_file()
            && root.join("usr/bin/bash.exe").is_file()
        {
            return Self {
                path: root.join("usr/bin/bash.exe"),
                git_root: Some(root.to_owned()),
            };
        }
        Self::literal(path)
    }

    pub fn command(&self) -> CommandWrap {
        #[cfg(windows)]
        if let Some(root) = &self.git_root {
            // Recompute from the current parent. Never cache a session's env,
            // secrets, bridge address, or an already-prefixed PATH.
            let Some(path) = git_path(root) else {
                return command(root.join("bin/bash.exe"));
            };
            let mut cmd = command(&self.path);
            let c = cmd.command_mut();
            c.env("PATH", path)
                .env("MSYSTEM", "MINGW64")
                .env("EXEPATH", root.join("bin"));
            if std::env::var_os("PLINK_PROTOCOL").is_none() {
                c.env("PLINK_PROTOCOL", "ssh");
            }
            return cmd;
        }
        command(&self.path)
    }
}

#[cfg(windows)]
fn git_path(root: &Path) -> Option<std::ffi::OsString> {
    use std::env;
    let home = PathBuf::from(env::var_os("HOME").or_else(|| env::var_os("USERPROFILE"))?);
    let path = env::var_os("PATH")?;
    if !home.is_absolute() || path.is_empty() {
        return None;
    }
    let mut prefix = env::join_paths([
        root.join("mingw64/bin"),
        root.join("usr/bin"),
        home.join("bin"),
    ])
    .ok()?;
    prefix.push(";");
    prefix.push(path);
    Some(prefix)
}
