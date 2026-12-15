use std::{alloc::Layout, mem::offset_of};

use crate::{HasMeta, Id, utils::str_eq};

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

#[derive(Debug)]
pub enum Kind {
    Id,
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
    Bool,
    Str(usize),
    Array(&'static Shape, usize),
    Struct(&'static [Field]),
    Union(Tag, &'static [Variant]),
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

/// A named field at a byte offset within its parent.
#[derive(Debug)]
pub struct Field {
    pub name: &'static str,
    pub offset: usize,
    pub shape: &'static Shape,
}

impl Field {
    #[inline]
    pub const fn new(name: &'static str, offset: usize, shape: &'static Shape) -> Self {
        Self {
            name,
            offset,
            shape,
        }
    }
}

/// One arm of a union: the tag value selecting it, and its fields at
/// offsets within the whole union.
#[derive(Debug)]
pub struct Variant {
    pub name: &'static str,
    pub value: u64,
    pub fields: &'static [Field],
}

impl Variant {
    #[inline]
    pub const fn new(name: &'static str, value: u64, fields: &'static [Field]) -> Self {
        Self {
            name,
            value,
            fields,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Flags {
    /// Every byte belongs to a leaf: no padding, in any arm.
    dense: bool,
    /// Some leaf has bit patterns that are not valid values.
    validated: bool,
    /// Some leaf is an `Id`.
    has_ids: bool,
}

impl Shape {
    /// A leaf of the given kind, at the size and alignment of the Rust type
    /// `Native` maps it to.
    const fn leaf(kind: Kind, layout: Layout) -> Self {
        let validated = matches!(kind, Kind::Bool | Kind::Id);
        let has_ids = matches!(kind, Kind::Id);
        let code = Fnv::new().u8(kind.code()).finish();

        Self {
            layout,
            kind,
            flags: Flags {
                dense: true,
                validated,
                has_ids,
            },
            fingerprint: Fingerprint {
                logical: code,
                physical: code,
            },
        }
    }

    /// UTF-8 text of at most `cap` bytes, stored in `cap` bytes: the text,
    /// then zeros to the end. The text holds no NUL.
    pub const fn str(cap: usize) -> Self {
        let code = Fnv::new().u8(STR).usize(cap).finish();
        Self {
            layout: value_layout(cap, 1),
            kind: Kind::Str(cap),
            flags: Flags {
                dense: true,
                validated: true,
                has_ids: false,
            },
            fingerprint: Fingerprint {
                logical: code,
                physical: code,
            },
        }
    }

    /// `len` consecutive values of `elem`.
    pub const fn array(elem: &'static Shape, len: usize) -> Self {
        let size = match elem.size().checked_mul(len) {
            Some(size) => size,
            None => panic!("array shape size overflows usize"),
        };

        let fingerprint = Fingerprint {
            logical: Fnv::new()
                .u8(ARRAY)
                .u64(elem.fingerprint.logical)
                .usize(len)
                .finish(),
            physical: Fnv::new()
                .u8(ARRAY)
                .u64(elem.fingerprint.physical)
                .usize(len)
                .finish(),
        };

        Self {
            layout: value_layout(size, elem.align()),
            kind: Kind::Array(elem, len),
            flags: elem.flags,
            fingerprint,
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

        let sums = field_sums(fields);
        let fingerprint = Fingerprint {
            logical: Fnv::new().u8(STRUCT).u64(sums.logical).finish(),
            physical: Fnv::new()
                .u8(STRUCT)
                .usize(size)
                .usize(align)
                .u64(sums.physical)
                .finish(),
        };

        Self {
            layout,
            kind: Kind::Struct(fields),
            flags,
            fingerprint,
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
            let mut j = i + 1;
            while j < variants.len() {
                if variants[j].value == v.value {
                    panic!("union variants share a tag value");
                }
                if str_eq(variants[j].name, v.name) {
                    panic!("union variants share a name");
                }
                j += 1;
            }

            check_fields(size, align, tag.size(), v.fields);
            let covered = merge_fields(&mut flags, v.fields);
            flags.dense = flags.dense && ((tag.size() + covered) == size);

            let fields = field_sums(v.fields);
            let name = Fnv::new().str(v.name);
            sums.logical = sums.logical.wrapping_add(name.u64(fields.logical).finish());
            sums.physical = sums
                .physical
                .wrapping_add(name.u64(v.value).u64(fields.physical).finish());
            i += 1;
        }

        let fingerprint = Fingerprint {
            logical: Fnv::new().u8(UNION).u64(sums.logical).finish(),
            physical: Fnv::new()
                .u8(UNION)
                .usize(size)
                .usize(align)
                .usize(tag.size())
                .u64(sums.physical)
                .finish(),
        };

        Self {
            layout,
            kind: Kind::Union(tag, variants),
            flags,
            fingerprint,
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
    /// Copies the value at `src` to `dst`, writing only the bytes its leaves
    /// cover. Bytes of `dst` outside every leaf are left as they are.
    ///
    /// # Safety
    /// `src` points to a valid value of this shape, and `dst` is writable for
    /// one.
    pub(crate) unsafe fn copy_value(&self, src: *const u8, dst: *mut u8) {
        if self.is_dense() {
            // SAFETY: every byte belongs to a leaf.
            unsafe { src.copy_to_nonoverlapping(dst, self.size()) };
            return;
        }

        // SAFETY: each part copied lies within the value.
        unsafe {
            match &self.kind {
                Kind::Array(elem, len) => {
                    for i in 0..*len {
                        let at = i * elem.size();
                        elem.copy_value(src.add(at), dst.add(at));
                    }
                }
                Kind::Struct(fields) => copy_fields(fields, src, dst),
                Kind::Union(tag, variants) => {
                    let tag_bytes = std::slice::from_raw_parts(src, tag.size());
                    let value = read_uint(tag_bytes, 0, tag.size());
                    src.copy_to_nonoverlapping(dst, tag.size());
                    if let Some(v) = variants.iter().find(|v| v.value == value) {
                        copy_fields(v.fields, src, dst);
                    }
                }
                _ => src.copy_to_nonoverlapping(dst, self.size()),
            }
        }
    }

    /// Checks that `bytes`, one value of this shape, form a valid value:
    /// `bytes` has a length that is the same as the shape size, every
    /// `Bool` is 0 or 1, every `Id` has a non-zero version, every `Str` is
    /// UTF-8 followed only by zeros, and every union tag selects a variant,
    /// whose fields are checked in turn.
    pub fn validate(&self, bytes: &[u8]) -> Result<(), InvalidValue> {
        let exp = self.size();
        let got = bytes.len();

        if exp != got {
            return Err(InvalidValue::SizeMismatch { exp, got });
        }

        self.validate_at(bytes, 0)
    }

    /// Checks the value of this shape at offset `at` of `bytes`.
    fn validate_at(&self, bytes: &[u8], at: usize) -> Result<(), InvalidValue> {
        if !self.flags.validated {
            return Ok(());
        }

        match &self.kind {
            Kind::Bool => {
                if bytes[at] > 1 {
                    return Err(InvalidValue::InvalidOffset(at));
                }
            }
            Kind::Id => {
                let version = at + offset_of!(Id, version);
                if read_uint(bytes, version, 4) == 0 {
                    return Err(InvalidValue::InvalidOffset(version));
                }
            }
            Kind::Str(cap) => {
                let text = &bytes[at..(at + cap)];
                let len = text.iter().position(|&b| b == 0).unwrap_or(*cap);
                if std::str::from_utf8(&text[..len]).is_err() {
                    return Err(InvalidValue::InvalidOffset(at));
                }
                if let Some(i) = text[len..].iter().position(|&b| b != 0) {
                    return Err(InvalidValue::InvalidOffset(at + len + i));
                }
            }
            Kind::Array(elem, len) => {
                for i in 0..*len {
                    elem.validate_at(bytes, at + (i * elem.size()))?;
                }
            }
            Kind::Struct(fields) => validate_fields(fields, bytes, at)?,
            Kind::Union(tag, variants) => {
                let value = read_uint(bytes, at, tag.size());
                let variant = variants
                    .iter()
                    .find(|v| v.value == value)
                    .ok_or(InvalidValue::InvalidOffset(at))?;
                validate_fields(variant.fields, bytes, at)?;
            }
            _ => {}
        }

        Ok(())
    }

    #[inline]
    pub const fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }

    /// Whether `self` and `other` lay values out identically: the same size,
    /// alignment and kind, with fields matched by name at the same offsets
    /// with physically equal shapes, and variants matched by name with the
    /// same tag values.
    pub fn physically_eq(&self, other: &Shape) -> bool {
        if std::ptr::eq(self, other) {
            return true;
        }
        if (self.fingerprint != other.fingerprint) || (self.layout != other.layout) {
            return false;
        }
        match (&self.kind, &other.kind) {
            (Kind::Array(a, m), Kind::Array(b, n)) => (m == n) && a.physically_eq(b),
            (Kind::Struct(a), Kind::Struct(b)) => fields_physically_eq(a, b),
            (Kind::Union(s, a), Kind::Union(t, b)) => {
                (s == t)
                    && (a.len() == b.len())
                    && a.iter().all(|v| {
                        b.iter().any(|w| {
                            (v.name == w.name)
                                && (v.value == w.value)
                                && fields_physically_eq(v.fields, w.fields)
                        })
                    })
            }
            (a, b) => a.is_leaf() && (a.code() == b.code()),
        }
    }
}

impl Kind {
    /// The kind's byte in fingerprints. Part of the serialized format: these
    /// values never change.
    const fn code(&self) -> u8 {
        match self {
            Kind::Bool => 1,
            Kind::U8 => 2,
            Kind::U16 => 3,
            Kind::U32 => 4,
            Kind::U64 => 5,
            Kind::I8 => 6,
            Kind::I16 => 7,
            Kind::I32 => 8,
            Kind::I64 => 9,
            Kind::F32 => 10,
            Kind::F64 => 11,
            Kind::Id => 12,
            Kind::Str(..) => STR,
            Kind::Array(..) => ARRAY,
            Kind::Struct(..) => STRUCT,
            Kind::Union(..) => UNION,
        }
    }

    const fn is_leaf(&self) -> bool {
        !matches!(self, Kind::Array(..) | Kind::Struct(..) | Kind::Union(..))
    }
}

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
        let name = Fnv::new().str(f.name);
        let print = f.shape.fingerprint;
        sums.logical = sums.logical.wrapping_add(name.u64(print.logical).finish());
        sums.physical = sums
            .physical
            .wrapping_add(name.usize(f.offset).u64(print.physical).finish());
        i += 1;
    }
    sums
}

/// Whether every field of `a` has a field of `b` with the same name and
/// offset and a physically equal shape, and the two have as many fields.
fn fields_physically_eq(a: &[Field], b: &[Field]) -> bool {
    (a.len() == b.len())
        && a.iter().all(|f| {
            b.iter().any(|g| {
                (f.name == g.name) && (f.offset == g.offset) && f.shape.physically_eq(g.shape)
            })
        })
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
/// aligned than `align`, and overlaps no other field or shares its name.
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
        i += 1;
    }

    // Every field's end is now known to fit in `size`.
    let mut i = 0;
    while i < fields.len() {
        let f = &fields[i];
        let mut j = i + 1;
        while j < fields.len() {
            let g = &fields[j];
            if str_eq(f.name, g.name) {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidValue {
    #[error("expected shape size {exp}, got bytes length {got}")]
    SizeMismatch { exp: usize, got: usize },
    #[error("the leaf or union tag at byte {0} is out of range")]
    InvalidOffset(usize),
}

/// Checks each of `fields`, at offsets past `at`.
fn validate_fields(fields: &[Field], bytes: &[u8], at: usize) -> Result<(), InvalidValue> {
    fields
        .iter()
        .try_for_each(|f| f.shape.validate_at(bytes, at + f.offset))
}

/// Copies each of `fields` from the value at `src` to `dst`.
///
/// # Safety
/// As `Shape::copy_value`, for the structure holding `fields`.
unsafe fn copy_fields(fields: &[Field], src: *const u8, dst: *mut u8) {
    for f in fields {
        // SAFETY: the field lies within the value.
        unsafe { f.shape.copy_value(src.add(f.offset), dst.add(f.offset)) };
    }
}

/// The native-endian unsigned integer of `size` bytes, at most 8, at `at`.
fn read_uint(bytes: &[u8], at: usize, size: usize) -> u64 {
    let mut buf = [0u8; 8];
    let src = &bytes[at..(at + size)];
    #[cfg(target_endian = "little")]
    buf[..size].copy_from_slice(src);
    #[cfg(target_endian = "big")]
    buf[(8 - size)..].copy_from_slice(src);
    u64::from_ne_bytes(buf)
}

/// Writes `value` as a native-endian unsigned integer of `size` bytes, at
/// most 8, at the start of `out`.
pub(crate) fn write_uint(out: &mut [u8], size: usize, value: u64) {
    let bytes = value.to_ne_bytes();
    #[cfg(target_endian = "little")]
    out[..size].copy_from_slice(&bytes[..size]);
    #[cfg(target_endian = "big")]
    out[..size].copy_from_slice(&bytes[(8 - size)..]);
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
pub unsafe trait Native: HasMeta {
    const SHAPE: &'static Shape;
}

macro_rules! native_leaf {
    ($($ty:ty => $kind:ident),+ $(,)?) => {$(
        // SAFETY: a leaf of the type's own size and alignment, validated
        // per its kind.
        unsafe impl Native for $ty {
            const SHAPE: &'static Shape = &Shape::leaf(Kind::$kind, Layout::new::<$ty>());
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
