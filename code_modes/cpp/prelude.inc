R"cpp(
#include <cstddef>
#include <cstdlib>
#include <cstdio>
#include <string>
#include <string_view>
#include <vector>
namespace fh {
using text = std::string_view;
struct result { int code; std::string output; };
using results = std::vector<result>;
using commands = std::initializer_list<std::initializer_list<text>>;
namespace detail {
struct view {
  const char *ptr;
  size_t size;
  view(text t) : ptr(t.empty() ? "" : t.data()), size(t.size()) {}
  view() : ptr(nullptr), size(0) {}
};
using sink = void (*)(void *, int, const char *, size_t);
using call_fn = bool (*)(unsigned, const void *, size_t, int, int, void *, sink);
inline auto fh_call = reinterpret_cast<call_fn>(fh_call_pointer);
#undef fh_call_pointer
extern "C" void fh_emit(void *ctx, int code, const char *ptr, size_t size) noexcept {
  static_cast<results *>(ctx)->push_back({code, std::string(ptr, size)});
}
inline results call(unsigned op, const std::vector<view> &args, int first = 0, int count = 0) {
  results out;
  std::fflush(stdout);
  std::fflush(stderr);
  if (!fh_call(op, args.data(), args.size(), first, count, &out, fh_emit)) {
    std::fprintf(stderr, "fh: %s\n", out.empty() ? "helper failure" : out.back().output.c_str());
  }
  return out;
}
inline results batch(unsigned op, commands cmds) {
  std::vector<view> args;
  for (auto cmd : cmds) {
    args.emplace_back();
    for (text s : cmd) args.emplace_back(s);
  }
  return call(op, args);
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
inline void read_many(std::initializer_list<text> paths) {
  std::vector<detail::view> args;
  for (text s : paths) args.emplace_back(s);
  detail::call(5, args);
}
inline void parallel(commands cmds) { detail::batch(6, cmds); }
inline results parallel_capture(commands cmds) { return detail::batch(7, cmds); }
inline result run(std::initializer_list<text> argv) {
  auto r = parallel_capture({argv});
  if (r.empty()) return {-1, "no result"};
  return std::move(r.front());
}
}
)cpp"
