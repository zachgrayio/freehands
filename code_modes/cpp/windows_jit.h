// LLVM's in-process RTDyld does not register Windows x64 unwind tables.
// One manager owns one COFF object. Its image base must match the lowest
// loaded section used for ADDR32NB relocations in RuntimeDyldCOFFX86_64.
#pragma once
#include "llvm/ExecutionEngine/Orc/LLJIT.h"
#include "llvm/ExecutionEngine/Orc/RTDyldObjectLinkingLayer.h"
#include "llvm/ExecutionEngine/SectionMemoryManager.h"

namespace {
class WindowsSections final : public llvm::SectionMemoryManager {
  uintptr_t base = UINTPTR_MAX;
  std::vector<PRUNTIME_FUNCTION> tables;
  uint8_t *track(uint8_t *p) {
    if (p && reinterpret_cast<uintptr_t>(p) < base)
      base = reinterpret_cast<uintptr_t>(p);
    return p;
  }
public:
  uint8_t *allocateCodeSection(uintptr_t n, unsigned align, unsigned id,
                               llvm::StringRef name) override {
    return track(SectionMemoryManager::allocateCodeSection(n, align, id, name));
  }
  uint8_t *allocateDataSection(uintptr_t n, unsigned align, unsigned id,
                               llvm::StringRef name, bool ro) override {
    // RTDyld emits the external __CxxFrameHandler3 jump stub in the
    // referencing .xdata section. Finalize it RX, not read-only/NX.
    if (name.starts_with(".xdata"))
      return allocateCodeSection(n, align, id, name);
    return track(SectionMemoryManager::allocateDataSection(n, align, id, name, ro));
  }
  void registerEHFrames(uint8_t *p, uint64_t, size_t n) override {
    if (!n) return;
    auto table = reinterpret_cast<PRUNTIME_FUNCTION>(p);
    if (n % sizeof(RUNTIME_FUNCTION) || base == UINTPTR_MAX ||
        !RtlAddFunctionTable(table, n / sizeof(RUNTIME_FUNCTION), base))
      llvm::report_fatal_error("Cannot register JIT unwind information");
    tables.push_back(table);
  }
  void deregisterEHFrames() override {
    for (auto table : tables) RtlDeleteFunctionTable(table);
    tables.clear();
  }
  ~WindowsSections() override { deregisterEHFrames(); }
};

std::unique_ptr<clang::IncrementalExecutorBuilder> windowsExecutor() {
  using namespace llvm::orc;
  auto executor = std::make_unique<clang::IncrementalExecutorBuilder>();
  executor->JITBuilder = std::make_unique<LLJITBuilder>();
  executor->JITBuilder->setObjectLinkingLayerCreator(
      [](ExecutionSession &session, llvm::jitlink::JITLinkMemoryManager &)
          -> llvm::Expected<std::unique_ptr<ObjectLayer>> {
        auto layer = std::make_unique<RTDyldObjectLinkingLayer>(session,
            [](const llvm::MemoryBuffer &) { return std::make_unique<WindowsSections>(); });
        layer->setOverrideObjectFlagsWithResponsibilityFlags(true);
        layer->setAutoClaimResponsibilityForObjectSymbols(true);
        return std::move(layer);
      });
  return executor;
}
} // namespace
