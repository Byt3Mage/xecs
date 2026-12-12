use std::ptr::NonNull;

use crate::{
    Component, ComponentKey, HasMeta, IdsExhausted,
    component::{ComponentId, signature::Signature},
    ecs::Ecs,
    id::{
        Id,
        allocator::{IdAllocator, IdRecord},
    },
    archetype::{self, Archetype},
    archetypes::{ArchetypeId, Archetypes, ArchetypeVec},
    type_meta::TypeIdMap,
};

/// A set of distinct columns, named by marker types. The archetype graph keys
/// its transitions on the set's `TypeId`.
///
/// A set whose keys repeat a column fails to compile wherever it is
/// inserted or removed.
pub trait ColumnSet: Copy + 'static {
    const KEYS: &'static [&'static ComponentKey];
}

/// A column set users may insert and remove directly.
pub trait ComponentSet: ColumnSet {}

/// Fails compilation of every instantiation where `S` repeats a component,
/// reporting the repeated path.
#[inline(always)]
const fn assert_unique<S: ColumnSet>() {
    const {
        if let Some(path) = ComponentKey::find_repeated(S::KEYS) {
            panic!("{}", path);
        }
    }
}

impl<K: Component> ColumnSet for K {
    const KEYS: &'static [&'static ComponentKey] = &[K::KEY];
}

impl<K: Component> ComponentSet for K {}

/// Values for every component of `Set`.
///
/// # Safety
/// `write` calls `sink` exactly once per id of `Set::ids()`, in that order,
/// each time with a pointer to a valid value of that component's type that
/// is readable for the duration of the call. Tags are skipped.
pub unsafe trait Bundle: Copy {
    type Set: ColumnSet;

    /// Hands each payload to `sink`, in field order.
    fn write(self, sink: impl FnMut(NonNull<u8>));
}

/// A component set whose every component has a default value. Tags
/// qualify: their data is `()`.
pub trait DefaultSet: ComponentSet {
    type Bundle: Bundle<Set = Self>;

    /// The default value of every component, in field order.
    fn defaults() -> Self::Bundle;
}

impl<K: Component<Data: Default>> DefaultSet for K {
    type Bundle = Field<K>;

    #[inline(always)]
    fn defaults() -> Self::Bundle {
        Field(Default::default())
    }
}

/// Hands `field`'s payload to `sink` unless `K` is a tag.
#[inline(always)]
fn emit<K: Component>(field: &Field<K>, sink: &mut impl FnMut(NonNull<u8>)) {
    if <K::Data as HasMeta>::ROW.is_some() {
        sink(NonNull::from_ref(&field.0).cast());
    }
}

/// A value of the static component `K`.
#[repr(transparent)]
pub struct Field<K: Component>(pub K::Data);

impl<K: Component> Field<K> {
    #[inline(always)]
    pub const fn new(value: K::Data) -> Self {
        Self(value)
    }
}

impl<K: Component> Clone for Field<K> {
    #[inline(always)]
    fn clone(&self) -> Self {
        *self
    }
}

impl<K: Component> Copy for Field<K> {}

// SAFETY: one payload of `K::Data` when `K` is sized, none when it is a tag.
unsafe impl<K: Component> Bundle for Field<K> {
    type Set = K;

    #[inline(always)]
    fn write(self, mut sink: impl FnMut(NonNull<u8>)) {
        emit(&self, &mut sink);
    }
}

/// Implements `ComponentSet`, `DefaultSet` and `Bundle` for tuples of two
/// or more components. One-element tuples are left unimplemented so a
/// single component is always spelled `K` / `Field<K>`.
macro_rules! impl_tuples {
    ($K0:ident, $($K:ident),+ $(,)?) => {
        impl<$K0: Component, $($K: Component),+> ColumnSet for ($K0, $($K,)+) {
            const KEYS: &'static [&'static ComponentKey] =
                &[<$K0 as Component>::KEY, $(<$K as Component>::KEY),+];
        }

        impl<$K0: Component, $($K: Component),+> ComponentSet for ($K0, $($K,)+) {}

        impl<$K0: Component<Data: Default>, $($K: Component<Data: Default>),+> DefaultSet for ($K0, $($K,)+) {
            type Bundle = (Field<$K0>, $(Field<$K>,)+);

            #[inline(always)]
            fn defaults() -> Self::Bundle {
                (Field(Default::default()), $(Field::<$K>(Default::default()),)+)
            }
        }

        // SAFETY: one payload per sized field, of that field's `K::Data`, in
        // the same order as `Set::KEYS`.
        unsafe impl<$K0: Component, $($K: Component),+> Bundle for (Field<$K0>, $(Field<$K>,)+) {
            type Set = ($K0, $($K,)+);

            #[inline(always)]
            fn write(self, mut sink: impl FnMut(NonNull<u8>)) {
                #[allow(non_snake_case)]
                let ($K0, $($K,)+) = self;
                emit(&$K0, &mut sink);
                $(emit(&$K, &mut sink);)+
            }
        }
    };
}

