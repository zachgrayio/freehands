//! Discovery reads manifests without executing code. Sessions select providers
//! independently; only immutable metadata and negotiated prompts are shared.
mod mise;
pub use mise::VerifiedInstall;

use anyhow::{Context, Result, ensure};
use arrayvec::ArrayString;
use freehands_code_mode::{Capabilities, VERSION};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// Results of one Auto selection. Diagnostics belong to that selection, not
/// the process-wide registry or the model transcript.
#[derive(Clone, Default)]
pub(crate) struct AutoProviders {
    pub enabled: Vec<ToolMode>,
    pub failures: Vec<String>,
}

/// One code mode selected for a session. IDs also appear in saved journals.
#[derive(
    Clone,
    Copy,
    Debug,
    Hash,
    PartialEq,
    Eq,
    schemars::JsonSchema,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(try_from = "String", into = "String")]
#[schemars(with = "String")]
pub struct ToolMode(ArrayString<64>);
impl std::str::FromStr for ToolMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        if s.is_empty()
            || !s
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        {
            return Err("Expected a lowercase code mode ID (a-z, 0-9, - or _)".into());
        }
        Ok(Self(ArrayString::from(s).map_err(|e| e.to_string())?))
    }
}
impl TryFrom<String> for ToolMode {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        s.parse()
    }
}
impl From<ToolMode> for String {
    fn from(m: ToolMode) -> Self {
        m.name().into()
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Plugin {
    protocol: u32,
    name: String,
    command: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    // Install-time request only. The resolved manifest points at the venv directly.
    #[serde(default, skip_serializing)]
    python_requirements: bool,
    startup_timeout_s: Option<u64>,
    #[serde(default)]
    prewarm_inspect: bool,
    #[serde(default)]
    table_cache: bool,
    label: Option<String>,
    description: Option<String>,
    auto_description: Option<String>,
    command_description: Option<String>,
    #[serde(default)]
    turn_scoped: bool,
    #[serde(default)]
    priority: u8,
    #[serde(default)]
    terminator: String,
    #[serde(skip)]
    prompt: tokio::sync::OnceCell<Prompt>,
    #[serde(default)]
    capabilities: Capabilities,
    #[serde(default)]
    editor: freehands_code_mode::Editor,
}
/// A provider awaiting explicit approval. Keep the displayed source and the
/// installation path together, even if another provider appears meanwhile.
#[derive(Clone)]
#[non_exhaustive]
pub struct PendingProvider {
    /// Manifest ID, also the name of the directory.
    pub mode: ToolMode,
    /// Display name for the approval dialog.
    pub label: String,
    /// The trusted user or distribution directory containing plugin.toml.
    pub directory: PathBuf,
}

struct Prompt {
    instructions: String,
    with_jobs: Option<String>,
}
// One trusted user registry per process. Never load a worker from session paths.
static USER: OnceLock<(PathBuf, Registry)> = OnceLock::new();

// Active notebooks borrow metadata for the lifetime of the process. Settings
// may append a verified installation, but must never replace an active worker.
struct Registry {
    plugins: Vec<(ToolMode, Plugin)>,
    next: OnceLock<Box<Registry>>,
}
impl Registry {
    fn user(home: &Path) -> Result<&'static Self> {
        let (root, plugins) = USER.get_or_init(|| (home.to_owned(), Self::new(discover(home))));
        ensure!(
            root == home,
            "Code mode registry belongs to another Freehands home"
        );
        Ok(plugins)
    }
    fn new(plugins: Vec<(ToolMode, Plugin)>) -> Self {
        Self {
            plugins,
            next: OnceLock::new(),
        }
    }
    fn get(&self, mode: ToolMode) -> Option<&Plugin> {
        let mut registry = self;
        loop {
            if let Some((_, plugin)) = registry.plugins.iter().find(|(id, _)| *id == mode) {
                return Some(plugin);
            }
            registry = registry.next.get()?;
        }
    }
    fn append(&self, mode: ToolMode, plugin: Plugin) {
        let mut registry = self;
        let mut entry = Box::new(Self::new(vec![(mode, plugin)]));
        while !registry.plugins.iter().any(|(id, _)| *id == mode) {
            match registry.next.set(entry) {
                Ok(()) => return,
                Err(unused) => entry = unused,
            }
            registry = registry.next.get().expect("already initialized");
        }
    }
}

fn canonicalize_executable(exe: PathBuf) -> PathBuf {
    #[cfg(unix)]
    if let Ok(resolved) = std::fs::canonicalize(&exe) {
        return resolved;
    }
    exe
}

// Only the distribution beside the running executable participates in automatic
// selection. User-installed programs always require an explicit selection.
pub(super) fn host_executable() -> Result<PathBuf> {
    // Bazel test harnesses are not CLIs. Use their declared host runfile
    // for bundled provider discovery and the Unix --internal-probe supervisor.
    if let Some(root) = std::env::var_os("TEST_SRCDIR")
        && let Some(host) = std::env::var_os("FREEHANDS_TEST_HOST")
    {
        return Ok(PathBuf::from(root).join("_main").join(host));
    }
    Ok(canonicalize_executable(std::env::current_exe()?))
}
fn binary_dir() -> Result<PathBuf> {
    let mut dir = host_executable()?;
    dir.pop();
    Ok(dir)
}
static BUNDLED: std::sync::LazyLock<Vec<(ToolMode, Plugin)>> = std::sync::LazyLock::new(|| {
    let Ok(dir) = binary_dir() else { return vec![] };
    let mut plugins = discover(&dir);
    plugins.sort_by_key(|(id, p)| (std::cmp::Reverse(p.priority), id.0));
    plugins
});
fn discover(root: &Path) -> Vec<(ToolMode, Plugin)> {
    discover_with(&root.join("code_modes"), &mut Vec::new(), |_| {})
}

fn discover_with(
    directory: &Path,
    pending: &mut Vec<PendingProvider>,
    mut warn: impl FnMut(anyhow::Error),
) -> Vec<(ToolMode, Plugin)> {
    let mut found = Vec::new();
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                warn(anyhow::Error::new(e).context(directory.display().to_string()));
            }
            return found;
        }
    };
    let mut entries: Vec<_> = entries.collect();
    // Prefer a manual directory over the managed .toml file, like load().
    entries.sort_by_key(|e| e.as_ref().ok().map(|e| e.file_name()));
    for entry in entries {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(e) => {
                warn(e.into());
                continue;
            }
        };
        let manual = path.is_dir();
        let (name, file) = if manual {
            (path.file_name(), path.join("plugin.toml"))
        } else if path.extension().is_some_and(|s| s == "toml") {
            (path.file_stem(), path.clone())
        } else {
            continue;
        };
        let mut load = || -> Result<_> {
            let id = name
                .and_then(|s| s.to_str())
                .context("Non-UTF8 provider name")?
                .parse::<ToolMode>()
                .map_err(anyhow::Error::msg)?;
            let plugin = Plugin::parse(&file, id.name())?;
            if manual && plugin.needs_mise(&path)? {
                pending.push(PendingProvider {
                    mode: id,
                    label: plugin
                        .label
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| id.name().to_owned()),
                    directory: path.clone(),
                });
                return Ok(None);
            }
            Ok(Some((id, plugin.ready(&file)?)))
        };
        match load() {
            Ok(None) => (),
            Ok(Some((id, _))) if found.iter().any(|(existing, _)| *existing == id) => {
                warn(anyhow::anyhow!(
                    "Duplicate registration: ignoring {}; using {}",
                    file.display(),
                    directory.join(id.name()).join("plugin.toml").display()
                ));
            }
            Ok(Some(provider)) => found.push(provider),
            Err(e) => warn(e.context(file.display().to_string())),
        }
    }
    found
}
impl Plugin {
    fn read(file: &Path, id: &str) -> Result<Self> {
        Self::parse(file, id)?.ready(file)
    }
    fn needs_mise(&self, dir: &Path) -> Result<bool> {
        if self.tools()?.is_empty() {
            return Ok(false);
        }
        ensure!(
            dir.join("mise.toml").is_file(),
            "Missing mise.toml in {}",
            dir.display()
        );
        Ok(true)
    }
    fn ready(mut self, file: &Path) -> Result<Self> {
        ensure!(
            self.tools()?.is_empty(),
            "Unresolved tool in {}. Review mise.toml and mise.lock, then use code_mode install {}",
            self.name,
            self.name
        );
        self.resolve(file.parent().context("Missing plugin directory")?)?;
        Ok(self)
    }
    fn parse(file: &Path, id: &str) -> Result<Self> {
        let plugin = Self::manifest(file)
            .with_context(|| format!("Unknown tool {id}: cannot load {}", file.display()))?;
        ensure!(plugin.name == id, "Wrong plugin protocol or name for {id}");
        Ok(plugin)
    }
    fn manifest(file: &Path) -> Result<Self> {
        let plugin: Plugin = toml::from_str(
            &std::fs::read_to_string(file)
                .with_context(|| format!("Cannot read {}", file.display()))?,
        )
        .context("Invalid code-mode manifest")?;
        ensure!(
            plugin.name != "auto",
            "auto is a reserved selection, not a provider"
        );
        ensure!(
            plugin.protocol == VERSION,
            "Wrong plugin protocol or name for {}",
            plugin.name
        );
        ensure!(
            plugin
                .label
                .as_ref()
                .is_none_or(|s| s.len() <= 64 && !s.contains(char::is_control)),
            "Invalid provider label"
        );
        ensure!(
            plugin.editor.extension.len() <= 32
                && plugin.editor.keywords.len() <= 16384
                && plugin.editor.example.len() <= 1024,
            "Oversized editor metadata"
        );
        ensure!(
            plugin
                .auto_description
                .as_ref()
                .is_none_or(|s| !s.trim().is_empty() && s.len() <= 1024),
            "Invalid auto tool description"
        );
        ensure!(
            !plugin.python_requirements || plugin.command == Path::new("{tool:python}"),
            "python_requirements requires command = '{{tool:python}}'"
        );
        let c = plugin.capabilities;
        if let Some(description) = &plugin.command_description {
            ensure!(
                !c.persistent && plugin.terminator.is_empty() && !description.trim().is_empty(),
                "Command providers must run complete commands in fresh shells"
            );
        }
        ensure!(
            !(plugin.turn_scoped && c.persistent),
            "Turn-scoped workers cannot be persistent"
        );
        ensure!(
            c.persistent || !(c.bindings || c.pop || c.stack || c.managed_jobs),
            "Bindings, stack, pop and managed jobs require a persistent worker"
        );
        Ok(plugin)
    }
    fn resolve(&mut self, dir: &Path) -> Result<()> {
        // Never search the workspace for the worker executable. Preserve symlinks
        // (notably Python virtual environments) when making paths absolute.
        self.command = std::path::absolute(dir.join(&self.command))?;
        #[cfg(windows)]
        if self.command.extension().is_none() {
            self.command.set_extension("exe");
        }
        ensure!(
            self.command.is_file(),
            "Missing plugin executable {}",
            self.command.display()
        );
        for arg in &mut self.args {
            *arg = arg.replace(
                "{plugin}",
                dir.to_str().context("Non-UTF8 plugin directory")?,
            );
        }
        Ok(())
    }
    fn persist(&self, file: &Path) -> Result<()> {
        use std::io::Write;
        let root = file.parent().context("Missing registration directory")?;
        std::fs::create_dir_all(root)?;
        let mut tmp = tempfile::NamedTempFile::new_in(root)?;
        tmp.write_all(toml::to_string(self)?.as_bytes())?;
        tmp.persist_noclobber(file)
            .context("Cannot install registration; remove any existing registration first")?;
        Ok(())
    }
}
impl ToolMode {
    /// Auto is a host selection, never a worker or a model tool name.
    pub fn is_auto(self) -> bool {
        self.name() == "auto"
    }

