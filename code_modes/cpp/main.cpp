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
#ifdef __linux__
#include <dlfcn.h>
#endif
#endif

#include "output.h"
#ifndef _WIN32
extern "C" bool fh_drain();
#endif
extern "C" bool fh_call(unsigned, const void *, size_t, int, int, void *,
                        void (*)(void *, int, const char *, size_t));

namespace {
constexpr char prelude[] =
#include "prelude.inc"
;
using namespace llvm;
using Object = json::Object;
using Path = std::filesystem::path;
constexpr char prompt[] = {
#embed "prompt.txt" suffix(,)
    '\0'};
constexpr char jobs[] = {
#embed "jobs.txt" suffix(,)
    '\0'};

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
    errno = 0;
    used += fread(static_cast<char *>(ptr) + used, 1, size - used, in);
    if (!ferror(in) || errno != EINTR)
      break;
    clearerr(in);
  }
  return used;
}

// The interpreter thread alone can issue synchronous jobs, and only while
// evaluating a cell. Keep the same buffered FILEs as the outer frame loop:
// reading from a duplicate descriptor could miss already buffered replies.
thread_local FILE *jobIn = nullptr, *jobOut = nullptr;
extern "C" size_t fh_job_read(void *ptr, size_t size) {
  return jobIn ? readBytes(jobIn, ptr, size) : 0;
}
extern "C" size_t fh_job_write(const void *ptr, size_t size) {
  // The private output stream is unbuffered.
  return jobOut ? fwrite(ptr, 1, size, jobOut) : 0;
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
      errno = 0;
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
#ifdef _WIN32
    reportJitError(std::move(err));
#else
    logAllUnhandledErrors(std::move(err), errs(), "error: ");
#endif
    return 1;
  }
  return 0;
}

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
  CellOutput output;
  if (!output.start(*destination)) return std::nullopt;
  int status = 0;
  try {
    status = evaluate(interp, *code);
#ifndef _WIN32
  } catch (const std::exception &e) {
    errs() << "C++ exception: " << e.what() << '\n';
    status = 1;
#endif
  } catch (...) {
    errs() << "C++ exception\n";
    status = 1;
  }
  auto finish = interp.getSymbolAddress("fh_finish_streams");
  if (!finish) {
    consumeError(finish.takeError());
    return std::nullopt;
  }
  if (finish->toPtr<bool (*)()>()()) status = 1;
  std::cout.flush();
  std::cerr.flush();
  outs().flush();
  errs().flush();
  if (fflush(stdout) || fflush(stderr))
    return std::nullopt;
  if (!output.finish(status)) return std::nullopt;
  std::filesystem::current_path(cwd, ec);
  for (auto it = saved.rbegin(); it != saved.rend(); ++it)
    if (!setVariable(it->first, it->second))
      return std::nullopt;
  if (ec) return std::nullopt;
  return status;
}

