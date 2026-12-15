use std::{
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
    sync::LazyLock,
};

use ahash::RandomState;
use hashbrown::HashTable;

use crate::{
    Component, ComponentKey, HasMeta,
    component::{ComponentId, registry::Components, signature::Signature, static_components},
    macros::declare_id,
    memory::TableData,
    row::RowSource,
    utils::KeySlot,
};

declare_id!(SetId, "S");

/// A static set of two or more components, declared with `set!`.
#[derive(Debug)]
pub struct SetKey {
    slot: KeySlot,
    keys: &'static [&'static ComponentKey],
}

impl SetKey {
    #[doc(hidden)]
    pub const fn new(keys: &'static [&'static ComponentKey]) -> Self {
        Self {
            slot: KeySlot::new(),
            keys,
        }
    }

    /// The set's components, in field order.
    #[inline]
    pub const fn keys(&self) -> &'static [&'static ComponentKey] {
        self.keys
    }
}

/// Every static set declared with `set!`.
#[linkme::distributed_slice]
pub static SET_KEYS: [&'static SetKey];

/// The number of static set ids. Ids are laid out as:
/// - `[0, C)`: the set holding only static component `c`, numbered by `c`'s
///   [`ComponentId`]; `C` is the number of static components.
/// - `[C, C + S)`: the sets of `SET_KEYS`, numbered by position; `S` is
///   `SET_KEYS.len()`.
/// - `[C + S, ..)`: sets interned per `Ecs`.
///
/// The first call stores each set's id into its slot.
fn static_sets() -> u32 {
    static COUNT: LazyLock<u32> = LazyLock::new(|| {
        let base = static_components().len();
        assert!(
            (base + SET_KEYS.len()) < (u32::MAX as usize),
            "too many static sets"
        );

        let base = base as u32;
        SET_KEYS
            .iter()
            .enumerate()
            .for_each(|(i, k)| k.slot.store(base + (i as u32)));
        SET_KEYS.iter().enumerate().for_each(|(i, k)| {
            assert!(
                k.slot.load() == (base + (i as u32)),
                "a set key appears more than once in SET_KEYS"
            );
        });

        base + (SET_KEYS.len() as u32)
    });
    *COUNT
}

impl SetId {
    /// The id of the set holding only the static component `key`.
    #[inline(always)]
    pub(crate) fn single(key: &'static ComponentKey) -> Self {
        Self::new(key.id().nonmax())
    }

    /// The id of the static set `key`.
    ///
    /// # Panics
    /// Panics if `key` is not in `SET_KEYS`.
    #[doc(hidden)]
    #[inline(always)]
    pub fn of_static(key: &'static SetKey) -> Self {
        match Self::from_raw(key.slot.load()) {
            Some(id) => id,
            None => Self::init_static(key),
        }
    }

    #[cold]
    #[inline(never)]
    fn init_static(key: &'static SetKey) -> Self {
        static_sets();
        Self::from_raw(key.slot.load()).expect("set key is not in SET_KEYS")
    }
}

/// Hashes a `SetId` with one multiply, spreading its bits into the high
/// bits the map's control bytes are taken from.
#[derive(Default)]
pub(crate) struct SetIdHasher(u64);

impl Hasher for SetIdHasher {
    #[inline(always)]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline(always)]
    fn write_u32(&mut self, n: u32) {
        self.0 = (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ (b as u64)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
    }
}

/// Values keyed by set.
pub(crate) type SetMap<V> = HashMap<SetId, V, BuildHasherDefault<SetIdHasher>>;

pub(crate) struct SetInfo {
    /// Sorted signature of the set's components, tags included.
    pub(crate) sig: Signature,
    /// `(component, sized field index)` of each sized component, ascending
    /// by component. The index counts sized fields only, in field order.
    pub(crate) fields: Box<[(ComponentId, u32)]>,
}

impl SetInfo {
    /// The info of the set whose fields, in order, are `fields`. The fields
    /// are distinct registered components.
    fn new(fields: impl IntoIterator<Item = ComponentId>, components: &Components) -> Self {
        let fields: Vec<ComponentId> = fields.into_iter().collect();
        let mut sized: Box<_> = fields
            .iter()
            .filter(|&&c| components[c].row.is_some())
            .enumerate()
            .map(|(i, &c)| (c, i as u32))
            .collect();
        sized.sort_unstable_by_key(|f| f.0);
        Self {
            sig: Signature::from(fields),
            fields: sized,
        }
    }
}

/// The sets one `Ecs` has used.
pub(crate) struct Sets {
    /// Info of each set, indexed by `SetId`. A static set's info is built on
    /// first use; an interned set's when it is interned.
    info: Vec<Option<SetInfo>>,
    /// Interned sets, found by signature. Each entry is hashed from its set's
    /// signature with `hasher`.
    by_sig: HashTable<SetId>,
    hasher: RandomState,
}

impl Sets {
    pub(crate) fn new() -> Self {
        Self {
            info: (0..static_sets()).map(|_| None).collect(),
            by_sig: HashTable::new(),
            hasher: RandomState::new(),
        }
    }

    /// The info of `id`, building it on first use for a static set.
    ///
    /// # Panics
    /// Panics if `id` is not a static set or a set interned in this `Ecs`.
    pub(crate) fn info(&mut self, id: SetId, components: &Components) -> &SetInfo {
        self.info[id.index()].get_or_insert_with(|| {
            let base = static_components().len();
            match id.index().checked_sub(base) {
                None => SetInfo::new([ComponentId::new(id.nonmax())], components),
                Some(i) => SetInfo::new(SET_KEYS[i].keys.iter().map(|k| k.id()), components),
            }
        })
    }

    /// The set whose components are `sig`, with fields in signature order,
    /// interning it on first use. A single static component is its own
    /// static set.
    ///
    /// `sig` is ascending and distinct, and every component is registered.
    pub(crate) fn intern(&mut self, sig: &[ComponentId], components: &Components) -> SetId {
        if let [c] = sig
            && c.index() < static_components().len()
        {
            return SetId::new(c.nonmax());
        }

        let hash = self.hasher.hash_one(sig);
        let info = &self.info;

        if let Some(&id) = self.by_sig.find(hash, |&id| interned_sig(info, id) == sig) {
            return id;
        }

        let id = SetId::from_raw(self.info.len() as u32).expect("too many sets");
        self.info
            .push(Some(SetInfo::new(sig.iter().copied(), components)));

        let (info, hasher) = (&self.info, &self.hasher);
        self.by_sig
            .insert_unique(hash, id, |&id| hasher.hash_one(interned_sig(info, id)));
        id
    }
}

/// The signature of the interned set `id`.
#[inline]
fn interned_sig(info: &[Option<SetInfo>], id: SetId) -> &[ComponentId] {
    &info[id.index()]
        .as_ref()
        .expect("interned sets have info")
        .sig
}

/// Components named by their marker types, in order.
pub trait ComponentTuple: 'static {
    /// Every component, in order.
    const KEYS: &'static [&'static ComponentKey];
    /// One value per component, in order. A tag's value is its marker type.
    type Values: Copy;

    /// Writes the value of each sized component to column `writes[i]` of
    /// `data` at `row`, where `i` counts sized components in order.
    ///
    /// # Safety
    /// - `writes` holds one column of `data` per sized component, in order,
    ///   and that column stores the component.
    /// - `row` is within `data`'s capacity.
    #[doc(hidden)]
    unsafe fn write(values: Self::Values, data: &mut TableData, writes: &[u32], row: u32);
}

