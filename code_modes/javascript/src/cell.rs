//! Lower one cell into a strict async invocation. Each declaration layer creates
//! its own direct-eval closure so later cells see the real lexical bindings.
use freehands_code_mode::Diagnostic;
use oxc_allocator::Allocator;
use oxc_ast::ast::{Statement, VariableDeclarationKind};
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};
use std::collections::BTreeMap;

// Both the evaluator and cell must be arrows: a function wrapper would
// introduce an `arguments` object containing the generated source. The
// prelude supplies a one-shot source slot, not a shadowable lexical name.
pub const EVALUATOR: &str = "eval.layer(() => eval(eval.takeSource()))";
const PREFIX: &str = "\"use strict\"; (async () => {\n";
const RETURN: &str = ";return [await (";

pub struct Cell {
    pub names: BTreeMap<String, bool>, // name -> mutable
    pub source: String,
    insertion: usize,
}

pub fn location(url: &str, generated_line: usize, column: usize) -> Option<String> {
    let (name, coords) = url.split_once('?')?;
    name.strip_prefix("cell-")?
        .strip_suffix(".js")?
        .parse::<usize>()
        .ok()?;
    let mut coords = coords.split(':').map(|s| s.parse::<usize>().ok());
    let (insertion, start, last) = (coords.next()??, coords.next()??, coords.next()??);
    let line = generated_line.checked_sub(1)?;
    if line == 0 || line > last {
        return None;
    }
    let column = if line == insertion && column >= start.saturating_add(RETURN.len()) {
        column - RETURN.len()
    } else {
        column
    };
    Some(format!("{name}:{line}:{column}"))
}

impl Cell {
    // V8 positions count UTF-16 units in generated code. The editor uses
    // UTF-8 byte offsets in the original draft.
    pub fn offset(&self, code: &str, position: i32) -> usize {
        let mut units = position.max(0) as usize;
        let mut bytes = 0;
        for ch in self.source.chars() {
            if units < ch.len_utf16() {
                break;
            }
            units -= ch.len_utf16();
            bytes += ch.len_utf8();
        }
        let at = bytes.saturating_sub(PREFIX.len());
        let raw = if at <= self.insertion {
            at
        } else {
            at.saturating_sub(RETURN.len()).max(self.insertion)
        };
        code.floor_char_boundary(raw.min(code.len()))
    }
}

// var is function-scoped even inside a loop or block. Don't descend into
// nested functions, expressions or class static blocks.
struct Hoisted<'a>(&'a mut dyn FnMut(&str, bool));
impl<'a> Visit<'a> for Hoisted<'_> {
    fn visit_expression(&mut self, _: &oxc_ast::ast::Expression<'a>) {}
    fn visit_function_body(&mut self, _: &oxc_ast::ast::FunctionBody<'a>) {}
    fn visit_class(&mut self, _: &oxc_ast::ast::Class<'a>) {}
    fn visit_variable_declaration(&mut self, decl: &oxc_ast::ast::VariableDeclaration<'a>) {
        if decl.kind == VariableDeclarationKind::Var {
            for var in &decl.declarations {
                for id in var.id.get_binding_identifiers() {
                    (self.0)(id.name.as_str(), true);
                }
            }
        }
    }
}

pub fn parse(code: &str, number: usize) -> Result<Cell, Diagnostic> {
    let arena = Allocator::default();
    let parsed = Parser::new(&arena, code, SourceType::mjs()).parse();
    if let Some(error) = parsed.diagnostics.first() {
        let (start, end) = error
            .labels
            .first()
            .map_or((0, 0), |l| (l.offset(), l.offset() + l.len()));
        return Err(Diagnostic {
            start: start as usize,
            end: end as usize,
            message: error.to_string().chars().take(1024).collect(),
        });
    }
    if let Some(import) = parsed.module_record.dynamic_imports.first() {
        return Err(Diagnostic {
            start: import.span.start as usize,
            end: import.span.end as usize,
            message: "Dynamic imports are unavailable in the JavaScript notebook".into(),
        });
    }
    let mut names = BTreeMap::new();
    let mut add = |name: &str, mutable| {
        if names.len() <= 512 {
            names.insert(name.to_owned(), mutable);
        }
    };
    for statement in &parsed.program.body {
        match statement {
            Statement::VariableDeclaration(decl) => {
                if matches!(
                    decl.kind,
                    VariableDeclarationKind::Using | VariableDeclarationKind::AwaitUsing
                ) {
                    return Err(Diagnostic {
                        start: decl.span.start as usize,
                        end: decl.span.end as usize,
                        message: "Top-level using declarations cannot persist; use a block".into(),
                    });
                }
                for var in &decl.declarations {
                    for id in var.id.get_binding_identifiers() {
                        add(id.name.as_str(), !decl.kind.is_const());
                    }
                }
            }
            Statement::FunctionDeclaration(f) => {
                if let Some(id) = &f.id {
                    add(id.name.as_str(), true);
                }
            }
            Statement::ClassDeclaration(c) => {
                if let Some(id) = &c.id {
                    add(id.name.as_str(), true);
                }
            }
            _ => Hoisted(&mut add).visit_statement(statement),
        }
    }
    if names.len() > 512 || names.keys().any(|n| n.len() > 1024) {
        return Err(Diagnostic {
            start: 0,
            end: 0,
            message: "Maximum 512 bindings and 1024 bytes per name".into(),
        });
    }
    let result = match parsed
        .program
        .body
        .iter()
        .rev()
        .find(|s| !matches!(s, Statement::EmptyStatement(_)))
    {
        Some(Statement::ExpressionStatement(last)) => Some(last.expression.span()),
        None => parsed
            .program
            .directives
            .last()
            .map(|last| last.expression.span),
        _ => None,
    };
    let insertion = result.map_or(code.len(), |span| span.start as usize);
    let body = &code[..insertion];
    let expression = result.map_or("void 0", |span| span.source_text(code));
    // The prefix adds exactly one line. Keep the original expression on its
    // own source line so V8 stack frames map back to the cell.
    // Keep a trailing // comment from consuming the generated return.
    let newline = if result.is_none() { "\n" } else { "" };
    let mut source = format!("{PREFIX}{body}{newline}{RETURN}{expression}\n),{EVALUATOR}");
    for (name, mutable) in &names {
        source.push_str(&format!(",()=>{name}"));
        if *mutable {
            source.push_str(&format!(",function(){{{name}=arguments[0]}}"));
        }
    }
    // Encode only numeric location metadata. Drop synthetic wrapper frames
    // and compensate for the inserted return statement when reporting errors.
    let line = body.matches('\n').count() + 1;
    let col = body
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .encode_utf16()
        .count()
        + 1;
    let last = line + expression.matches('\n').count();
    source.push_str(&format!(
        "]}})()\n//# sourceURL=cell-{number}.js?{line}:{col}:{last}"
    ));
    Ok(Cell {
        names,
        source,
        insertion,
    })
}
