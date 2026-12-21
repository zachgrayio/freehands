// Native Freehands v1 worker. Keep the JIT in this supervised process.
#include "clang/Frontend/CompilerInstance.h"
#include "clang/Interpreter/Interpreter.h"
#include "llvm/Support/JSON.h"
#include "llvm/Support/FileSystem.h"
#include "llvm/Support/Path.h"
#include "llvm/Support/TargetSelect.h"
#include <cstdio>
#include <cstdlib>
#include <filesystem>
#include <iostream>
#include <vector>

#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#include <sys/stat.h>
#include <windows.h>
#include "windows_jit.h"
#else
#include <fcntl.h>
#include <unistd.h>
#endif

#ifndef _WIN32
extern "C" bool fh_drain();
#endif
extern "C" bool fh_take_error();
extern "C" bool fh_call(unsigned, const void *, size_t, int, int, void *,
                        void (*)(void *, int, const char *, size_t));

namespace {
constexpr char prelude[] =
#include "prelude.inc"
;
using namespace llvm;
using Object = json::Object;
using Path = std::filesystem::path;
constexpr char prompt[] = R"(Use C++20 in a persistent Clang interpreter. Submit top-level declarations and statements, not main(). Include headers on separate lines. End statements with semicolons; omit the last semicolon to display a scalar expression. Example: int x = 21; then x * 2 in another cell. Use eval for ordered work and edits. Batch independent read-only inspect calls; each gets a fresh interpreter without live bindings. Finish all threads and child processes before returning. On Windows avoid throwing user-defined exceptions or catching JIT-thrown values; use status results. Native failures can reset the notebook; effects on files persist. Use fh::read(path), fh::write(path,text), fh::read_lines(path,start,count) (1-based), fh::read_many({paths}), fh::count_matches(text,needle), fh::replace_once(text,from,to). Use fh::run({"rg","-nF","term","src"}) for a result with code and output (rg falls back to freehands rg). fh::parallel({{"git","status"},{"git","diff"}}) prints ordered output; fh::parallel_capture returns results. Check fh::take_error() to explicitly handle a helper failure and resume; otherwise later helpers are skipped to protect writes. At most eight commands per call, 4 MiB each, 16 MiB total captured; 4 MiB retained cell output. Use puts(s.c_str()) for strings.)";

// Neither C stdio nor inherited process standard handles should expose the wire.
FILE *privatePipe(FILE *stream, bool input) {
#ifdef _WIN32
  HANDLE copy;
  HANDLE process = GetCurrentProcess();
  auto handle = reinterpret_cast<HANDLE>(_get_osfhandle(_fileno(stream)));
  if (handle == INVALID_HANDLE_VALUE || !DuplicateHandle(process, handle, process, &copy, 0, FALSE,
                       DUPLICATE_SAME_ACCESS))
    return nullptr;
  int fd = _open_osfhandle(reinterpret_cast<intptr_t>(copy),
                           _O_BINARY | _O_NOINHERIT | (input ? _O_RDONLY : _O_WRONLY));
  if (fd < 0) {
    CloseHandle(copy);
    return nullptr;
  }
  if (freopen("NUL", input ? "rb" : "wb", stream) &&
      SetStdHandle(input ? STD_INPUT_HANDLE : STD_OUTPUT_HANDLE,
                   reinterpret_cast<HANDLE>(_get_osfhandle(_fileno(stream))))) {
    if (auto *pipe = _fdopen(fd, input ? "rb" : "wb"))
      return pipe;
  }
  _close(fd);
#else
  int fd = fcntl(fileno(stream), F_DUPFD_CLOEXEC, 3);
  if (fd < 0)
    return nullptr;
  if (freopen("/dev/null", input ? "r" : "w", stream)) {
    if (auto *pipe = fdopen(fd, input ? "r" : "w"))
      return pipe;
  }
  close(fd);
#endif
  return nullptr;
}

size_t readBytes(FILE *in, void *ptr, size_t size) {
  size_t used = 0;
  while (used < size) {
    used += fread(static_cast<char *>(ptr) + used, 1, size - used, in);
    if (!ferror(in) || errno != EINTR)
      break;
    clearerr(in);
  }
  return used;
}

bool sendFrame(FILE *out, Object message) {
  std::string body;
  raw_string_ostream(body) << json::Value(std::move(message));
  if (body.size() > 2000000)
    body = R"({"type":"error","message":"C++ worker response exceeded protocol limit"})";
  unsigned char header[4];
  for (int i = 0; i < 4; ++i)
    header[i] = body.size() >> (24 - 8 * i);
  auto writeBytes = [&](const void *ptr, size_t size) {
    while (size) {
      auto n = fwrite(ptr, 1, size, out);
      ptr = static_cast<const char *>(ptr) + n;
      size -= n;
      if (ferror(out)) {
        if (errno != EINTR)
          return false;
        clearerr(out);
      } else if (!n)
        return false;
    }
    return true;
  };
  return writeBytes(header, 4) && writeBytes(body.data(), body.size());
}

bool redirect(const Path &path) {
#ifdef _WIN32
  int input = _wopen(L"NUL", _O_RDONLY);
  if (input < 0 || (input && _dup2(input, 0)))
    return false;
  if (input) _close(input);
  int fd = _wopen(path.c_str(), _O_WRONLY | _O_CREAT | _O_TRUNC | _O_BINARY,
                  _S_IREAD | _S_IWRITE);
  if (fd < 0 || (fd != 1 && _dup2(fd, 1)) || (fd != 2 && _dup2(fd, 2)))
    return false;
  if (fd > 2) _close(fd);
  return SetStdHandle(STD_INPUT_HANDLE, reinterpret_cast<HANDLE>(_get_osfhandle(0))) &&
         SetStdHandle(STD_OUTPUT_HANDLE, reinterpret_cast<HANDLE>(_get_osfhandle(1))) &&
         SetStdHandle(STD_ERROR_HANDLE, reinterpret_cast<HANDLE>(_get_osfhandle(2)));
#else
  int input = open("/dev/null", O_RDONLY);
  if (input < 0 || dup2(input, 0) < 0) return false;
  if (input) close(input);
  int fd = open(path.c_str(), O_WRONLY | O_CREAT | O_TRUNC, 0600);
  if (fd < 0 || dup2(fd, 1) < 0 || dup2(fd, 2) < 0) return false;
  if (fd > 2) close(fd);
  return true;
#endif
}

#ifdef _WIN32
using Native = std::wstring;
std::optional<Native> native(StringRef bytes) {
  if (bytes.empty()) return Native{};
  int n = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, bytes.data(), bytes.size(), nullptr, 0);
  if (!n) return std::nullopt;
  Native result(n, 0);
  if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, bytes.data(), bytes.size(), result.data(), n))
    return std::nullopt;
  return result;
}
bool previous(const Native &key, std::optional<Native> &out) {
  SetLastError(ERROR_SUCCESS);
  DWORD n = GetEnvironmentVariableW(key.c_str(), nullptr, 0);
  if (!n) {
    if (GetLastError() == ERROR_ENVVAR_NOT_FOUND) return true;
    if (GetLastError() != ERROR_SUCCESS) return false;
    out.emplace();
    return true;
  }
  Native value(n, 0);
  auto len = GetEnvironmentVariableW(key.c_str(), value.data(), n);
  if (len >= n) return false;
  value.resize(len);
  out = std::move(value);
  return true;
}
bool setVariable(const Native &key, const std::optional<Native> &value) {
  // The CRT conflates absent and empty. Keep the OS environment (inherited
  // by Rust-launched children) exact even in the empty case.
  if (_wputenv_s(key.c_str(), value ? value->c_str() : L"")) return false;
  return !value || !value->empty() || SetEnvironmentVariableW(key.c_str(), L"");
}
#else
using Native = std::string;
std::optional<Native> native(StringRef bytes) { return bytes.str(); }
bool previous(const Native &key, std::optional<Native> &out) {
  if (auto *old = std::getenv(key.c_str())) out = old;
  return true;
}
bool setVariable(const Native &key, const std::optional<Native> &value) {
  return !(value ? setenv(key.c_str(), value->c_str(), 1) : unsetenv(key.c_str()));
}
#endif

