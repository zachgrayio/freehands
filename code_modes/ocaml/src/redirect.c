/* Keep the OCaml Unix handle and the C runtime's standard stream in sync.
   OCaml 5.3's Windows Unix.dup2 closes the underlying handle before _dup2,
   leaving a stale handle when redirecting the same stream repeatedly. */
#include <stdio.h>
#include <stdlib.h>
#include <caml/memory.h>
#include <caml/mlvalues.h>
#include <caml/unixsupport.h>
#ifdef _WIN32
#include <io.h>
#include <caml/osdeps.h>
#else
#include <unistd.h>
#ifdef __linux__
#include <dirent.h>
#include <signal.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#endif
#endif

CAMLprim value freehands_redirect(value src, value dst) {
#ifdef _WIN32
  int fd = caml_win32_get_CRT_fd(dst);
  if (_dup2(caml_win32_CRT_fd_of_filedescr(src), fd) != 0)
    caml_uerror("dup2", Nothing);
  Handle_val(dst) = (HANDLE)_get_osfhandle(fd);
#else
  if (dup2(Int_val(src), Int_val(dst)) == -1) caml_uerror("dup2", Nothing);
#endif
  return Val_unit;
}

/* OCaml 5.3 has Unix.putenv but no Unix.unsetenv. */
CAMLprim value freehands_unsetenv(value key) {
#ifdef _WIN32
  wchar_t *name = caml_stat_strdup_to_os(String_val(key));
  DWORD error = SetEnvironmentVariableW(name, NULL) ? 0 : GetLastError();
  caml_stat_free(name);
  if (error && error != ERROR_ENVVAR_NOT_FOUND) {
    caml_win32_maperr(error);
    caml_uerror("unsetenv", key);
  }
#else
  if (unsetenv(String_val(key)) != 0) caml_uerror("unsetenv", key);
#endif
  return Val_unit;
}

/* A helper can leave the worker's process group. As in worker.rs, procfs
   only supplies candidates. Verify parenthood on the pinned pidfd, never
   signal a numeric PID, and leave reaping to the OCaml waitpid loop. */
CAMLprim value freehands_signal_helpers(value force) {
#if defined(__linux__) && defined(SYS_pidfd_open) && defined(SYS_pidfd_send_signal)
  DIR *tasks = opendir("/proc/self/task");
  if (!tasks) return Val_unit;
  struct dirent *task;
  while ((task = readdir(tasks))) {
    if (task->d_name[0] == '.') continue;
    char path[64];
    if (snprintf(path, sizeof(path), "/proc/self/task/%s/children",
                 task->d_name) >= (int)sizeof(path)) continue;
    FILE *children = fopen(path, "r");
    if (!children) continue;
    int pid;
    while (fscanf(children, "%d", &pid) == 1) {
      if (!Bool_val(force) && getpgid(pid) == getpgrp()) continue;
      int fd = syscall(SYS_pidfd_open, pid, 0);
      if (fd < 0) continue;
      siginfo_t info = {0};
      /* P_PIDFD = 3 since Linux 5.4, including with older libc headers. */
      if (waitid((idtype_t)3, fd, &info, WEXITED | WNOHANG | WNOWAIT) == 0 &&
          info.si_pid == 0)
        syscall(SYS_pidfd_send_signal, fd, Bool_val(force) ? SIGKILL : SIGTERM,
                NULL, 0);
      close(fd);
    }
    fclose(children);
  }
  closedir(tasks);
#endif
  return Val_unit;
}
