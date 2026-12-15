//! The text form of xecs schemas and blueprints, shared by `schema!`,
//! `blueprint!`, and files loaded at runtime: lexing, parsing, and expansion
//! to a flat list of entities.

mod expand;
mod lex;
mod parse;

use std::fmt;

pub use expand::{Entity, Entry, Flat, Lit, expand};
pub use parse::{
    Arity, Attrs, Cycles, Decl, DeclKind, Dir, EntityDef, EntityName, Expr, ExprKind, Field, File,
    For, Ident, Member, OnDelete, Op, Param, Path, RelationProps, Template, TypeArg, TypeExpr,
    Value, ValueKind, Variant, parse,
};

/// A range of bytes in the source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    #[inline]
    pub(crate) fn new(start: usize, end: usize) -> Self {
        Self {
            start: start as u32,
            end: end as u32,
        }
    }

    /// The span from the start of `self` to the end of `other`.
    #[inline]
    pub(crate) fn to(self, other: Span) -> Self {
        Self {
            start: self.start,
            end: other.end,
        }
    }

    /// The line and column, both from 1, at which the span starts in `src`.
    pub fn line_col(&self, src: &str) -> (usize, usize) {
        let before = &src[..(self.start as usize).min(src.len())];
        let line = before.matches('\n').count() + 1;
        let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
        (line, col)
    }
}

/// Lexing, parsing, or expansion failed at `span`.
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

    /// The message, prefixed with the line and column in `src`.
    pub fn render(&self, src: &str) -> String {
        let (line, col) = self.span.line_col(src);
        format!("{line}:{col}: {}", self.message)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}
