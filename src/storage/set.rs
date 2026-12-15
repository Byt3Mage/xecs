use std::ptr::NonNull;

use ahash::RandomState;
use hashbrown::HashTable;

use crate::{
    macros::declare_id,
    memory::TableData,
    storage::{
        component::{
            Component, ComponentDef, ComponentId, ComponentKey, ComponentRecord, unassigned,
        },
        signature::Signature,
    },
    utils::{IdVec, KeySlot},
};

declare_id!(SetId, "S");

impl SetId {
    /// The set holding only the static component `key`. Storage registers
    /// static components first, each with its own set, so the set's id is
    /// the component's.
    #[inline(always)]
    pub(crate) fn single(key: &'static ComponentKey) -> Self {
        Self::new(key.id().nonmax())
    }
}

/// A static set of two or more components, declared with `set!`.
#[derive(Debug)]
pub struct SetKey {
    slot: &'static KeySlot,
    keys: &'static [&'static ComponentKey],
}

impl SetKey {
    #[doc(hidden)]
    pub const fn new(slot: &'static KeySlot, keys: &'static [&'static ComponentKey]) -> Self {
        Self { slot, keys }
    }

    /// The set's id, the same in every storage of the process.
    ///
    /// # Panics
    /// Panics if no storage has been created yet, or the key is not in
    /// `SET_KEYS`.
    #[inline(always)]
    pub fn id(&self) -> SetId {
        match SetId::from_raw(self.slot.load()) {
            Some(id) => id,
            None => unassigned("set", "set!"),
        }
    }

    #[inline(always)]
    pub(crate) fn slot(&self) -> &'static KeySlot {
        self.slot
    }

    /// The set's components, in field order.
    #[inline(always)]
    pub const fn keys(&self) -> &'static [&'static ComponentKey] {
        self.keys
    }
}

/// Every static set declared with `set!`. A set's id is the number of static
/// components plus its position.
#[linkme::distributed_slice]
pub static SET_KEYS: [&'static SetKey];

/// A list of components is not a set. Nothing was registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SetError {
    #[error("a set holds at least one component")]
    Empty,
    #[error("{0} is not a component of this storage")]
    Unknown(ComponentId),
    #[error("{0} is given more than once")]
    Repeated(ComponentId),
    #[error("{0} is a relation's edge column; only relating writes it")]
    Managed(ComponentId),
}

/// One registered set.
pub(crate) struct SetRecord {
    /// The components, in field order. The set's identity.
    pub(crate) list: Box<[ComponentId]>,
    /// The components, sorted.
    pub(crate) sig: Signature,
    /// `(component, field)` of each component with a column, sorted by
    /// component, where `field` counts the components with a column in
    /// field order.
    pub(crate) sized: Box<[(ComponentId, u32)]>,
    /// Some component is a relation's edge column.
    pub(crate) managed: bool,
}

/// The sets of one storage.
pub(crate) struct Sets {
    records: IdVec<SetId, SetRecord>,
    /// Every set, found by its list. Of two sets with one list, the first.
    /// Each entry is hashed from its list with `hasher`.
    by_list: HashTable<SetId>,
    hasher: RandomState,
}

impl Sets {
    pub(crate) fn new() -> Self {
        Self {
            records: IdVec::default(),
            by_list: HashTable::new(),
            hasher: RandomState::new(),
        }
    }

    #[inline(always)]
    pub(crate) fn get(&self, id: SetId) -> Option<&SetRecord> {
        self.records.get(id)
    }

    /// The first set whose list is `list`.
    pub(crate) fn find(&self, list: &[ComponentId]) -> Option<SetId> {
        let records = &self.records;
        self.by_list
            .find(self.hasher.hash_one(list), |&s| *records[s].list == *list)
            .copied()
    }

    /// Adds the set of `list`, distinct components defined by `def`. Returns
    /// `None` when the id space is full.
    pub(crate) fn push(
        &mut self,
        list: &[ComponentId],
        def: impl Fn(ComponentId) -> ComponentDef,
    ) -> Option<SetId> {
        let mut sized: Box<[(ComponentId, u32)]> = list
            .iter()
            .copied()
            .filter(|&c| def(c).layout().size() != 0)
            .zip(0..)
            .collect();
        sized.sort_unstable_by_key(|&(c, _)| c);

        let hash = self.hasher.hash_one(list);
        let id = self.records.push(SetRecord {
            list: list.into(),
            sig: Signature::from(list),
            sized,
            managed: list.iter().any(|&c| def(c).is_managed()),
        })?;

        let (records, hasher) = (&self.records, &self.hasher);
        if self
            .by_list
            .find(hash, |&s| *records[s].list == *list)
            .is_none()
        {
            self.by_list
                .insert_unique(hash, id, |&s| hasher.hash_one(&*records[s].list));
        }
        Some(id)
    }
}

impl std::ops::Index<SetId> for Sets {
    type Output = SetRecord;

    #[inline(always)]
    fn index(&self, id: SetId) -> &SetRecord {
        &self.records[id]
    }
}

