//! The `schema!` grammar. Each error it reports fails compilation at the
//! tokens at fault:
//!
//! A block begins with its one namespace:
//!
//! ```compile_fail
//! xecs::schema! { component Health: f32; }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::a; namespace doc::b; }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace ::doc::lead; }
//! ```
//!
//! Items are components, tables, relations, and bindings:
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::kind; struct Health; }
//! ```
//!
//! A relation's properties are known, valid, and given once:
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::prop; relation Holds { order: levels } }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::value; relation Holds { targets: some } }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::twice; relation Holds { targets: one, targets: many } }
//! ```
//!
//! `symmetric` sets both arities and allows cycles:
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::sym_arity; relation Friends { symmetric: many, targets: many } }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::sym_cycles; relation Friends { symmetric: many, cycles: forbidden } }
//! ```
//!
//! A component with its own fields has at least one:
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::empty_fields; component Color {} }
//! ```
//!
//! `hierarchy` sets one target per source and forbidden cycles, takes no
//! value, and excludes `symmetric`:
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::hier_targets; relation ChildOf { hierarchy, targets: many } }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::hier_cycles; relation ChildOf { hierarchy, cycles: allowed } }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::hier_symmetric; relation ChildOf { hierarchy, symmetric: one } }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::hier_value; relation ChildOf { hierarchy: true } }
//! ```
//!
//! `#[rows]` and `#[default]` are given once, `#[rows]` only on a table with
//! fields, and `#[alias]` and `#[default]` not on a binding:
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::rows_twice; #[rows] #[rows] table Slot { at: u32 } }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::default_twice; #[default] #[default] component Health: f32; }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::rows_component; #[rows] component Health: f32; }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::rows_relation; #[rows] relation Holds {} }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::rows_unit; #[rows] table Audited; }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::alias_binding; #[alias(doc::Old)] type Pair = (u32, u32) { 0: u32, 1: u32 }; }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::default_binding; #[default] type Pair = (u32, u32) { 0: u32, 1: u32 }; }
//! ```
//!
//! Fields take only `#[alias(...)]` and doc comments:
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::table_attr; table Slot { #[inline] at: u32 } }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::component_attr; component Color { #[inline] r: u8 } }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::binding_attr; type Pair = (u32, u32) { #[inline] 0: u32, 1: u32 }; }
//! ```
//!
//! A column table's fields do not take the names of its view's methods, and
//! no field takes a name starting with `__xecs_`:
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::method; table Slot { len: u32 } }
//! ```
//!
//! ```compile_fail
//! xecs::schema! { namespace doc::reserved; #[rows] table Slot { __xecs_index: u32 } }
//! ```

use proc_macro2::Span;
use syn::{
    Attribute, Error, Ident, Member, Meta, Path, Result, Token, Type, Visibility, braced,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
    spanned::Spanned,
};

use super::{
    Arity, Binding, BindingField, Component, ComponentData, Cycles, Header, Item, Layout, OnDelete,
    Relation, Schema, Table, TableBody, TableField,
};

mod kw {
    syn::custom_keyword!(namespace);
    syn::custom_keyword!(component);
    syn::custom_keyword!(table);
    syn::custom_keyword!(relation);
}

/// The methods of a column table's view, which its fields cannot be named.
const VIEW_METHODS: [&str; 6] = ["len", "is_empty", "ids", "find", "row", "iter"];

/// The prefix of the names generated views keep to themselves.
const RESERVED: &str = "__xecs_";

const ROWS: &str = "xecs: `#[rows]` applies to tables with fields";

const PROPERTIES: &str = "xecs: a relation's properties are `targets: one | many`, `sources: one | many`, `symmetric: one | many`, `hierarchy`, `cycles: allowed | forbidden`, `on_target_delete: remove | delete`, and `payload: DataType`";

impl Parse for Schema {
    fn parse(input: ParseStream) -> Result<Self> {
        if !input.peek(kw::namespace) {
            return Err(input.error("xecs: a `schema!` block begins with `namespace name::space;`"));
        }
        input.parse::<kw::namespace>()?;
        if input.peek(Token![::]) {
            return Err(input.error(
                "xecs: a namespace is a path such as `name::space`, without a leading `::`",
            ));
        }
        let segments = Punctuated::<Ident, Token![::]>::parse_separated_nonempty(input)?;
        input.parse::<Token![;]>()?;
        let namespace = join(segments.iter());

        let mut items = Vec::new();
        while !input.is_empty() {
            items.push(item(input)?);
        }
        Ok(Self { namespace, items })
    }
}

