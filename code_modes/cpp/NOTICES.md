# C++ notebook: third-party notices

The Freehands project license does not relicense the components below.
Keep `clang_resources/licenses` with the notebook. The directory includes
this notice and the license texts for this build. The header files under
`clang_resources/include` and `clang_resources/sysroot/include` are distributed
as source. Keep their copyright, permission and warranty notices intact.
Individual files may have different terms. Only the optional bundled SDK
includes `sysroot`; it contains the headers for **one** target platform.

## Clang, LLVM and runtimes

[LLVM Project 23.1.8](https://github.com/llvm/llvm-project/tree/llvmorg-23.1.8)
provides the embedded Clang interpreter, builtin headers and LLVM ORC JIT.
See `LLVM.txt`, `Clang.txt`, `compiler-rt.txt`, `libcxx.txt`, `libcxxabi.txt`
and `libunwind.txt` for Apache 2.0 with LLVM exceptions and legacy notices.
`BLAKE3.txt` covers the BLAKE3 implementation in LLVM Support. The platform
determines which runtime components are linked or supplied by the OS.

The [source archive](https://github.com/hermeticbuild/llvm-redist/releases/download/llvmorg-23.1.8-r1/llvm-project-23.1.8.src.tar.zst)
is selected by [hermetic-llvm](https://github.com/zachgrayio/hermetic-llvm/tree/dbdce2ca93c76becc1100f6ec0070c52f6dda463).
Freehands applies its build patches and modifies Clang's incremental parsing,
template and IR recovery, member lookup, and ORC exception registration and
COFF linking. See `llvm.configure` and the `llvm` override in the matching
Freehands `MODULE.bazel` for the patch list under `bazel/`.

## Windows x64 SDK

[LLVM-MinGW 20261215, x86_64 UCRT](https://github.com/mstorsjo/llvm-mingw/releases/tag/20261215)
provides the headers, `libc++.dll` and `libunwind.dll`. See `LLVM-MinGW.txt`
and `COPYING*` from that distribution for the LLVM, MinGW-w64, runtime,
winpthreads and compatibility notices. Some headers, including DirectX
headers, carry LGPL terms (`LGPL-2.1.txt`). The GCC-derived `stdarg.h`
has GPL terms (`GPL-2.0.txt`); its exception refers to compilation by GCC. Freehands
copies this subset without changing the header or DLL contents. It does not
redistribute the Visual Studio or Windows SDK headers or import libraries.

## Linux x64 and macOS arm64 SDKs

These targets use LLVM libc++ headers and selected C headers from
[Zig 0.15.2](https://ziglang.org/download/0.15.2/zig-0.15.2.tar.xz) under `lib/libc/include`,
fetched via [hermetic_cc_toolchain 4.3.0](https://registry.bazel.build/modules/hermetic_cc_toolchain/4.3.0).
Freehands copies the C headers as provided by Zig, including upstream edits
such as Zig's glibc version selection. `Zig.txt` covers Zig contributions,
not all third-party headers. The Zig executable is not part of the notebook.

- **Linux:** `generic-glibc` and `x86-linux-gnu` contain GNU C Library
  headers. See `LGPL-2.1.txt` and `glibc-LICENSES.txt`. `x86-linux-any` and
  `any-linux-any` supply Linux userspace API headers (6.13.4). See `GPL-2.0.txt`,
  `LGPL-2.1.txt`, `Linux-syscall-note.txt`, `MIT.txt` and `BSD-3-Clause.txt`.
  The syscall exception applies where specified by the header. Copyright
  holders for the license templates are named in the corresponding files.
- **macOS:** `any-macos-any` contains Darwin headers under the Apple Public
  Source License 2.0 (`APSL-2.0.txt`), BSD and other file-specific terms.
  The covered source files are included in the distribution, not just a
  link to them. Freehands does not distribute Apple's Xcode SDK.

## Supplemental license text sources

- [APSL-2.0.txt](https://raw.githubusercontent.com/spdx/license-list-data/v3.26.0/text/APSL-2.0.txt)
- [LGPL-2.1.txt](https://raw.githubusercontent.com/bminor/glibc/glibc-2.41/COPYING.LIB)
- [GPL-2.0.txt](https://raw.githubusercontent.com/torvalds/linux/v6.13/LICENSES/preferred/GPL-2.0)
- [Linux-syscall-note.txt](https://raw.githubusercontent.com/torvalds/linux/v6.13/LICENSES/exceptions/Linux-syscall-note)
- [MIT.txt](https://raw.githubusercontent.com/torvalds/linux/v6.13/LICENSES/preferred/MIT)
- [BSD-3-Clause.txt](https://raw.githubusercontent.com/torvalds/linux/v6.13/LICENSES/preferred/BSD-3-Clause)
