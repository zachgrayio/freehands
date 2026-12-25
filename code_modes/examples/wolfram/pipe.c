// POSIX byte streams, not seekable Wolfram files. No kernel SDK required.
#include <errno.h>
#include <fcntl.h>
#include <unistd.h>

// launch.sh preserves the host pipes across exec. Never pass them to cells' children.
int protect_pipes(void) {
    return fcntl(3, F_SETFD, FD_CLOEXEC) == 0 && fcntl(4, F_SETFD, FD_CLOEXEC) == 0;
}

// Return 0 only for a clean EOF between frames, -1 for truncated frames or errors.
int transfer(int sending, unsigned char *bytes, int count) {
    int pos = 0;
    while (pos < count) {
        ssize_t n = sending ? write(4, bytes + pos, count - pos)
                            : read(3, bytes + pos, count - pos);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return n == 0 && !sending && !pos ? 0 : -1;
        pos += (int)n;
    }
    return 1;
}