int evaluate(clang::Interpreter &interp, StringRef code) {
  if (auto err = interp.ParseAndExecute(code)) {
    logAllUnhandledErrors(std::move(err), errs(), "error: ");
    return 1;
  }
  return 0;
}

#ifdef _WIN32
// The JIT uses the Microsoft STL, whereas this host uses libc++. Do not
// reinterpret its exception objects as libc++ objects. Only intercept the
// MSVC C++ exception code; let the supervisor handle native faults.
int evaluateWindows(clang::Interpreter &interp, StringRef code) {
  __try {
    return evaluate(interp, code);
  } __except (GetExceptionCode() == 0xe06d7363 ? EXCEPTION_EXECUTE_HANDLER : EXCEPTION_CONTINUE_SEARCH) {
    std::fputs("C++ exception\n", stderr);
    return 1;
  }
}
#endif

std::optional<int> execute(clang::Interpreter &interp, const Object &request) {
  auto code = request.getString("code");
  auto path = request.getString("output");
  auto *env = request.getArray("env");
  auto action = request.getString("action");
  std::error_code ec;
  auto cwd = std::filesystem::current_path(ec);
  if (ec || !code || !path || path->contains('\0') || !env ||
      (action != "eval" && action != "inspect"))
    return std::nullopt;
  auto destination = native(*path);
  if (!destination) return std::nullopt;
  std::vector<std::pair<Native, std::optional<Native>>> saved;
  for (const auto &entry : *env) {
    auto *pair = entry.getAsArray();
    if (!pair || pair->size() != 2 || !(*pair)[0].getAsString() ||
        !(*pair)[1].getAsString())
      return std::nullopt;
    auto key = (*pair)[0].getAsString()->str();
    if (key.empty() || key.find('=') != std::string::npos ||
        key.find('\0') != std::string::npos || (*pair)[1].getAsString()->contains('\0'))
      return std::nullopt;
    auto name = native(key);
    auto value = native(*(*pair)[1].getAsString());
    if (!name || !value) return std::nullopt;
    auto &prior = saved.emplace_back(*name, std::nullopt);
    if (!previous(*name, prior.second) || !setVariable(*name, value))
      return std::nullopt;
  }
  if (!redirect(*destination)) return std::nullopt;
  fh_take_error();
  int status = 0;
  try {
#ifdef _WIN32
    status = evaluateWindows(interp, *code);
#else
    status = evaluate(interp, *code);
#endif
  } catch (const std::exception &e) {
    errs() << "C++ exception: " << e.what() << '\n';
    status = 1;
  } catch (...) {
    errs() << "C++ exception\n";
    status = 1;
  }
  if (fh_take_error())
    status = 1;
  std::cout.flush();
  std::cerr.flush();
  outs().flush();
  errs().flush();
  if (fflush(stdout) || fflush(stderr))
    return std::nullopt;
  // Cap the retained file via its open descriptor, not a path the cell may
  // have replaced. Report overflow rather than silently truncating a result.
  constexpr long limit = 4 * 1024 * 1024;
  constexpr char notice[] = "\n[Cell output exceeded 4 MiB]\n";
#ifdef _WIN32
  if (_filelengthi64(1) > limit) {
    if (_chsize_s(1, limit) || _lseeki64(1, limit - sizeof(notice) + 1, SEEK_SET) < 0)
#else
  if (lseek(1, 0, SEEK_END) > limit) {
    if (ftruncate(1, limit) || lseek(1, limit - sizeof(notice) + 1, SEEK_SET) < 0)
#endif
      return std::nullopt;
    if (std::fputs(notice, stdout) < 0 || std::fflush(stdout)) return std::nullopt;
    status = 1;
  }
  std::filesystem::current_path(cwd, ec);
  for (auto it = saved.rbegin(); it != saved.rend(); ++it)
    if (!setVariable(it->first, it->second))
      return std::nullopt;
  // Release the file before the host reads, moves or deletes it.
#ifdef _WIN32
  constexpr auto sink = "NUL";
#else
  constexpr auto sink = "/dev/null";
#endif
  if (ec || !redirect(sink)) return std::nullopt;
  return status;
}

Expected<std::unique_ptr<clang::Interpreter>> initialize(const char *argv0) {
  InitializeNativeTarget();
  InitializeNativeTargetAsmPrinter();
  InitializeNativeTargetAsmParser();
  clang::IncrementalCompilerBuilder builder;
  std::vector<const char *> args = {
      "-std=c++20", "-fno-color-diagnostics", "-fexceptions", "-fcxx-exceptions",
#ifdef _WIN32
      // Instantiate templates in their original cell. The incremental parser
      // also crashes on MSVC's deprecated CRT annotations (e.g. getenv).
      "-fno-delayed-template-parsing", "-D_DLL", "-D_MT",
      "-D_CRT_SECURE_NO_WARNINGS", "-D_CRT_NONSTDC_NO_DEPRECATE",
#endif
  };
  static int anchor;
  SmallString<256> resources(sys::fs::getMainExecutable(argv0, &anchor));
  sys::path::remove_filename(resources);
  sys::path::append(resources, "clang_resources");
  if (sys::fs::is_directory(resources)) {
    args.push_back("-resource-dir");
    args.push_back(resources.c_str());
  }
  builder.SetCompilerArgs(args);
  auto compiler = builder.CreateCpp();
  if (!compiler)
    return compiler.takeError();
#ifdef _WIN32
  auto interp = clang::Interpreter::create(std::move(*compiler), windowsExecutor());
#else
  auto interp = clang::Interpreter::create(std::move(*compiler));
#endif
  if (!interp)
    return interp.takeError();
  // Use the actual function address; no host symbol lookup or JIT subprocess.
  auto bridge = std::string("#define fh_call_pointer ") +
                std::to_string(reinterpret_cast<uintptr_t>(&fh_call)) + "ULL\n";
  if (auto error = (*interp)->ParseAndExecute(bridge + prelude))
    return std::move(error);
  return interp;
}
} // namespace

