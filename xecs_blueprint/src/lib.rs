//! The blueprint compiler: record text to a flat, fully resolved
//! [`Program`]. Loops are unrolled, names and `super` resolved, scopes turned
//! into edges, spreads inlined, and overrides and removals applied, so a
//! consumer only emits or instantiates what the program holds.

mod ast;
mod format;
mod lex;
mod lower;
mod parse;
mod program;
mod symbols;

use std::fmt;

pub use program::{
    Entry, Name, NumTy, Op, Param, PathId, Piece, Program, Record, Slice, StrId, Template, Type,
    TypeArg, TypeId, Unit, Use, Value, ValueId,
};
pub use symbols::{Symbol, Symbols};

/// One source text, with the name errors give it and the module its
/// templates belong to, its path segments joined by `::` (empty for the
/// root module).
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    pub name: &'a str,
    pub module: &'a str,
    pub text: &'a str,
}

/// A range of bytes in one of the sources a program was compiled from:
/// `source` is its index, 0 for the main source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub source: u32,
    pub start: u32,
    pub end: u32,
}

impl Span {
    #[inline]
    pub(crate) fn new(source: u32, start: u32, end: u32) -> Self {
        Self { source, start, end }
    }

    /// The line and column, both from 1, at which the span starts in `text`.
    pub fn line_col(&self, text: &str) -> (usize, usize) {
        let before = &text[..(self.start as usize).min(text.len())];
        let line = before.matches('\n').count() + 1;
        let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
        (line, col)
    }
}

/// Lexing, parsing, or lowering failed at `span`.
#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub span: Span,
    pub message: String,
}

impl Error {
    pub(crate) fn new(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
        }
    }

    /// The message, prefixed with the source's name and the line and column
    /// in it. `sources` are those the program was compiled from, the main
    /// source first.
    pub fn render(&self, sources: &[Source<'_>]) -> String {
        match sources.get(self.span.source as usize) {
            Some(source) => {
                let (line, col) = self.span.line_col(source.text);
                format!("{}:{line}:{col}: {}", source.name, self.message)
            }
            None => self.message.clone(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// Compiles `main`'s records and templates, inlining spreads of templates
/// from `main` and from `extra`, whose templates only are used. `extra`'s
/// sources are numbered from 1 in spans.
pub fn compile(main: Source<'_>, extra: &[Source<'_>]) -> Result<Program, Error> {
    let mut sources = Vec::with_capacity(1 + extra.len());
    sources.push(main);
    sources.extend_from_slice(extra);

    let mut symbols = Symbols::new();
    let mut asts = Vec::with_capacity(sources.len());
    for (i, source) in sources.iter().enumerate() {
        let i = i as u32;
        let tokens = lex::lex(source.text, i, &mut symbols)?;
        asts.push(parse::parse(&tokens, source.text, i, &symbols)?);
    }
    lower::lower(&sources, &asts, symbols)
}
