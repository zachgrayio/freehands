//! Host resources only. Provider toolchains live in their own packages.
fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=icons/freehands.rc");
        println!("cargo:rerun-if-changed=icons/freehands.ico");
        embed_resource::compile("icons/freehands.rc", embed_resource::NONE)
            .manifest_required()
            .expect("embed Freehands icon");
        // The terminal polls worktree futures on the main thread. MSVC's 1 MiB
        // default overflows in debug builds. Reserve 8 MiB, committed on demand.
        println!("cargo:rustc-link-arg-bin=freehands=/STACK:8388608");
        println!("cargo:rustc-link-arg-bin=freehands=/ENTRY:mainCRTStartup");
    }
}
