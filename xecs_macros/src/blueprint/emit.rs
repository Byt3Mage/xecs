use proc_macro2::{Ident, Literal, Span, TokenStream};
use quote::{format_ident, quote, quote_spanned};
use syn::{Error, Result};
use xecs_blueprint::{
    Entry, Op, PathId, Piece, Program, Symbol, Template, Type, TypeArg, TypeId, Unit, Value,
    ValueId,
};

use super::tokens::Text;

/// The records one name declares: each one's index, if any, and id.
type Named = Vec<(Option<i128>, u32)>;

/// Emits the items of a compiled blueprint: `Records` and `insert` for its
/// top-level records, if it has any, and a function per template.
pub fn items(p: &Program, text: &Text) -> Result<TokenStream> {
    let mut out = TokenStream::new();
    if !p.main.records.is_empty() {
        for t in &p.templates {
            if p.name(t.name) == "insert" {
                return Err(Error::new(
                    text.span_at(t.span.start),
                    "a template is not named `insert` in a blueprint with records, whose \
                     records `insert` creates",
                ));
            }
        }
        out.extend(main(p, text)?);
    }
    for t in &p.templates {
        out.extend(template(p, text, t)?);
    }
    Ok(out)
}

/// An identifier the generated code declares for itself, apart from the
/// blueprint's own names.
fn internal(name: &str) -> Ident {
    Ident::new(name, Span::mixed_site())
}

/// `name` as an identifier, raw when it is a keyword.
fn ident(name: &str, span: Span) -> Result<Ident> {
    if let Some(raw) = name.strip_prefix("r#") {
        return Ok(Ident::new_raw(raw, span));
    }
    if (name == "_") || syn::parse_str::<Ident>(name).is_ok() {
        if name == "_" {
            return Err(Error::new(span, "`_` cannot be used as a name here"));
        }
        return Ok(Ident::new(name, span));
    }
    if matches!(name, "self" | "Self" | "super" | "crate") {
        return Ok(Ident::new(name, span));
    }
    Ok(Ident::new_raw(name, span))
}