    /// Default session selection. This is not a worker ID.
    ///
    /// # Panics
    /// Only if the ID capacity is reduced below the four bytes required by `auto`.
    pub fn auto() -> Self {
        Self(ArrayString::from("auto").expect("auto must fit in a tool ID"))
    }

    /// Providers shipped beside this executable, in default auto tab order.
    /// User-installed workers must be explicitly selected, never inferred.
    pub fn bundled() -> impl Iterator<Item = Self> {
        BUNDLED.iter().map(|(mode, _)| *mode)
    }

    fn is_bundled_cpp(self) -> bool {
        self.name() == "cpp" && Self::bundled().any(|mode| mode == self)
    }

    // The C++ worker can answer Prompt even if its bundled SDK is missing.
    // Share one disposable initialization across Auto sessions, not live cells.
    async fn auto_probe(self, home: &Path) -> Result<()> {
        self.register(home).await?;
        if self.is_bundled_cpp() {
            static CPP: tokio::sync::OnceCell<Result<(), String>> =
                tokio::sync::OnceCell::const_new();
            let result = CPP
                .get_or_init(|| async {
                    super::notebook::check_worker(self)
                        .await
                        .map_err(|e| format!("{e:#}"))
                })
                .await;
            if let Err(reason) = result {
                anyhow::bail!("{reason}");
            }
        }
        Ok(())
    }

