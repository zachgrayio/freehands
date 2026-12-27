// Blood emits calls to the out-of-line printf symbol for runtime failures.
// UCRT normally inlines it. Keep diagnostics off the protocol pipe.
#include <stdarg.h>
#include <stdio.h>

int blood_report(const char *format, ...) {
    va_list args;
    va_start(args, format);
    int result = vfprintf(stderr, format, args);
    va_end(args);
    return result;
}
