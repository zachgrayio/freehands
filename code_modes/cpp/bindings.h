#pragma once
#include "clang/AST/ASTContext.h"
#include "clang/AST/DeclCXX.h"
#include "clang/AST/DeclTemplate.h"
#include "clang/Basic/SourceManager.h"
#include "clang/Frontend/CompilerInstance.h"
#include "clang/Interpreter/Interpreter.h"
#include "llvm/ADT/StringMap.h"
#include "llvm/Support/JSON.h"
#include <list>
#include <string>

namespace {
// The incremental parser creates a separate translation unit for each cell.
// Copy declaration metadata only; never read JIT memory or invoke user code.
class Bindings {
  struct Entry {
    std::string group, name, detail;
  };
  // Stable iterators keep replacement and oldest-name eviction constant time.
  std::list<Entry> entries;
  llvm::StringMap<std::list<Entry>::iterator> byName;

public:
  void record(clang::Interpreter &interp) {
    auto &context = interp.getCompilerInstance()->getASTContext();
    auto &sources = context.getSourceManager();
    // IncrementalParser calls addTranslationUnitDecl() for each input. Walk
    // just this PTU's lexical declarations, never the redeclaration chain.
    auto *unit = context.getTranslationUnitDecl();
    for (auto *decl : unit->decls()) {
      auto *named = llvm::dyn_cast<clang::NamedDecl>(decl);
      if (!named || named->isImplicit() || named->isInvalidDecl() ||
          !named->getIdentifier() || !named->getDeclContext()->isTranslationUnit())
        continue;
      // Skip headers, even non-system ones. The prelude has its own TU.
      auto loc = sources.getExpansionLoc(named->getLocation());
      if (loc.isInvalid() || !sources.getBufferName(loc).starts_with("input_line_"))
        continue;
      auto name = named->getNameAsString();
      if (name.empty() || name.size() > 512) continue;
      if (auto *templ = llvm::dyn_cast<clang::TemplateDecl>(named))
        named = templ->getTemplatedDecl();
      if (!named) continue;
      std::string group, detail;
      if (auto *value = llvm::dyn_cast<clang::ValueDecl>(named)) {
        auto type = value->getType();
        if (type.isNull()) continue;
        auto *record = type->getAsCXXRecordDecl();
        if (record && record->isLambda()) {
          group = "Functions";
          detail = "lambda";
        } else {
          group = llvm::isa<clang::FunctionDecl>(value) ? "Functions" : "Values";
          detail = type.getAsString(context.getPrintingPolicy());
        }
      } else if (llvm::isa<clang::TypeDecl>(named)) {
        group = "Types";
      } else if (llvm::isa<clang::NamespaceDecl>(named)) {
        group = "Modules";
      } else continue;
      if (detail.size() > 256) detail.clear();
      auto [it, inserted] = byName.try_emplace(name);
      if (!inserted) entries.erase(it->second);
      it->second = entries.insert(entries.end(),
          {std::move(group), std::move(name), std::move(detail)});
      if (entries.size() > 512) {
        byName.erase(entries.front().name);
        entries.pop_front();
      }
    }
  }

  llvm::json::Array snapshot() const {
    llvm::json::Array result;
    for (const auto &e : entries)
      result.push_back(llvm::json::Array{e.group, e.name, e.detail});
    return result;
  }
};
} // namespace
