use std::{
    borrow::Cow,
    sync::{LazyLock, mpsc::Iter},
};

use ahash::AHashMap;

use crate::{
    Shape,
    id::allocator::IdRecord,
    macros::declare_id,
    memory::RowLayout,
    repr::{Conversion, Repr},
    table_storage::{TableId, Tables},
    type_meta::{HasMeta, TypeMeta},
    utils::KeySlot,
};

pub mod registry;
pub mod signature;

declare_id!(ComponentId, "C");

#[derive(Debug)]
pub struct ComponentKey {
    slot: &'static KeySlot,
    path: &'static str,
    aliases: &'static [&'static str],
    meta: &'static TypeMeta,
    shape: &'static Shape,
    conversion: Option<Conversion>,
}

impl ComponentKey {
    #[inline]
    pub const fn new<R: Repr>(slot: &'static KeySlot, path: &'static str, aliases: &'static [&'static str]) -> Self {
        Self {
            slot,
            path,
            aliases,
            meta: <R::Value as HasMeta>::META,
            shape: R::SHAPE,
            conversion: Conversion::of::<R>(),
        }
    }

    /// The component's id, identical in every world.
    ///
    /// # Panics
    /// Panics if this key is not in `STATIC_COMPONENTS`.
    #[inline(always)]
    pub fn id(&self) -> ComponentId {
        match ComponentId::from_raw(self.slot()) {
            Some(c) => c,
            None => self.init_id(),
        }
    }

    #[cold]
    #[inline(never)]
    fn init_id(&self) -> ComponentId {
        static_components();
        match ComponentId::from_raw(self.slot()) {
            Some(c) => c,
            None => panic!("key `{}` is not in STATIC_COMPONENTS", self.path),
        }
    }

    #[inline]
    pub fn slot(&self) -> u32 {
        self.slot.load()
    }

    #[inline]
    pub const fn path(&self) -> &'static str {
        self.path
    }

    /// Former names that still resolve to this component.
    #[inline]
    pub const fn aliases(&self) -> &'static [&'static str] {
        self.aliases
    }

    #[inline(always)]
    pub const fn meta(&self) -> &'static TypeMeta {
        self.meta
    }

    /// The layout of the component's repr.
    #[inline(always)]
    pub const fn shape(&self) -> &'static Shape {
        self.shape
    }

    /// Column values are their own repr.
    #[inline(always)]
    pub const fn is_identity(&self) -> bool {
        self.conversion.is_none()
    }

    /// How column values convert to and from the repr, or `None` when they
    /// are their own repr.
    #[inline(always)]
    pub const fn conversion(&self) -> Option<Conversion> {
        self.conversion
    }

    /// The path of the first component that occurs more than once in `keys`.
    ///
    /// `static_components` assigns one id per distinct path and rejects keys
    /// sharing a slot, so distinct paths are exactly distinct ids.
    pub const fn find_repeated(keys: &[&'static ComponentKey]) -> Option<&'static str> {
        #[inline]
        const fn str_eq(a: &str, b: &str) -> bool {
            let a = a.as_bytes();
            let b = b.as_bytes();

            if a.len() != b.len() {
                return false;
            }

            let mut i = 0;

            while i < a.len() {
                if a[i] != b[i] {
                    return false;
                }
                i += 1;
            }

            true
        }

        let mut i = 0;

        while i < keys.len() {
            let mut j = i + 1;
            while j < keys.len() {
                if str_eq(keys[i].path, keys[j].path) {
                    return Some(keys[i].path);
                }
                j += 1;
            }
            i += 1;
        }
        None
    }
}

impl std::fmt::Display for ComponentKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}({})", self.id(), self.path())
    }
}

#[linkme::distributed_slice]
pub static COMPONENT_KEYS: [&'static ComponentKey];

/// Static components sorted by name, with every name and alias mapped to
/// its component.
struct Statics {
    keys: Box<[&'static ComponentKey]>,
    names: AHashMap<&'static str, ComponentId>,
}

fn statics() -> &'static Statics {
    static STATICS: LazyLock<Statics> = LazyLock::new(|| {
        assert!(COMPONENT_KEYS.len() < u32::MAX as usize, "too many component keys");

        let mut keys: Box<_> = COMPONENT_KEYS.iter().copied().collect();
        keys.sort_unstable_by_key(|k| k.path);

        keys.iter().enumerate().for_each(|(i, k)| k.slot.store(i as u32));
        keys.iter().enumerate().for_each(|(i, k)| {
            assert!(
                k.slot.load() == (i as u32),
                "component key `{}` shares its slot with another key",
                k.path
            );
        });

        let mut names = AHashMap::with_capacity(keys.len());
        for (i, k) in keys.iter().enumerate() {
            // SAFETY: `i` is below `u32::MAX`, asserted above.
            let id = unsafe { ComponentId::new_unchecked(i as u32) };
            for name in core::iter::once(k.path).chain(k.aliases.iter().copied()) {
                if let Some(prev) = names.insert(name, id) {
                    let other = keys[prev.index()].path;
                    if other == k.path {
                        panic!("duplicate component name `{name}`");
                    }
                    panic!("component name `{name}` is claimed by both `{other}` and `{}`", k.path);
                }
            }
        }

        Statics { keys, names }
    });
    &STATICS
}

/// Every static component, sorted by name. A component's id is its index.
pub fn static_components() -> &'static [&'static ComponentKey] {
    &statics().keys
}