Expected<std::unique_ptr<clang::Interpreter>> initialize(const char *argv0) {
#if defined(__linux__) && !defined(FH_BUNDLED_SYSROOT)
  // The worker links Hermetic LLVM's libc++, but the native Linux headers
  // used by interactive cells come from GCC. Keep their matching ABI loaded
  // for the lifetime of the JIT, including static destructors at shutdown.
  if (!dlopen("libstdc++.so.6", RTLD_NOW | RTLD_GLOBAL))
    return createStringError("Loading the system C++ runtime: %s", dlerror());
#endif
  InitializeNativeTarget();
  InitializeNativeTargetAsmPrinter();
  InitializeNativeTargetAsmParser();
  clang::IncrementalCompilerBuilder builder;
  std::vector<const char *> args = {
      "-std=c++20", "-fno-color-diagnostics", "-fexceptions", "-fcxx-exceptions",
#ifdef FH_BUNDLED_SYSROOT
      "-nostdinc",
#ifdef _WIN32
      "--target=x86_64-w64-windows-gnu", "-D_UCRT", "-D__USE_MINGW_ANSI_STDIO=0",
#endif
#elif defined(_WIN32)
      // Instantiate templates in their original cell. The incremental parser
      // also crashes on MSVC's deprecated CRT annotations (e.g. getenv).
      "-fno-delayed-template-parsing", "-D_DLL", "-D_MT",
      "-D_CRT_SECURE_NO_WARNINGS", "-D_CRT_NONSTDC_NO_DEPRECATE",
#endif
  };
#if defined(__APPLE__) && !defined(FH_BUNDLED_SYSROOT)
  // The embedded driver is not launched via xcrun, so it has no implicit
  // sysroot for libc++ or the Darwin system headers. Respect explicit SDKs.
  std::string sdk;
  if (const char *root = std::getenv("SDKROOT")) sdk = root;
  if (sdk.empty() || sdk == "/") {
    if (FILE *probe = popen("/usr/bin/xcrun --sdk macosx --show-sdk-path", "r")) {
      char path[4096];
      if (fgets(path, sizeof(path), probe)) sdk = StringRef(path).trim().str();
      if (pclose(probe)) sdk.clear();
    }
  }
  if (sdk.empty() || sdk == "/" || !sys::fs::is_directory(sdk))
    return createStringError("C++ requires a macOS SDK; install Xcode Command Line Tools or set SDKROOT");
  args.push_back("-isysroot");
  args.push_back(sdk.c_str());
#endif
  static int anchor;
  SmallString<256> resources(sys::fs::getMainExecutable(argv0, &anchor));
  sys::path::remove_filename(resources);
  sys::path::append(resources, "clang_resources");
  if (sys::fs::is_directory(resources)) {
    args.push_back("-resource-dir");
    args.push_back(resources.c_str());
  }
#ifdef FH_BUNDLED_SYSROOT
  auto root = resources.str().str() + "/sysroot";
  std::vector<std::string> includes = {
      root + "/include/c++/v1", resources.str().str() + "/include"};
#ifdef _WIN32
  includes.push_back(root + "/include");
  // Keep both DLLs loaded through JIT teardown. Never search the workspace.
  HMODULE libcxx = nullptr;
  for (auto library : {"libunwind.dll", "libc++.dll"}) {
    auto file = native(root + "/bin/" + library);
    if (!file) return createStringError("Invalid C++ runtime path");
    libcxx = LoadLibraryExW(file->c_str(), nullptr,
                          LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!libcxx) return createStringError("Cannot load bundled %s", library);
  }
#elif defined(__APPLE__)
  includes.push_back(root + "/include/any-macos-any");
#elif defined(__linux__)
  // Zig leaves this to the compiler driver. Match the release glibc baseline.
  args.push_back("-D__GLIBC_MINOR__=36");
  for (auto dir : {"x86-linux-gnu", "generic-glibc", "x86-linux-any", "any-linux-any"})
    includes.push_back(root + "/include/" + dir);
#endif
  for (auto &dir : includes) {
    if (!sys::fs::is_directory(dir))
      return createStringError("Missing C++ include directory: %s", dir.c_str());
    args.insert(args.end(), {"-isystem", dir.c_str()});
  }
#endif
  builder.SetCompilerArgs(args);
  auto compiler = builder.CreateCpp();
  if (!compiler)
    return compiler.takeError();
#ifdef _WIN32
#ifdef FH_BUNDLED_SYSROOT
  auto executor = windowsExecutor(libcxx);
#else
  auto executor = windowsExecutor();
#endif
  if (!executor) return executor.takeError();
  auto interp = clang::Interpreter::create(std::move(*compiler), std::move(*executor));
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
  bool used = false, inspected = false;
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
                                    {"name", "cpp"}, {"instructions", prompt}, {"jobs", jobs}});
    }
    if (!interp && type == "initialize") {
      auto created = initialize(argv[0]);
      if (!created) {
#ifdef _WIN32
        auto message = jitErrorMessage(created.takeError());
#else
        auto message = toString(created.takeError());
#endif
        sendFrame(out, Object{{"type", "error"}, {"message", std::move(message)}});
        return 1;
      }
      interp = std::move(*created);
      if (!sendFrame(out, Object{{"type", "ready"}, {"protocol", 1}, {"name", "cpp"},
                                 {"capabilities", Object{{"persistent", true}, {"inspect", true},
                                                         {"managed_jobs", true}}}}))
        return 1;
    } else if (interp && type == "execute") {
      if (used && request->getString("action") == "inspect") {
        sendFrame(out, Object{{"type", "error"}, {"message", "inspect requires a fresh worker"}});
        return 1;
      }
      if (inspected) return reject("inspect workers cannot be reused");
      inspected = request->getString("action") == "inspect";
      used = true;
      jobIn = in;
      jobOut = out;
      auto status = execute(*interp, *request);
      jobIn = jobOut = nullptr;
      if (!status) {
        sendFrame(out, Object{{"type", "error"}, {"message", "Invalid cell or failed output/environment setup or restoration"}});
        return 1;
      }
      if (!sendFrame(out, Object{{"type", "completed"}, {"status", *status}}))
        return 1;
#ifndef _WIN32
    } else if (interp && type == "drain") {
      if (!fh_drain()) return reject("C++ helper drain failed; resetting worker");
      if (!sendFrame(out, Object{{"type", "drained"}})) return 1;
#endif
    } else {
      sendFrame(out, Object{{"type", "error"}, {"message", "Unsupported request; resetting C++ worker"}});
      return 1;
    }
  }
}
