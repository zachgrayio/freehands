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

#include "windows_jit_memory.h"
#include "llvm/ExecutionEngine/Orc/ObjectLinkingLayer.h"

#ifdef FH_BUNDLED_SYSROOT
#include "mingw_jit.h"
#endif

namespace {
llvm::Expected<std::unique_ptr<clang::IncrementalExecutorBuilder>>
windowsExecutor(HMODULE libcxx = nullptr) {
  using namespace llvm::orc;
  auto target = JITTargetMachineBuilder::detectHost();
  if (!target) return target.takeError();
  target->setCodeModel(llvm::CodeModel::Small);
  target->setRelocationModel(llvm::Reloc::PIC_);
  auto executor = std::make_unique<clang::IncrementalExecutorBuilder>();
  executor->JITBuilder = std::make_unique<LLJITBuilder>();
  auto &jit = *executor->JITBuilder;
#ifdef FH_BUNDLED_SYSROOT
  // Keep the native COFF backend: ORC needs .CRT$XCU initializers and
  // associative .pdata/.xdata, not MinGW .ctors and standalone COMDATs.
  jit.setPrePlatformSetup([libcxx](LLJIT &J) {
    J.getIRTransformLayer().setTransform([libcxx](ThreadSafeModule module,
                                                  MaterializationResponsibility &) {
      module.withModuleDo([&](llvm::Module &m) { prepareMinGWCell(m, libcxx); });
      return module;
    });
    return llvm::Error::success();
  });
#endif
  jit.setJITTargetMachineBuilder(std::move(*target));
  jit.setMemoryManagerCreator([](ExecutionSession &)
      -> llvm::Expected<std::unique_ptr<llvm::jitlink::JITLinkMemoryManager>> {
    return std::make_unique<MapperJITLinkMemoryManager>(
        1024 * 1024, std::make_unique<CoffMemoryMapper>());
  });
  jit.setObjectLinkingLayerCreator(
      [=](ExecutionSession &session, llvm::jitlink::JITLinkMemoryManager &mem)
          -> llvm::Expected<std::unique_ptr<ObjectLayer>> {
        session.setErrorReporter(reportJitError);
        auto layer = std::make_unique<ObjectLinkingLayer>(session, mem);
#ifdef FH_BUNDLED_SYSROOT
        layer->addPlugin(std::make_shared<MinGWImports>(libcxx));
        // COFF loses some IR linkage flags. Resolve with the original flags.
        layer->setOverrideObjectFlagsWithResponsibilityFlags(true);
#endif
        return layer;
      });
  HRSRC resource = FindResourceW(nullptr, MAKEINTRESOURCEW(1), MAKEINTRESOURCEW(10));
  auto size = resource ? SizeofResource(nullptr, resource) : 0;
  auto data = size ? LockResource(LoadResource(nullptr, resource)) : nullptr;
  if (!data)
    return llvm::createStringError("Missing embedded ORC runtime archive");
  llvm::StringRef bytes(static_cast<const char *>(data), size);
  ExecutorNativePlatform platform(
      llvm::MemoryBuffer::getMemBuffer(bytes, "orc_rt.lib", false));
#ifdef FH_BUNDLED_SYSROOT
  platform.addVCRuntime(":process:", false);
#endif
  jit.setPlatformSetUp(std::move(platform));
  return executor;
}
} // namespace
