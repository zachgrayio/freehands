//! Resolve Bazel runfiles before a test changes the child working directory.
#[allow(dead_code)]
pub fn executable() -> &'static str {
    static HOST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HOST.get_or_init(|| {
        let relative = env!("CARGO_BIN_EXE_freehands");
        // Windows Bazel uses a manifest rather than a runfiles symlink tree.
        if std::path::Path::new(relative).is_relative()
            && let Some(file) = std::env::var_os("RUNFILES_MANIFEST_FILE")
        {
            let prefix = format!("_main/{relative} ");
            return std::fs::read_to_string(file)
                .expect("Bazel runfiles")
                .lines()
                .find_map(|line| line.strip_prefix(&prefix))
                .expect("Freehands runfile")
                .to_owned();
        }
        std::path::absolute(relative)
            .expect("test workspace")
            .into_os_string()
            .into_string()
            .expect("UTF-8 test executable path")
    })
}
