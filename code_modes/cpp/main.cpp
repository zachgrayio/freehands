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
#include <windows.h>
#else
#include <fcntl.h>
#include <unistd.h>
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
constexpr char prompt[] = R"(Use C++20 in a persistent Clang interpreter. Submit top-level declarations and statements, not main(). Include headers on separate lines. End statements with semicolons; omit the last semicolon to display a scalar expression. Example: int x = 21; then x * 2 in another cell. Use eval for ordered work and edits. Batch independent read-only inspect calls; each gets a fresh interpreter without live bindings. Finish all threads and child processes before returning. Native failures can reset the notebook; effects on files persist. Use fh::read(path), fh::write(path,text), fh::read_lines(path,start,count) (1-based), fh::read_many({paths}), fh::count_matches(text,needle), fh::replace_once(text,from,to). Use fh::run({"rg","-nF","term","src"}) for a result with code and output (rg falls back to freehands rg). fh::parallel({{"git","status"},{"git","diff"}}) prints ordered output; fh::parallel_capture returns results. Up to eight commands at once, 4 MiB each, 16 MiB total captured. Use puts(s.c_str()) for strings.)";

// Neither C stdio nor inherited process standard handles should expose the wire.
FILE *privatePipe(FILE *stream, bool input) {
#ifdef _WIN32
  HANDLE copy;
  HANDLE process = GetCurrentProcess();
  auto handle = reinterpret_cast<HANDLE>(_get_osfhandle(_fileno(stream)));
  if (!DuplicateHandle(process, handle, process, &copy, 0, FALSE,
                       DUPLICATE_SAME_ACCESS))
    return nullptr;
  int fd = _open_osfhandle(reinterpret_cast<intptr_t>(copy),
                           _O_BINARY | _O_NOINHERIT | (input ? _O_RDONLY : _O_WRONLY));
  if (fd < 0 || !freopen("NUL", input ? "rb" : "wb", stream))
    return nullptr;
  return _fdopen(fd, input ? "rb" : "wb");
#else
  int fd = fcntl(fileno(stream), F_DUPFD_CLOEXEC, 3);
  if (fd < 0 || !freopen("/dev/null", input ? "r" : "w", stream))
    return nullptr;
  return fdopen(fd, input ? "r" : "w");
#endif
}

bool sendFrame(FILE *out, Object message) {
  std::string body;
  raw_string_ostream(body) << json::Value(std::move(message));
  if (body.size() > 2000000)
    return false;
  unsigned char header[4];
  for (int i = 0; i < 4; ++i)
    header[i] = body.size() >> (24 - 8 * i);
  return fwrite(header, 1, 4, out) == 4 &&
         fwrite(body.data(), 1, body.size(), out) == body.size() && !fflush(out);
}

bool redirect(const Path &path) {
#ifdef _WIN32
  return _wfreopen(path.c_str(), L"wb", stdout) && !_dup2(1, 2) &&
         SetStdHandle(STD_OUTPUT_HANDLE, reinterpret_cast<HANDLE>(_get_osfhandle(1))) &&
         SetStdHandle(STD_ERROR_HANDLE, reinterpret_cast<HANDLE>(_get_osfhandle(2)));
#else
  return freopen(path.c_str(), "w", stdout) && dup2(1, 2) == 2;
#endif
}

bool setVariable(const std::string &key, const std::optional<std::string> &value) {
#ifdef _WIN32
  return !_wputenv_s(std::filesystem::u8path(key).c_str(),
                     value ? std::filesystem::u8path(*value).c_str() : L"");
#else
  return !(value ? setenv(key.c_str(), value->c_str(), 1) : unsetenv(key.c_str()));
#endif
}

std::optional<int> execute(clang::Interpreter &interp, const Object &request) {
  auto code = request.getString("code");
  auto path = request.getString("output");
  auto *env = request.getArray("env");
  auto action = request.getString("action");
  std::error_code ec;
  auto cwd = std::filesystem::current_path(ec);
  if (ec || !code || !path || !env || (action != "eval" && action != "inspect") ||
      !redirect(std::filesystem::u8path(path->str())))
    return std::nullopt;
  std::vector<std::pair<std::string, std::optional<std::string>>> saved;
  for (const auto &entry : *env) {
    auto *pair = entry.getAsArray();
    if (!pair || pair->size() != 2 || !(*pair)[0].getAsString() ||
        !(*pair)[1].getAsString())
      return std::nullopt;
    auto key = (*pair)[0].getAsString()->str();
    const char *old = std::getenv(key.c_str());
    saved.emplace_back(key, old ? std::optional<std::string>(old) : std::nullopt);
    if (!setVariable(key, (*pair)[1].getAsString()->str()))
      return std::nullopt;
  }
  int status = 0;
  if (auto err = interp.ParseAndExecute(*code)) {
    logAllUnhandledErrors(std::move(err), errs(), "error: ");
    status = 1;
  }
  if (fh_take_error())
    status = 1;
  std::cout.flush();
  std::cerr.flush();
  outs().flush();
  errs().flush();
  if (fflush(nullptr))
    return std::nullopt;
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
  if (ec || !redirect(sink))
    return std::nullopt;
  return status;
}

Expected<std::unique_ptr<clang::Interpreter>> initialize(const char *argv0) {
  InitializeNativeTarget();
  InitializeNativeTargetAsmPrinter();
  InitializeNativeTargetAsmParser();
  clang::IncrementalCompilerBuilder builder;
  std::vector<const char *> args = {
      "-std=c++20", "-fno-color-diagnostics",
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
  auto interp = clang::Interpreter::create(std::move(*compiler));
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
  std::unique_ptr<clang::Interpreter> interp;
  for (;;) {
    unsigned char header[4];
    size_t n = fread(header, 1, 4, in);
    if (!n && feof(in))
      return 0;
    if (n != 4)
      return 1;
    uint32_t size = 0;
    for (auto byte : header)
      size = (size << 8) | byte;
    if (size > 16 * 1024 * 1024)
      return 1;
    std::string body(size, '\0');
    if (fread(body.data(), 1, size, in) != size)
      return 1;
    auto value = json::parse(body);
    if (!value) {
      consumeError(value.takeError());
      return 1;
    }
    auto *request = value->getAsObject();
    if (!request || (!interp && request->getInteger("protocol") != 1))
      return 1;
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
      auto status = execute(*interp, *request);
      if (!status || !sendFrame(out, Object{{"type", "completed"}, {"status", *status}}))
        return 1;
    } else {
      sendFrame(out, Object{{"type", "error"}, {"message", "Unsupported request; resetting C++ worker"}});
      return 1;
    }
  }
}