/// Fails compilation of every instantiation where `T` names a component
/// more than once, or names a relation's component, reporting its path.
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
/// When `K` is sized, `writes[*next]` is a column of `data` storing `K`, and
/// `row` is within `data`'s capacity.
#[inline(always)]
unsafe fn write_one<K: Component>(
    value: K::Data,
    data: &mut TableData,
    writes: &[u32],
    next: &mut usize,
    row: u32,
) {
    if !<K::Data as HasMeta>::IS_ZST {
        let col = writes[*next];
        *next += 1;
        // SAFETY: the column stores `K`, so its rows are `K::Data`, and
        // `row` is within capacity.
        unsafe { data.column(col).row(row).cast::<K::Data>().write(value) };
    }
}

impl ComponentTuple for () {
    const KEYS: &'static [&'static ComponentKey] = &[];
    type Values = ();

    #[inline(always)]
    unsafe fn write(_: (), _: &mut TableData, _: &[u32], _: u32) {}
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
                // SAFETY: forwarded from the caller, one sized component at a time.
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
/// `id` returns the id of a set whose components, in field order, are
/// exactly `Components::KEYS`.
pub unsafe trait SetDef: 'static {
    type Components: ComponentTuple;

    #[doc(hidden)]
    fn id() -> SetId;
}

/// The values a write of `S` takes, one per component, in order.
pub type ValuesOf<S> = <<S as SetDef>::Components as ComponentTuple>::Values;

// SAFETY: the set holding only static component `K` is numbered by its id.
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

// SAFETY: `T::write` writes each sized component of `T` in order, which is
// the field order of a set whose components are `T::KEYS`.
unsafe impl<T: ComponentTuple> RowSource for Typed<T> {
    #[inline(always)]
    unsafe fn write(self, data: &mut TableData, writes: &[u32], row: u32) {
        // SAFETY: forwarded from the caller.
        unsafe { T::write(self.0, data, writes, row) };
    }
}
