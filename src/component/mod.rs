use std::{alloc::Layout, borrow::Cow, sync::LazyLock};

use crate::{
    Shape,
    archetypes::ArchetypeId,
    macros::declare_id,
    memory::RowLayout,
    type_meta::{HasMeta, TypeMeta},
    types::{DataType, ShapeId},
    utils::{KeySlot, StaticKey, Statics, str_eq},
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
    managed: bool,
}

impl ComponentKey {
    #[inline]
    pub const fn new<D: DataType>(
        slot: &'static KeySlot,
        path: &'static str,
        aliases: &'static [&'static str],
    ) -> Self {
        Self {
            slot,
            path,
            aliases,
            meta: <D::Data as HasMeta>::META,
            shape: D::SHAPE,
            managed: false,
        }
    }

    #[inline]
    pub const fn new_managed<D: DataType>(
        slot: &'static KeySlot,
        path: &'static str,
        aliases: &'static [&'static str],
    ) -> Self {
        Self {
            managed: true,
            ..Self::new::<D>(slot, path, aliases)
        }
    }

    /// The component's id, identical in every `Ecs`.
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

    /// Whether the component belongs to a relation, and only relating writes
    /// it.
    #[inline(always)]
    pub const fn is_managed(&self) -> bool {
        self.managed
    }

    /// The path of the first component in `keys` that belongs to a relation.
    pub const fn find_managed(keys: &[&'static ComponentKey]) -> Option<&'static str> {
        let mut i = 0;
        while i < keys.len() {
            if keys[i].managed {
                return Some(keys[i].path);
            }
            i += 1;
        }
        None
    }

    /// The path of the first component that occurs more than once in `keys`.
    ///
    /// `static_components` assigns one id per distinct path and rejects keys
    /// sharing a slot, so distinct paths are exactly distinct ids.
    pub const fn find_repeated(keys: &[&'static ComponentKey]) -> Option<&'static str> {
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

fn statics() -> &'static Statics<ComponentKey> {
    static STATICS: LazyLock<Statics<ComponentKey>> =
        LazyLock::new(|| Statics::new(&COMPONENT_KEYS));
    &STATICS
}

impl StaticKey for ComponentKey {
    const KIND: &'static str = "component";

    #[inline]
    fn slot(&self) -> &KeySlot {
        self.slot
    }

    #[inline]
    fn path(&self) -> &'static str {
        self.path
    }

    #[inline]
    fn aliases(&self) -> &'static [&'static str] {
        self.aliases
    }
}

/// Every static component, sorted by name. A component's id is its index.
pub fn static_components() -> &'static [&'static ComponentKey] {
    &statics().keys
}

//// A component declared with `schema!`, named by its own type.
///
/// # Safety
/// `KEY` was built by `ComponentKey::new::<D>` or
/// `ComponentKey::new_managed::<D>`, for a data type `D` whose `Data` is
/// `Self::Data`.
pub unsafe trait Component: Copy + 'static {
    /// The values the component stores.
    type Data: HasMeta;
    #[doc(hidden)]
    const KEY: &'static ComponentKey;
}

pub type DataOf<C> = <C as Component>::Data;

#[inline(always)]
pub fn id<C: Component>() -> ComponentId {
    C::KEY.id()
}

/// A component to register at runtime.
#[derive(Debug, Clone)]
pub struct ComponentDesc {
    pub name: Box<str>,
    pub aliases: Vec<Box<str>>,
    pub shape: ShapeId,
}

impl ComponentDesc {
    #[inline]
    pub fn new(name: impl Into<Box<str>>, shape: ShapeId) -> Self {
        Self {
            name: name.into(),
            aliases: Vec::new(),
            shape,
        }
    }

    /// Adds a former name that resolves to this component.
    #[inline]
    pub fn alias(mut self, name: impl Into<Box<str>>) -> Self {
        self.aliases.push(name.into());
        self
    }

    /// The name, then the aliases.
    pub(crate) fn claims(&self) -> Vec<&str> {
        std::iter::once(&*self.name)
            .chain(self.aliases.iter().map(|a| &**a))
            .collect()
    }
}

pub struct ComponentInfo {
    /// The component's name.
    pub name: Cow<'static, str>,
    /// The column layout, or `None` for a tag, which has no column.
    pub row: Option<RowLayout>,
    /// The shape of the component's data.
    pub shape: ShapeId,
    /// The component belongs to a relation, and only relating writes it.
    pub managed: bool,
    /// Every archetype whose signature holds the component, ascending.
    pub archetypes: Vec<ArchetypeId>,
}

impl ComponentInfo {
    #[inline]
    pub(crate) fn from_key(key: &ComponentKey, shape: ShapeId) -> Self {
        Self {
            name: Cow::Borrowed(key.path),
            row: RowLayout::new(key.meta.layout),
            shape,
            managed: key.managed,
            archetypes: vec![],
        }
    }

    #[inline]
    pub(crate) fn new(name: Box<str>, shape: ShapeId, layout: Layout, managed: bool) -> Self {
        Self {
            name: Cow::Owned(name.into()),
            row: RowLayout::new(layout),
            shape,
            managed,
            archetypes: vec![],
        }
    }

    pub(crate) fn insert_archetype(&mut self, archetype: ArchetypeId) {
        if let Err(pos) = self.archetypes.binary_search(&archetype) {
            self.archetypes.insert(pos, archetype);
        }
    }
}
