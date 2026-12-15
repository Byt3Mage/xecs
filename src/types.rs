use std::{alloc::Layout, mem::offset_of, sync::LazyLock};

use ahash::AHashMap;

use crate::{
    HasMeta, Id, Native, Shape,
    macros::declare_id,
    shape::{
        Fingerprint, Flags, InvalidValue, Kind, Tag, add_prints, array_print, field_term,
        str_print, struct_print, union_print, variant_term,
    },
};

/// A Rust type standing for a data type: the values it describes, and their
/// shape. Every `Native` type stands for itself. A type that cannot
/// implement `Native`, such as one from another crate, stands behind a local
/// handle declared with [`bind!`](crate::bind).
///
/// # Safety
/// `SHAPE` describes `Data` under the obligations of [`Native::SHAPE`].
pub unsafe trait DataType: 'static {
    type Data: HasMeta;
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

/// Every registered data type, sorted by path.
pub fn static_types() -> &'static [&'static TypeKey] {
    static SORTED: LazyLock<Box<[&'static TypeKey]>> = LazyLock::new(|| {
        let mut keys: Box<[&'static TypeKey]> = TYPE_KEYS.iter().copied().collect();
        keys.sort_unstable_by_key(|k| k.path);
        keys
    });
    &SORTED
}

/// The built-in data types, named without a namespace.
pub(crate) const BUILTINS: [(&str, &Shape); 12] = [
    ("bool", <bool as Native>::SHAPE),
    ("u8", <u8 as Native>::SHAPE),
    ("u16", <u16 as Native>::SHAPE),
    ("u32", <u32 as Native>::SHAPE),
    ("u64", <u64 as Native>::SHAPE),
    ("i8", <i8 as Native>::SHAPE),
    ("i16", <i16 as Native>::SHAPE),
    ("i32", <i32 as Native>::SHAPE),
    ("i64", <i64 as Native>::SHAPE),
    ("f32", <f32 as Native>::SHAPE),
    ("f64", <f64 as Native>::SHAPE),
    ("Id", <Id as Native>::SHAPE),
];

declare_id!(ShapeId, "S");

