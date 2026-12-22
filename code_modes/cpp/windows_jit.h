#pragma once
#include "llvm/ExecutionEngine/Orc/LLJIT.h"

namespace {
// Report the missing imports, not a dump of every dependent mangled name.
std::string jitErrorMessage(llvm::Error error) {
  constexpr size_t limit = 2048;
  std::string message;
  llvm::handleAllErrors(std::move(error),
      [&](const llvm::orc::FailedToMaterialize &) {
        if (message.empty()) message = "JIT could not materialize symbols";
      },
      [&](const llvm::ErrorInfoBase &e) {
        if (message.size() >= limit) return;
        if (!message.empty()) message += "; ";
        message += e.message();
      });
  if (message.size() > limit) {
    message.resize(limit);
    message = llvm::json::fixUTF8(message) + "... [truncated]";
  }
  return message;
}

void reportJitError(llvm::Error error) {
  llvm::errs() << "error: " << jitErrorMessage(std::move(error)) << '\n';
}
} // namespace

#ifdef FH_WINDOWS_JITLINK
#include "windows_jit_memory.h"
#include "llvm/ExecutionEngine/Orc/ObjectLinkingLayer.h"

namespace {
llvm::Expected<std::unique_ptr<clang::IncrementalExecutorBuilder>> windowsExecutor() {
  using namespace llvm::orc;
  auto target = JITTargetMachineBuilder::detectHost();
  if (!target) return target.takeError();
  target->setCodeModel(llvm::CodeModel::Small);
  target->setRelocationModel(llvm::Reloc::PIC_);
  auto executor = std::make_unique<clang::IncrementalExecutorBuilder>();
  executor->JITBuilder = std::make_unique<LLJITBuilder>();
  auto &jit = *executor->JITBuilder;
  jit.setJITTargetMachineBuilder(std::move(*target));
  jit.setMemoryManagerCreator([](ExecutionSession &)
      -> llvm::Expected<std::unique_ptr<llvm::jitlink::JITLinkMemoryManager>> {
    return std::make_unique<MapperJITLinkMemoryManager>(
        1024 * 1024, std::make_unique<CoffMemoryMapper>());
  });
  jit.setObjectLinkingLayerCreator(
      [](ExecutionSession &session, llvm::jitlink::JITLinkMemoryManager &mem)
          -> llvm::Expected<std::unique_ptr<ObjectLayer>> {
        session.setErrorReporter(reportJitError);
        return std::make_unique<ObjectLinkingLayer>(session, mem);
      });
  HRSRC resource = FindResourceW(nullptr, MAKEINTRESOURCEW(1), MAKEINTRESOURCEW(10));
  auto size = resource ? SizeofResource(nullptr, resource) : 0;
  auto data = size ? LockResource(LoadResource(nullptr, resource)) : nullptr;
  if (!data)
    return llvm::createStringError("Missing embedded ORC runtime archive");
  llvm::StringRef bytes(static_cast<const char *>(data), size);
  jit.setPlatformSetUp(ExecutorNativePlatform(
      llvm::MemoryBuffer::getMemBuffer(bytes, "orc_rt.lib", false)));
  return executor;
}
} // namespace
#else
#include "llvm/ExecutionEngine/Orc/RTDyldObjectLinkingLayer.h"
#include "llvm/ExecutionEngine/SectionMemoryManager.h"

namespace {
// LLVM's in-process RTDyld does not register Windows x64 unwind tables.
// One manager owns one COFF object. Its image base must match the lowest
// loaded section used for ADDR32NB relocations in RuntimeDyldCOFFX86_64.
class WindowsSections final : public llvm::SectionMemoryManager {
  uintptr_t base = UINTPTR_MAX;
  std::vector<PRUNTIME_FUNCTION> tables;
  uintptr_t end = 0;
  uint8_t *track(uint8_t *p, uintptr_t n) {
    // LLVM can fall back to separate pools if the reservation fails.
    auto address = reinterpret_cast<uintptr_t>(p);
    if (!p || n > UINTPTR_MAX - address)
      llvm::report_fatal_error("Cannot allocate JIT section");
    if (address < base) base = address;
    if (address + n > end) end = address + n;
    if (end - base > UINT32_MAX)
      llvm::report_fatal_error("JIT sections exceed COFF RVA range");
    return p;
  }
public:
  WindowsSections() : SectionMemoryManager(nullptr, true) {}
  void reserveAllocationSpace(uintptr_t code, llvm::Align ca, uintptr_t ro,
                              llvm::Align ra, uintptr_t rw, llvm::Align wa) override {
    // RTDyld counts .xdata in the data estimate, but we allocate it RX.
    // Reserve room in both pools and keep all RVAs inside one allocation.
    if (code > UINT32_MAX || ro > UINT32_MAX || rw > UINT32_MAX ||
        code + 2 * (ro + rw) + 1024 * 1024 > UINT32_MAX)
      llvm::report_fatal_error("JIT object exceeds COFF RVA range");
    SectionMemoryManager::reserveAllocationSpace(code + ro + rw, ca, ro, ra, rw, wa);
  }
  uint8_t *allocateCodeSection(uintptr_t n, unsigned align, unsigned id,
                               llvm::StringRef name) override {
    return track(SectionMemoryManager::allocateCodeSection(n, align, id, name), n);
  }
  uint8_t *allocateDataSection(uintptr_t n, unsigned align, unsigned id,
                               llvm::StringRef name, bool ro) override {
    // RTDyld emits the external __CxxFrameHandler3 jump stub in the
    // referencing .xdata section. Finalize it RX, not read-only/NX.
    if (name.starts_with(".xdata"))
      return allocateCodeSection(n, align, id, name);
    return track(SectionMemoryManager::allocateDataSection(n, align, id, name, ro), n);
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

llvm::Expected<std::unique_ptr<clang::IncrementalExecutorBuilder>> windowsExecutor() {
  using namespace llvm::orc;
  auto executor = std::make_unique<clang::IncrementalExecutorBuilder>();
  executor->JITBuilder = std::make_unique<LLJITBuilder>();
  executor->JITBuilder->setObjectLinkingLayerCreator(
      [](ExecutionSession &session, llvm::jitlink::JITLinkMemoryManager &)
          -> llvm::Expected<std::unique_ptr<ObjectLayer>> {
        session.setErrorReporter(reportJitError);
        auto layer = std::make_unique<RTDyldObjectLinkingLayer>(session,
            [](const llvm::MemoryBuffer &) { return std::make_unique<WindowsSections>(); });
        layer->setOverrideObjectFlagsWithResponsibilityFlags(true);
        layer->setAutoClaimResponsibilityForObjectSymbols(true);
        return std::move(layer);
      });
  return executor;
}
} // namespace
#endif
