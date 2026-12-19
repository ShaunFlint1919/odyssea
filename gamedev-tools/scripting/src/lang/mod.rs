//! The `scr` gameplay scripting language: lexer → parser → bytecode compiler
//! → sandboxed stack VM.

pub mod ast;
pub mod bytecode;
pub mod compiler;
pub mod exec;
pub mod host;
pub mod parser;
pub mod vm;

pub use bytecode::{Module, Value};
pub use vm::{Host, Limits, NoHost, Outcome, Vm};

use crate::diag::Diagnostic;

/// Parse and compile `src`, converting every failure into diagnostics.
pub fn build(file: &str, src: &str) -> Result<(ast::Program, Module), Vec<Diagnostic>> {
    let prog = parser::parse(src)
        .map_err(|e| vec![Diagnostic::error(file, e.line, e.col, "parse", e.msg)])?;
    let m = compiler::compile(&prog).map_err(|es| {
        es.into_iter()
            .map(|e| Diagnostic::error(file, e.line, e.col, "compile", e.msg))
            .collect::<Vec<_>>()
    })?;
    Ok((prog, m))
}
