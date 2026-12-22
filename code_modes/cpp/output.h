#pragma once
#include <atomic>
#include <fstream>
#include <thread>
#ifndef _WIN32
#include <poll.h>
#endif

namespace {
struct OwnedFd {
  int fd = -1;
  ~OwnedFd() {
    if (fd < 0) return;
#ifdef _WIN32
    _close(fd);
#else
    close(fd);
#endif
  }
};

bool bindFd(int fd, int target) {
  if (fd < 0) return false;
#ifdef _WIN32
  if (fd != target && _dup2(fd, target)) return false;
  auto handle = reinterpret_cast<HANDLE>(_get_osfhandle(target));
  return handle != INVALID_HANDLE_VALUE && SetStdHandle(
      target == 0 ? STD_INPUT_HANDLE : target == 1 ? STD_OUTPUT_HANDLE : STD_ERROR_HANDLE, handle);
#else
  int rc;
  do rc = dup2(fd, target); while (rc < 0 && errno == EINTR);
  return rc >= 0;
#endif
}

bool resetStreams() {
#ifdef _WIN32
  OwnedFd sink{_wopen(L"NUL", _O_RDWR | _O_BINARY)};
#else
  OwnedFd sink;
  do sink.fd = open("/dev/null", O_RDWR); while (sink.fd < 0 && errno == EINTR);
#endif
  for (int i = 0; i < 3; ++i)
    if (!bindFd(sink.fd, i)) return false;
  if (sink.fd <= 2) sink.fd = -1;
  clearerr(stdout);
  clearerr(stderr);
  std::cout.clear();
  std::cerr.clear();
  return true;
}

// Keep draining after overflow without growing the output file. Do not wait for
// EOF from inherited handles: the supervisor checks lingering children later.
class CellOutput {
  static constexpr size_t limit = 4 * 1024 * 1024;
  static constexpr std::string_view notice = "\n[Cell output exceeded 4 MiB]\n";
  OwnedFd reader;
  std::ofstream file;
  std::atomic<bool> done{false};
  std::thread thread;
  bool failed = false;
  bool overflow = false;

  void drain() {
    char buffer[16384];
    size_t remaining = limit;
    std::string tail;
    // Once detached, at most one pipe capacity of cell output remains.
    size_t pending = 0;
    for (;;) {
      bool stopping = done.load();
      if (stopping && pending >= limit) break;
#ifdef _WIN32
      DWORD bytes = 0;
      if (!PeekNamedPipe(reinterpret_cast<HANDLE>(_get_osfhandle(reader.fd)), nullptr,
                         0, nullptr, &bytes, nullptr)) {
        failed = GetLastError() != ERROR_BROKEN_PIPE;
        break;
      }
      if (!bytes) {
        if (stopping) break;
        Sleep(1);
        continue;
      }
      int n = _read(reader.fd, buffer, sizeof(buffer));
#else
      pollfd event{reader.fd, POLLIN, 0};
      int ready = poll(&event, 1, stopping ? 0 : 10);
      if (!ready) {
        if (stopping) break;
        continue;
      }
      auto n = ready < 0 ? -1 : read(reader.fd, buffer, sizeof(buffer));
#endif
      if (n < 0 && errno == EINTR) continue;
      if (n <= 0) { failed = n < 0; break; }
      if (stopping) pending += n;
      if (overflow) continue;
      // Hold back only the notice and a UTF-8 boundary, not the whole cell.
      tail.append(buffer, n);
      if (tail.size() > remaining) {
        size_t cut = remaining - notice.size();
        while (cut && (tail[cut] & 0xc0) == 0x80) --cut;
        file.write(tail.data(), cut) << notice;
        overflow = true;
      } else if (tail.size() > notice.size() + 3) {
        auto count = tail.size() - notice.size() - 3;
        file.write(tail.data(), count);
        remaining -= count;
        tail.erase(0, count);
      }
    }
    if (!overflow) file << tail;
    file.close();
  }
public:
  bool start(const std::filesystem::path &path) {
    if (!resetStreams()) return false;
    file.open(path, std::ios::binary | std::ios::trunc);
    if (!file) return false;
    int pipefd[2];
#ifdef _WIN32
    if (_pipe(pipefd, 65536, _O_BINARY | _O_NOINHERIT)) return false;
#else
    if (pipe(pipefd)) return false;
#endif
    reader.fd = pipefd[0];
    OwnedFd writer{pipefd[1]};
#ifndef _WIN32
    if (fcntl(reader.fd, F_SETFD, FD_CLOEXEC) < 0) return false;
#endif
    if (!bindFd(writer.fd, 1) || !bindFd(writer.fd, 2)) return false;
    thread = std::thread([this] { drain(); });
    return true;
  }
  bool finish(int &status) {
    bool ok = resetStreams();
    done.store(true);
    thread.join();
    if (overflow) status = 1;
    return ok && !failed && !file.fail();
  }
  ~CellOutput() {
    done.store(true);
    if (thread.joinable()) thread.join();
  }
};
} // namespace