/// The structure of an interned shape. Children are other interned shapes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShapeKind {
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
    Id,
    /// UTF-8 text of at most this many bytes, followed by zeros to the end.
    Str(usize),
    Array(ShapeId, usize),
    Struct(Box<[ShapeField]>),
    Union(Tag, Box<[ShapeVariant]>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShapeField {
    pub name: Box<str>,
    pub offset: usize,
    pub shape: ShapeId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShapeVariant {
    pub name: Box<str>,
    pub value: u64,
    pub fields: Box<[ShapeField]>,
}

#[derive(Debug)]
struct Node {
    layout: Layout,
    kind: ShapeKind,
    flags: Flags,
    fingerprint: Fingerprint,
}

/// A shape could not be built. Nothing was interned.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShapeError {
    #[error("{0} is not a shape of this ecs")]
    UnknownShape(ShapeId),
    #[error("the shape is too large")]
    TooLarge,
    #[error("`{0}` is given twice")]
    RepeatedName(Box<str>),
    #[error("a union has variants")]
    NoVariants,
    #[error("the variants do not fit in the tag")]
    TagTooSmall,
}

/// The shapes of one `Ecs`, interned: two shapes with the same layout and
/// the same structure, field for field and variant for variant, have the
/// same id.
pub struct Types {
    nodes: Vec<Node>,
    /// Ids by fingerprint, to find an equal node.
    index: AHashMap<Fingerprint, Vec<ShapeId>>,
    /// Ids of static shapes already interned, by address.
    statics: AHashMap<usize, ShapeId>,
}

impl Types {
    pub(crate) fn new() -> Self {
        Self {
            nodes: Vec::new(),
            index: AHashMap::new(),
            statics: AHashMap::new(),
        }
    }

    /// The shape `id`, if it is one of these.
    #[inline]
    pub fn get(&self, id: ShapeId) -> Option<ShapeRef<'_>> {
        self.nodes
            .get(id.index())
            .map(|_| ShapeRef { types: self, id })
    }

    #[inline(always)]
    fn node(&self, id: ShapeId) -> &Node {
        &self.nodes[id.index()]
    }

    /// The shape `id`, which is one of these.
    #[inline]
    pub(crate) fn shape(&self, id: ShapeId) -> ShapeRef<'_> {
        ShapeRef { types: self, id }
    }

    /// Interns the static shape `shape`.
    pub fn intern(&mut self, shape: &'static Shape) -> ShapeId {
        let addr = std::ptr::from_ref(shape) as usize;

        if let Some(&id) = self.statics.get(&addr) {
            return id;
        }

        let fields = |types: &mut Self, fields: &'static [crate::shape::Field]| {
            fields
                .iter()
                .map(|f| ShapeField {
                    name: f.name.into(),
                    offset: f.offset,
                    shape: types.intern(f.shape),
                })
                .collect()
        };

        let kind = match shape.kind() {
            Kind::U8 => ShapeKind::U8,
            Kind::U16 => ShapeKind::U16,
            Kind::U32 => ShapeKind::U32,
            Kind::U64 => ShapeKind::U64,
            Kind::I8 => ShapeKind::I8,
            Kind::I16 => ShapeKind::I16,
            Kind::I32 => ShapeKind::I32,
            Kind::I64 => ShapeKind::I64,
            Kind::F32 => ShapeKind::F32,
            Kind::F64 => ShapeKind::F64,
            Kind::Bool => ShapeKind::Bool,
            Kind::Id => ShapeKind::Id,
            Kind::Str(cap) => ShapeKind::Str(*cap),
            Kind::Array(elem, len) => ShapeKind::Array(self.intern(elem), *len),
            Kind::Struct(f) => ShapeKind::Struct(fields(self, f)),
            Kind::Union(tag, variants) => ShapeKind::Union(
                *tag,
                variants
                    .iter()
                    .map(|v| ShapeVariant {
                        name: v.name.into(),
                        value: v.value,
                        fields: fields(self, v.fields),
                    })
                    .collect(),
            ),
        };

        let id = self.insert(Node {
            layout: shape.layout(),
            kind,
            flags: shape.flags(),
            fingerprint: shape.fingerprint(),
        });
        self.statics.insert(addr, id);
        id
    }

    /// The id of `node`, interning it if no equal node is interned. Fields
    /// are ordered by offset, then name, and variants by value, so that
    /// equal shapes have equal nodes.
    fn insert(&mut self, mut node: Node) -> ShapeId {
        let by_place =
            |f: &ShapeField, g: &ShapeField| (f.offset, &f.name).cmp(&(g.offset, &g.name));
        match &mut node.kind {
            ShapeKind::Struct(fields) => fields.sort_unstable_by(by_place),
            ShapeKind::Union(_, variants) => {
                variants.sort_unstable_by_key(|v| v.value);
                for v in variants.iter_mut() {
                    v.fields.sort_unstable_by(by_place);
                }
            }
            _ => {}
        }

        let same = self.index.get(&node.fingerprint).and_then(|ids| {
            ids.iter().copied().find(|&id| {
                let other = self.node(id);
                (other.layout == node.layout) && (other.kind == node.kind)
            })
        });
        if let Some(id) = same {
            return id;
        }

        let id = ShapeId::from_raw(self.nodes.len() as u32).expect("too many shapes");
        self.index.entry(node.fingerprint).or_default().push(id);
        self.nodes.push(node);
        id
    }

    fn check(&self, id: ShapeId) -> Result<&Node, ShapeError> {
        self.nodes
            .get(id.index())
            .ok_or(ShapeError::UnknownShape(id))
    }

    /// Text of at most `cap` bytes.
    pub fn str(&mut self, cap: usize) -> Result<ShapeId, ShapeError> {
        let layout = Layout::from_size_align(cap, 1).map_err(|_| ShapeError::TooLarge)?;
        Ok(self.insert(Node {
            layout,
            kind: ShapeKind::Str(cap),
            flags: Flags {
                dense: true,
                validated: true,
                has_ids: false,
            },
            fingerprint: str_print(cap),
        }))
    }

    /// `len` consecutive values of `elem`.
    pub fn array(&mut self, elem: ShapeId, len: usize) -> Result<ShapeId, ShapeError> {
        let e = self.check(elem)?;
        let layout = e
            .layout
            .size()
            .checked_mul(len)
            .and_then(|size| Layout::from_size_align(size, e.layout.align()).ok())
            .ok_or(ShapeError::TooLarge)?;
        let node = Node {
            layout,
            kind: ShapeKind::Array(elem, len),
            flags: e.flags,
            fingerprint: array_print(e.fingerprint, len),
        };
        Ok(self.insert(node))
    }

    /// A struct of `fields`, laid out as `repr(C)` lays them out.
    pub fn structure(&mut self, fields: &[(&str, ShapeId)]) -> Result<ShapeId, ShapeError> {
        let (layout, fields) = self.lay_out(fields)?;
        let mut flags = Flags {
            dense: true,
            validated: false,
            has_ids: false,
        };
        let covered = self.merge(&mut flags, &fields);
        flags.dense = flags.dense && (covered == layout.size());
        let fingerprint = struct_print(layout.size(), layout.align(), self.sums(&fields));
        Ok(self.insert(Node {
            layout,
            kind: ShapeKind::Struct(fields),
            flags,
            fingerprint,
        }))
    }

    /// A union with tag values `0`, `1`, and so on, laid out as
    /// `repr(C, uN)` lays out an enum: the tag, then each variant's fields
    /// laid out as a struct, at the first offset that suits every variant.
    /// The tag is `tag`, or the smallest that fits.
    pub fn union(
        &mut self,
        tag: Option<Tag>,
        variants: &[(&str, &[(&str, ShapeId)])],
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
        for (i, (name, _)) in variants.iter().enumerate() {
            if variants[..i].iter().any(|(n, _)| n == name) {
                return Err(ShapeError::RepeatedName((*name).into()));
            }
        }

        let mut arms = Vec::with_capacity(variants.len());
        let mut payload = Layout::new::<()>();
        for (_, fields) in variants {
            let (layout, fields) = self.lay_out(fields)?;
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
        for (value, ((name, _), fields)) in variants.iter().zip(arms).enumerate() {
            let fields: Box<[ShapeField]> = fields
                .into_vec()
                .into_iter()
                .map(|f| ShapeField {
                    offset: start + f.offset,
                    ..f
                })
                .collect();
            let covered = self.merge(&mut flags, &fields);
            flags.dense = flags.dense && ((tag.size() + covered) == layout.size());
            sums = add_prints(sums, variant_term(name, value as u64, self.sums(&fields)));
            built.push(ShapeVariant {
                name: (*name).into(),
                value: value as u64,
                fields,
            });
        }

        Ok(self.insert(Node {
            layout,
            kind: ShapeKind::Union(tag, built.into_boxed_slice()),
            flags,
            fingerprint: union_print(layout.size(), layout.align(), tag.size(), sums),
        }))
    }

    /// An optional `value`, laid out as `Opt<T>` is: a `u8` tag, `0` for
    /// `None` and `1` for `Some`, then the value.
    pub fn opt(&mut self, value: ShapeId) -> Result<ShapeId, ShapeError> {
        self.union(Some(Tag::U8), &[("None", &[]), ("Some", &[("0", value)])])
    }

    /// `fields` laid out one after another from offset 0, each at the next
    /// offset its alignment allows. Returns the padded layout of the whole,
    /// and the fields at their offsets.
    fn lay_out(
        &self,
        fields: &[(&str, ShapeId)],
    ) -> Result<(Layout, Box<[ShapeField]>), ShapeError> {
        let mut layout = Layout::new::<()>();
        let mut out = Vec::with_capacity(fields.len());
        for (i, &(name, shape)) in fields.iter().enumerate() {
            if fields[..i].iter().any(|(n, _)| *n == name) {
                return Err(ShapeError::RepeatedName(name.into()));
            }
            let (next, offset) = layout
                .extend(self.check(shape)?.layout)
                .map_err(|_| ShapeError::TooLarge)?;
            layout = next;
            out.push(ShapeField {
                name: name.into(),
                offset,
                shape,
            });
        }
        Ok((layout.pad_to_align(), out.into_boxed_slice()))
    }

    /// Folds the flags of `fields` into `flags`, returning the bytes they
    /// cover.
    fn merge(&self, flags: &mut Flags, fields: &[ShapeField]) -> usize {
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

    /// The sum of the terms of `fields`.
    fn sums(&self, fields: &[ShapeField]) -> Fingerprint {
        fields.iter().fold(
            Fingerprint {
                logical: 0,
                physical: 0,
            },
            |sums, f| {
                let term = field_term(&f.name, f.offset, self.node(f.shape).fingerprint);
                add_prints(sums, term)
            },
        )
    }

    /// Checks that `bytes` are one valid value of `id`: the right length,
    /// every `Bool` 0 or 1, every `Id` with a non-zero version, every `Str`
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
            ShapeKind::Bool => {
                if bytes[at] > 1 {
                    return Err(InvalidValue::InvalidOffset(at));
                }
            }
            ShapeKind::Id => {
                let version = at + offset_of!(Id, version);
                if read_uint(bytes, version, 4) == 0 {
                    return Err(InvalidValue::InvalidOffset(version));
                }
            }
            ShapeKind::Str(cap) => {
                let text = &bytes[at..(at + cap)];
                let len = text.iter().position(|&b| b == 0).unwrap_or(*cap);
                if std::str::from_utf8(&text[..len]).is_err() {
                    return Err(InvalidValue::InvalidOffset(at));
                }
                if let Some(i) = text[len..].iter().position(|&b| b != 0) {
                    return Err(InvalidValue::InvalidOffset(at + len + i));
                }
            }
            ShapeKind::Array(elem, len) => {
                let size = self.node(*elem).layout.size();
                for i in 0..*len {
                    self.validate_at(*elem, bytes, at + (i * size))?;
                }
            }
            ShapeKind::Struct(fields) => self.validate_fields(fields, bytes, at)?,
            ShapeKind::Union(tag, variants) => {
                let value = read_uint(bytes, at, tag.size());
                let variant = variants
                    .iter()
                    .find(|v| v.value == value)
                    .ok_or(InvalidValue::InvalidOffset(at))?;
                self.validate_fields(&variant.fields, bytes, at)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn validate_fields(
        &self,
        fields: &[ShapeField],
        bytes: &[u8],
        at: usize,
    ) -> Result<(), InvalidValue> {
        fields
            .iter()
            .try_for_each(|f| self.validate_at(f.shape, bytes, at + f.offset))
    }

    /// Copies the value at `src` to `dst`, writing only the bytes its leaves
    /// cover. Bytes of `dst` outside every leaf are left as they are.
    ///
    /// # Safety
    /// `src` points to a valid value of `id`, and `dst` is writable for one.
    pub(crate) unsafe fn copy_value(&self, id: ShapeId, src: *const u8, dst: *mut u8) {
        let node = self.node(id);
        if node.flags.dense {
            // SAFETY: every byte belongs to a leaf.
            unsafe { src.copy_to_nonoverlapping(dst, node.layout.size()) };
            return;
        }

        // SAFETY: each part copied lies within the value.
        unsafe {
            match &node.kind {
                ShapeKind::Array(elem, len) => {
                    let size = self.node(*elem).layout.size();
                    for i in 0..*len {
                        let at = i * size;
                        self.copy_value(*elem, src.add(at), dst.add(at));
                    }
                }
                ShapeKind::Struct(fields) => self.copy_fields(fields, src, dst),
                ShapeKind::Union(tag, variants) => {
                    let tag_bytes = std::slice::from_raw_parts(src, tag.size());
                    let value = read_uint(tag_bytes, 0, tag.size());
                    src.copy_to_nonoverlapping(dst, tag.size());
                    if let Some(v) = variants.iter().find(|v| v.value == value) {
                        self.copy_fields(&v.fields, src, dst);
                    }
                }
                _ => src.copy_to_nonoverlapping(dst, node.layout.size()),
            }
        }
    }

    /// Copies each of `fields` from the value at `src` to `dst`.
    ///
    /// # Safety
    /// As `copy_value`, for the structure holding `fields`.
    unsafe fn copy_fields(&self, fields: &[ShapeField], src: *const u8, dst: *mut u8) {
        for f in fields {
            // SAFETY: the field lies within the value.
            unsafe { self.copy_value(f.shape, src.add(f.offset), dst.add(f.offset)) };
        }
    }
}

/// An interned shape, read-only.
#[derive(Clone, Copy)]
pub struct ShapeRef<'a> {
    types: &'a Types,
    id: ShapeId,
}

impl<'a> ShapeRef<'a> {
    #[inline]
    pub fn id(&self) -> ShapeId {
        self.id
    }

    #[inline]
    fn node(&self) -> &'a Node {
        self.types.node(self.id)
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

    #[inline]
    pub fn kind(&self) -> &'a ShapeKind {
        &self.node().kind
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

    /// The child shape `id`, from the same store.
    #[inline]
    pub fn child(&self, id: ShapeId) -> ShapeRef<'a> {
        self.types.shape(id)
    }

    /// Checks that `bytes` are one valid value of this shape.
    #[inline]
    pub fn validate(&self, bytes: &[u8]) -> Result<(), InvalidValue> {
        self.types.validate(self.id, bytes)
    }
}

impl std::fmt::Debug for ShapeRef<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShapeRef")
            .field("id", &self.id)
            .field("layout", &self.layout())
            .field("kind", self.kind())
            .finish()
    }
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
/// most 8, at the start of `out`.
pub(crate) fn write_uint(out: &mut [u8], size: usize, value: u64) {
    let bytes = value.to_ne_bytes();
    #[cfg(target_endian = "little")]
    out[..size].copy_from_slice(&bytes[..size]);
    #[cfg(target_endian = "big")]
    out[..size].copy_from_slice(&bytes[(8 - size)..]);
}