/// Checks that `list` holds distinct registered components, none of them a
/// relation's edge column, and at least one.
pub(crate) fn check_list(
    list: &[ComponentId],
    components: &IdVec<ComponentId, ComponentRecord>,
) -> Result<(), SetError> {
    if list.is_empty() {
        return Err(SetError::Empty);
    }
    for (i, &c) in list.iter().enumerate() {
        let record = components.get(c).ok_or(SetError::Unknown(c))?;
        if record.def.is_managed() {
            return Err(SetError::Managed(c));
        }
        if list[..i].contains(&c) {
            return Err(SetError::Repeated(c));
        }
    }
    Ok(())
}

/// Values written to one row as one set.
///
/// # Safety
/// `write` writes, for each component of the set with a column, in field
/// order, one valid value of that component to column `writes[i]` at `row`,
/// where `i` counts the components with a column.
pub(crate) unsafe trait RowSource {
    /// # Safety
    /// - `writes` holds one column of `data` per component of the set with
    ///   a column, in field order, storing that component.
    /// - `row` is within `data`'s capacity.
    unsafe fn write(self, data: &mut TableData, writes: &[u32], row: u32);
}

/// No values, for a set of tags.
// SAFETY: a set of tags has no components with a column.
unsafe impl RowSource for () {
    #[inline(always)]
    unsafe fn write(self, _: &mut TableData, _: &[u32], _: u32) {}
}

/// One pointer per component of a set with a column, in field order, each
/// to a valid value of its component.
#[derive(Clone, Copy)]
pub(crate) struct RawValues<'a>(pub(crate) &'a [NonNull<u8>]);

// SAFETY: each value is valid for its component, as `RawValues` requires,
// and is copied whole into its column.
unsafe impl RowSource for RawValues<'_> {
    #[inline]
    unsafe fn write(self, data: &mut TableData, writes: &[u32], row: u32) {
        for (&col, &src) in writes.iter().zip(self.0) {
            let column = data.column(col);
            // SAFETY: `src` holds one value of the column's component, and
            // `row` is within capacity.
            unsafe { src.copy_to_nonoverlapping(column.row(row), column.layout.size()) };
        }
    }
}

/// Components named by their marker types, in order.
pub trait ComponentTuple: 'static {
    /// Every component, in order.
    const KEYS: &'static [&'static ComponentKey];
    /// One value per component, in order. A tag's value is its marker type.
    type Values: Copy;

    /// Writes the value of each component with a column to column
    /// `writes[i]` of `data` at `row`, where `i` counts the components with
    /// a column in order.
    ///
    /// # Safety
    /// - `writes` holds one column of `data` per component with a column,
    ///   in order, storing that component.
    /// - `row` is within `data`'s capacity.
    #[doc(hidden)]
    unsafe fn write(values: Self::Values, data: &mut TableData, writes: &[u32], row: u32);
}

/// Fails compilation of every instantiation where `T` names a component
/// more than once, or names a relation's edge column, reporting its path.
#[inline(always)]
pub(crate) const fn assert_writable<T: ComponentTuple>() {
    const {
        if let Some(path) = ComponentKey::find_repeated(T::KEYS) {
            panic!("{}", path);
        }
        if let Some(path) = ComponentKey::find_managed(T::KEYS) {
            panic!("{}", path);
        }
    }
}

/// Writes `value` to column `writes[*next]` at `row` and advances `next`,
/// unless `K` is a tag.
///
/// # Safety
/// When `K` has a column, `writes[*next]` is a column of `data` storing `K`,
/// and `row` is within `data`'s capacity.
#[inline(always)]
unsafe fn write_one<K: Component>(
    value: K::Data,
    data: &mut TableData,
    writes: &[u32],
    next: &mut usize,
    row: u32,
) {
    if size_of::<K::Data>() != 0 {
        let col = writes[*next];
        *next += 1;
        // SAFETY: the column stores `K`, whose values are `K::Data`, and
        // `row` is within capacity.
        unsafe { data.column(col).row(row).cast::<K::Data>().write(value) };
    }
}

impl<K: Component> ComponentTuple for K {
    const KEYS: &'static [&'static ComponentKey] = &[K::KEY];
    type Values = K::Data;

    #[inline(always)]
    unsafe fn write(values: K::Data, data: &mut TableData, writes: &[u32], row: u32) {
        let mut next = 0;
        // SAFETY: forwarded from the caller.
        unsafe { write_one::<K>(values, data, writes, &mut next, row) };
    }
}

/// Implements `ComponentTuple` for tuples of two or more components. A
/// single component is always spelled `K`, never `(K,)`.
macro_rules! impl_tuples {
    ($(($K:ident, $v:ident)),+) => {
        impl<$($K: Component),+> ComponentTuple for ($($K,)+) {
            const KEYS: &'static [&'static ComponentKey] = &[$(<$K as Component>::KEY),+];
            type Values = ($($K::Data,)+);

            #[inline(always)]
            unsafe fn write(values: Self::Values, data: &mut TableData, writes: &[u32], row: u32) {
                let ($($v,)+) = values;
                let mut next = 0;
                // SAFETY: forwarded from the caller, one component at a time.
                unsafe { $(write_one::<$K>($v, data, writes, &mut next, row);)+ }
            }
        }
    };
}

