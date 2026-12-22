#pragma once
#include "llvm/ExecutionEngine/Orc/MapperJITLinkMemoryManager.h"
#include "llvm/Support/Memory.h"

namespace {
// Each COFF JITDylib starts with a synthetic __ImageBase. Unwind metadata
// uses unsigned RVAs from that header, and calls use signed rel32 offsets.
// VirtualAlloc can otherwise put a later cell *below* its image base. Reserve
// one address range for the session; commit only the slabs LLVM requests.
class CoffMemoryMapper final : public llvm::orc::MemoryMapper {
  using Addr = llvm::orc::ExecutorAddr;
  static constexpr size_t capacity = 1ULL << 30;
  char *base = nullptr;
  size_t used = 0;
  std::mutex mutex;
  struct Allocation {
    size_t size;
    std::vector<llvm::orc::shared::WrapperFunctionCall> cleanups;
  };
  llvm::DenseMap<Addr, Allocation> allocations;

public:
  ~CoffMemoryMapper() override {
    if (base) VirtualFree(base, 0, MEM_RELEASE);
  }

  unsigned getPageSize() override {
    SYSTEM_INFO info;
    GetSystemInfo(&info);
    return info.dwPageSize;
  }

  // MapperJITLinkMemoryManager serializes reservations and subdivides slabs.
  void reserve(size_t size, OnReservedFunction done) override {
    if (size > capacity - used)
      return done(llvm::createStringError("Windows JIT image exceeds 1 GiB"));
    if (!base)
      base = static_cast<char *>(VirtualAlloc(nullptr, capacity, MEM_RESERVE, PAGE_NOACCESS));
    if (!base || !VirtualAlloc(base + used, size, MEM_COMMIT, PAGE_READWRITE))
      return done(llvm::createStringError("Windows JIT allocation failed: %lu", GetLastError()));
    auto start = Addr::fromPtr(base + used);
    used += size;
    done(llvm::orc::ExecutorAddrRange(start, size));
  }

  char *prepare(llvm::jitlink::LinkGraph &, Addr addr, size_t) override {
    return addr.toPtr<char *>();
  }

  void initialize(AllocInfo &info, OnInitializedFunction done) override {
    using namespace llvm;
    size_t length = 0;
    for (auto &seg : info.Segments) {
      auto *p = (info.MappingBase + seg.Offset).toPtr<char *>();
      auto size = seg.ContentSize + seg.ZeroFillSize;
      if (!size) continue;
      length = std::max(length, seg.Offset + size);
      std::memset(p + seg.ContentSize, 0, seg.ZeroFillSize);
      auto flags = orc::toSysMemoryProtectionFlags(seg.AG.getMemProt());
      if (auto ec = sys::Memory::protectMappedMemory({p, size}, flags))
        return done(errorCodeToError(ec));
      if (flags & sys::Memory::MF_EXEC)
        sys::Memory::InvalidateInstructionCache(p, size);
    }
    // Native COFF owns registration and removal of all unwind tables.
    auto actions = orc::shared::runFinalizeActions(info.Actions);
    if (!actions) return done(actions.takeError());
    {
      std::lock_guard lock(mutex);
      allocations[info.MappingBase] = {length, std::move(*actions)};
    }
    done(info.MappingBase);
  }

  void deinitialize(llvm::ArrayRef<Addr> addrs, OnDeinitializedFunction done) override {
    using namespace llvm;
    Error error = Error::success();
    for (auto addr : reverse(addrs)) {
      Allocation allocation;
      {
        std::lock_guard lock(mutex);
        auto it = allocations.find(addr);
        if (it == allocations.end()) continue; // abandoned before finalization
        allocation = std::move(it->second);
        allocations.erase(it);
      }
      error = joinErrors(std::move(error), orc::shared::runDeallocActions(allocation.cleanups));
      if (allocation.size) {
        auto ec = sys::Memory::protectMappedMemory({addr.toPtr<void *>(), allocation.size},
            sys::Memory::MF_READ | sys::Memory::MF_WRITE);
        if (ec) error = joinErrors(std::move(error), errorCodeToError(ec));
      }
    }
    done(std::move(error));
  }

  void release(llvm::ArrayRef<Addr>, OnReleasedFunction done) override {
    // Slabs share a single reservation, released at session teardown.
    done(llvm::Error::success());
  }
};
} // namespace
