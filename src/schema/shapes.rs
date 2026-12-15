use std::{alloc::Layout, fmt, mem::offset_of};

use hashbrown::HashTable;

use crate::{
    id::Id,
    macros::declare_id,
    schema::{
        shape::{
            self, Fingerprint, Flags, InvalidValue, Kind, Leaf, Shape, Tag, add_prints,
            array_print, field_term, str_print, struct_print, union_print, variant_term,
        },
        strings::{Strings, Sym},
    },
    utils::IdVec,
};

declare_id!(ShapeId, "S");

/// A shape could not be built. Nothing was interned.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShapeError {
    #[error("{0} is not a shape of this schema")]
    UnknownShape(ShapeId),
    #[error("the shape is too large")]
    TooLarge,
    #[error("`{0}` is given twice")]
    RepeatedName(Box<str>),
    #[error("a union has at least one variant")]
    NoVariants,
    #[error("the variants do not fit in the tag")]
    TagTooSmall,
    #[error("too many shapes")]
    TooMany,
}

/// One field of a structure or union variant built at runtime. Its aliases
/// are former names, matched when data saved under an older shape is loaded.
#[derive(Debug, Clone, Copy)]
pub struct FieldDecl<'a> {
    pub name: &'a str,
    pub aliases: &'a [&'a str],
    pub shape: ShapeId,
}

impl<'a> FieldDecl<'a> {
    #[inline]
    pub const fn new(name: &'a str, shape: ShapeId) -> Self {
        Self {
            name,
            aliases: &[],
            shape,
        }
    }

    /// The field, also answering to `aliases`.
    #[inline]
    pub const fn with_aliases(self, aliases: &'a [&'a str]) -> Self {
        Self { aliases, ..self }
    }
}

/// One variant of a union built at runtime. Its aliases are former names,
/// matched when data saved under an older shape is loaded.
#[derive(Debug, Clone, Copy)]
pub struct VariantDecl<'a> {
    pub name: &'a str,
    pub aliases: &'a [&'a str],
    pub fields: &'a [FieldDecl<'a>],
}

impl<'a> VariantDecl<'a> {
    #[inline]
    pub const fn new(name: &'a str, fields: &'a [FieldDecl<'a>]) -> Self {
        Self {
            name,
            aliases: &[],
            fields,
        }
    }

    /// The variant, also answering to `aliases`.
    #[inline]
    pub const fn with_aliases(self, aliases: &'a [&'a str]) -> Self {
        Self { aliases, ..self }
    }
}

/// One field of a shape read back from saved data, at the offset it was
/// saved with.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RawField<'a> {
    pub(crate) name: &'a str,
    pub(crate) aliases: &'a [&'a str],
    pub(crate) offset: usize,
    pub(crate) shape: ShapeId,
}

/// One variant of a union read back from saved data.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RawVariant<'a> {
    pub(crate) name: &'a str,
    pub(crate) aliases: &'a [&'a str],
    pub(crate) value: u64,
    pub(crate) fields: &'a [RawField<'a>],
}

/// The structure of a shape read back from saved data.
#[derive(Debug, Clone, Copy)]
pub(crate) enum RawKind<'a> {
    Leaf(Leaf),
    Str,
    Array(ShapeId, usize),
    Struct(&'a [RawField<'a>]),
    Union(Tag, &'a [RawVariant<'a>]),
}

/// A shape read back from saved data lays values out impossibly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Malformed;

/// An interned shape. Children are other interned shapes, and names are
/// symbols of the schema's strings.
struct Node {
    layout: Layout,
    kind: NodeKind,
    flags: Flags,
    fingerprint: Fingerprint,
}

#[derive(PartialEq, Eq)]
enum NodeKind {
    Leaf(Leaf),
    Str(usize),
    Array(ShapeId, usize),
    Struct(Box<[NodeField]>),
    Union(Tag, Box<[NodeVariant]>),
}

#[derive(PartialEq, Eq)]
struct NodeField {
    name: Sym,
    aliases: Box<[Sym]>,
    offset: usize,
    shape: ShapeId,
}

#[derive(PartialEq, Eq)]
struct NodeVariant {
    name: Sym,
    aliases: Box<[Sym]>,
    value: u64,
    fields: Box<[NodeField]>,
}