impl_tuples!((K0, v0), (K1, v1));
impl_tuples!((K0, v0), (K1, v1), (K2, v2));
impl_tuples!((K0, v0), (K1, v1), (K2, v2), (K3, v3));
impl_tuples!((K0, v0), (K1, v1), (K2, v2), (K3, v3), (K4, v4));
impl_tuples!((K0, v0), (K1, v1), (K2, v2), (K3, v3), (K4, v4), (K5, v5));
impl_tuples!(
    (K0, v0),
    (K1, v1),
    (K2, v2),
    (K3, v3),
    (K4, v4),
    (K5, v5),
    (K6, v6)
);
impl_tuples!(
    (K0, v0),
    (K1, v1),
    (K2, v2),
    (K3, v3),
    (K4, v4),
    (K5, v5),
    (K6, v6),
    (K7, v7)
);
impl_tuples!(
    (K0, v0),
    (K1, v1),
    (K2, v2),
    (K3, v3),
    (K4, v4),
    (K5, v5),
    (K6, v6),
    (K7, v7),
    (K8, v8)
);
impl_tuples!(
    (K0, v0),
    (K1, v1),
    (K2, v2),
    (K3, v3),
    (K4, v4),
    (K5, v5),
    (K6, v6),
    (K7, v7),
    (K8, v8),
    (K9, v9)
);
impl_tuples!(
    (K0, v0),
    (K1, v1),
    (K2, v2),
    (K3, v3),
    (K4, v4),
    (K5, v5),
    (K6, v6),
    (K7, v7),
    (K8, v8),
    (K9, v9),
    (K10, v10)
);
impl_tuples!(
    (K0, v0),
    (K1, v1),
    (K2, v2),
    (K3, v3),
    (K4, v4),
    (K5, v5),
    (K6, v6),
    (K7, v7),
    (K8, v8),
    (K9, v9),
    (K10, v10),
    (K11, v11)
);
impl_tuples!(
    (K0, v0),
    (K1, v1),
    (K2, v2),
    (K3, v3),
    (K4, v4),
    (K5, v5),
    (K6, v6),
    (K7, v7),
    (K8, v8),
    (K9, v9),
    (K10, v10),
    (K11, v11),
    (K12, v12)
);
impl_tuples!(
    (K0, v0),
    (K1, v1),
    (K2, v2),
    (K3, v3),
    (K4, v4),
    (K5, v5),
    (K6, v6),
    (K7, v7),
    (K8, v8),
    (K9, v9),
    (K10, v10),
    (K11, v11),
    (K12, v12),
    (K13, v13)
);
impl_tuples!(
    (K0, v0),
    (K1, v1),
    (K2, v2),
    (K3, v3),
    (K4, v4),
    (K5, v5),
    (K6, v6),
    (K7, v7),
    (K8, v8),
    (K9, v9),
    (K10, v10),
    (K11, v11),
    (K12, v12),
    (K13, v13),
    (K14, v14)
);
impl_tuples!(
    (K0, v0),
    (K1, v1),
    (K2, v2),
    (K3, v3),
    (K4, v4),
    (K5, v5),
    (K6, v6),
    (K7, v7),
    (K8, v8),
    (K9, v9),
    (K10, v10),
    (K11, v11),
    (K12, v12),
    (K13, v13),
    (K14, v14),
    (K15, v15)
);

/// A static list of components written together. Every component is a set
/// of itself; `set!` declares sets of two or more.
///
/// # Safety
/// `id` returns the id of a set whose list is exactly `Components::KEYS`.
pub unsafe trait SetDef: 'static {
    type Components: ComponentTuple;

    #[doc(hidden)]
    fn id() -> SetId;
}

/// The values a write of `S` takes, one per component, in order.
pub type ValuesOf<S> = <<S as SetDef>::Components as ComponentTuple>::Values;

// SAFETY: the set holding only static component `K` has `K`'s id.
unsafe impl<K: Component> SetDef for K {
    type Components = K;

    #[inline(always)]
    fn id() -> SetId {
        SetId::single(K::KEY)
    }
}

/// A component whose marker type is its only value. It has no column.
pub trait Tag: Component<Data = Self> {
    const VALUE: Self;
}

/// The values of one row of `T`, written by its typed writer.
pub(crate) struct Typed<T: ComponentTuple>(pub(crate) T::Values);

// SAFETY: `T::write` writes each component of `T` with a column, in order,
// which is the field order of a set whose list is `T::KEYS`.
unsafe impl<T: ComponentTuple> RowSource for Typed<T> {
    #[inline(always)]
    unsafe fn write(self, data: &mut TableData, writes: &[u32], row: u32) {
        // SAFETY: forwarded from the caller.
        unsafe { T::write(self.0, data, writes, row) };
    }
}
