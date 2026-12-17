use std::{alloc::Layout, mem::offset_of};

use crate::{Id, utils::str_eq};

/// The layout of a value: its size, alignment and structure.
///
/// Shapes are only built through their constructors, which check that
/// every field lies within the value, is aligned, and overlaps no other
/// field. The flags are derived from the structure.
#[derive(Debug)]
pub struct Shape {
    layout: Layout,
    kind: Kind,
    flags: Flags,
    fingerprint: Fingerprint,
}

impl PartialEq for Shape {
    /// Shapes are equal when their layouts and structures are, names and
    /// aliases included. Fingerprints are compared first, as a fast test.
    fn eq(&self, other: &Self) -> bool {
        (self.fingerprint == other.fingerprint)
            && (self.layout == other.layout)
            && (self.kind == other.kind)
    }
}

impl Eq for Shape {}

/// Hashes identifying a shape. Equal fingerprints are a fast test, confirmed
/// by comparing the shapes themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint {
    /// Names and kinds, recursively, independent of field order. Two shapes
    /// with equal logical content describe the same schema.
    pub logical: u64,
    /// The logical content plus size, alignment, offsets, tag width and tag
    /// values. Two shapes with equal physical content lay values out
    /// identically.
    pub physical: u64,
}

/// A value with no parts: a number, a `bool`, or an `Id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Leaf {
    Bool,
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
    Id,
}

impl Leaf {
    /// Every leaf.
    pub const ALL: [Leaf; 12] = [
        Leaf::Bool,
        Leaf::U8,
        Leaf::U16,
        Leaf::U32,
        Leaf::U64,
        Leaf::I8,
        Leaf::I16,
        Leaf::I32,
        Leaf::I64,
        Leaf::F32,
        Leaf::F64,
        Leaf::Id,
    ];

    /// The name of the Rust type the leaf maps to, which names it in every
    /// schema.
    pub const fn name(self) -> &'static str {
        match self {
            Leaf::Bool => "bool",
            Leaf::U8 => "u8",
            Leaf::U16 => "u16",
            Leaf::U32 => "u32",
            Leaf::U64 => "u64",
            Leaf::I8 => "i8",
            Leaf::I16 => "i16",
            Leaf::I32 => "i32",
            Leaf::I64 => "i64",
            Leaf::F32 => "f32",
            Leaf::F64 => "f64",
            Leaf::Id => "Id",
        }
    }

    /// The shape of the Rust type the leaf maps to.
    pub const fn shape(self) -> &'static Shape {
        match self {
            Leaf::Bool => <bool as Native>::SHAPE,
            Leaf::U8 => <u8 as Native>::SHAPE,
            Leaf::U16 => <u16 as Native>::SHAPE,
            Leaf::U32 => <u32 as Native>::SHAPE,
            Leaf::U64 => <u64 as Native>::SHAPE,
            Leaf::I8 => <i8 as Native>::SHAPE,
            Leaf::I16 => <i16 as Native>::SHAPE,
            Leaf::I32 => <i32 as Native>::SHAPE,
            Leaf::I64 => <i64 as Native>::SHAPE,
            Leaf::F32 => <f32 as Native>::SHAPE,
            Leaf::F64 => <f64 as Native>::SHAPE,
            Leaf::Id => <Id as Native>::SHAPE,
        }
    }

    /// Whether some bit patterns of the leaf are not valid values.
    pub const fn needs_validation(self) -> bool {
        matches!(self, Leaf::Bool | Leaf::Id)
    }

    /// The leaf's byte in fingerprints. Part of the serialized format: these
    /// values never change.
    pub(crate) const fn code(self) -> u8 {
        match self {
            Leaf::Bool => 1,
            Leaf::U8 => 2,
            Leaf::U16 => 3,
            Leaf::U32 => 4,
            Leaf::U64 => 5,
            Leaf::I8 => 6,
            Leaf::I16 => 7,
            Leaf::I32 => 8,
            Leaf::I64 => 9,
            Leaf::F32 => 10,
            Leaf::F64 => 11,
            Leaf::Id => 12,
        }
    }
}