/// `Records` and `insert` for the top-level records.
fn main(p: &Program, text: &Text) -> Result<TokenStream> {
    let unit = &p.main;
    let mut e = Emitter::new(p, text, Vec::new());
    let body = e.body(unit)?;
    let ids = internal("__ids");

    // One field per name: an id, or an array of the ids indexed 0..N.
    let mut names: Vec<(Symbol, Named)> = Vec::new();
    for &(name, id) in &unit.names {
        match names.iter_mut().find(|(s, _)| *s == name.symbol) {
            Some((_, list)) => list.push((name.index, id)),
            None => names.push((name.symbol, vec![(name.index, id)])),
        }
    }
    let mut fields = Vec::new();
    let mut values = Vec::new();
    for (symbol, mut list) in names {
        let first = unit.records[list[0].1 as usize].span;
        let span = text.span_at(first.start);
        let name = p.name(symbol);
        let field = ident(name, span)?;
        let docs = match text.docs_at(first.start) {
            [] => vec![format!(" The record named `{name}`.")],
            docs => docs.to_vec(),
        };
        let plain = list.iter().filter(|(index, _)| index.is_none()).count();
        if plain > 0 && plain < list.len() {
            return Err(Error::new(
                span,
                format!("`{name}` names records both with and without an index"),
            ));
        }
        if plain == 1 {
            let id = list[0].1 as usize;
            fields.push(quote!(#(#[doc = #docs])* pub #field: ::xecs::Id));
            values.push(quote!(#field: #ids[#id]));
            continue;
        }
        list.sort_by_key(|(index, _)| *index);
        let contiguous = list
            .iter()
            .enumerate()
            .all(|(i, (index, _))| *index == Some(i as i128));
        if !contiguous {
            let indices: Vec<String> = list
                .iter()
                .map(|(index, _)| index.expect("checked above").to_string())
                .collect();
            return Err(Error::new(
                span,
                format!(
                    "`{name}` is indexed by {}; a name in `Records` is indexed 0, 1, 2, and on, \
                     without gaps",
                    indices.join(", ")
                ),
            ));
        }
        let len = list.len();
        let elems = list.iter().map(|&(_, id)| {
            let id = id as usize;
            quote!(#ids[#id])
        });
        fields.push(quote!(#(#[doc = #docs])* pub #field: [::xecs::Id; #len]));
        values.push(quote!(#field: [#(#elems),*]));
    }

    let db = internal("db");
    Ok(quote! {
        /// The named records [`insert`] creates, by their names in the
        /// blueprint.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub struct Records {
            #(#fields,)*
        }

        /// Creates the blueprint's top-level records and returns the named
        /// ones.
        #[allow(unused_parens, clippy::all)]
        pub fn insert(
            #db: &mut ::xecs::Database,
        ) -> ::core::result::Result<Records, ::xecs::BlueprintError> {
            #body
            ::core::result::Result::Ok(Records { #(#values,)* })
        }
    })
}

/// The function creating a record from the template `t`.
fn template(p: &Program, text: &Text, t: &Template) -> Result<TokenStream> {
    let span = text.span_at(t.span.start);
    let name = ident(p.name(t.name), span)?;
    let mut params = Vec::new();
    let mut args = Vec::new();
    for param in &t.params {
        let span = text.span_at(param.span.start);
        let id = ident(p.name(param.name), span)?;
        let ty = ty(p, param.ty, span)?;
        args.push(quote!(#id: #ty));
        params.push(id);
    }
    let mut e = Emitter::new(p, text, params);
    let body = e.body(&t.unit)?;
    let ids = internal("__ids");
    let db = internal("db");

    let docs = text.docs_at(t.span.start);
    let docs = if docs.is_empty() {
        let line = format!(
            " Creates a record from the template `{}` and returns its id.",
            p.name(t.name)
        );
        quote!(#[doc = #line])
    } else {
        quote!(#(#[doc = #docs])*)
    };
    Ok(quote! {
        #docs
        #[allow(unused_parens, clippy::all)]
        pub fn #name(
            #db: &mut ::xecs::Database,
            #(#args),*
        ) -> ::core::result::Result<::xecs::Id, ::xecs::BlueprintError> {
            #body
            ::core::result::Result::Ok(#ids[0])
        }
    })
}

/// A template parameter's type, as written.
fn ty(p: &Program, t: TypeId, span: Span) -> Result<TokenStream> {
    Ok(match p.ty(t) {
        Type::Path(path, args) => {
            let path = path_tokens(p, path, span)?;
            let args = p.type_args(args);
            if args.is_empty() {
                path
            } else {
                let args = args
                    .iter()
                    .map(|a| match *a {
                        TypeArg::Type(t) => ty(p, t, span),
                        TypeArg::Int(n) => {
                            let mut lit = Literal::u64_unsuffixed(n);
                            lit.set_span(span);
                            Ok(quote!(#lit))
                        }
                    })
                    .collect::<Result<Vec<_>>>()?;
                quote!(#path<#(#args),*>)
            }
        }
        Type::Array(elem, len) => {
            let elem = ty(p, elem, span)?;
            let mut lit = Literal::u64_unsuffixed(len);
            lit.set_span(span);
            quote!([#elem; #lit])
        }
        Type::Tuple(list) => {
            let list = p
                .type_list(list)
                .iter()
                .map(|&t| ty(p, t, span))
                .collect::<Result<Vec<_>>>()?;
            quote!((#(#list,)*))
        }
    })
}

/// `path` as a Rust path.
fn path_tokens(p: &Program, path: PathId, span: Span) -> Result<TokenStream> {
    let segments = p
        .path(path)
        .iter()
        .map(|&s| ident(p.name(s), span))
        .collect::<Result<Vec<_>>>()?;
    Ok(quote!(#(#segments)::*))
}

/// Builds the body creating one unit's records.
struct Emitter<'a> {
    p: &'a Program,
    text: &'a Text,
    /// The function's parameters, by position.
    params: Vec<Ident>,
    /// Statements run before any id is reserved: texts formatted from
    /// parameters.
    hoisted: Vec<TokenStream>,
}

impl<'a> Emitter<'a> {
    fn new(p: &'a Program, text: &'a Text, params: Vec<Ident>) -> Self {
        Self {
            p,
            text,
            params,
            hoisted: Vec::new(),
        }
    }

    fn span(&self, offset: u32) -> Span {
        self.text.span_at(offset)
    }

    /// The statements creating `unit`'s records: checking the parameters
    /// that edges target, formatting texts from parameters, reserving every
    /// id, placing the records with components a group at a time, putting
    /// table rows, then relating edges in record order.
    fn body(&mut self, unit: &Unit) -> Result<TokenStream> {
        let db = internal("db");
        let reserved = internal("__r");
        let ids = internal("__ids");
        let n = unit.records.len();

        // Parameters an edge targets are checked to be alive first.
        let mut checked: Vec<u32> = Vec::new();
        for entry in &unit.entries {
            if let Entry::Edge { target, .. } = *entry
                && let Value::Param(i) = self.p.value(target)
                && !checked.contains(&i)
            {
                checked.push(i);
            }
        }
        let checks = checked.iter().map(|&i| {
            let param = &self.params[i as usize];
            quote! {
                if !#db.is_alive(#param) {
                    return ::core::result::Result::Err(
                        ::xecs::BlueprintError::NotAlive(::xecs::NotAlive(#param)),
                    );
                }
            }
        });
        let checks: Vec<TokenStream> = checks.collect();

        // Records with the same component and table paths form a group.
        let mut groups: Vec<(Vec<PathId>, Vec<u32>)> = Vec::new();
        for record in 0..(n as u32) {
            let mut key: Vec<PathId> = unit
                .entries(record)
                .iter()
                .filter_map(|e| match *e {
                    Entry::Set { path, .. } => Some(path),
                    Entry::Edge { .. } => None,
                })
                .collect();
            if key.is_empty() {
                continue;
            }
            key.sort_by_key(|path| self.p.path_text(*path));
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some((_, records)) => records.push(record),
                None => groups.push((key, vec![record])),
            }
        }

        let mut arrays = Vec::new();
        let mut places = Vec::new();
        let mut puts = Vec::new();
        for (g, (key, records)) in groups.iter().enumerate() {
            let values = format_ident!("__g{}", g, span = Span::mixed_site());
            let first = records[0];
            let paths = key
                .iter()
                .map(|&path| {
                    let span = unit
                        .entries(first)
                        .iter()
                        .find_map(|e| match *e {
                            Entry::Set { path: p, span, .. } if p == path => Some(span),
                            _ => None,
                        })
                        .expect("every record of a group sets every path of its key");
                    path_tokens(self.p, path, self.span(span.start))
                })
                .collect::<Result<Vec<_>>>()?;

            let mut rows = Vec::new();
            for &record in records {
                let mut row = Vec::new();
                for (&path, path_tokens) in key.iter().zip(&paths) {
                    let (value, span) = unit
                        .entries(record)
                        .iter()
                        .find_map(|e| match *e {
                            Entry::Set {
                                path: p,
                                value,
                                span,
                            } if p == path => Some((value, span)),
                            _ => None,
                        })
                        .expect("every record of a group sets every path of its key");
                    row.push(self.entry(path_tokens, path, value, span)?);
                }
                rows.push(quote!((#(#row,)*)));
            }
            arrays.push(quote! {
                let #values = [#(#rows),*];
            });

            let slots: Vec<usize> = records.iter().map(|&r| r as usize).collect();
            let m = key.len();
            let fields: Vec<Literal> = (0..m).map(Literal::usize_unsuffixed).collect();
            let v = internal("__v");
            let w = internal("__w");
            let record_span = self.span(unit.records[first as usize].span.start);
            places.push(quote_spanned! {record_span=>
                {
                    const __N: usize = 0 #(+ (<#paths as ::xecs::Item>::COMPONENT.is_some() as usize))*;
                    const __KEYS: [&'static ::xecs::ComponentKey; __N] =
                        ::xecs::__select_keys::<#m, __N>([#(<#paths as ::xecs::Item>::COMPONENT),*]);
                    const _: () = {
                        if let ::core::option::Option::Some(path) =
                            ::xecs::ComponentKey::find_repeated(&__KEYS)
                        {
                            ::core::panic!("{}", path);
                        }
                    };
                    static __SLOT: ::xecs::KeySlot = ::xecs::KeySlot::new();
                    static __SET: ::xecs::SetKey = ::xecs::SetKey::new(&__SLOT, &__KEYS);
                    #[::xecs::__linkme::distributed_slice(::xecs::SET_KEYS)]
                    #[linkme(crate = ::xecs::__linkme)]
                    static __ENTRY: &'static ::xecs::SetKey = &__SET;
                    if __N != 0 {
                        // SAFETY: `__SET` holds the components among the
                        // paths, in order, and the writer writes each of them
                        // in that order with `RowWriter::component`.
                        unsafe {
                            #reserved.__place(__SET.id(), [#(#slots),*], &#values, |#v, #w| {
                                #(<#paths as ::xecs::Item>::write(&#v.#fields, #w);)*
                            });
                        }
                    }
                }
            });
            puts.push(quote! {
                for (__slot, #v) in [#(#slots),*].into_iter().zip(&#values) {
                    #(<#paths as ::xecs::Item>::put(#db, #ids[__slot], &#v.#fields);)*
                }
            });
        }

        let mut edges = Vec::new();
        for record in 0..(n as u32) {
            for entry in unit.entries(record) {
                let Entry::Edge {
                    rel,
                    target,
                    payload,
                    span,
                } = *entry
                else {
                    continue;
                };
                let s = self.span(span.start);
                let rel_tokens = path_tokens(self.p, rel, s)?;
                let target_tokens = self.value(target, false)?;
                let described =
                    format!("{}({})", self.p.path_text(rel), self.describe(unit, target));
                let src = record as usize;
                let call = match payload {
                    None => quote_spanned! {s=>
                        #db.relate::<#rel_tokens>(#ids[#src], #target_tokens)
                    },
                    Some(payload) => {
                        let value = self.value(payload, true)?;
                        let bound = internal("__value");
                        quote_spanned! {s=>
                            #db.relate_with::<#rel_tokens>(#ids[#src], #target_tokens, {
                                type __T = <#rel_tokens as ::xecs::Relation>::Payload;
                                let #bound: __T = #value;
                                #bound
                            })
                        }
                    }
                };
                edges.push(quote! {
                    #call.map_err(|e| ::xecs::BlueprintError::__relate(e, #described))?;
                });
            }
        }

        let hoisted = &self.hoisted;
        let mutable = if places.is_empty() {
            quote!()
        } else {
            quote!(mut)
        };
        Ok(quote! {
            #(#checks)*
            #(#hoisted)*
            let #mutable #reserved = #db.reserve::<#n>()?;
            #[allow(unused_variables)]
            let #ids: [::xecs::Id; #n] = *#reserved.ids();
            #(#arrays)*
            #(#places)*
            #reserved.finish();
            #(#puts)*
            #(#edges)*
        })
    }

    /// How an error names `target`, an edge's target.
    fn describe(&self, unit: &Unit, target: ValueId) -> String {
        match self.p.value(target) {
            Value::Record(r) => match unit.records[r as usize].name {
                Some(name) => match name.index {
                    Some(i) => format!("{}[{i}]", self.p.name(name.symbol)),
                    None => self.p.name(name.symbol).to_string(),
                },
                None => "an unnamed record".to_string(),
            },
            Value::Param(i) => format!("${}", self.params[i as usize]),
            _ => unreachable!("an edge targets a record or a parameter"),
        }
    }

    /// The value of the entry setting `path`: `value`, typed as the item's
    /// value, or the item's bare value.
    fn entry(
        &mut self,
        path_tokens: &TokenStream,
        path: PathId,
        value: Option<ValueId>,
        span: xecs_blueprint::Span,
    ) -> Result<TokenStream> {
        let s = self.span(span.start);
        Ok(match value {
            Some(value) => {
                let value = self.value(value, true)?;
                let bound = internal("__value");
                quote_spanned! {s=>
                    {
                        type __T = <#path_tokens as ::xecs::Item>::Value;
                        let #bound: __T = #value;
                        #bound
                    }
                }
            }
            None => {
                let message = format!(
                    "`{}` is written without a value, but it is not a tag, a field-less table, \
                     or declared with `#[default]`",
                    self.p.path_text(path)
                );
                quote_spanned! {s=>
                    {
                        const {
                            ::core::assert!(<#path_tokens as ::xecs::Item>::BARE, #message);
                        }
                        <#path_tokens as ::xecs::Item>::bare()
                    }
                }
            }
        })
    }

    /// `v` as an expression. At the top of a value (`top`), its type is
    /// `__T`: a struct without a path is a `__T`, and a single-segment
    /// path, call, or struct names a variant of `__T`.
    fn value(&mut self, v: ValueId, top: bool) -> Result<TokenStream> {
        let span = self.p.value_span(v);
        let s = self.span(span.start);
        let alias = Ident::new("__T", s.resolved_at(Span::mixed_site()));
        Ok(match self.p.value(v) {
            Value::Int(t) | Value::Float(t) => {
                let lit: Literal = self
                    .p
                    .str(t)
                    .parse()
                    .map_err(|_| Error::new(s, "a number Rust does not accept"))?;
                let mut lit = lit;
                lit.set_span(s);
                quote!(#lit)
            }
            Value::Bool(b) => {
                let b = Ident::new(if b { "true" } else { "false" }, s);
                quote!(#b)
            }
            Value::Str(t) => {
                let mut lit = Literal::string(self.p.str(t));
                lit.set_span(s);
                quote_spanned! {s=> const { ::xecs::Str::lit(#lit) } }
            }
            Value::Format(pieces) => self.format(v, pieces)?,
            Value::Struct(fields) => {
                if !top {
                    return Err(Error::new(
                        s,
                        "a struct value inside another value is written with its type's path",
                    ));
                }
                let fields = self.fields(fields)?;
                quote_spanned! {s=> #alias { #(#fields),* } }
            }
            Value::Array(items) => {
                let items = self.items(items)?;
                quote_spanned! {s=> [#(#items),*] }
            }
            Value::Path(path) => self.named(path, top, s, &alias)?,
            Value::Tuple(path, items) => {
                let path = self.named(path, top, s, &alias)?;
                let items = self.items(items)?;
                quote_spanned! {s=> #path(#(#items),*) }
            }
            Value::Named(path, fields) => {
                let path = self.named(path, top, s, &alias)?;
                let fields = self.fields(fields)?;
                quote_spanned! {s=> #path { #(#fields),* } }
            }
            Value::Record(r) => {
                let ids = internal("__ids");
                let r = r as usize;
                quote_spanned! {s=> #ids[#r] }
            }
            Value::Param(i) => {
                let param = &self.params[i as usize];
                quote!(#param)
            }
            Value::Neg(a) => {
                let a = self.value(a, false)?;
                quote_spanned! {s=> (-#a) }
            }
            Value::Bin(op, a, b) => {
                let a = self.value(a, false)?;
                let b = self.value(b, false)?;
                let op = match op {
                    Op::Add => quote_spanned!(s=> +),
                    Op::Sub => quote_spanned!(s=> -),
                    Op::Mul => quote_spanned!(s=> *),
                    Op::Div => quote_spanned!(s=> /),
                    Op::Rem => quote_spanned!(s=> %),
                };
                quote_spanned! {s=> (#a #op #b) }
            }
            Value::Cast(a, ty) => {
                let a = self.value(a, false)?;
                let ty = Ident::new(ty.name(), s);
                quote_spanned! {s=> (#a as #ty) }
            }
        })
    }

    /// The path of a variant, struct, or constant: a variant of `__T` when
    /// it is a single segment at the top of a value.
    fn named(&self, path: PathId, top: bool, s: Span, alias: &Ident) -> Result<TokenStream> {
        let segments = self.p.path(path);
        if top && segments.len() == 1 {
            let name = ident(self.p.name(segments[0]), s)?;
            return Ok(quote_spanned! {s=> #alias::#name });
        }
        path_tokens(self.p, path, s)
    }

    fn fields(&mut self, fields: xecs_blueprint::Slice) -> Result<Vec<TokenStream>> {
        let fields: Vec<(Symbol, ValueId)> = self.p.fields(fields).to_vec();
        fields
            .into_iter()
            .map(|(name, value)| {
                let span = self.span(self.p.value_span(value).start);
                let name = ident(self.p.name(name), span)?;
                let value = self.value(value, false)?;
                Ok(quote!(#name: #value))
            })
            .collect()
    }

    fn items(&mut self, items: xecs_blueprint::Slice) -> Result<Vec<TokenStream>> {
        let items: Vec<ValueId> = self.p.items(items).to_vec();
        items.into_iter().map(|v| self.value(v, false)).collect()
    }

    /// A text with holes showing parameters: formatted with `format_str!`
    /// before any id is reserved, into a variable the value names.
    fn format(&mut self, v: ValueId, pieces: xecs_blueprint::Slice) -> Result<TokenStream> {
        let span = self.p.value_span(v);
        let s = self.span(span.start);
        let mut fmt = String::new();
        let mut args = Vec::new();
        for piece in self.p.pieces(pieces) {
            match *piece {
                Piece::Text(t) => {
                    let t = self.p.str(t);
                    if t.contains('\0') {
                        return Err(Error::new(s, "a blueprint's text cannot hold a NUL"));
                    }
                    fmt.push_str(&t.replace('{', "{{").replace('}', "}}"));
                }
                Piece::Hole { value, spec } => {
                    let spec = self.p.str(spec);
                    if spec.is_empty() {
                        fmt.push_str("{}");
                    } else {
                        fmt.push_str(&format!("{{:{spec}}}"));
                    }
                    args.push(self.value(value, false)?);
                }
            }
        }
        let var = format_ident!("__s{}", self.hoisted.len(), span = Span::mixed_site());
        let written = self.text.slice(span.start, span.end).to_string();
        let mut fmt = Literal::string(&fmt);
        fmt.set_span(s);
        self.hoisted.push(quote_spanned! {s=>
            let #var = ::xecs::format_str!(#fmt, #(#args),*)
                .map_err(|e| ::xecs::BlueprintError::__text(e, #written))?;
        });
        Ok(quote!(#var))
    }
}