/// `idents` joined with `::`.
fn join<'a>(idents: impl Iterator<Item = &'a Ident>) -> String {
    idents.map(Ident::to_string).collect::<Vec<_>>().join("::")
}

/// The attributes `schema!` reads on an item, and the rest, kept for the
/// item's struct.
struct ItemAttrs {
    attrs: Vec<Attribute>,
    aliases: Vec<String>,
    /// The first `#[alias(...)]`, if any.
    alias: Option<Span>,
    default: Option<Span>,
    rows: Option<Span>,
}

fn item_attrs(input: ParseStream) -> Result<ItemAttrs> {
    let mut out = ItemAttrs {
        attrs: Vec::new(),
        aliases: Vec::new(),
        alias: None,
        default: None,
        rows: None,
    };
    for attr in Attribute::parse_outer(input)? {
        if attr.path().is_ident("alias") {
            let path = match &attr.meta {
                Meta::List(_) => attr.parse_args_with(Path::parse_mod_style).ok(),
                _ => None,
            };
            let Some(path) = path.filter(|p| p.leading_colon.is_none()) else {
                return Err(Error::new(
                    attr.span(),
                    "xecs: `#[alias(...)]` takes one name, such as `#[alias(old::Name)]`",
                ));
            };
            out.alias.get_or_insert(attr.span());
            out.aliases
                .push(join(path.segments.iter().map(|s| &s.ident)));
        } else if attr.path().is_ident("default") {
            flag(&attr, &mut out.default, "default")?;
        } else if attr.path().is_ident("rows") {
            flag(&attr, &mut out.rows, "rows")?;
        } else {
            out.attrs.push(attr);
        }
    }
    Ok(out)
}

/// Records the argument-less attribute `#[name]` in `slot`, once.
fn flag(attr: &Attribute, slot: &mut Option<Span>, name: &str) -> Result<()> {
    if !matches!(attr.meta, Meta::Path(_)) {
        return Err(Error::new(
            attr.span(),
            format!("xecs: `#[{name}]` takes no arguments"),
        ));
    }
    if slot.is_some() {
        return Err(Error::new(
            attr.span(),
            format!("xecs: `#[{name}]` is given more than once"),
        ));
    }
    *slot = Some(attr.span());
    Ok(())
}

fn item(input: ParseStream) -> Result<Item> {
    let attrs = item_attrs(input)?;
    let vis: Visibility = input.parse()?;
    if input.peek(kw::component) {
        component(input, attrs, vis).map(Item::Component)
    } else if input.peek(kw::table) {
        table(input, attrs, vis).map(Item::Table)
    } else if input.peek(kw::relation) {
        relation(input, attrs, vis).map(Item::Relation)
    } else if input.peek(Token![type]) {
        binding(input, attrs, vis).map(Item::Binding)
    } else if input.peek(kw::namespace) {
        Err(input.error("xecs: a `schema!` block has one namespace"))
    } else {
        Err(input.error("xecs: expected a `component`, `table`, `relation`, or `type` declaration"))
    }
}

fn header(attrs: ItemAttrs, vis: Visibility, name: Ident) -> Header {
    Header {
        attrs: attrs.attrs,
        aliases: attrs.aliases,
        default: attrs.default.is_some(),
        vis,
        name,
    }
}

/// Fails at `#[rows]` if given: only a table with fields takes it.
fn no_rows(attrs: &ItemAttrs) -> Result<()> {
    match attrs.rows {
        Some(span) => Err(Error::new(span, ROWS)),
        None => Ok(()),
    }
}

fn component(input: ParseStream, attrs: ItemAttrs, vis: Visibility) -> Result<Component> {
    input.parse::<kw::component>()?;
    no_rows(&attrs)?;
    let name: Ident = input.parse()?;
    let data = if input.peek(Token![:]) {
        input.parse::<Token![:]>()?;
        let ty: Type = input.parse()?;
        input.parse::<Token![;]>()?;
        ComponentData::Type(ty)
    } else if input.peek(syn::token::Brace) {
        let content;
        let braces = braced!(content in input);
        let fields = Punctuated::<TableField, Token![,]>::parse_terminated(&content)?;
        if fields.is_empty() {
            return Err(Error::new(
                braces.span.join(),
                "xecs: a component without fields is a tag: write `component Name;`",
            ));
        }
        ComponentData::Fields(fields.into_iter().collect())
    } else {
        input.parse::<Token![;]>()?;
        ComponentData::Tag
    };
    Ok(Component {
        header: header(attrs, vis, name),
        data,
    })
}

