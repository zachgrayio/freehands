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
