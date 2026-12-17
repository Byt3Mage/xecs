use std::alloc::Layout;

use crate::{
    db::{relation::RelationDef, set::SetId},
    macros::declare_id,
    schema::{DataType, DefaultFn, Shape},
    utils::{KeySlot, str_eq},
};

declare_id!(ComponentId, "C");

/// What the database needs to store a component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentDef {
    layout: Layout,
    managed: bool,
}

impl ComponentDef {
    /// A component whose values are laid out as `layout`. A zero-sized
    /// component is a tag: it has no column.
    #[inline]
    pub const fn new(layout: Layout) -> Self {
        Self {
            layout,
            managed: false,
        }
    }

    /// A relation's edge column, which only relating writes.
    #[inline]
    pub(crate) const fn managed(layout: Layout) -> Self {
        Self {
            layout,
            managed: true,
        }
    }

    #[inline(always)]
    pub const fn layout(&self) -> Layout {
        self.layout
    }

    /// Whether the component is a relation's edge column.
    #[inline(always)]
    pub const fn is_managed(&self) -> bool {
        self.managed
    }
}

/// A static component: the slot holding its id, its path, which is its
/// identity, what the database registers, and what the schema registers.
#[derive(Debug)]
pub struct ComponentKey {
    slot: &'static KeySlot,
    path: &'static str,
    def: ComponentDef,
    aliases: &'static [&'static str],
    shape: &'static Shape,
    default: Option<DefaultFn>,
}

impl ComponentKey {
    /// The key of a component holding values of the data type `D`.
    #[doc(hidden)]
    pub const fn new<D: DataType>(
        slot: &'static KeySlot,
        path: &'static str,
        aliases: &'static [&'static str],
        default: Option<DefaultFn>,
    ) -> Self {
        Self {
            slot,
            path,
            def: ComponentDef::new(Layout::new::<D::Data>()),
            aliases,
            shape: D::SHAPE,
            default,
        }
    }

    /// The key of the edge column of the relation `rel`, holding values of
    /// the data type `D`.
    #[doc(hidden)]
    pub const fn edges<D: DataType>(
        slot: &'static KeySlot,
        path: &'static str,
        aliases: &'static [&'static str],
        rel: RelationDef,
    ) -> Self {
        Self {
            slot,
            path,
            def: rel.component(),
            aliases,
            shape: D::SHAPE,
            default: None,
        }
    }

    /// The component's id, the same in every database of the process.
    ///
    /// # Panics
    /// Panics if no database has been created yet, or the key is not in
    /// `COMPONENT_KEYS`.
    #[inline(always)]
    pub fn id(&self) -> ComponentId {
        match ComponentId::from_raw(self.slot.load()) {
            Some(id) => id,
            None => unassigned("component", self.path),
        }
    }

    #[inline(always)]
    pub(crate) fn slot(&self) -> &'static KeySlot {
        self.slot
    }

    #[inline(always)]
    pub const fn path(&self) -> &'static str {
        self.path
    }

    #[inline(always)]
    pub const fn def(&self) -> ComponentDef {
        self.def
    }

    /// Former paths that still name this component.
    #[inline(always)]
    pub const fn aliases(&self) -> &'static [&'static str] {
        self.aliases
    }

    /// The shape of the component's values.
    #[inline(always)]
    pub const fn shape(&self) -> &'static Shape {
        self.shape
    }

    /// What hands out the component's default value, if it has one.
    #[inline(always)]
    pub const fn default(&self) -> Option<DefaultFn> {
        self.default
    }

    /// The path of the first component of `keys` that is a relation's edge
    /// column.
    pub const fn find_managed(keys: &[&'static ComponentKey]) -> Option<&'static str> {
        let mut i = 0;
        while i < keys.len() {
            if keys[i].def.managed {
                return Some(keys[i].path);
            }
            i += 1;
        }
        None
    }

    /// The path of the first component that occurs more than once in `keys`.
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

/// Panics for a static key that has no id.
#[cold]
#[inline(never)]
pub(crate) fn unassigned(kind: &str, path: &str) -> ! {
    panic!("static {kind} `{path}` has no id: no database exists yet, or its key is not registered")
}

/// Every static component. A component's id is its position.
#[linkme::distributed_slice]
pub static COMPONENT_KEYS: [&'static ComponentKey];

/// A component declared with `schema!`, named by its own type.
///
/// # Safety
/// `KEY` is in `COMPONENT_KEYS`, built by `ComponentKey::new::<D>` or
/// `ComponentKey::edges::<D>` for a data type `D` whose `Data` is
/// `Self::Data`.
pub unsafe trait Component: Copy + 'static {
    /// The values the component holds.
    type Data: Copy + Send + Sync + 'static;

    #[doc(hidden)]
    const KEY: &'static ComponentKey;
}

pub type DataOf<C> = <C as Component>::Data;

/// One registered component.
pub(crate) struct ComponentRecord {
    pub(crate) def: ComponentDef,
    /// The set holding only this component.
    pub(crate) single: SetId,
}