#[derive(Debug)]
pub enum Kind {
    Leaf(Leaf),
    Str(usize),
    Array(&'static Shape, usize),
    Struct(&'static [Field]),
    Union(Tag, &'static [Variant]),
}

impl PartialEq for Kind {
    /// Fields and variants are compared by name, in any order: within one
    /// structure or union, no two share a name.
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Kind::Leaf(a), Kind::Leaf(b)) => a == b,
            (Kind::Str(a), Kind::Str(b)) => a == b,
            (Kind::Array(a, n), Kind::Array(b, m)) => (n == m) && (a == b),
            (Kind::Struct(a), Kind::Struct(b)) => same_items(a, b),
            (Kind::Union(t, a), Kind::Union(u, b)) => (t == u) && same_items(a, b),
            _ => false,
        }
    }
}

impl Eq for Kind {}

/// Whether `a` and `b` hold equal items, in any order. No two items of
/// either are equal.
fn same_items<T: PartialEq>(a: &[T], b: &[T]) -> bool {
    (a.len() == b.len()) && a.iter().all(|x| b.contains(x))
}

/// The integer type of a union's tag, stored at offset 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tag {
    U8,
    U16,
    U32,
    U64,
}

impl Tag {
    #[inline]
    pub const fn size(self) -> usize {
        match self {
            Tag::U8 => 1,
            Tag::U16 => 2,
            Tag::U32 => 4,
            Tag::U64 => 8,
        }
    }
}

/// A named field at a byte offset within its parent. Its aliases are former
/// names, matched when data saved under an older shape is loaded.
#[derive(Debug, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub offset: usize,
    pub shape: &'static Shape,
}

impl Field {
    #[inline]
    pub const fn new(name: &'static str, offset: usize, shape: &'static Shape) -> Self {
        Self {
            name,
            aliases: &[],
            offset,
            shape,
        }
    }

    /// The field, also answering to `aliases`.
    #[inline]
    pub const fn with_aliases(self, aliases: &'static [&'static str]) -> Self {
        Self { aliases, ..self }
    }
}

/// One arm of a union: the tag value selecting it, and its fields at
/// offsets within the whole union. Its aliases are former names, matched
/// when data saved under an older shape is loaded.
#[derive(Debug)]
pub struct Variant {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub value: u64,
    pub fields: &'static [Field],
}

impl PartialEq for Variant {
    fn eq(&self, other: &Self) -> bool {
        (self.name == other.name)
            && (self.aliases == other.aliases)
            && (self.value == other.value)
            && same_items(self.fields, other.fields)
    }
}

impl Eq for Variant {}

impl Variant {
    #[inline]
    pub const fn new(name: &'static str, value: u64, fields: &'static [Field]) -> Self {
        Self {
            name,
            aliases: &[],
            value,
            fields,
        }
    }

    /// The variant, also answering to `aliases`.
    #[inline]
    pub const fn with_aliases(self, aliases: &'static [&'static str]) -> Self {
        Self { aliases, ..self }
    }
}

/// Whether `s` is `name` or one of `aliases`.
const fn answers_to(name: &str, aliases: &[&str], s: &str) -> bool {
    if str_eq(name, s) {
        return true;
    }
    let mut i = 0;
    while i < aliases.len() {
        if str_eq(aliases[i], s) {
            return true;
        }
        i += 1;
    }
    false
}

/// Whether some name or alias of `a` is a name or alias of `b`.
const fn share_a_name(a: (&str, &[&str]), b: (&str, &[&str])) -> bool {
    if answers_to(b.0, b.1, a.0) {
        return true;
    }
    let mut i = 0;
    while i < a.1.len() {
        if answers_to(b.0, b.1, a.1[i]) {
            return true;
        }
        i += 1;
    }
    false
}

/// Whether some alias repeats `name` or an earlier alias.
const fn repeats_a_name(name: &str, aliases: &[&str]) -> bool {
    let mut i = 0;
    while i < aliases.len() {
        if answers_to(name, slice_to(aliases, i), aliases[i]) {
            return true;
        }
        i += 1;
    }
    false
}

