#include <caml/callback.h>

#ifdef _WIN32
/* FlexDLL requires a table even though the worker loads no dynamic plugins. */
void *static_symtable = NULL;
#endif

int main(void) {
#ifdef _WIN32
    char_os name[] = L"freehands";
#else
    char_os name[] = "freehands";
#endif
    char_os *argv[] = {name, NULL};
    caml_startup(argv);
    return 0;
}
