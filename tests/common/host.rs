//! Resolve Bazel runfiles before a test changes the child working directory.
#[path = "../../bazel/runfiles.rs"]
mod runfiles;
pub(crate) fn resolve(relative: &str) -> String {
    // Windows Bazel uses a manifest rather than a runfiles symlink tree.
    if std::path::Path::new(relative).is_relative()
        && let Some(file) = std::env::var_os("RUNFILES_MANIFEST_FILE")
    {
        return runfiles::lookup(
            &std::fs::read_to_string(file).expect("Bazel runfiles"),
            relative,
        )
        .expect("Bazel runfile");
    }
    std::path::absolute(relative)
        .expect("test workspace")
        .into_os_string()
        .into_string()
        .expect("UTF-8 test executable path")
}
#[allow(dead_code)]
pub(crate) fn resolve_rlocation(rlocation: &str) -> String {
    if let Some(file) = std::env::var_os("RUNFILES_MANIFEST_FILE") {
        return runfiles::lookup_rlocation(
            &std::fs::read_to_string(file).expect("Bazel runfiles"),
            rlocation,
        )
        .expect("Bazel runfile");
    }
    std::path::absolute(std::path::Path::new("..").join(rlocation))
        .expect("test runfiles")
        .into_os_string()
        .into_string()
        .expect("UTF-8 test runfile path")
}
#[allow(dead_code)]
pub fn executable() -> &'static str {
    static HOST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HOST.get_or_init(|| resolve(env!("CARGO_BIN_EXE_freehands")))
}
