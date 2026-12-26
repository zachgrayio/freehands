// Blood's Windows driver emits MSVC COFF objects and passes a response
// file to its linker. Archive those objects instead: Bazel owns the final
// link with the Rust protocol implementation and the platform runtime.
#include <process.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    if (argc >= 4 && argv[1][0] == '@' && !strcmp(argv[2], "-o")) {
        const char *ar = getenv("REPL_AR");
        const char *args[] = {ar, "rcsD", argv[3], argv[1], NULL};
        return _spawnv(_P_WAIT, ar, args);
    }
    argv[0] = getenv("REPL_CLANG");
    return _spawnv(_P_WAIT, argv[0], (const char *const *)argv);
}