/// The shapes of one schema, interned: two shapes with the same layout and
/// the same structure, field for field and variant for variant, aliases
/// included, have the same id.
#[derive(Default)]
pub(crate) struct Shapes {
    nodes: IdVec<ShapeId, Node>,
    /// Every id, hashed by its physical fingerprint.
    index: HashTable<ShapeId>,
}

impl Shapes {
    #[inline(always)]
    fn node(&self, id: ShapeId) -> &Node {
        &self.nodes[id]
    }

    /// The node of `id`, if it is one of these.
    #[inline]
    fn check(&self, id: ShapeId) -> Result<&Node, ShapeError> {
        self.nodes.get(id).ok_or(ShapeError::UnknownShape(id))
    }

    #[inline]
    pub(crate) fn contains(&self, id: ShapeId) -> bool {
        self.nodes.get(id).is_some()
    }

    #[inline]
    pub(crate) fn layout(&self, id: ShapeId) -> Layout {
        self.node(id).layout
    }

    /// Interns the static shape `shape`, walking all of it.
    ///
    /// # Panics
    /// Panics if the schema holds too many shapes.
    pub(crate) fn intern_static(
        &mut self,
        strings: &mut Strings,
        shape: &'static Shape,
    ) -> ShapeId {
        let kind = match shape.kind() {
            Kind::Leaf(leaf) => NodeKind::Leaf(*leaf),
            Kind::Str(cap) => NodeKind::Str(*cap),
            Kind::Array(elem, len) => NodeKind::Array(self.intern_static(strings, elem), *len),
            Kind::Struct(fields) => NodeKind::Struct(self.static_fields(strings, fields)),
            Kind::Union(tag, variants) => {
                let variants = variants
                    .iter()
                    .map(|v| NodeVariant {
                        name: strings.intern(v.name),
                        aliases: v.aliases.iter().map(|a| strings.intern(a)).collect(),
                        value: v.value,
                        fields: self.static_fields(strings, v.fields),
                    })
                    .collect();
                NodeKind::Union(*tag, variants)
            }
        };

        let node = Node {
            layout: shape.layout(),
            kind,
            flags: shape.flags(),
            fingerprint: shape.fingerprint(),
        };
        self.insert(node)
            .expect("a schema holds every static shape")
    }

    fn static_fields(
        &mut self,
        strings: &mut Strings,
        fields: &'static [shape::Field],
    ) -> Box<[NodeField]> {
        fields
            .iter()
            .map(|f| NodeField {
                name: strings.intern(f.name),
                aliases: f.aliases.iter().map(|a| strings.intern(a)).collect(),
                offset: f.offset,
                shape: self.intern_static(strings, f.shape),
            })
            .collect()
    }

    /// The id of `node`, interning it if no equal node is interned. Fields
    /// are ordered by offset, then name, variants by value, and aliases by
    /// name, so that equal shapes have equal nodes.
    fn insert(&mut self, mut node: Node) -> Result<ShapeId, ShapeError> {
        fn order(fields: &mut [NodeField]) {
            fields.sort_unstable_by_key(|f| (f.offset, f.name));
            for f in fields {
                f.aliases.sort_unstable();
            }
        }

        match &mut node.kind {
            NodeKind::Struct(fields) => order(fields),
            NodeKind::Union(_, variants) => {
                variants.sort_unstable_by_key(|v| v.value);
                for v in variants.iter_mut() {
                    v.aliases.sort_unstable();
                    order(&mut v.fields);
                }
            }
            _ => {}
        }

        let hash = node.fingerprint.physical;
        let nodes = &self.nodes;
        let same = self.index.find(hash, |&id| {
            let other = &nodes[id];
            (other.layout == node.layout) && (other.kind == node.kind)
        });
        if let Some(&id) = same {
            return Ok(id);
        }

        let id = self.nodes.push(node).ok_or(ShapeError::TooMany)?;
        let nodes = &self.nodes;
        self.index
            .insert_unique(hash, id, |&id| nodes[id].fingerprint.physical);
        Ok(id)
    }

