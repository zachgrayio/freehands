#pragma once
#include "clang/Basic/SourceManager.h"
#include "clang/Frontend/CompilerInstance.h"
#include "clang/Interpreter/Interpreter.h"
#include "clang/Lex/Lexer.h"
#include "clang/Lex/Preprocessor.h"
#include "llvm/ADT/SmallString.h"
#include "llvm/Support/JSON.h"
#include "llvm/Support/VirtualFileSystem.h"
#include <memory>
#include <string>
#include <vector>

namespace {
// Check unsent drafts in a separate syntax-only frontend. No prelude, JIT,
// live declarations or header reads. Name lookup errors here would reject
// calls to helpers defined in earlier cells, so report only syntax errors.
class DraftErrors : public clang::DiagnosticConsumer {
  size_t length;
  bool unresolved = false;

public:
  llvm::json::Array errors;
  explicit DraftErrors(size_t size) : length(size) {}
  // Stop before an unfinished block reaches the incremental parser. The
  // REPL can wait for more input there. Lexing handles comments and strings.
  bool balanced(llvm::StringRef code, const clang::LangOptions &lang) {
    // Don't pair delimiters from different conditional or macro branches.
    if (code.contains("#if") || code.contains("#define")) return true;
    auto buffer = code.str();
    auto *start = buffer.c_str();
    clang::Lexer lexer({}, lang, start, start, start + buffer.size());
    std::vector<clang::tok::TokenKind> stack;
    clang::Token token;
    do {
      lexer.LexFromRawLexer(token);
      using namespace clang::tok;
      switch (token.getKind()) {
      case l_paren: stack.push_back(r_paren); break;
      case l_square: stack.push_back(r_square); break;
      case l_brace: stack.push_back(r_brace); break;
      case r_paren: case r_square: case r_brace:
        if (stack.empty() || stack.back() != token.getKind()) {
          size_t at = lexer.getBufferLocation() - start;
          errors.push_back(llvm::json::Object{
              {"start", at - 1}, {"end", at},
              {"message", "Unexpected closing delimiter"}});
          return false;
        }
        stack.pop_back();
        break;
      default: break;
      }
    } while (!token.is(clang::tok::eof));
    if (stack.empty()) return true;
    auto expected = clang::tok::getPunctuatorSpelling(stack.back());
    errors.push_back(llvm::json::Object{
        {"start", length}, {"end", length},
        {"message", std::string("Expected ") + expected}});
    return false;
  }
  void HandleDiagnostic(clang::DiagnosticsEngine::Level level,
                        const clang::Diagnostic &info) override {
    auto id = info.getID();
    if (level < clang::DiagnosticsEngine::Error || errors.size() >= 16) return;
    // Don't cascade parser errors from e.g. an unknown template type.
    if (id >= clang::diag::DIAG_START_SEMA) unresolved = true;
    if (unresolved || id >= clang::diag::DIAG_START_AST ||
        (id >= clang::diag::DIAG_START_DRIVER && id < clang::diag::DIAG_START_LEX)) return;
    size_t at = length;
    if (info.hasSourceManager() && info.getLocation().isValid()) {
      auto &sm = info.getSourceManager();
      auto loc = sm.getExpansionLoc(info.getLocation());
      if (loc.isValid() && sm.getBufferName(loc).starts_with("input_line_"))
        at = sm.getFileOffset(loc);
    }
    if (at > length) at = length;
    llvm::SmallString<128> text;
    info.FormatDiagnostic(text);
    errors.push_back(llvm::json::Object{
        {"start", at}, {"end", at},
        {"message", text.size() > 4096 ? "Syntax error" : text.str().str()}});
  }
};

llvm::Expected<std::unique_ptr<clang::Interpreter>> draftParser() {
  clang::IncrementalCompilerBuilder builder;
  builder.SetCompilerArgs(
      {"-std=c++20", "-nostdinc", "-fsyntax-only", "-ferror-limit=0"});
  auto compiler = builder.CreateCpp();
  if (!compiler) return compiler.takeError();
  (*compiler)->getFrontendOpts().ProgramAction = clang::frontend::ParseSyntaxOnly;
  (*compiler)->setVirtualFileSystem(
      llvm::makeIntrusiveRefCnt<llvm::vfs::InMemoryFileSystem>());
  return clang::Interpreter::create(std::move(*compiler));
}

llvm::json::Array checkDraft(clang::Interpreter &parser, llvm::StringRef code) {
  auto &ci = *parser.getCompilerInstance();
  ci.getPreprocessor().SetSuppressIncludeNotFoundError(true);
  auto *diagnostics = new DraftErrors(code.size());
  ci.getDiagnostics().setClient(diagnostics, /*ShouldOwnClient=*/true);
  if (diagnostics->balanced(code, ci.getLangOpts())) {
    auto parsed = parser.Parse(code);
    if (!parsed) llvm::consumeError(parsed.takeError());
  }
  return std::move(diagnostics->errors);
}
} // namespace