fn table(input: ParseStream, attrs: ItemAttrs, vis: Visibility) -> Result<Table> {
    input.parse::<kw::table>()?;
    let name: Ident = input.parse()?;
    let body = if input.peek(Token![;]) {
        input.parse::<Token![;]>()?;
        TableBody::Unit
    } else {
        let content;
        braced!(content in input);
        let fields = Punctuated::<TableField, Token![,]>::parse_terminated(&content)?;
        TableBody::Fields(fields.into_iter().collect())
    };

    let fields = match &body {
        TableBody::Unit => &[][..],
        TableBody::Fields(fields) => &fields[..],
    };
    let layout = match attrs.rows {
        Some(span) if fields.is_empty() => return Err(Error::new(span, ROWS)),
        Some(_) => Layout::Rows,
        None => Layout::Columns,
    };
    for field in fields {
        let field_name = field.name.to_string();
        if field_name.starts_with(RESERVED) {
            return Err(Error::new(
                field.name.span(),
                format!("xecs: names starting with `{RESERVED}` are reserved"),
            ));
        }
        if (layout == Layout::Columns) && VIEW_METHODS.contains(&field_name.as_str()) {
            return Err(Error::new(
                field.name.span(),
                format!(
                    "xecs: a column table's field cannot be named `{field_name}`, a method of its view"
                ),
            ));
        }
    }

    Ok(Table {
        header: header(attrs, vis, name),
        layout,
        body,
    })
}

impl Parse for TableField {
    fn parse(input: ParseStream) -> Result<Self> {
        let mut docs = Vec::new();
        let mut aliases = Vec::new();
        for attr in Attribute::parse_outer(input)? {
            if attr.path().is_ident("alias") {
                aliases.push(field_alias(&attr)?);
            } else if attr.path().is_ident("doc") {
                docs.push(attr);
            } else {
                return Err(field_attr_error(&attr));
            }
        }
        let name: Ident = input.parse()?;
        input.parse::<Token![:]>()?;
        let ty: Type = input.parse()?;
        Ok(Self {
            docs,
            aliases,
            name,
            ty,
        })
    }
}

/// The name a field's `#[alias(name)]` gives.
fn field_alias(attr: &Attribute) -> Result<Ident> {
    let alias = match &attr.meta {
        Meta::List(_) => attr.parse_args::<Ident>().ok(),
        _ => None,
    };
    alias.ok_or_else(|| {
        Error::new(
            attr.span(),
            "xecs: a field's `#[alias(...)]` takes one name, such as `#[alias(old_name)]`",
        )
    })
}

fn field_attr_error(attr: &Attribute) -> Error {
    Error::new(
        attr.span(),
        "xecs: a field takes only `#[alias(old_name)]` and doc comments",
    )
}

/// A relation property's value, with the span of its key.
type Prop<T> = Option<(T, Span)>;

/// Records `value` for the property `key`, once.
fn set<T>(slot: &mut Prop<T>, value: T, key: &Ident) -> Result<()> {
    if slot.is_some() {
        return Err(Error::new(
            key.span(),
            format!("xecs: `{key}` is given more than once"),
        ));
    }
    *slot = Some((value, key.span()));
    Ok(())
}

/// Parses one of the words in `words`, returning its value.
fn word<T: Copy>(input: ParseStream, words: [(&str, T); 2]) -> Result<T> {
    let value: Ident = input.parse()?;
    words
        .iter()
        .find(|(w, _)| value == w)
        .map(|&(_, v)| v)
        .ok_or_else(|| {
            Error::new(
                value.span(),
                format!("xecs: expected `{}` or `{}`", words[0].0, words[1].0),
            )
        })
}