    /// Text of at most `cap` bytes.
    pub(crate) fn str(&mut self, cap: usize) -> Result<ShapeId, ShapeError> {
        let layout = Layout::from_size_align(cap, 1).map_err(|_| ShapeError::TooLarge)?;
        self.insert(Node {
            layout,
            kind: NodeKind::Str(cap),
            flags: Flags {
                dense: true,
                validated: true,
                has_ids: false,
            },
            fingerprint: str_print(cap),
        })
    }

    /// `len` consecutive values of `elem`.
    pub(crate) fn array(&mut self, elem: ShapeId, len: usize) -> Result<ShapeId, ShapeError> {
        let e = self.check(elem)?;
        let layout = e
            .layout
            .size()
            .checked_mul(len)
            .and_then(|size| Layout::from_size_align(size, e.layout.align()).ok())
            .ok_or(ShapeError::TooLarge)?;
        let node = Node {
            layout,
            kind: NodeKind::Array(elem, len),
            flags: e.flags,
            fingerprint: array_print(e.fingerprint, len),
        };
        self.insert(node)
    }

    /// A struct of `fields`, laid out as `repr(C)` lays them out.
    pub(crate) fn structure(
        &mut self,
        strings: &mut Strings,
        fields: &[FieldDecl<'_>],
    ) -> Result<ShapeId, ShapeError> {
        let (layout, fields) = self.lay_out(strings, fields)?;
        let mut flags = Flags {
            dense: true,
            validated: false,
            has_ids: false,
        };
        let covered = self.merge(&mut flags, &fields);
        flags.dense = flags.dense && (covered == layout.size());
        let fingerprint = struct_print(layout.size(), layout.align(), self.sums(strings, &fields));
        self.insert(Node {
            layout,
            kind: NodeKind::Struct(fields),
            flags,
            fingerprint,
        })
    }

    /// A union with tag values `0`, `1`, and so on, laid out as
    /// `repr(C, uN)` lays out an enum: the tag, then each variant's fields
    /// laid out as a struct, at the first offset that suits every variant.
    /// The tag is `tag`, or the smallest that fits.
    pub(crate) fn union(
        &mut self,
        strings: &mut Strings,
        tag: Option<Tag>,
        variants: &[VariantDecl<'_>],
    ) -> Result<ShapeId, ShapeError> {
        let Some(last) = variants.len().checked_sub(1) else {
            return Err(ShapeError::NoVariants);
        };
        let tag = match tag {
            Some(tag) if (last as u64) > tag_max(tag) => return Err(ShapeError::TagTooSmall),
            Some(tag) => tag,
            None if last <= 0xFF => Tag::U8,
            None if last <= 0xFFFF => Tag::U16,
            None => Tag::U32,
        };
        distinct_names(variants.iter().map(|v| (v.name, v.aliases)))?;

        let mut arms = Vec::with_capacity(variants.len());
        let mut payload = Layout::new::<()>();
        for v in variants {
            let (layout, fields) = self.lay_out(strings, v.fields)?;
            let size = payload.size().max(layout.size());
            let align = payload.align().max(layout.align());
            payload = Layout::from_size_align(size, align).map_err(|_| ShapeError::TooLarge)?;
            arms.push(fields);
        }

        let start = tag.size().next_multiple_of(payload.align());
        let layout = start
            .checked_add(payload.size())
            .and_then(|end| Layout::from_size_align(end, tag.size().max(payload.align())).ok())
            .ok_or(ShapeError::TooLarge)?
            .pad_to_align();

        let mut flags = Flags {
            dense: true,
            validated: true,
            has_ids: false,
        };
        let mut sums = Fingerprint {
            logical: 0,
            physical: 0,
        };
        let mut built = Vec::with_capacity(arms.len());
        for (value, (v, mut fields)) in variants.iter().zip(arms).enumerate() {
            for f in fields.iter_mut() {
                f.offset += start;
            }
            let covered = self.merge(&mut flags, &fields);
            flags.dense = flags.dense && ((tag.size() + covered) == layout.size());
            let term = variant_term(v.name, value as u64, self.sums(strings, &fields));
            sums = add_prints(sums, term);
            built.push(NodeVariant {
                name: strings.intern(v.name),
                aliases: v.aliases.iter().map(|a| strings.intern(a)).collect(),
                value: value as u64,
                fields,
            });
        }

        self.insert(Node {
            layout,
            kind: NodeKind::Union(tag, built.into_boxed_slice()),
            flags,
            fingerprint: union_print(layout.size(), layout.align(), tag.size(), sums),
        })
    }

    /// An optional `value`, laid out as `Opt<T>` is: a `u8` tag, `0` for
    /// `None` and `1` for `Some`, then the value.
    pub(crate) fn opt(
        &mut self,
        strings: &mut Strings,
        value: ShapeId,
    ) -> Result<ShapeId, ShapeError> {
        let some = [FieldDecl::new("0", value)];
        self.union(
            strings,
            Some(Tag::U8),
            &[
                VariantDecl::new("None", &[]),
                VariantDecl::new("Some", &some),
            ],
        )
    }

    /// `fields` laid out one after another from offset 0, each at the next
    /// offset its alignment allows. Returns the padded layout of the whole,
    /// and the fields at their offsets.
    fn lay_out(
        &self,
        strings: &mut Strings,
        fields: &[FieldDecl<'_>],
    ) -> Result<(Layout, Box<[NodeField]>), ShapeError> {
        distinct_names(fields.iter().map(|f| (f.name, f.aliases)))?;

        let mut layout = Layout::new::<()>();
        let mut out = Vec::with_capacity(fields.len());
        for f in fields {
            let (next, offset) = layout
                .extend(self.check(f.shape)?.layout)
                .map_err(|_| ShapeError::TooLarge)?;
            layout = next;
            out.push(NodeField {
                name: strings.intern(f.name),
                aliases: f.aliases.iter().map(|a| strings.intern(a)).collect(),
                offset,
                shape: f.shape,
            });
        }
        Ok((layout.pad_to_align(), out.into_boxed_slice()))
    }

    /// Folds the flags of `fields` into `flags`, returning the bytes they
    /// cover.
    fn merge(&self, flags: &mut Flags, fields: &[NodeField]) -> usize {
        let mut covered = 0;
        for f in fields {
            let n = self.node(f.shape);
            flags.dense = flags.dense && n.flags.dense;
            flags.validated = flags.validated || n.flags.validated;
            flags.has_ids = flags.has_ids || n.flags.has_ids;
            covered += n.layout.size();
        }
        covered
    }

    /// The sum of the fingerprint terms of `fields`.
    fn sums(&self, strings: &Strings, fields: &[NodeField]) -> Fingerprint {
        fields.iter().fold(
            Fingerprint {
                logical: 0,
                physical: 0,
            },
            |sums, f| {
                let print = self.node(f.shape).fingerprint;
                add_prints(sums, field_term(strings.get(f.name), f.offset, print))
            },
        )
    }

    /// The shape laid out as `layout` and `kind` describe, as saved by
    /// another process, checked so that every part of a value lies within
    /// it: each leaf has its type's size, each field and element lies within
    /// its parent, and each variant's fields lie after its tag.
    pub(crate) fn raw(
        &mut self,
        strings: &mut Strings,
        layout: Layout,
        kind: RawKind<'_>,
    ) -> Result<ShapeId, Malformed> {
        let size = layout.size();
        let (kind, flags, fingerprint) = match kind {
            RawKind::Leaf(leaf) => {
                let native = leaf.shape();
                if native.layout().size() != size {
                    return Err(Malformed);
                }
                (
                    NodeKind::Leaf(leaf),
                    Flags::leaf(leaf),
                    native.fingerprint(),
                )
            }
            RawKind::Str => {
                if layout.align() != 1 {
                    return Err(Malformed);
                }
                let flags = Flags {
                    dense: true,
                    validated: true,
                    has_ids: false,
                };
                (NodeKind::Str(size), flags, str_print(size))
            }
            RawKind::Array(elem, len) => {
                let e = self.nodes.get(elem).ok_or(Malformed)?;
                if e.layout.size().checked_mul(len) != Some(size) {
                    return Err(Malformed);
                }
                let print = array_print(e.fingerprint, len);
                (NodeKind::Array(elem, len), e.flags, print)
            }
            RawKind::Struct(fields) => {
                let fields = self.raw_fields(strings, fields, 0, size)?;
                let mut flags = Flags {
                    dense: true,
                    validated: false,
                    has_ids: false,
                };
                let covered = self.merge(&mut flags, &fields);
                flags.dense = flags.dense && (covered == size);
                let print = struct_print(size, layout.align(), self.sums(strings, &fields));
                (NodeKind::Struct(fields), flags, print)
            }
            RawKind::Union(tag, variants) => {
                if (tag.size() > size)
                    || variants.iter().enumerate().any(|(i, v)| {
                        (v.value > tag_max(tag)) || variants[..i].iter().any(|w| w.value == v.value)
                    })
                {
                    return Err(Malformed);
                }
                distinct_names(variants.iter().map(|v| (v.name, v.aliases)))
                    .map_err(|_| Malformed)?;

                let mut flags = Flags {
                    dense: true,
                    validated: true,
                    has_ids: false,
                };
                let mut sums = Fingerprint {
                    logical: 0,
                    physical: 0,
                };
                let mut built = Vec::with_capacity(variants.len());
                for v in variants {
                    let fields = self.raw_fields(strings, v.fields, tag.size(), size)?;
                    let covered = self.merge(&mut flags, &fields);
                    flags.dense = flags.dense && ((tag.size() + covered) == size);
                    let term = variant_term(v.name, v.value, self.sums(strings, &fields));
                    sums = add_prints(sums, term);
                    built.push(NodeVariant {
                        name: strings.intern(v.name),
                        aliases: v.aliases.iter().map(|a| strings.intern(a)).collect(),
                        value: v.value,
                        fields,
                    });
                }
                let print = union_print(size, layout.align(), tag.size(), sums);
                (NodeKind::Union(tag, built.into_boxed_slice()), flags, print)
            }
        };

        self.insert(Node {
            layout,
            kind,
            flags,
            fingerprint,
        })
        .map_err(|_| Malformed)
    }

    /// `fields`, each checked to lie within `start..end`.
    fn raw_fields(
        &self,
        strings: &mut Strings,
        fields: &[RawField<'_>],
        start: usize,
        end: usize,
    ) -> Result<Box<[NodeField]>, Malformed> {
        distinct_names(fields.iter().map(|f| (f.name, f.aliases))).map_err(|_| Malformed)?;
        let mut out = Vec::with_capacity(fields.len());
        for f in fields {
            let size = self.nodes.get(f.shape).ok_or(Malformed)?.layout.size();
            let within = (f.offset >= start)
                && f.offset
                    .checked_add(size)
                    .is_some_and(|field_end| field_end <= end);
            if !within {
                return Err(Malformed);
            }
            out.push(NodeField {
                name: strings.intern(f.name),
                aliases: f.aliases.iter().map(|a| strings.intern(a)).collect(),
                offset: f.offset,
                shape: f.shape,
            });
        }
        Ok(out.into_boxed_slice())
    }

    /// Checks that `bytes` are one valid value of `id`: the right length,
    /// every `bool` 0 or 1, every `Id` with a non-zero version, every `Str`
    /// UTF-8 followed only by zeros, and every union tag selecting a variant,
    /// whose fields are checked in turn.
    pub(crate) fn validate(&self, id: ShapeId, bytes: &[u8]) -> Result<(), InvalidValue> {
        let exp = self.node(id).layout.size();
        let got = bytes.len();
        if exp != got {
            return Err(InvalidValue::SizeMismatch { exp, got });
        }
        self.validate_at(id, bytes, 0)
    }

    fn validate_at(&self, id: ShapeId, bytes: &[u8], at: usize) -> Result<(), InvalidValue> {
        let node = self.node(id);
        if !node.flags.validated {
            return Ok(());
        }

        match &node.kind {
            NodeKind::Leaf(Leaf::Bool) => {
                if bytes[at] > 1 {
                    return Err(InvalidValue::InvalidOffset(at));
                }
            }
            NodeKind::Leaf(Leaf::Id) => {
                let version = at + offset_of!(Id, version);
                if read_uint(bytes, version, 4) == 0 {
                    return Err(InvalidValue::InvalidOffset(version));
                }
            }
            NodeKind::Leaf(_) => {}
            NodeKind::Str(cap) => {
                let text = &bytes[at..(at + cap)];
                let len = text.iter().position(|&b| b == 0).unwrap_or(*cap);
                if std::str::from_utf8(&text[..len]).is_err() {
                    return Err(InvalidValue::InvalidOffset(at));
                }
                if let Some(i) = text[len..].iter().position(|&b| b != 0) {
                    return Err(InvalidValue::InvalidOffset(at + len + i));
                }
            }
            NodeKind::Array(elem, len) => {
                let size = self.node(*elem).layout.size();
                for i in 0..*len {
                    self.validate_at(*elem, bytes, at + (i * size))?;
                }
            }
            NodeKind::Struct(fields) => self.validate_fields(fields, bytes, at)?,
            NodeKind::Union(tag, variants) => {
                let value = read_uint(bytes, at, tag.size());
                let variant = variants
                    .iter()
                    .find(|v| v.value == value)
                    .ok_or(InvalidValue::InvalidOffset(at))?;
                self.validate_fields(&variant.fields, bytes, at)?;
            }
        }
        Ok(())
    }

    fn validate_fields(
        &self,
        fields: &[NodeField],
        bytes: &[u8],
        at: usize,
    ) -> Result<(), InvalidValue> {
        fields
            .iter()
            .try_for_each(|f| self.validate_at(f.shape, bytes, at + f.offset))
    }

    /// Copies the value of `id` at `src` to `dst`, writing only the bytes its
    /// leaves cover; bytes of `dst` outside every leaf are left as they are.
    /// Copies bytes only, so neither pointer needs to be aligned.
    ///
    /// # Safety
    /// `src` points to a valid value of `id`, and `dst` is writable for one.
    pub(crate) unsafe fn copy_leaves(&self, id: ShapeId, src: *const u8, dst: *mut u8) {
        let node = self.node(id);
        if node.flags.dense {
            // SAFETY: every byte belongs to a leaf.
            unsafe { src.copy_to_nonoverlapping(dst, node.layout.size()) };
            return;
        }

        // SAFETY: each part copied lies within the value, and a union's tag
        // is initialized.
        unsafe {
            match &node.kind {
                NodeKind::Array(elem, len) => {
                    let size = self.node(*elem).layout.size();
                    for i in 0..*len {
                        let at = i * size;
                        self.copy_leaves(*elem, src.add(at), dst.add(at));
                    }
                }
                NodeKind::Struct(fields) => self.copy_fields(fields, src, dst),
                NodeKind::Union(tag, variants) => {
                    let tag_bytes = std::slice::from_raw_parts(src, tag.size());
                    let value = read_uint(tag_bytes, 0, tag.size());
                    src.copy_to_nonoverlapping(dst, tag.size());
                    if let Some(v) = variants.iter().find(|v| v.value == value) {
                        self.copy_fields(&v.fields, src, dst);
                    }
                }
                NodeKind::Leaf(_) | NodeKind::Str(_) => {
                    src.copy_to_nonoverlapping(dst, node.layout.size())
                }
            }
        }
    }

    /// Copies each of `fields` of the value at `src` to `dst`.
    ///
    /// # Safety
    /// As `copy_leaves`, for the value holding `fields`.
    unsafe fn copy_fields(&self, fields: &[NodeField], src: *const u8, dst: *mut u8) {
        for f in fields {
            // SAFETY: the field lies within the value.
            unsafe { self.copy_leaves(f.shape, src.add(f.offset), dst.add(f.offset)) };
        }
    }
}

/// Checks that no name or alias of `items` repeats another.
fn distinct_names<'a>(
    items: impl Iterator<Item = (&'a str, &'a [&'a str])>,
) -> Result<(), ShapeError> {
    let mut names: Vec<&str> = Vec::new();
    for (name, aliases) in items {
        for &name in std::iter::once(&name).chain(aliases) {
            if names.contains(&name) {
                return Err(ShapeError::RepeatedName(name.into()));
            }
            names.push(name);
        }
    }
    Ok(())
}

/// The largest value `tag` holds.
const fn tag_max(tag: Tag) -> u64 {
    u64::MAX >> (64 - (8 * tag.size()))
}

/// The native-endian unsigned integer of `size` bytes, at most 8, at `at`.
pub(crate) fn read_uint(bytes: &[u8], at: usize, size: usize) -> u64 {
    let mut buf = [0u8; 8];
    let src = &bytes[at..(at + size)];
    #[cfg(target_endian = "little")]
    buf[..size].copy_from_slice(src);
    #[cfg(target_endian = "big")]
    buf[(8 - size)..].copy_from_slice(src);
    u64::from_ne_bytes(buf)
}

/// Writes `value` as a native-endian unsigned integer of `size` bytes, at
/// most 8, at the start of `out`. Higher bytes of `value` are dropped.
pub(crate) fn write_uint(out: &mut [u8], size: usize, value: u64) {
    let bytes = value.to_ne_bytes();
    #[cfg(target_endian = "little")]
    out[..size].copy_from_slice(&bytes[..size]);
    #[cfg(target_endian = "big")]
    out[..size].copy_from_slice(&bytes[(8 - size)..]);
}

/// What a view needs to follow children and resolve names.
#[derive(Clone, Copy)]
struct Ctx<'a> {
    shapes: &'a Shapes,
    strings: &'a Strings,
}

impl<'a> Ctx<'a> {
    #[inline]
    fn shape(self, id: ShapeId) -> ShapeRef<'a> {
        ShapeRef { ctx: self, id }
    }
}

/// An interned shape, read-only.
#[derive(Clone, Copy)]
pub struct ShapeRef<'a> {
    ctx: Ctx<'a>,
    id: ShapeId,
}

impl<'a> ShapeRef<'a> {
    /// The shape `id`, which `shapes` holds.
    #[inline]
    pub(crate) fn new(shapes: &'a Shapes, strings: &'a Strings, id: ShapeId) -> Self {
        Ctx { shapes, strings }.shape(id)
    }

    #[inline]
    fn node(&self) -> &'a Node {
        self.ctx.shapes.node(self.id)
    }

    #[inline]
    pub fn id(&self) -> ShapeId {
        self.id
    }

    #[inline]
    pub fn layout(&self) -> Layout {
        self.node().layout
    }

    #[inline]
    pub fn size(&self) -> usize {
        self.node().layout.size()
    }

    #[inline]
    pub fn align(&self) -> usize {
        self.node().layout.align()
    }

    /// The shape's structure.
    pub fn kind(&self) -> ShapeKind<'a> {
        let ctx = self.ctx;
        match &self.node().kind {
            NodeKind::Leaf(leaf) => ShapeKind::Leaf(*leaf),
            NodeKind::Str(cap) => ShapeKind::Str(*cap),
            NodeKind::Array(elem, len) => ShapeKind::Array(ctx.shape(*elem), *len),
            NodeKind::Struct(fields) => ShapeKind::Struct(Fields { ctx, fields }),
            NodeKind::Union(tag, variants) => ShapeKind::Union(*tag, Variants { ctx, variants }),
        }
    }