/// The first `len` items of `items`.
const fn slice_to<'a>(items: &'a [&'a str], len: usize) -> &'a [&'a str] {
    items.split_at(len).0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Flags {
    /// Every byte belongs to a leaf: no padding, in any arm.
    pub(crate) dense: bool,
    /// Some leaf has bit patterns that are not valid values.
    pub(crate) validated: bool,
    /// Some leaf is an `Id`.
    pub(crate) has_ids: bool,
}

impl Flags {
    /// The flags of the leaf `leaf`.
    pub(crate) const fn leaf(leaf: Leaf) -> Self {
        Self {
            dense: true,
            validated: leaf.needs_validation(),
            has_ids: matches!(leaf, Leaf::Id),
        }
    }
}

impl Shape {
    /// The leaf `leaf`, at the size and alignment of the Rust type it maps
    /// to.
    const fn leaf(leaf: Leaf, layout: Layout) -> Self {
        Self {
            layout,
            kind: Kind::Leaf(leaf),
            flags: Flags::leaf(leaf),
            fingerprint: leaf_print(leaf.code()),
        }
    }

    /// UTF-8 text of at most `cap` bytes, stored in `cap` bytes: the text,
    /// then zeros to the end. The text holds no NUL.
    pub const fn str(cap: usize) -> Self {
        Self {
            layout: value_layout(cap, 1),
            kind: Kind::Str(cap),
            flags: Flags {
                dense: true,
                validated: true,
                has_ids: false,
            },
            fingerprint: str_print(cap),
        }
    }

    /// `len` consecutive values of `elem`.
    pub const fn array(elem: &'static Shape, len: usize) -> Self {
        let size = match elem.size().checked_mul(len) {
            Some(size) => size,
            None => panic!("array shape size overflows usize"),
        };

        Self {
            layout: value_layout(size, elem.align()),
            kind: Kind::Array(elem, len),
            flags: elem.flags,
            fingerprint: array_print(elem.fingerprint, len),
        }
    }

    /// A struct of `fields` within a value of `size` bytes aligned to `align`.
    ///
    /// # Panics
    /// Panics if `align` is not a power of two, `size` is not a multiple of
    /// it or exceeds `isize::MAX`, or any field is out of bounds, misaligned,
    /// over-aligned for the struct, or overlaps another.
    pub const fn structure(size: usize, align: usize, fields: &'static [Field]) -> Self {
        let layout = value_layout(size, align);
        check_fields(size, align, 0, fields);

        let mut flags = Flags {
            dense: true,
            validated: false,
            has_ids: false,
        };

        let covered = merge_fields(&mut flags, fields);
        flags.dense = flags.dense && (covered == size);

        Self {
            layout,
            kind: Kind::Struct(fields),
            flags,
            fingerprint: struct_print(size, align, field_sums(fields)),
        }
    }

    /// A struct whose `fields` cover every byte of it.
    ///
    /// # Panics
    /// Panics on any condition `structure` rejects, or if some byte of the
    /// struct lies outside every field.
    pub const fn exact_structure(size: usize, align: usize, fields: &'static [Field]) -> Self {
        let shape = Self::structure(size, align, fields);
        let mut covered = 0;
        let mut i = 0;
        while i < fields.len() {
            covered += fields[i].shape.size();
            i += 1;
        }
        if covered != size {
            panic!("fields do not cover every byte of the struct");
        }
        shape
    }

    /// A tagged union: `tag` at offset 0, and each variant's fields at
    /// offsets past it.
    ///
    /// # Panics
    /// Panics on any condition `structure` rejects, for any variant, if a
    /// field overlaps the tag, if the tag does not fit, or if two variants
    /// share a tag value or a value does not fit in the tag.
    pub const fn union(size: usize, align: usize, tag: Tag, variants: &'static [Variant]) -> Self {
        let layout = value_layout(size, align);
        if tag.size() > size {
            panic!("union tag does not fit in the union");
        }
        if align < tag.size() {
            panic!("union is less aligned than its tag");
        }

        let max = match tag {
            Tag::U8 => u8::MAX as u64,
            Tag::U16 => u16::MAX as u64,
            Tag::U32 => u32::MAX as u64,
            Tag::U64 => u64::MAX,
        };

        let mut flags = Flags {
            dense: true,
            validated: true,
            has_ids: false,
        };
        let mut sums = Fingerprint {
            logical: 0,
            physical: 0,
        };
        let mut i = 0;
        while i < variants.len() {
            let v = &variants[i];
            if v.value > max {
                panic!("union variant value does not fit in its tag");
            }
            if repeats_a_name(v.name, v.aliases) {
                panic!("a variant's aliases repeat its names");
            }

            let mut j = i + 1;
            while j < variants.len() {
                let w = &variants[j];
                if w.value == v.value {
                    panic!("union variants share a tag value");
                }
                if share_a_name((v.name, v.aliases), (w.name, w.aliases)) {
                    panic!("union variants share a name");
                }
                j += 1;
            }

            check_fields(size, align, tag.size(), v.fields);
            let covered = merge_fields(&mut flags, v.fields);
            flags.dense = flags.dense && ((tag.size() + covered) == size);

            sums = add_prints(sums, variant_term(v.name, v.value, field_sums(v.fields)));
            i += 1;
        }

        Self {
            layout,
            kind: Kind::Union(tag, variants),
            flags,
            fingerprint: union_print(size, align, tag.size(), sums),
        }
    }

    /// `self`, checked to have exactly `layout`.
    ///
    /// # Panics
    /// Panics if the shape's size or alignment differs from `layout`'s.
    pub const fn expect_layout(self, layout: Layout) -> Self {
        if (self.layout.size() != layout.size()) || (self.layout.align() != layout.align()) {
            panic!("shape layout differs from the expected layout");
        }
        self
    }

    #[inline]
    pub const fn layout(&self) -> Layout {
        self.layout
    }

    #[inline]
    pub const fn size(&self) -> usize {
        self.layout.size()
    }

    #[inline]
    pub const fn align(&self) -> usize {
        self.layout.align()
    }

    #[inline]
    pub const fn kind(&self) -> &Kind {
        &self.kind
    }

    /// Every byte of every value belongs to a leaf.
    #[inline]
    pub const fn is_dense(&self) -> bool {
        self.flags.dense
    }

    /// Some leaf has bit patterns that are not valid values.
    #[inline]
    pub const fn needs_validation(&self) -> bool {
        self.flags.validated
    }

    /// Some leaf is an `Id`.
    #[inline]
    pub const fn has_ids(&self) -> bool {
        self.flags.has_ids
    }

    #[inline]
    pub const fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }
}

/// The bytes of the kinds that are not leaves in fingerprints, after the
/// leaves' bytes. Part of the serialized format: these values never change.
const STR: u8 = 16;
const ARRAY: u8 = 13;
const STRUCT: u8 = 14;
const UNION: u8 = 15;

/// FNV-1a, 64-bit, over little-endian integers and the bytes of strings.
#[derive(Clone, Copy)]
struct Fnv(u64);

impl Fnv {
    const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    const fn bytes(mut self, bytes: &[u8]) -> Self {
        let mut i = 0;
        while i < bytes.len() {
            self.0 = (self.0 ^ (bytes[i] as u64)).wrapping_mul(0x0000_0100_0000_01b3);
            i += 1;
        }
        self
    }

    const fn u8(self, v: u8) -> Self {
        self.bytes(&[v])
    }

    const fn u64(self, v: u64) -> Self {
        self.bytes(&v.to_le_bytes())
    }

    const fn usize(self, v: usize) -> Self {
        self.u64(v as u64)
    }

    /// A string, prefixed by its length so that adjacent strings cannot
    /// run together.
    const fn str(self, s: &str) -> Self {
        self.usize(s.len()).bytes(s.as_bytes())
    }

    const fn finish(self) -> u64 {
        self.0
    }
}

/// Per-field hashes summed, so that field order does not matter. Names
/// within one parent are distinct, so no two terms cancel.
const fn field_sums(fields: &'static [Field]) -> Fingerprint {
    let mut sums = Fingerprint {
        logical: 0,
        physical: 0,
    };
    let mut i = 0;
    while i < fields.len() {
        let f = &fields[i];
        sums = add_prints(sums, field_term(f.name, f.offset, f.shape.fingerprint));
        i += 1;
    }
    sums
}

/// The fingerprint of a leaf whose byte is `code`.
const fn leaf_print(code: u8) -> Fingerprint {
    let code = Fnv::new().u8(code).finish();
    Fingerprint {
        logical: code,
        physical: code,
    }
}

/// The fingerprint of text of at most `cap` bytes.
pub(crate) const fn str_print(cap: usize) -> Fingerprint {
    let code = Fnv::new().u8(STR).usize(cap).finish();
    Fingerprint {
        logical: code,
        physical: code,
    }
}

/// The fingerprint of `len` values of a shape fingerprinted `elem`.
pub(crate) const fn array_print(elem: Fingerprint, len: usize) -> Fingerprint {
    Fingerprint {
        logical: Fnv::new().u8(ARRAY).u64(elem.logical).usize(len).finish(),
        physical: Fnv::new().u8(ARRAY).u64(elem.physical).usize(len).finish(),
    }
}

/// One field's term in its parent's sum.
pub(crate) const fn field_term(name: &str, offset: usize, shape: Fingerprint) -> Fingerprint {
    let name = Fnv::new().str(name);
    Fingerprint {
        logical: name.u64(shape.logical).finish(),
        physical: name.usize(offset).u64(shape.physical).finish(),
    }
}

/// The fingerprint of a struct whose fields sum to `sums`.
pub(crate) const fn struct_print(size: usize, align: usize, sums: Fingerprint) -> Fingerprint {
    Fingerprint {
        logical: Fnv::new().u8(STRUCT).u64(sums.logical).finish(),
        physical: Fnv::new()
            .u8(STRUCT)
            .usize(size)
            .usize(align)
            .u64(sums.physical)
            .finish(),
    }
}

/// One variant's term in its union's sum, given its fields' sum.
pub(crate) const fn variant_term(name: &str, value: u64, fields: Fingerprint) -> Fingerprint {
    let name = Fnv::new().str(name);
    Fingerprint {
        logical: name.u64(fields.logical).finish(),
        physical: name.u64(value).u64(fields.physical).finish(),
    }
}

/// The fingerprint of a union whose variants sum to `sums`.
pub(crate) const fn union_print(
    size: usize,
    align: usize,
    tag_size: usize,
    sums: Fingerprint,
) -> Fingerprint {
    Fingerprint {
        logical: Fnv::new().u8(UNION).u64(sums.logical).finish(),
        physical: Fnv::new()
            .u8(UNION)
            .usize(size)
            .usize(align)
            .usize(tag_size)
            .u64(sums.physical)
            .finish(),
    }
}

/// `a` and `b` added term by term.
pub(crate) const fn add_prints(a: Fingerprint, b: Fingerprint) -> Fingerprint {
    Fingerprint {
        logical: a.logical.wrapping_add(b.logical),
        physical: a.physical.wrapping_add(b.physical),
    }
}

/// The layout of a value of `size` bytes aligned to `align`.
const fn value_layout(size: usize, align: usize) -> Layout {
    if !align.is_power_of_two() {
        panic!("shape alignment is not a power of two");
    }
    if !size.is_multiple_of(align) {
        panic!("shape size is not a multiple of its alignment");
    }
    match Layout::from_size_align(size, align) {
        Ok(layout) => layout,
        Err(_) => panic!("shape size exceeds isize::MAX"),
    }
}

/// Checks that every field lies in `[start, size)`, is aligned, is no more
/// aligned than `align`, and overlaps no other field, and that no two names or
/// aliases of the fields are equal.
const fn check_fields(size: usize, align: usize, start: usize, fields: &'static [Field]) {
    let mut i = 0;
    while i < fields.len() {
        let f = &fields[i];
        let end = match f.offset.checked_add(f.shape.size()) {
            Some(end) => end,
            None => panic!("field end overflows usize"),
        };
        if (f.offset < start) || (end > size) {
            panic!("field lies outside its parent");
        }
        if !f.offset.is_multiple_of(f.shape.align()) {
            panic!("field is misaligned");
        }
        if f.shape.align() > align {
            panic!("field is more aligned than its parent");
        }
        if repeats_a_name(f.name, f.aliases) {
            panic!("a field's aliases repeat its names");
        }
        i += 1;
    }

    // Every field's end is now known to fit in `size`.
    let mut i = 0;
    while i < fields.len() {
        let f = &fields[i];
        let mut j = i + 1;
        while j < fields.len() {
            let g = &fields[j];
            if share_a_name((f.name, f.aliases), (g.name, g.aliases)) {
                panic!("fields share a name");
            }
            let empty = (f.shape.size() == 0) || (g.shape.size() == 0);
            let disjoint = ((f.offset + f.shape.size()) <= g.offset)
                || ((g.offset + g.shape.size()) <= f.offset);
            if !(empty || disjoint) {
                panic!("fields overlap");
            }
            j += 1;
        }
        i += 1;
    }
}

/// Folds the flags of `fields` into `flags`, returning the bytes they cover.
/// `fields` are known to be disjoint.
const fn merge_fields(flags: &mut Flags, fields: &'static [Field]) -> usize {
    let mut covered = 0;
    let mut i = 0;
    while i < fields.len() {
        let s = fields[i].shape;
        flags.dense = flags.dense && s.flags.dense;
        flags.validated = flags.validated || s.flags.validated;
        flags.has_ids = flags.has_ids || s.flags.has_ids;
        covered += s.size();
        i += 1;
    }
    covered
}

/// A type whose layout is fully described by a [`Shape`].
///
/// # Safety
/// - `SHAPE` matches `Self`'s actual size, alignment, and every field's
///   offset and shape.
/// - Every byte that no field covers is padding.
/// - Every bit pattern that passes `SHAPE`'s validation is a valid `Self`.
pub unsafe trait Native: Copy + Send + Sync + 'static {
    const SHAPE: &'static Shape;
}