impl_tuples!(K0, K1);
impl_tuples!(K0, K1, K2);
impl_tuples!(K0, K1, K2, K3);
impl_tuples!(K0, K1, K2, K3, K4);
impl_tuples!(K0, K1, K2, K3, K4, K5);
impl_tuples!(K0, K1, K2, K3, K4, K5, K6);
impl_tuples!(K0, K1, K2, K3, K4, K5, K6, K7);
impl_tuples!(K0, K1, K2, K3, K4, K5, K6, K7, K8);
impl_tuples!(K0, K1, K2, K3, K4, K5, K6, K7, K8, K9);
impl_tuples!(K0, K1, K2, K3, K4, K5, K6, K7, K8, K9, K10);
impl_tuples!(K0, K1, K2, K3, K4, K5, K6, K7, K8, K9, K10, K11);
impl_tuples!(K0, K1, K2, K3, K4, K5, K6, K7, K8, K9, K10, K11, K12);
impl_tuples!(K0, K1, K2, K3, K4, K5, K6, K7, K8, K9, K10, K11, K12, K13);
impl_tuples!(K0, K1, K2, K3, K4, K5, K6, K7, K8, K9, K10, K11, K12, K13, K14);
impl_tuples!(K0, K1, K2, K3, K4, K5, K6, K7, K8, K9, K10, K11, K12, K13, K14, K15);

struct ColumnSetInfo {
    /// Sorted signature of the set's components, tags included.
    sig: Signature,
    /// `(component, sized field index)` of each sized component, ascending
    /// by component. The index counts sized fields only, in field order.
    fields: Box<[(ComponentId, u32)]>,
}