    #[inline]
    pub fn fingerprint(&self) -> Fingerprint {
        self.node().fingerprint
    }

    /// Every byte of every value belongs to a leaf.
    #[inline]
    pub fn is_dense(&self) -> bool {
        self.node().flags.dense
    }

    /// Some leaf has bit patterns that are not valid values.
    #[inline]
    pub fn needs_validation(&self) -> bool {
        self.node().flags.validated
    }

    /// Some leaf is an `Id`.
    #[inline]
    pub fn has_ids(&self) -> bool {
        self.node().flags.has_ids
    }

    /// Checks that `bytes` are one valid value of this shape.
    #[inline]
    pub fn validate(&self, bytes: &[u8]) -> Result<(), InvalidValue> {
        self.ctx.shapes.validate(self.id, bytes)
    }
}

impl fmt::Debug for ShapeRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShapeRef")
            .field("id", &self.id)
            .field("layout", &self.layout())
            .field("kind", &self.kind())
            .finish()
    }
}

/// The structure of an interned shape.
#[derive(Debug, Clone, Copy)]
pub enum ShapeKind<'a> {
    Leaf(Leaf),
    /// UTF-8 text of at most this many bytes, followed by zeros to the end.
    Str(usize),
    Array(ShapeRef<'a>, usize),
    Struct(Fields<'a>),
    Union(Tag, Variants<'a>),
}

/// The fields of a structure or union variant, ordered by offset.
#[derive(Clone, Copy)]
pub struct Fields<'a> {
    ctx: Ctx<'a>,
    fields: &'a [NodeField],
}

impl<'a> Fields<'a> {
    #[inline]
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    #[inline]
    pub fn get(&self, i: usize) -> Option<FieldRef<'a>> {
        let ctx = self.ctx;
        self.fields.get(i).map(|field| FieldRef { ctx, field })
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = FieldRef<'a>> + use<'a> {
        let ctx = self.ctx;
        self.fields.iter().map(move |field| FieldRef { ctx, field })
    }

    /// The field whose name or alias is `name`.
    pub fn find(&self, name: &str) -> Option<FieldRef<'a>> {
        self.iter().find(|f| f.answers_to(name))
    }
}