macro_rules! native_leaf {
    ($($ty:ty => $leaf:ident),+ $(,)?) => {$(
        // SAFETY: a leaf of the type's own size and alignment, validated
        // per its kind.
        unsafe impl Native for $ty {
            const SHAPE: &'static Shape = &Shape::leaf(Leaf::$leaf, Layout::new::<$ty>());
        }
    )+};
}

native_leaf! {
    bool => Bool,
    u8 => U8,
    u16 => U16,
    u32 => U32,
    u64 => U64,
    i8 => I8,
    i16 => I16,
    i32 => I32,
    i64 => I64,
    f32 => F32,
    f64 => F64,
    Id => Id,
}

// SAFETY: arrays are `N` contiguous `T`s with no padding between them.
unsafe impl<T: Native, const N: usize> Native for [T; N] {
    const SHAPE: &'static Shape = &Shape::array(T::SHAPE, N);
}

// SAFETY: an empty struct with no bytes.
unsafe impl Native for () {
    const SHAPE: &'static Shape = &Shape::structure(0, 1, &[]);
}

macro_rules! native_tuple {
    ($(($idx:tt, $T:ident)),+) => {
        // SAFETY: each element is a field at its real offset, found by
        // `offset_of!`.
        unsafe impl<$($T: Native),+> Native for ($($T,)+) {
            const SHAPE: &'static Shape = &Shape::structure(
                size_of::<Self>(),
                align_of::<Self>(),
                &[$(Field::new(stringify!($idx), offset_of!(Self, $idx), $T::SHAPE)),+],
            );
        }
    };
}

native_tuple!((0, A));
native_tuple!((0, A), (1, B));
native_tuple!((0, A), (1, B), (2, C));
native_tuple!((0, A), (1, B), (2, C), (3, D));
native_tuple!((0, A), (1, B), (2, C), (3, D), (4, E));
native_tuple!((0, A), (1, B), (2, C), (3, D), (4, E), (5, F));
native_tuple!((0, A), (1, B), (2, C), (3, D), (4, E), (5, F), (6, G));
native_tuple!(
    (0, A),
    (1, B),
    (2, C),
    (3, D),
    (4, E),
    (5, F),
    (6, G),
    (7, H)
);