impl ColumnSetInfo {
    fn from_set<S: ColumnSet>() -> Self {
        let sig = Signature::from(S::KEYS.iter().map(|k| k.id()).collect::<Vec<_>>());
        let mut fields: Box<_> = S::KEYS
            .iter()
            .filter(|k| k.meta().row().is_some())
            .enumerate()
            .map(|(i, k)| (k.id(), i as u32))
            .collect();
        fields.sort_unstable_by_key(|f| f.0);
        Self { sig, fields }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Move {
    /// Column index on the source archetype.
    pub(crate) src: u32,
    /// Column index on the destination archetype.
    pub(crate) dst: u32,
}

/// The transition taken by inserting one component set into one archetype.
/// `dst` equal to the source archetype means the values overwrite in place.
pub(crate) struct InsertEdge {
    pub(crate) dst: ArchetypeId,
    /// Destination column of each field, in field order.
    pub(crate) writes: Box<[u32]>,
    /// Source columns carried across. Empty when in place.
    pub(crate) moves: Box<[Move]>,
}

/// The transition taken by removing one component set from one archetype.
/// `dst` equal to the source archetype means none of the set is present.
pub(crate) struct RemoveEdge {
    pub(crate) dst: ArchetypeId,
    /// Source columns the destination keeps.
    pub(crate) moves: Box<[Move]>,
}

pub(crate) struct Bundles {
    sets: TypeIdMap<ColumnSetInfo>,
}

impl Bundles {
    #[inline(always)]
    pub(crate) fn new() -> Self {
        Self { sets: TypeIdMap::new() }
    }

    /// The info of `S`, built on first use.
    #[inline(always)]
    fn get_or_insert<S: ColumnSet>(&mut self) -> &ColumnSetInfo {
        self.sets.entry::<S>().or_insert_with(ColumnSetInfo::from_set::<S>)
    }
}

/// Column of each field in `cols`, in field order.
///
/// `cols` contains every field.
fn plan_in_place(cols: &[ComponentId], fields: &[(ComponentId, u32)]) -> Box<[u32]> {
    let mut writes = vec![0; fields.len()].into_boxed_slice();
    let mut fields = fields.iter().peekable();

    for (col, &c) in cols.iter().enumerate() {
        if let Some(&(_, field)) = fields.next_if(|&&(f, _)| f == c) {
            writes[field as usize] = col as u32;
        }
    }

    writes
}

/// Fills each column of `dst_cols`, which is `src_cols ∪ fields`: from its
/// field when the set has that component, otherwise from the source.
fn plan_moved(
    src_cols: &[ComponentId],
    dst_cols: &[ComponentId],
    fields: &[(ComponentId, u32)],
) -> (Box<[u32]>, Box<[Move]>) {
    let mut writes = vec![0; fields.len()].into_boxed_slice();
    let mut moves = Vec::with_capacity(src_cols.len());
    let mut fields = fields.iter().peekable();
    let mut source = src_cols.iter().enumerate().peekable();

    for (col, &c) in dst_cols.iter().enumerate() {
        let col = col as u32;
        let from_source = source.next_if(|&(_, &s)| s == c);

        match fields.next_if(|&&(f, _)| f == c) {
            Some(&(_, field)) => writes[field as usize] = col,
            None => {
                if let Some((src, _)) = from_source {
                    moves.push(Move { src: src as u32, dst: col });
                }
            }
        }
    }

    (writes, moves.into())
}

/// Moves of every column `dst_cols` keeps from `src_cols`.
///
/// `dst_cols` is a subset of `src_cols`.
fn plan_remove(src_cols: &[ComponentId], dst_cols: &[ComponentId]) -> Box<[Move]> {
    let mut kept = dst_cols.iter().enumerate().peekable();
    src_cols
        .iter()
        .enumerate()
        .filter_map(|(src, &c)| {
            kept.next_if(|&(_, &d)| d == c)
                .map(|(dst, _)| Move { src: src as u32, dst: dst as u32 })
        })
        .collect()
}

/// Builds the edge taken by inserting `S` into the archetype `src`, creating
/// the destination archetype if needed.
fn build_insert<S: ColumnSet>(ecs: &mut Ecs, src: ArchetypeId) -> InsertEdge {
    let info = ecs.bundles.get_or_insert::<S>();
    let archetypes = &mut ecs.archetypes;

    match archetypes.list[src].sig.try_union(&info.sig) {
        None => InsertEdge {
            dst: src,
            writes: plan_in_place(&archetypes.list[src].cols, &info.fields),
            moves: Box::new([]),
        },
        Some(sig) => {
            let dst = archetypes.get_or_create(&mut ecs.components, sig);
            let (src_arch, dst_arch) = archetypes.list.get_2(src, dst);
            let (writes, moves) = plan_moved(&src_arch.cols, &dst_arch.cols, &info.fields);
            InsertEdge { dst, writes, moves }
        }
    }
}

/// Builds the edge taken by removing `S` from the archetype `src`, creating the
/// destination archetype if needed.
fn build_remove<S: ColumnSet>(ecs: &mut Ecs, src: ArchetypeId) -> RemoveEdge {
    let info = ecs.bundles.get_or_insert::<S>();
    let archetypes = &mut ecs.archetypes;

    match archetypes.list[src].sig.try_difference(&info.sig) {
        None => RemoveEdge { dst: src, moves: Box::new([]) },
        Some(sig) => {
            let dst = archetypes.get_or_create(&mut ecs.components, sig);
            let (src_arch, dst_arch) = archetypes.list.get_2(src, dst);
            let moves = plan_remove(&src_arch.cols, &dst_arch.cols);
            RemoveEdge { dst, moves }
        }
    }
}

/// Inserts every component of `bundle` into `id`, overwriting values it
/// already has.
pub(crate) fn insert<B: Bundle>(ecs: &mut Ecs, r: IdRecord, bundle: B) {
    const { assert_unique::<B::Set>() };

    let Archetypes { inserts, list: archetypes, .. } = &mut ecs.archetypes;

    #[cold]
    #[inline(never)]
    fn insert_slow<B: Bundle>(ecs: &mut Ecs, r: IdRecord, bundle: B) {
        let edge = build_insert::<B::Set>(ecs, r.archetype);
        let edge = ecs.archetypes.inserts[r.archetype].entry::<B::Set>().or_insert(edge);
        unsafe { archetype::insert(&mut ecs.archetypes.list, &mut ecs.ids, r, edge, bundle) };
    }

    // SAFETY: `r` is live, and the edge was built for `r.archetype` and `B::Set`.
    match inserts[r.archetype].get::<B::Set>() {
        Some(edge) => unsafe { archetype::insert(archetypes, &mut ecs.ids, r, edge, bundle) },
        None => insert_slow(ecs, r, bundle),
    }
}

/// Removes the components of `S` from `id`, ignoring any it does not have.
pub(crate) fn remove<S: ColumnSet>(ecs: &mut Ecs, r: IdRecord) {
    assert_unique::<S>();

    let Archetypes { removes, list: archetypes, .. } = &mut ecs.archetypes;

    #[cold]
    #[inline(never)]
    fn remove_slow<S: ColumnSet>(ecs: &mut Ecs, r: IdRecord) {
        let edge = build_remove::<S>(ecs, r.archetype);
        let edge = ecs.archetypes.removes[r.archetype].entry::<S>().or_insert(edge);
        unsafe { archetype::remove(&mut ecs.archetypes.list, &mut ecs.ids, r, edge) };
    }

    // SAFETY: `r` is live, and the edge was built for `r.archetype`.
    match removes[r.archetype].get::<S>() {
        Some(edge) => unsafe { archetype::remove(archetypes, &mut ecs.ids, r, edge) },
        None => remove_slow::<S>(ecs, r),
    }
}

#[inline]
fn get_insert_edge<S, F, R>(ecs: &mut Ecs, archetype: ArchetypeId, f: F) -> R
where
    S: ColumnSet,
    F: FnOnce(&mut ArchetypeVec<Archetype>, &mut IdAllocator, &InsertEdge) -> R,
{
    #[cold]
    #[inline(never)]
    fn slow<S, F, R>(ecs: &mut Ecs, archetype: ArchetypeId, f: F) -> R
    where
        S: ColumnSet,
        F: FnOnce(&mut ArchetypeVec<Archetype>, &mut IdAllocator, &InsertEdge) -> R,
    {
        let edge = build_insert::<S>(ecs, archetype);
        let edge = ecs.archetypes.inserts[archetype].entry::<S>().or_insert(edge);
        f(&mut ecs.archetypes.list, &mut ecs.ids, edge)
    }

    let Archetypes { list: archetypes, inserts, .. } = &mut ecs.archetypes;

    match inserts[archetype].get::<S>() {
        Some(edge) => f(archetypes, &mut ecs.ids, edge),
        None => slow::<S, F, R>(ecs, archetype, f),
    }
}

/// Creates one id holding `bundle`.
pub(crate) fn create<B: Bundle>(ecs: &mut Ecs, f: impl FnOnce(Id) -> B) -> Result<Id, IdsExhausted> {
    get_insert_edge::<B::Set, _, _>(ecs, Archetypes::ROOT, |archetypes, ids, edge| {
        ids.new_id(|id| {
            let archetype = &mut archetypes[edge.dst];
            archetype.data.reserve(1);
            // SAFETY:
            // - capacity for the row is reserved above.
            // - the root archetype has no columns, so an edge out of it writes every
            //   column of its destination, one per sized field of `B::Set`.
            let row = unsafe { archetype::create_row(archetype, id, &edge.writes, f(id)) };
            IdRecord { archetype: edge.dst, row }
        })
    })
}

/// Creates `n` ids, each holding the bundle `f` returns for it. Nothing
/// is created unless all `n` ids can be allocated.
pub(crate) fn batch_create<B: Bundle>(
    ecs: &mut Ecs,
    n: u32,
    mut f: impl FnMut(u32, Id) -> B,
) -> Result<(), IdsExhausted> {
    ecs.ids.ensure_available(n)?;

    get_insert_edge::<B::Set, _, _>(ecs, Archetypes::ROOT, |archetypes, ids, edge| {
        let archetype = &mut archetypes[edge.dst];
        archetype.data.reserve(n as usize);
        for i in 0..n {
            ids.new_id(|id| {
                // SAFETY:
                // - capacity for the row is reserved above.
                // - the root archetype has no columns, so an edge out of it writes every
                //   column of its destination, one per sized field of `B::Set`.
                let row = unsafe { archetype::create_row(archetype, id, &edge.writes, f(i, id)) };
                IdRecord { archetype: edge.dst, row }
            })?;
        }
        Ok(())
    })
}
