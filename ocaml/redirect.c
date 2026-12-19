/* Keep the OCaml Unix handle and the C runtime's standard stream in sync.
   OCaml 5.3's Windows Unix.dup2 closes the underlying handle before _dup2,
   leaving a stale handle when redirecting the same stream repeatedly. */
#include <caml/mlvalues.h>
#include <caml/unixsupport.h>
#ifdef _WIN32
#include <io.h>
#else
#include <unistd.h>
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