fn relation(input: ParseStream, attrs: ItemAttrs, vis: Visibility) -> Result<Relation> {
    input.parse::<kw::relation>()?;
    no_rows(&attrs)?;
    let name: Ident = input.parse()?;
    let content;
    braced!(content in input);

    const ARITY: [(&str, Arity); 2] = [("one", Arity::One), ("many", Arity::Many)];
    let mut targets: Prop<Arity> = None;
    let mut sources: Prop<Arity> = None;
    let mut symmetric: Prop<Arity> = None;
    let mut cycles: Prop<Cycles> = None;
    let mut on_target_delete: Prop<OnDelete> = None;
    let mut payload: Prop<Type> = None;
    let mut hierarchy: Prop<()> = None;

    while !content.is_empty() {
        let key: Ident = content.parse()?;
        if key == "hierarchy" {
            if content.peek(Token![:]) {
                return Err(Error::new(key.span(), "xecs: `hierarchy` takes no value"));
            }
            set(&mut hierarchy, (), &key)?;
            if content.is_empty() {
                break;
            }
            content.parse::<Token![,]>()?;
            continue;
        }
        content.parse::<Token![:]>()?;
        match key.to_string().as_str() {
            "targets" => set(&mut targets, word(&content, ARITY)?, &key)?,
            "sources" => set(&mut sources, word(&content, ARITY)?, &key)?,
            "symmetric" => set(&mut symmetric, word(&content, ARITY)?, &key)?,
            "cycles" => set(
                &mut cycles,
                word(
                    &content,
                    [
                        ("allowed", Cycles::Allowed),
                        ("forbidden", Cycles::Forbidden),
                    ],
                )?,
                &key,
            )?,
            "on_target_delete" => set(
                &mut on_target_delete,
                word(
                    &content,
                    [("remove", OnDelete::Remove), ("delete", OnDelete::Delete)],
                )?,
                &key,
            )?,
            "payload" => set(&mut payload, content.parse::<Type>()?, &key)?,
            _ => return Err(Error::new(key.span(), PROPERTIES)),
        }
        if content.is_empty() {
            break;
        }
        content.parse::<Token![,]>()?;
    }

    if symmetric.is_some() {
        if let Some((_, span)) = targets.or(sources) {
            return Err(Error::new(
                span,
                "xecs: `symmetric` sets both `targets` and `sources`",
            ));
        }
        if let Some((Cycles::Forbidden, span)) = cycles {
            return Err(Error::new(span, "xecs: a symmetric relation allows cycles"));
        }
    }

    if let Some((_, span)) = hierarchy {
        if let Some(span) = targets.map(|(_, s)| s).or(cycles.map(|(_, s)| s)) {
            return Err(Error::new(
                span,
                "xecs: `hierarchy` sets `targets: one` and `cycles: forbidden`",
            ));
        }
        if symmetric.is_some() {
            return Err(Error::new(span, "xecs: a hierarchy is not symmetric"));
        }
    }

    let arity = |prop: Prop<Arity>| prop.map_or(Arity::Many, |(a, _)| a);
    let hierarchical = hierarchy.is_some();
    Ok(Relation {
        header: header(attrs, vis, name),
        targets: if hierarchical {
            Arity::One
        } else {
            arity(symmetric.or(targets))
        },
        sources: arity(symmetric.or(sources)),
        cycles: if hierarchical {
            Cycles::Forbidden
        } else {
            cycles.map_or(Cycles::Allowed, |(c, _)| c)
        },
        on_target_delete: on_target_delete.map_or(OnDelete::Remove, |(d, _)| d),
        symmetric: symmetric.is_some(),
        hierarchy: hierarchical,
        payload: payload.map(|(p, _)| p),
    })
}

fn binding(input: ParseStream, attrs: ItemAttrs, vis: Visibility) -> Result<Binding> {
    input.parse::<Token![type]>()?;
    if let Some(span) = attrs.alias {
        return Err(Error::new(
            span,
            "xecs: `#[alias(...)]` applies to components, tables, and relations",
        ));
    }
    if let Some(span) = attrs.default {
        return Err(Error::new(
            span,
            "xecs: `#[default]` applies to components, tables, and relations",
        ));
    }
    no_rows(&attrs)?;

    let name: Ident = input.parse()?;
    input.parse::<Token![=]>()?;
    let target: Type = input.parse()?;
    let content;
    braced!(content in input);
    let fields = Punctuated::<BindingField, Token![,]>::parse_terminated(&content)?;
    input.parse::<Token![;]>()?;

    Ok(Binding {
        header: header(attrs, vis, name),
        target,
        fields: fields.into_iter().collect(),
    })
}

impl Parse for BindingField {
    fn parse(input: ParseStream) -> Result<Self> {
        let mut aliases = Vec::new();
        for attr in Attribute::parse_outer(input)? {
            if attr.path().is_ident("alias") {
                aliases.push(field_alias(&attr)?);
            } else if !attr.path().is_ident("doc") {
                return Err(field_attr_error(&attr));
            }
        }
        let member: Member = input.parse()?;
        input.parse::<Token![:]>()?;
        let ty: Type = input.parse()?;
        Ok(Self {
            aliases,
            member,
            ty,
        })
    }
}