impl fmt::Debug for Fields<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// One field of an interned shape.
#[derive(Clone, Copy)]
pub struct FieldRef<'a> {
    ctx: Ctx<'a>,
    field: &'a NodeField,
}

impl<'a> FieldRef<'a> {
    #[inline]
    pub fn name(&self) -> &'a str {
        self.ctx.strings.get(self.field.name)
    }

    /// Former names of the field, in no particular order.
    pub fn aliases(&self) -> impl ExactSizeIterator<Item = &'a str> + use<'a> {
        let strings = self.ctx.strings;
        self.field.aliases.iter().map(move |&a| strings.get(a))
    }

    /// Whether `name` is the field's name or one of its aliases.
    pub fn answers_to(&self, name: &str) -> bool {
        (self.name() == name) || self.aliases().any(|a| a == name)
    }

    /// The field's offset within the whole value, a union's tag included.
    #[inline]
    pub fn offset(&self) -> usize {
        self.field.offset
    }

    #[inline]
    pub fn shape(&self) -> ShapeRef<'a> {
        self.ctx.shape(self.field.shape)
    }
}

impl fmt::Debug for FieldRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Field")
            .field("name", &self.name())
            .field("offset", &self.offset())
            .field("shape", &self.field.shape)
            .finish()
    }
}