/// The static component named or aliased `name`.
pub fn find_static(name: &str) -> Option<ComponentId> {
    statics().names.get(name).copied()
}

/// A component declared with `schema!`, named by its own type.
///
/// # Safety
/// `KEY` was built by `ComponentKey::new::<Self::Repr>`.
pub unsafe trait Component: Copy + 'static {
    /// How the component is stored in tables.
    type Data: HasMeta;
    /// How `Data` is moved as bytes.
    type Repr: Repr<Value = Self::Data>;
    #[doc(hidden)]
    const KEY: &'static ComponentKey;
}

pub type DataOf<C> = <C as Component>::Data;

#[inline(always)]
pub fn id<C: Component>() -> ComponentId {
    C::KEY.id()
}

#[derive(Debug, Clone)]
pub struct ComponentDesc {
    pub name: Box<str>,
    pub aliases: Vec<Box<str>>,
    pub shape: &'static Shape,
}

impl ComponentDesc {
    #[inline]
    pub fn new(name: impl Into<Box<str>>, shape: &'static Shape) -> Self {
        let mut num = 0;
        Self { name: name.into(), aliases: Vec::new(), shape }
    }

    /// Adds a former name that resolves to this component.
    #[inline]
    pub fn alias(mut self, name: impl Into<Box<str>>) -> Self {
        self.aliases.push(name.into());
        self
    }
}

/// Whether `name` is one or more identifiers joined by `::`, the form
/// `schema!` gives static component names.
pub(crate) fn is_valid_name(name: &str) -> bool {
    name.split("::").all(|segment| {
        let mut chars = segment.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic() || (c == '_'))
            && chars.all(|c| c.is_ascii_alphanumeric() || (c == '_'))
    })
}

pub struct ComponentInfo {
    /// The component's name.
    pub name: Cow<'static, str>,
    /// The column layout, or `None` for a tag, which has no column.
    pub row: Option<RowLayout>,
    /// The layout of the component's repr.
    pub shape: &'static Shape,
    /// Column values are their own repr, laid out as `shape` describes.
    pub conversion: Option<Conversion>,
    /// Every table whose signature holds the component, ascending.
    pub tables: Vec<TableId>,
}

impl ComponentInfo {
    #[inline]
    pub(crate) fn from_key(key: &ComponentKey) -> Self {
        Self {
            name: Cow::Borrowed(key.path),
            row: RowLayout::new(key.meta.layout),
            shape: key.shape,
            conversion: key.conversion(),
            tables: vec![],
        }
    }

    #[inline]
    pub(crate) fn from_desc(name: Box<str>, shape: &'static Shape) -> Self {
        Self {
            name: Cow::Owned(name.into()),
            row: RowLayout::new(shape.layout()),
            shape,
            conversion: None,
            tables: vec![],
        }
    }

    pub(crate) fn insert_table(&mut self, table: TableId) {
        if let Err(pos) = self.tables.binary_search(&table) {
            self.tables.insert(pos, table);
        }
    }
}

/// The value of `comp` at `r`, or `None` when `r`'s table lacks it.
/// Fails to compile for zero-sized `T`: tags hold no value.
///
/// # Safety
/// `r` is live, and `comp` stores values of `T`.
#[inline(always)]
pub(crate) unsafe fn get<T>(tables: &Tables, r: IdRecord, comp: ComponentId) -> Option<&T> {
    const { assert!(size_of::<T>() > 0, "tags hold no value") };
    Some(unsafe { tables[r.table].column_of(comp)?.row(r.row).cast().as_ref() })
}

/// The value of `comp` at `r`, or `None` when `r`'s table lacks it.
/// Fails to compile for zero-sized `T`: tags hold no value.
///
/// # Safety
/// `r` is live, `comp` stores values of `T`, and nothing else borrows the value.
#[inline(always)]
pub(crate) unsafe fn get_mut<T>(tables: &mut Tables, r: IdRecord, comp: ComponentId) -> Option<&mut T> {
    const { assert!(size_of::<T>() > 0, "tags hold no value") };
    Some(unsafe { tables[r.table].column_of(comp)?.row(r.row).cast().as_mut() })
}