int main(int, char **argv) {
  FILE *in = privatePipe(stdin, true);
  FILE *out = privatePipe(stdout, false);
  if (!in || !out)
    return 1;
  setvbuf(out, nullptr, _IONBF, 0);
  setvbuf(stdout, nullptr, _IONBF, 0);
#ifdef _WIN32
  SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
  _set_abort_behavior(0, _WRITE_ABORT_MSG | _CALL_REPORTFAULT);
#endif
  auto reject = [&](const char *message) {
    sendFrame(out, Object{{"type", "error"}, {"message", message}});
    return 1;
  };
  bool used = false;
  std::unique_ptr<clang::Interpreter> interp;
  for (;;) {
    unsigned char header[4];
    size_t n = readBytes(in, header, 4);
    if (!n && feof(in))
      return 0;
    if (n != 4)
      return reject("Incomplete frame header");
    uint32_t size = 0;
    for (auto byte : header)
      size = (size << 8) | byte;
    if (size > 16 * 1024 * 1024)
      return reject("Frame exceeds 16 MiB");
    std::string body(size, '\0');
    if (readBytes(in, body.data(), size) != size)
      return reject("Incomplete frame");
    auto value = json::parse(body);
    if (!value) {
      consumeError(value.takeError());
      return reject("Invalid JSON frame");
    }
    auto *request = value->getAsObject();
    if (!request || (!interp && request->getInteger("protocol") != 1)) {
      sendFrame(out, Object{{"type", "error"}, {"message", "Expected C++ worker protocol 1"}});
      return 1;
    }
    auto type = request->getString("type");
    if (!interp && type == "prompt") {
      return !sendFrame(out, Object{{"type", "prompt"}, {"protocol", 1},
                                    {"name", "cpp"}, {"instructions", prompt}});
    }
    if (!interp && type == "initialize") {
      auto created = initialize(argv[0]);
      if (!created) {
        sendFrame(out, Object{{"type", "error"}, {"message", toString(created.takeError())}});
        return 1;
      }
      interp = std::move(*created);
      if (!sendFrame(out, Object{{"type", "ready"}, {"protocol", 1}, {"name", "cpp"},
                                 {"capabilities", Object{{"persistent", true}, {"inspect", true}}}}))
        return 1;
    } else if (interp && type == "execute") {
      if (used && request->getString("action") == "inspect") {
        sendFrame(out, Object{{"type", "error"}, {"message", "inspect requires a fresh worker"}});
        return 1;
      }
      used = true;
      auto status = execute(*interp, *request);
      if (!status) {
        sendFrame(out, Object{{"type", "error"}, {"message", "Invalid cell or failed output/environment setup or restoration"}});
        return 1;
      }
      if (!sendFrame(out, Object{{"type", "completed"}, {"status", *status}}))
        return 1;
#ifndef _WIN32
    } else if (interp && type == "drain" && fh_drain()) {
      if (!sendFrame(out, Object{{"type", "drained"}})) return 1;
#endif
    } else {
      sendFrame(out, Object{{"type", "error"}, {"message", "Unsupported request; resetting C++ worker"}});
      return 1;
    }
  }
}
