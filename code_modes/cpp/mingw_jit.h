#pragma once
#include "llvm/ExecutionEngine/JITLink/x86_64.h"
#include "llvm/ExecutionEngine/Orc/IRTransformLayer.h"
#include "llvm/ExecutionEngine/Orc/ObjectLinkingLayer.h"
#include "llvm/IR/IRBuilder.h"

namespace {
// The COFF platform and the main JITDylib each generate jump stubs.
// A second stub is harmless for functions but invalid for DLL data. Bind
// libc++ data before symbol lookup: code uses a nearby import slot and
// exception tables use a 64-bit relocation to the type_info itself.
class MinGWImports final : public llvm::orc::ObjectLinkingLayer::Plugin {
  HMODULE dll;

public:
  explicit MinGWImports(HMODULE dll) : dll(dll) {}
  void modifyPassConfig(llvm::orc::MaterializationResponsibility &,
                        llvm::jitlink::LinkGraph &,
                        llvm::jitlink::PassConfiguration &config) override {
    config.PostPrunePasses.push_back([this](llvm::jitlink::LinkGraph &graph) {
      using namespace llvm::jitlink;
      Section *imports = nullptr;
      llvm::SmallVector<Symbol *> symbols(graph.external_symbols());
      for (auto *sym : symbols) {
        auto name = *sym->getName();
        bool indirect = name.consume_front("__imp_");
        if (!indirect && !name.starts_with("_ZTI") && !name.starts_with("_ZTV"))
          continue;
        auto ptr = GetProcAddress(dll, name.str().c_str());
        if (!ptr)
          continue;
        auto addr = llvm::orc::ExecutorAddr::fromPtr(ptr);
        if (!indirect) {
          graph.makeAbsolute(*sym, addr);
          continue;
        }
        if (!imports)
          imports = &graph.createSection("$libcxx", llvm::orc::MemProt::Read);
        auto &target =
            graph.addAbsoluteSymbol(name, addr, graph.getPointerSize(),
                                    Linkage::Strong, Scope::Local, false);
        auto &slot = x86_64::createAnonymousPointer(graph, *imports, &target);
        graph.makeDefined(*sym, slot.getBlock(), 0, graph.getPointerSize(),
                          Linkage::Strong, Scope::Local, true);
      }
      return llvm::Error::success();
    });
  }
  llvm::Error
  notifyFailed(llvm::orc::MaterializationResponsibility &) override {
    return llvm::Error::success();
  }
  llvm::Error notifyRemovingResources(llvm::orc::JITDylib &,
                                      llvm::orc::ResourceKey) override {
    return llvm::Error::success();
  }
  void notifyTransferringResources(llvm::orc::JITDylib &,
                                   llvm::orc::ResourceKey,
                                   llvm::orc::ResourceKey) override {}
};

void prepareMinGWCell(llvm::Module &m, HMODULE libcxx) {
  for (auto &g : m.globals()) {
    if (!g.isDeclaration() ||
        !GetProcAddress(libcxx, g.getName().str().c_str()))
      continue;
    g.setDLLStorageClass(llvm::GlobalValue::DLLImportStorageClass);
    g.setDSOLocal(false);
  }

  // The worker and ORC runtime use MSVC SEH. Catch GNU C++ exceptions
  // inside the JIT, before control returns to ORC's initializer loop.
  auto *ctors = m.getGlobalVariable("llvm.global_ctors");
  if (!ctors)
    return;
  llvm::IRBuilder<> b(m.getContext());
  auto guard = m.getOrInsertFunction("fh_guard", b.getVoidTy(), b.getPtrTy());
  llvm::SmallVector<llvm::Constant *> entries;
  for (auto &entry : ctors->getInitializer()->operands()) {
    auto *item = llvm::cast<llvm::ConstantStruct>(entry.get());
    auto *wrapper = llvm::Function::Create(
        llvm::FunctionType::get(b.getVoidTy(), false),
        llvm::GlobalValue::InternalLinkage, "guarded", m);
    b.SetInsertPoint(
        llvm::BasicBlock::Create(m.getContext(), "entry", wrapper));
    b.CreateCall(guard, {item->getOperand(1)});
    b.CreateRetVoid();
    entries.push_back(llvm::ConstantStruct::get(
        item->getType(), {item->getOperand(0), wrapper, item->getOperand(2)}));
  }
  ctors->setInitializer(llvm::ConstantArray::get(
      llvm::cast<llvm::ArrayType>(ctors->getValueType()), entries));
}
} // namespace
