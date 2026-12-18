/// Stands for an absent node, symbol, or list in a node's fields.
pub(crate) const NONE: u32 = u32::MAX;

/// What a node is, and what its fields hold. Lists are offsets into
/// `Ast::lists`; symbols are raw `Symbol`s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `use path;` or `use path::*;`: a = path list, b = 1 for a glob.
    Use,
    /// a = name symbol, b = param list, c = body list.
    Template,
    /// `$name: Type = default`: a = name symbol, b = type node, c = default
    /// value or `NONE`.
    Param,
    /// a = name symbol or `NONE`, b = index expression or `NONE`, c = body
    /// list.
    Record,
    /// a = variable symbol, b = start expression, c = end expression, d =
    /// list of the loop's members.
    For,
    /// `path` or `path: value`: a = path list, b = value or `NONE`.
    Set,
    /// `path(target)` or `path(target): payload`: a = path list, b = target
    /// value, c = payload value or `NONE`.
    Edge,
    /// `path -> { .. }`: a = path list, b = payload value or `NONE`, c =
    /// group list.
    ScopeOut,
    /// `path <- { .. }`, as `ScopeOut`.
    ScopeIn,
    /// `!path` or `!path(target)`: a = path list, b = target value or `NONE`.
    Remove,
    /// `..path` or `..path(args)`: a = path list, b = arg list.
    Spread,
    /// a = name symbol or `NONE` for a positional argument, b = value.
    Arg,
    /// An integer literal; its text is the node's span.
    Int,
    /// A float literal; its text is the node's span.
    Float,
    /// a = 1 for `true`.
    Bool,
    /// A string literal; its text, quotes included, is the node's span.
    Str,
    /// A raw string literal, as `Str`.
    RawStr,
    /// A string with holes: a = list of `Text` and `Hole` pieces, in order.
    Format,
    /// Text of a string with holes, as written, escapes and doubled braces
    /// included; the node's span.
    Text,
    /// A hole: a = the value shown. The node's span is its spec, after the
    /// `:`; empty when there is none.
    Hole,
    /// `{ name: value, .. }`: a = field list.
    Struct,
    /// a = name symbol, b = value.
    Field,
    /// `[value, ..]`: a = item list.
    Array,
    /// A bare path: a = path list.
    Path,
    /// `path(value, ..)`: a = path list, b = item list.
    Call,
    /// `path { name: value, .. }`: a = path list, b = field list.
    Named,
    /// `name[index]`: a = name symbol, b = index expression.
    Indexed,
    /// `$name`: a = name symbol.
    ParamRef,
    /// `super`.
    Super,
    /// `-value`: a = operand.
    Neg,
    /// a = left operand, b = right operand, c = the `Op` as a number.
    Bin,
    /// `value as ty`: a = operand, b = type name symbol.
    Cast,
    /// A type path with arguments: a = path list, b = argument list.
    TyPath,
    /// `[T; N]`: a = element type, b = length node (`TyInt`).
    TyArray,
    /// `(T, ..)`: a = type list.
    TyTuple,
    /// An integer type argument or array length; its text is the span.
    TyInt,
}

/// One node of a syntax tree.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Node {
    pub(crate) kind: Kind,
    pub(crate) start: u32,
    pub(crate) end: u32,
    pub(crate) a: u32,
    pub(crate) b: u32,
    pub(crate) c: u32,
    pub(crate) d: u32,
}

/// One source's syntax tree: nodes, and the lists they refer to. A list is
/// stored as its length followed by its items.
pub(crate) struct Ast {
    pub(crate) nodes: Vec<Node>,
    pub(crate) lists: Vec<u32>,
    /// The list of the source's top-level items.
    pub(crate) items: u32,
}

impl Ast {
    #[inline]
    pub(crate) fn node(&self, id: u32) -> &Node {
        &self.nodes[id as usize]
    }

    /// The list at `offset`.
    #[inline]
    pub(crate) fn list(&self, offset: u32) -> &[u32] {
        let len = self.lists[offset as usize] as usize;
        let start = (offset as usize) + 1;
        &self.lists[start..(start + len)]
    }
}
