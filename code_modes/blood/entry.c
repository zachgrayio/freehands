// Blood's C library exports return zero on a trap. Check the thread-local
// trap record before treating that result as a successful worker shutdown.
#include <stdint.h>

extern uint8_t fh_blood_main(void);
extern int32_t blood_last_trap_code(void);

int main(void) {
    uint8_t result = fh_blood_main();
    return blood_last_trap_code() ? 1 : result;
}
