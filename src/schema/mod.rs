mod names;
mod opt;
pub mod shape;
mod shapes;
mod strings;
mod text;

use std::{alloc::Layout, iter, marker::PhantomData};

pub use names::{Def, Generic, NameError};
pub use opt::Opt;
pub use shape::{Fingerprint, InvalidValue, Leaf, Native, Shape};
pub use shapes::{
    FieldDecl, FieldRef, Fields, ShapeError, ShapeId, ShapeKind, ShapeRef, VariantDecl, VariantRef,
    Variants,
};
pub(crate) use shapes::{RawField, RawKind, RawVariant, Shapes, read_uint, write_uint};
pub(crate) use strings::Strings;
pub use text::{Str, StrError};

use crate::{
    id::Id,
    load::TemplateId,
    storage::{
        self, COMPONENT_KEYS, ComponentId, ComponentKey, RELATION_KEYS, RelationId, RelationKey,
        TABLE_KEYS, TableId, TableKey,
    },
    utils::DenseId,
};
use names::Names;
use shape::Tag;
use strings::Sym;

/// A Rust type standing for a data type: the values it describes, and their
/// shape. Every `Native` type stands for itself. A type that cannot
/// implement `Native`, such as one from another crate, stands behind a local
/// handle declared with [`bind!`](crate::bind).
///
/// # Safety
/// `SHAPE` describes `Data` under the obligations of [`Native::SHAPE`].
pub unsafe trait DataType: 'static {
    type Data: Copy + Send + Sync + 'static;
    const SHAPE: &'static Shape;
}

// SAFETY: `T::SHAPE` describes `T`.
unsafe impl<T: Native> DataType for T {
    type Data = T;
    const SHAPE: &'static Shape = T::SHAPE;
}

/// A data type registered under a path, declared with `bind!` or
/// `#[native(path = ...)]`.
#[derive(Debug)]
pub struct TypeKey {
    path: &'static str,
    shape: &'static Shape,
}

impl TypeKey {
    #[doc(hidden)]
    pub const fn new(path: &'static str, shape: &'static Shape) -> Self {
        Self { path, shape }
    }

    #[inline]
    pub const fn path(&self) -> &'static str {
        self.path
    }

    #[inline]
    pub const fn shape(&self) -> &'static Shape {
        self.shape
    }
}

