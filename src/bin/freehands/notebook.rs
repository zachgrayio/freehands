//! Enter the embedded bytecode runtime only in a dedicated child, before Tokio.
mod search;

#[cfg(windows)]
type Char = u16;
#[cfg(not(windows))]
type Char = u8;

// FlexDLL's export table is empty: the notebook has no dynamic plugins.
#[cfg(windows)]
#[unsafe(no_mangle)]
static static_symtable: usize = 0;

unsafe extern "C" {
    fn caml_startup(argv: *mut *mut Char);
}

pub(super) fn start() {
    #[cfg(windows)]
    let mut name = "freehands\0".encode_utf16().collect::<Vec<_>>();
    #[cfg(not(windows))]
    let mut name = *b"freehands\0";
    let mut argv = [name.as_mut_ptr(), std::ptr::null_mut()];
    // SAFETY: called once on the child main thread. The terminated argument
    // vector (wide on Windows) remains valid for the entire notebook loop.
    unsafe { caml_startup(argv.as_mut_ptr()) }
}