    // Only Bazel distributions declare an expected bundle. Never add an absent
    // ID to the probe list: it could resolve to a user installation instead.
    fn missing_bundled(root: &Path, expected: &str, candidates: &[Self]) -> Vec<String> {
        expected
            .split(',')
            .filter_map(|id| {
                let mode = id.parse::<Self>().ok()?;
                if candidates.contains(&mode) {
                    return None;
                }
                Some(match mode.load(root) {
                    Err(e) => format!("{id}: {e:#}"),
                    Ok(_) => format!("{id}: restart Freehands to load the repaired provider"),
                })
            })
            .collect()
    }

    // Strict validation (CLI overrides and live edits) rejects failed probes
    // except for bundled C++ when a usable alternative remains.
    pub(crate) async fn auto_providers(
        home: &Path,
        requested: Option<Vec<Self>>,
        strict: bool,
    ) -> Result<AutoProviders> {
        let mut warnings = Vec::new();
        let mut candidates = match requested {
            Some(ids) => ids,
            None => {
                let bundled = Self::bundled().collect::<Vec<_>>();
                if let Some(expected) = option_env!("FREEHANDS_BUNDLED_MODES") {
                    warnings = Self::missing_bundled(&binary_dir()?, expected, &bundled);
                }
                bundled
            }
        };
        let mut seen = std::collections::HashSet::new();
        if strict {
            for mode in &candidates {
                ensure!(!mode.is_auto(), "auto is not a provider ID");
                ensure!(
                    seen.insert(*mode),
                    "Duplicate auto provider: {}",
                    mode.name()
                );
            }
        } else {
            candidates.retain(|m| !m.is_auto() && seen.insert(*m));
        }
        use futures_util::{StreamExt, stream};
        let mut failures = Vec::new();
        let mut providers = Vec::new();
        let mut probes = stream::iter(candidates)
            .map(|mode| async move { (mode, mode.auto_probe(home).await) })
            .buffered(4);
        while let Some((mode, result)) = probes.next().await {
            match result {
                Ok(()) => providers.push(mode),
                Err(e) if mode.is_bundled_cpp() => {
                    warnings.push(format!("cpp: {e:#}"));
                }
                Err(e) => failures.push(format!("{}: {e:#}", mode.name())),
            }
        }
        if providers.is_empty() {
            failures.extend(warnings);
            anyhow::bail!(
                "No usable auto providers. Check auto_providers and installed workers. {}",
                failures.join("; ")
            );
        }
        ensure!(
            !strict || failures.is_empty(),
            "Cannot enable auto providers: {}",
            failures.join("; ")
        );
        warnings.extend(failures);
        Ok(AutoProviders {
            enabled: providers,
            failures: warnings,
        })
    }
    /// All available modes. Reading metadata never launches an executable.
    pub fn installed(home: &Path) -> Vec<Self> {
        let mut modes: Vec<_> = BUNDLED
            .iter()
            .map(|(m, _)| *m)
            .chain(discover(home).into_iter().map(|(m, _)| m))
            .collect();
        modes.sort_by_key(|m| m.0);
        modes.dedup();
        modes
    }
    /// List runnable modes and report malformed registrations to the caller.
    pub fn list(home: &Path, warn: impl FnMut(anyhow::Error)) -> Result<Vec<Self>> {
        Self::catalog(home, warn).map(|(installed, _)| installed)
    }
    /// Read installed and pending providers separately, without running either.
    /// A verified registration takes precedence over its unresolved source.
    pub fn catalog(
        home: &Path,
        mut warn: impl FnMut(anyhow::Error),
    ) -> Result<(Vec<Self>, Vec<PendingProvider>)> {
        let bin = binary_dir()?;
        let bundled = discover_with(&bin.join("code_modes"), &mut Vec::new(), &mut warn);
        let mut pending = Vec::new();
        let user = discover_with(&home.join("code_modes"), &mut pending, &mut warn);
        let mut modes: Vec<_> = bundled.into_iter().chain(user).map(|(id, _)| id).collect();
        modes.sort_by_key(|m| m.0);
        modes.dedup();

        // Optional definitions are menu entries, never bundled workers.
        // Discovery does not run mise or add them to Auto.
        let mut optional = Vec::new();
        discover_with(&bin.join("optional_code_modes"), &mut optional, warn);
        for provider in optional {
            // Never silently fall back to another source for a user-defined ID.
            if !provider.mode.directory(home).try_exists()? {
                pending.push(provider);
            }
        }
        pending.retain(|p| !modes.contains(&p.mode));
        Ok((modes, pending))
    }
    /// Read a provider ID and whether its tool placeholders require mise.
    pub fn from_directory(dir: &Path) -> Result<(Self, bool)> {
        let plugin = Plugin::manifest(&dir.join("plugin.toml"))?;
        let id = plugin.name.parse().map_err(anyhow::Error::msg)?;
        Ok((id, plugin.needs_mise(dir)?))
    }
    /// Highest-priority bundled provider. Never auto-select a user installation.
    pub fn preferred() -> Result<Self> {
        BUNDLED.first().map(|(id,_)|*id).context("No bundled code modes. Install a provider and select it with --tool, or build with bazel build -c opt //:freehands.")
    }
    /// Default command provider for stateless library clients.
    pub(crate) fn command_mode() -> Self {
        BUNDLED
            .iter()
            .find(|(_, p)| !p.capabilities.persistent)
            .map(|(id, _)| *id)
            .or_else(|| Self::preferred().ok())
            .unwrap_or_default()
    }
    fn registration(&self, home: &Path) -> Result<PathBuf> {
        ensure!(!self.name().is_empty(), "Expected a plugin name");
        Ok(home
            .join("code_modes")
            .join(format!("{}.toml", self.name())))
    }
    fn load(self, home: &Path) -> Result<Plugin> {
        let file = self.registration(home)?;
        let manual = self.directory(home).join("plugin.toml");
        if manual.exists() {
            let plugin = Plugin::parse(&manual, self.name())?;
            if !file.exists() || plugin.tools()?.is_empty() {
                return plugin.ready(&manual);
            }
        }
        if !file.exists()
            && binary_dir()?
                .join("optional_code_modes")
                .join(self.name())
                .join("plugin.toml")
                .is_file()
        {
            anyhow::bail!(
                "{} is not installed. Review the provider, then use code_mode install {}",
                self.name(),
                self.name()
            );
        }
        Plugin::read(&file, self.name())
    }
    /// Directory for a manually supplied provider in the user registry.
    pub fn directory(self, home: &Path) -> PathBuf {
        home.join("code_modes").join(self.name())
    }
    fn install_target(self, home: &Path, source: Option<&Path>) -> Result<PathBuf> {
        ensure!(
            self.plugin().is_none(),
            "A bundled or active provider already uses that name"
        );
        let file = self.registration(home)?;
        let manual = self.directory(home);
        if manual.try_exists()? {
            let source = source.context("A manual installation already exists")?;
            ensure!(
                source.canonicalize()? == manual.canonicalize()?,
                "A manual installation already exists"
            );
        }
        ensure!(
            !file.try_exists()?,
            "Cannot install registration; remove any existing registration first"
        );
        Ok(file)
    }
    /// Install a trusted manifest. Keep executables and scripts at their original locations.
    pub fn install(self, home: &Path, dir: &Path) -> Result<()> {
        let file = self.install_target(home, None)?;
        let dir = std::path::absolute(dir)?;
        Plugin::read(&dir.join("plugin.toml"), self.name())?.persist(&file)
    }
    /// Remove only the managed manifest, never user programs or directories.
    pub fn uninstall(self, home: &Path) -> Result<()> {
        std::fs::remove_file(self.registration(home)?).context("No managed registration to remove")
    }
    /// Negotiate a prompt once per provider, even when multiple sessions open together.
    pub async fn register(self, home: &Path) -> Result<()> {
        ensure!(
            !self.is_auto(),
            "auto is a reserved selection, not a provider"
        );
        if !BUNDLED.iter().any(|(id, _)| *id == self) && Registry::user(home)?.get(self).is_none() {
            self.load(home)?;
            anyhow::bail!("Restart Freehands to load the newly installed provider");
        }
        self.prepare().await
    }
    pub(crate) async fn prepare(self) -> Result<()> {
        let plugin = self.plugin().context("Unregistered code mode")?;
        plugin
            .prompt
            .get_or_try_init(|| async {
                let (instructions, jobs) = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    super::notebook::prompt(self),
                )
                .await
                .context("Code mode prompt timed out")??;
                Ok::<_, anyhow::Error>(Prompt {
                    with_jobs: (!jobs.is_empty()).then(|| format!("{instructions}\n{jobs}")),
                    instructions,
                })
            })
            .await?;
        Ok(())
    }
    /// Whether the running process already has a worker for this ID.
    pub fn registered(self) -> bool {
        self.plugin().is_some()
    }
    fn plugin(self) -> Option<&'static Plugin> {
        BUNDLED
            .iter()
            .find(|(id, _)| *id == self)
            .map(|(_, p)| p)
            .or_else(|| USER.get()?.1.get(self))
    }
    /// Stable tool ID.
    pub fn name(&self) -> &str {
        self.0.as_str()
    }
    /// Provider-supplied display name, or the recorded ID for missing providers.
    pub fn label(&self) -> &str {
        self.plugin()
            .and_then(|p| p.label.as_deref())
            .unwrap_or(self.name())
    }
    /// Default scheduling limit for independent reads.
    pub fn default_parallel_reads(self) -> usize {
        if self.is_auto() || self.capabilities().inspect {
            4
        } else {
            1
        }
    }
    /// Whether this mode has a collaborative notebook.
    pub fn is_notebook(self) -> bool {
        self.capabilities().persistent
    }
    /// Operations declared by the manifest and checked on worker startup.
    pub fn capabilities(self) -> Capabilities {
        self.plugin().map(|p| p.capabilities).unwrap_or_default()
    }
    /// Whether this provider opts into speculative inspection startup.
    pub fn prewarm_inspect(self) -> bool {
        self.plugin()
            .is_some_and(|p| p.prewarm_inspect && p.capabilities.inspect)
    }
    pub(super) fn table_cache(self) -> bool {
        self.plugin()
            .is_some_and(|p| p.table_cache && p.capabilities.persistent)
    }
    pub(super) fn startup_timeout(self) -> std::time::Duration {
        let seconds = self
            .plugin()
            .and_then(|p| p.startup_timeout_s)
            .unwrap_or(10);
        std::time::Duration::from_secs(seconds.clamp(1, 60))
    }
    /// Editor metadata, without starting a worker.
    pub fn editor(self) -> &'static freehands_code_mode::Editor {
        static PLAIN: std::sync::LazyLock<freehands_code_mode::Editor> =
            std::sync::LazyLock::new(Default::default);
        self.plugin().map_or(&PLAIN, |p| &p.editor)
    }
    pub(crate) fn turn_scoped(self) -> bool {
        self.plugin().is_some_and(|p| p.turn_scoped)
    }
    pub(crate) fn command_description(self) -> Option<&'static str> {
        self.plugin()?.command_description.as_deref()
    }
    pub(crate) fn description(self, auto: bool) -> Option<&'static str> {
        let plugin = self.plugin()?;
        if auto && let Some(description) = plugin.auto_description.as_deref() {
            return Some(description);
        }
        plugin.description.as_deref()
    }
    pub(crate) fn terminator(self) -> &'static str {
        self.plugin().map_or("", |p| &p.terminator)
    }
    pub(crate) fn instructions(self, allow_jobs: bool) -> &'static str {
        let Some(prompt) = self.plugin().and_then(|p| p.prompt.get()) else {
            return "";
        };
        if allow_jobs && let Some(full) = &prompt.with_jobs {
            return full;
        }
        &prompt.instructions
    }
    pub(super) fn worker(self) -> Result<(PathBuf, Vec<OsString>)> {
        let p = self.plugin().context("Unregistered code mode")?;
        Ok((p.command.clone(), p.args.iter().map(Into::into).collect()))
    }
}
impl Default for ToolMode {
    fn default() -> Self {
        Self(ArrayString::from("code").expect("short ID"))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::canonicalize_executable;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn canonicalize_executable_resolves_unix_symlinks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bundle = dir.path().join("lib/freehands");
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bundle).expect("create bundle dir");
        fs::create_dir_all(&bin).expect("create bin dir");
        let target = bundle.join("freehands");
        fs::write(&target, b"").expect("create target");
        let link = bin.join("freehands");
        symlink("../lib/freehands/freehands", &link).expect("create symlink");
        assert_eq!(
            canonicalize_executable(link),
            fs::canonicalize(&target).expect("canonical target")
        );
    }
}

#[test]
fn code_mode_missing_bundle_diagnoses_only_missing_or_broken_registrations() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("code_modes");
    std::fs::create_dir(&dir)?;
    std::fs::write(dir.join("broken.toml"), "not toml!")?;
    let ready = "ready".parse().expect("valid ID");
    let failures = ToolMode::missing_bundled(root.path(), "missing,ready,broken", &[ready]);
    assert_eq!(failures.len(), 2);
    assert!(failures[0].contains("missing.toml"));
    assert!(failures[1].contains("Invalid code-mode manifest"));
    Ok(())
}
