//! Discover the user's toolchain once, not once per cell or inspect worker.
//! Do not mutate the agent's environment or import arbitrary profile secrets.
use std::{env, ffi::OsString};
use tokio::sync::OnceCell;

type Vars = Vec<(&'static str, OsString)>;
static TOOLCHAIN: OnceCell<Vars> = OnceCell::const_new();

/// Initialize the notebook's tool paths before rendering workspace hints.
/// Direct Local users also initialize lazily when starting the first worker.
pub async fn prepare_notebook() {
    TOOLCHAIN
        .get_or_init(|| async {
            #[cfg(unix)]
            if let Some(vars) = login().await {
                return vars;
            }
            Vec::new()
        })
        .await;
}

pub(crate) fn path() -> Option<OsString> {
    vars()
        .iter()
        .find(|(key, _)| *key == "PATH")
        .map(|(_, value)| value.clone())
        .or_else(|| env::var_os("PATH"))
}

pub(super) fn vars() -> &'static [(&'static str, OsString)] {
    TOOLCHAIN.get().map_or(&[], Vec::as_slice)
}

#[cfg(unix)]
async fn login() -> Option<Vars> {
    use std::{os::unix::ffi::OsStrExt, process::Stdio, time::Duration};
    // Respect explicitly activated environments. Never resolve the shell or
    // source a profile relative to a potentially untrusted workspace.
    if ["VIRTUAL_ENV", "CONDA_PREFIX"]
        .iter()
        .any(|key| env::var_os(key).is_some_and(|v| !v.is_empty()))
        || env::var_os("FREEHANDS_NOTEBOOK_LOGIN").is_some_and(|v| v == "0")
    {
        return None;
    }
    let home = env::home_dir().filter(|p| p.is_absolute())?;
    const KEYS: [&str; 6] = [
        "PATH",
        "VIRTUAL_ENV",
        "CONDA_PREFIX",
        "PYTHONPATH",
        "JAVA_HOME",
        "GOPATH",
    ];
    let mut cmd = crate::shell::command("/bin/bash");
    cmd.command_mut()
        .current_dir(home)
        .env_remove("BASH_ENV")
        .args([
            "-lc",
            r#"builtin printf '\0'; for key do builtin printf '%s\0' "${!key-}"; done"#,
            "freehands",
        ])
        .args(KEYS)
        .stdout(Stdio::piped());
    let child = cmd.spawn().ok()?;
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        Box::into_pin(child.wait_with_output()),
    )
    .await
    .ok()?
    .ok()?;
    if !result.status.success() {
        return None;
    }
    // Take only the trailing NUL-framed values, ignoring profile greetings.
    let mut fields = result.stdout.rsplit(|&b| b == 0);
    if !fields.next()?.is_empty() {
        return None;
    }
    let mut vars = Vec::new();
    for key in KEYS.into_iter().rev() {
        let value = std::ffi::OsStr::from_bytes(fields.next()?);
        if !value.is_empty() {
            vars.push((key, value.to_owned()));
        }
    }
    fields.next()?;
    Some(vars)
}