/// The variants of a union, ordered by tag value.
#[derive(Clone, Copy)]
pub struct Variants<'a> {
    ctx: Ctx<'a>,
    variants: &'a [NodeVariant],
}

impl<'a> Variants<'a> {
    #[inline]
    pub fn len(&self) -> usize {
        self.variants.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.variants.is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = VariantRef<'a>> + use<'a> {
        let ctx = self.ctx;
        self.variants
            .iter()
            .map(move |variant| VariantRef { ctx, variant })
    }

    /// The variant whose name or alias is `name`.
    pub fn find(&self, name: &str) -> Option<VariantRef<'a>> {
        self.iter().find(|v| v.answers_to(name))
    }

    /// The variant whose tag value is `value`.
    pub fn by_value(&self, value: u64) -> Option<VariantRef<'a>> {
        self.iter().find(|v| v.value() == value)
    }
}

impl fmt::Debug for Variants<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// One variant of an interned union.
#[derive(Clone, Copy)]
pub struct VariantRef<'a> {
    ctx: Ctx<'a>,
    variant: &'a NodeVariant,
}

impl<'a> VariantRef<'a> {
    #[inline]
    pub fn name(&self) -> &'a str {
        self.ctx.strings.get(self.variant.name)
    }

    /// Former names of the variant, in no particular order.
    pub fn aliases(&self) -> impl ExactSizeIterator<Item = &'a str> + use<'a> {
        let strings = self.ctx.strings;
        self.variant.aliases.iter().map(move |&a| strings.get(a))
    }

    /// Whether `name` is the variant's name or one of its aliases.
    pub fn answers_to(&self, name: &str) -> bool {
        (self.name() == name) || self.aliases().any(|a| a == name)
    }

    /// The tag value selecting the variant.
    #[inline]
    pub fn value(&self) -> u64 {
        self.variant.value
    }

    #[inline]
    pub fn fields(&self) -> Fields<'a> {
        Fields {
            ctx: self.ctx,
            fields: &self.variant.fields,
        }
    }
}

impl fmt::Debug for VariantRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Variant")
            .field("name", &self.name())
            .field("value", &self.value())
            .field("fields", &self.fields())
            .finish()
    }
}
