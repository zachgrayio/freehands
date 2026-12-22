R"cpp(
#include <cstddef>
#include <cstdlib>
#include <cstdio>
#include <iostream>
#include <new>
#include <stdexcept>
#include <utility>
#include <string>
#include <string_view>
#include <vector>
#ifdef __MINGW32__
static bool fh_failed = false;
extern "C" void fh_guard(void (*init)()) noexcept {
  if (fh_failed) return;
  try { init(); }
  catch (...) { std::fputs("C++ exception\n", stderr); fh_failed = true; }
}
#endif
// On Windows the JIT and host have distinct C++ stream objects.
extern "C" bool fh_finish_streams() {
  std::cout.flush();
  std::cerr.flush();
  std::cout.clear();
  std::cerr.clear();
#ifdef __MINGW32__
  return std::exchange(fh_failed, false);
#else
  return false;
#endif
}
namespace fh {
using text = std::string_view;
struct result { int code; std::string output; };
using results = std::vector<result>;
using commands = std::initializer_list<std::initializer_list<text>>;
namespace detail {
struct view {
  const char *ptr;
  size_t size;
  size_t command;
  view(text t, size_t index = 0) : ptr(t.data()), size(t.size()), command(index) {}
};
extern "C" {
typedef void sink_fn(void *, int, const char *, size_t);
typedef bool bridge_fn(unsigned, const void *, size_t, int, int, void *, sink_fn *);
}
using call_fn = bridge_fn *;
inline auto fh_call = reinterpret_cast<call_fn>(fh_call_pointer);
#undef fh_call_pointer
struct response { results values; bool failed = false; };
extern "C" inline void fh_prelude_emit(void *ctx, int code, const char *ptr, size_t size) noexcept {
  auto &r = *static_cast<response *>(ctx);
  try {
    r.values.push_back({code, std::string(ptr, size)});
  } catch (...) {
    r.failed = true;
  }
}
inline results call(unsigned op, const std::vector<view> &args, int first = 0, int count = 0) {
  response out;
  std::cout.flush();
  std::fflush(stdout);
  std::fflush(stderr);
  bool ok = fh_call(op, args.data(), args.size(), first, count, &out, fh_prelude_emit);
  if (out.failed) throw std::bad_alloc();
  if (!ok) {
    // Throw only after the Rust bridge has returned.
    const char *message = out.values.empty() ? "helper failure" : out.values.back().output.c_str();
#ifdef _WIN32
    // The Windows host catches JIT exceptions with catch (...) and cannot print what().
    std::fprintf(stderr, "fh: %s\n", message);
#endif
    throw std::runtime_error(message);
  }
  return std::move(out.values);
}
template<typename List> inline results batch(unsigned op, const List &cmds) {
  std::vector<view> args;
  size_t i = 0;
  for (const auto &cmd : cmds) {
    if (i == 8) return call(op, {}, 0, 9);
    for (text s : cmd) args.emplace_back(s, i);
    ++i;
  }
  return call(op, args, 0, static_cast<int>(i));
}
template<typename List> inline std::vector<view> arguments(const List &argv) {
  std::vector<view> args;
  for (text s : argv) args.emplace_back(s);
  return args;
}
inline result command_result(results r) {
  if (r.empty()) return {-1, "no result"};
  return std::move(r.front());
}
inline std::string one(results r) {
  return r.empty() || r.front().code ? std::string() : std::move(r.front().output);
}
}
inline std::string read(text path) { return detail::one(detail::call(0, {path})); }
inline bool write(text path, text content) { return detail::call(1, {path, content}).empty(); }
inline std::string read_lines(text path, int start, int count) {
  return detail::one(detail::call(2, {path}, start, count));
}
inline long long count_matches(text s, text needle) {
  auto n = detail::one(detail::call(3, {s, needle}));
  return n.empty() ? -1 : std::atoll(n.c_str());
}
inline std::string replace_once(text s, text from, text to) {
  return detail::one(detail::call(4, {s, from, to}));
}
template<typename List> inline void read_many(const List &paths) {
  detail::call(5, detail::arguments(paths));
}
inline void read_many(std::initializer_list<text> paths) { read_many<decltype(paths)>(paths); }
template<typename List> inline void parallel(const List &cmds) { detail::batch(6, cmds); }
template<typename List> inline results parallel_capture(const List &cmds) { return detail::batch(7, cmds); }
template<typename List> inline result run(const List &argv) {
  return detail::command_result(detail::call(7, detail::arguments(argv), 0, 1));
}
using job_id = unsigned long long;
template<typename List> inline job_id spawn(const List &argv, int timeout_s = 120) {
  auto id = detail::one(detail::call(9, detail::arguments(argv), timeout_s));
  return std::strtoull(id.c_str(), nullptr, 10);
}
inline job_id spawn(std::initializer_list<text> argv, int timeout_s = 120) {
  return spawn<decltype(argv)>(argv, timeout_s);
}
inline bool poll(job_id id) {
  return detail::one(detail::call(10, {text(std::to_string(id))})) == "1";
}
inline result wait(job_id id) {
  return detail::command_result(detail::call(11, {text(std::to_string(id))}));
}
inline void cancel(job_id id) {
  detail::call(12, {text(std::to_string(id))});
}
inline void parallel(commands cmds) { detail::batch(6, cmds); }
inline results parallel_capture(commands cmds) { return detail::batch(7, cmds); }
inline result run(std::initializer_list<text> argv) {
  return run<decltype(argv)>(argv);
}
}
)cpp"