/// Every data type registered under a path.
#[linkme::distributed_slice]
pub static TYPE_KEYS: [&'static TypeKey];

/// Hands the default value of a static definition to its argument, as a
/// pointer to the value, aligned and valid for the duration of the call.
/// Declared with `#[default]` in `schema!`.
#[doc(hidden)]
pub type DefaultFn = fn(&mut dyn FnMut(*const u8));

/// The `DefaultFn` of a definition whose values are `T`s, handing out
/// `T::default()`.
#[doc(hidden)]
pub fn default_of<T: Default>(with: &mut dyn FnMut(*const u8)) {
    let value = T::default();
    with((&raw const value).cast());
}

/// Where a default value lies in the schema's default bytes.
#[derive(Clone, Copy)]
struct Span {
    start: usize,
    len: usize,
}

/// What the schema knows of a component.
#[derive(Clone, Copy)]
struct ComponentMeta {
    name: Sym,
    shape: ShapeId,
    default: Option<Span>,
}

/// What the schema knows of a relation.
#[derive(Clone, Copy)]
struct RelationMeta {
    name: Sym,
    payload: ShapeId,
    /// One edge: the target, then the payload.
    edge: ShapeId,
    /// The default payload.
    default: Option<Span>,
}

/// What the schema knows of a table.
#[derive(Clone, Copy)]
struct TableMeta {
    name: Sym,
    row: ShapeId,
    /// The default row.
    default: Option<Span>,
}

/// Metadata indexed by the id of what it describes. A definition registered
/// with storage directly has none.
struct Metas<I, T> {
    items: Vec<Option<T>>,
    marker: PhantomData<fn(I) -> I>,
}

impl<I, T> Default for Metas<I, T> {
    #[inline]
    fn default() -> Self {
        Self {
            items: Vec::new(),
            marker: PhantomData,
        }
    }
}

impl<I: DenseId, T: Copy> Metas<I, T> {
    #[inline]
    fn get(&self, id: I) -> Option<T> {
        self.items.get(id.index()).copied().flatten()
    }

    fn set(&mut self, id: I, meta: T) {
        let i = id.index();
        if i >= self.items.len() {
            self.items.resize(i + 1, None);
        }
        self.items[i] = Some(meta);
    }
}

/// Names, shapes, and what each definition's values look like: everything
/// about a database's data except the data. Shape ids are local to one
/// schema; names identify definitions across processes and builds.
///
/// A definition may have a default value, used to fill fields added to its
/// shape when older data is loaded. Default values are stored with every
/// byte outside their leaves zeroed.
pub struct Schema {
    strings: Strings,
    names: Names,
    shapes: Shapes,
    /// Every default value, end to end.
    defaults: Vec<u8>,
    components: Metas<ComponentId, ComponentMeta>,
    relations: Metas<RelationId, RelationMeta>,
    tables: Metas<TableId, TableMeta>,
}

/// `keys` ordered by path, so that a conflict between two static
/// declarations is reported the same way in every build. Ids do not depend
/// on this order.
fn by_path<K>(keys: &[&'static K], path: fn(&K) -> &'static str) -> Vec<&'static K> {
    let mut keys = keys.to_vec();
    keys.sort_unstable_by_key(|k| path(k));
    keys
}

impl Schema {
    /// The built-in types and every static declaration.
    ///
    /// # Panics
    /// Panics if two static declarations claim one name.
    pub(crate) fn new() -> Self {
        storage::assign_static_ids();

        let mut schema = Self {
            strings: Strings::default(),
            names: Names::default(),
            shapes: Shapes::default(),
            defaults: Vec::new(),
            components: Metas::default(),
            relations: Metas::default(),
            tables: Metas::default(),
        };

        for leaf in Leaf::ALL {
            let shape = schema.intern(leaf.shape());
            schema.claim(leaf.name(), &[], Def::Type(shape));
        }
        schema.claim("Str", &[], Def::Generic(Generic::Str));
        schema.claim("Opt", &[], Def::Generic(Generic::Opt));

        for key in by_path(&TYPE_KEYS, TypeKey::path) {
            let def = Def::Type(schema.intern(key.shape()));
            schema.claim_static("type", key.path(), &[], def);
        }

        for key in by_path(&COMPONENT_KEYS, ComponentKey::path) {
            let (id, shape) = (key.id(), schema.intern(key.shape()));
            let default = schema.static_default(shape, key.default());
            schema.set_component(id, key.path(), shape, default.as_deref());
            if !key.def().is_managed() {
                let def = Def::Component(id);
                schema.claim_static("component", key.path(), key.aliases(), def);
            }
        }

        for key in by_path(&RELATION_KEYS, RelationKey::path) {
            let (id, payload) = (key.id(), schema.intern(key.payload()));
            let edge = schema
                .edge_shape(payload)
                .expect("a static relation's edge has a size");
            let default = schema.static_default(payload, key.default());
            schema.set_relation(id, key.path(), payload, edge, default.as_deref());
            schema.claim_static("relation", key.path(), key.aliases(), Def::Relation(id));
        }

        for key in by_path(&TABLE_KEYS, TableKey::path) {
            let (id, row) = (key.id(), schema.intern(key.shape()));
            let default = schema.static_default(row, key.default());
            schema.set_table(id, key.path(), row, default.as_deref());
            schema.claim_static("table", key.path(), key.aliases(), Def::Table(id));
        }

        schema
    }

    /// The default value `default` hands out, as a value of `shape` with every
    /// byte outside its leaves zeroed.
    fn static_default(&self, shape: ShapeId, default: Option<DefaultFn>) -> Option<Vec<u8>> {
        let mut bytes = vec![0; self.shapes.layout(shape).size()];
        default?(&mut |value| {
            // SAFETY: `value` points to a valid value of the static type whose
            // shape is `shape`, and `bytes` holds one.
            unsafe { self.shapes.copy_leaves(shape, value, bytes.as_mut_ptr()) }
        });
        Some(bytes)
    }

    /// Claims `name` and `aliases` for the static `def`, a `kind`.
    ///
    /// # Panics
    /// Panics if any of them cannot be claimed.
    fn claim_static(&mut self, kind: &str, name: &str, aliases: &[&str], def: Def) {
        let claims: Vec<&str> = iter::once(name).chain(aliases.iter().copied()).collect();
        if let Err(e) = self.names.check(&self.strings, &claims) {
            panic!("static {kind} `{name}`: {e}");
        }
        self.names.insert(&mut self.strings, &claims, def);
    }

    // ---- names ----

    /// What `name` defines.
    #[inline]
    pub fn find(&self, name: &str) -> Option<Def> {
        self.names.find(&self.strings, name)
    }

    /// The names directly under the namespace `name`, the root for `""`,
    /// each with what it defines, in the order they were claimed. `None` if
    /// `name` is not a namespace.
    pub fn children<'a>(&'a self, name: &'a str) -> Option<impl Iterator<Item = (&'a str, Def)>> {
        self.names.children(&self.strings, name)
    }

    /// The shape named `name`.
    #[inline]
    pub fn find_type(&self, name: &str) -> Option<ShapeId> {
        match self.find(name)? {
            Def::Type(s) => Some(s),
            _ => None,
        }
    }

    /// The component named `name`, or with `name` as an alias.
    #[inline]
    pub fn find_component(&self, name: &str) -> Option<ComponentId> {
        match self.find(name)? {
            Def::Component(c) => Some(c),
            _ => None,
        }
    }

    /// The relation named `name`, or with `name` as an alias.
    #[inline]
    pub fn find_relation(&self, name: &str) -> Option<RelationId> {
        match self.find(name)? {
            Def::Relation(r) => Some(r),
            _ => None,
        }
    }

    /// The table named `name`, or with `name` as an alias.
    #[inline]
    pub fn find_table(&self, name: &str) -> Option<TableId> {
        match self.find(name)? {
            Def::Table(t) => Some(t),
            _ => None,
        }
    }

    /// The template named `name`.
    #[inline]
    pub fn find_template(&self, name: &str) -> Option<TemplateId> {
        match self.find(name)? {
            Def::Template(t) => Some(t),
            _ => None,
        }
    }

    /// The name of the component `c`. A relation's component has the
    /// relation's name.
    #[inline]
    pub fn component_name(&self, c: ComponentId) -> Option<&str> {
        self.components.get(c).map(|m| self.strings.get(m.name))
    }

    /// The shape of the component `c`'s values.
    #[inline]
    pub fn component_shape(&self, c: ComponentId) -> Option<ShapeId> {
        self.components.get(c).map(|m| m.shape)
    }

    /// The default value of the component `c`, if it has one.
    #[inline]
    pub fn component_default(&self, c: ComponentId) -> Option<&[u8]> {
        self.default(self.components.get(c)?.default)
    }

    #[inline]
    pub fn relation_name(&self, r: RelationId) -> Option<&str> {
        self.relations.get(r).map(|m| self.strings.get(m.name))
    }

    /// The shape of the value each edge of the relation `r` carries.
    #[inline]
    pub fn relation_payload(&self, r: RelationId) -> Option<ShapeId> {
        self.relations.get(r).map(|m| m.payload)
    }

    /// The shape of one edge of the relation `r`: the target, then the
    /// payload, laid out as `repr(C)` lays them out.
    #[inline]
    pub fn relation_edge(&self, r: RelationId) -> Option<ShapeId> {
        self.relations.get(r).map(|m| m.edge)
    }

    /// The default payload of the relation `r`, if it has one.
    #[inline]
    pub fn relation_default(&self, r: RelationId) -> Option<&[u8]> {
        self.default(self.relations.get(r)?.default)
    }

    #[inline]
    pub fn table_name(&self, t: TableId) -> Option<&str> {
        self.tables.get(t).map(|m| self.strings.get(m.name))
    }

    /// The shape of one row of the table `t`: a structure with one field per
    /// column.
    #[inline]
    pub fn table_row(&self, t: TableId) -> Option<ShapeId> {
        self.tables.get(t).map(|m| m.row)
    }

    /// The default row of the table `t`, if it has one.
    #[inline]
    pub fn table_default(&self, t: TableId) -> Option<&[u8]> {
        self.default(self.tables.get(t)?.default)
    }

    #[inline]
    fn default(&self, span: Option<Span>) -> Option<&[u8]> {
        span.map(|s| &self.defaults[s.start..(s.start + s.len)])
    }

    // ---- shapes ----

    /// The shape `id`, if it is one of this schema's.
    #[inline]
    pub fn shape(&self, id: ShapeId) -> Option<ShapeRef<'_>> {
        self.shapes
            .contains(id)
            .then(|| ShapeRef::new(&self.shapes, &self.strings, id))
    }

    /// The id of the static shape `shape`.
    #[inline]
    pub fn intern(&mut self, shape: &'static Shape) -> ShapeId {
        self.shapes.intern_static(&mut self.strings, shape)
    }

    /// The shape of the data type `T`.
    #[inline]
    pub fn shape_of<T: DataType>(&mut self) -> ShapeId {
        self.intern(T::SHAPE)
    }

    /// Text of at most `cap` bytes.
    #[inline]
    pub fn str(&mut self, cap: usize) -> Result<ShapeId, ShapeError> {
        self.shapes.str(cap)
    }

    /// `len` consecutive values of `elem`.
    #[inline]
    pub fn array(&mut self, elem: ShapeId, len: usize) -> Result<ShapeId, ShapeError> {
        self.shapes.array(elem, len)
    }

    /// A struct of `fields`, laid out as `repr(C)` lays them out.
    #[inline]
    pub fn structure(&mut self, fields: &[FieldDecl<'_>]) -> Result<ShapeId, ShapeError> {
        self.shapes.structure(&mut self.strings, fields)
    }

    /// A union with tag values `0`, `1`, and so on, laid out as
    /// `repr(C, uN)` lays out an enum. The tag is `tag`, or the smallest that
    /// fits.
    #[inline]
    pub fn union(
        &mut self,
        tag: Option<Tag>,
        variants: &[VariantDecl<'_>],
    ) -> Result<ShapeId, ShapeError> {
        self.shapes.union(&mut self.strings, tag, variants)
    }

    /// An optional `value`, laid out as `Opt<T>` is.
    #[inline]
    pub fn opt(&mut self, value: ShapeId) -> Result<ShapeId, ShapeError> {
        self.shapes.opt(&mut self.strings, value)
    }

    // ---- declaring ----

    /// The layout of `shape`, if it is one of this schema's.
    #[inline]
    pub(crate) fn layout(&self, shape: ShapeId) -> Result<Layout, ShapeError> {
        if self.shapes.contains(shape) {
            Ok(self.shapes.layout(shape))
        } else {
            Err(ShapeError::UnknownShape(shape))
        }
    }

    /// What a declaration of `name` with `aliases` finds: the item declared
    /// under `name` with exactly these aliases, or `None` if `name` and
    /// `aliases` are free to claim.
    pub(crate) fn declared(&self, name: &str, aliases: &[&str]) -> Result<Option<Def>, NameError> {
        if let Some((def, existing)) = self.names.declared(&self.strings, name) {
            let existing: Vec<&str> = existing.collect();
            let distinct = aliases
                .iter()
                .enumerate()
                .all(|(i, a)| !aliases[..i].contains(a));
            let same = distinct
                && (existing.len() == aliases.len())
                && existing.iter().all(|e| aliases.contains(e));
            return if same {
                Ok(Some(def))
            } else {
                Err(NameError::Taken {
                    name: name.into(),
                    by: def,
                })
            };
        }

        let claims: Vec<&str> = iter::once(name).chain(aliases.iter().copied()).collect();
        self.names.check(&self.strings, &claims)?;
        Ok(None)
    }

    /// Checks that `claims` are distinct names, each free to claim.
    #[inline]
    pub(crate) fn check_claims(&self, claims: &[&str]) -> Result<(), NameError> {
        self.names.check(&self.strings, claims)
    }

    /// Claims `name` and `aliases` for `def`. `declared` found them free.
    pub(crate) fn claim(&mut self, name: &str, aliases: &[&str], def: Def) {
        let claims: Vec<&str> = iter::once(name).chain(aliases.iter().copied()).collect();
        self.names.insert(&mut self.strings, &claims, def);
    }

    /// The shape of an edge carrying a `payload`: the target, then the
    /// payload, laid out as `repr(C)` lays them out, as `Edge` is.
    pub(crate) fn edge_shape(&mut self, payload: ShapeId) -> Result<ShapeId, ShapeError> {
        let target = self.shape_of::<Id>();
        self.structure(&[
            FieldDecl::new("target", target),
            FieldDecl::new("payload", payload),
        ])
    }

    /// Checks that `bytes` are one valid value of `shape`, which is one of
    /// this schema's.
    #[inline]
    pub(crate) fn validate(&self, shape: ShapeId, bytes: &[u8]) -> Result<(), InvalidValue> {
        self.shapes.validate(shape, bytes)
    }

    /// Copies the value of `shape` at `src` to `dst`, writing only the bytes
    /// its leaves cover; other bytes of `dst` are left as they are. Neither
    /// pointer needs to be aligned.
    ///
    /// # Safety
    /// `shape` is one of this schema's, `src` points to a valid value of it,
    /// and `dst` is writable for one.
    #[inline]
    pub(crate) unsafe fn copy_leaves(&self, shape: ShapeId, src: *const u8, dst: *mut u8) {
        // SAFETY: forwarded from the caller.
        unsafe { self.shapes.copy_leaves(shape, src, dst) }
    }

    /// `bytes`, checked to be a valid value of `shape`, with every byte
    /// outside its leaves zeroed. `shape` is one of this schema's.
    pub(crate) fn canonical(&self, shape: ShapeId, bytes: &[u8]) -> Result<Vec<u8>, InvalidValue> {
        self.shapes.validate(shape, bytes)?;
        let mut out = vec![0; bytes.len()];
        // SAFETY: `bytes` is a valid value of `shape`, and `out` holds one.
        unsafe {
            self.shapes
                .copy_leaves(shape, bytes.as_ptr(), out.as_mut_ptr())
        };
        Ok(out)
    }

    /// Stores the default value `bytes`.
    fn push_default(&mut self, bytes: Option<&[u8]>) -> Option<Span> {
        let bytes = bytes?;
        let start = self.defaults.len();
        self.defaults.extend_from_slice(bytes);
        Some(Span {
            start,
            len: bytes.len(),
        })
    }

    /// Records the component `c`, with its default value in canonical form.
    pub(crate) fn set_component(
        &mut self,
        c: ComponentId,
        name: &str,
        shape: ShapeId,
        default: Option<&[u8]>,
    ) {
        let name = self.strings.intern(name);
        let default = self.push_default(default);
        self.components.set(
            c,
            ComponentMeta {
                name,
                shape,
                default,
            },
        );
    }

    /// Records the relation `r`, whose edges have the shape `edge`, with its
    /// default payload in canonical form.
    pub(crate) fn set_relation(
        &mut self,
        r: RelationId,
        name: &str,
        payload: ShapeId,
        edge: ShapeId,
        default: Option<&[u8]>,
    ) {
        let name = self.strings.intern(name);
        let default = self.push_default(default);
        self.relations.set(
            r,
            RelationMeta {
                name,
                payload,
                edge,
                default,
            },
        );
    }

    /// Records the table `t`, with its default row in canonical form.
    pub(crate) fn set_table(
        &mut self,
        t: TableId,
        name: &str,
        row: ShapeId,
        default: Option<&[u8]>,
    ) {
        let name = self.strings.intern(name);
        let default = self.push_default(default);
        self.tables.set(t, TableMeta { name, row, default });
    }
}
