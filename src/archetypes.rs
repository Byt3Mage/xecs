use std::ops::{Index, IndexMut};

use ahash::RandomState;
use hashbrown::HashTable;

use crate::{
    archetype::{self, Archetype},
    component::{ComponentId, registry::Components, signature::Signature},
    ecs::Ecs,
    id::{
        Id,
        allocator::{IdAllocator, IdRecord, IdsExhausted},
    },
    macros::declare_id,
    row::RowSource,
    set::{SetId, SetInfo, SetMap},
};

declare_id!(ArchetypeId, "A");

/// Values indexed by `ArchetypeId`.
pub(crate) struct ArchetypeVec<V>(Vec<V>);

impl<V> ArchetypeVec<V> {
    #[inline(always)]
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    #[inline(always)]
    fn push(&mut self, value: V) {
        self.0.push(value);
    }

    /// ## Panics
    /// Panics if archetype ids `a` and `b` are equal or if either id is invalid.
    #[inline]
    pub(crate) fn get_2(&self, a: ArchetypeId, b: ArchetypeId) -> (&V, &V) {
        let (a, b) = (a.index(), b.index());
        validate_pair(a, b, self.0.len());
        // SAFETY: a and b are valid indices and not equal.
        let ptr = self.0.as_ptr();
        unsafe { (&*ptr.add(a), &*ptr.add(b)) }
    }

    /// ## Panics
    /// Panics if archetype ids `a` and `b` are equal or if either id is invalid.
    #[inline]
    pub(crate) fn get_2_mut(&mut self, a: ArchetypeId, b: ArchetypeId) -> (&mut V, &mut V) {
        let (a, b) = (a.index(), b.index());
        validate_pair(a, b, self.0.len());
        // SAFETY: a and b are valid indices and not equal.
        let ptr = self.0.as_mut_ptr();
        unsafe { (&mut *ptr.add(a), &mut *ptr.add(b)) }
    }
}

#[inline]
fn validate_pair(a: usize, b: usize, len: usize) {
    #[cold]
    #[inline(never)]
    fn fail(a: usize, b: usize, len: usize) -> ! {
        if a == b {
            panic!("archetype ids are equal (id = {a})");
        }
        if a >= len {
            panic!("archetype id {a} is out of bounds (len = {len})");
        }
        panic!("archetype id {b} is out of bounds (len = {len})");
    }

    if (a == b) || (a >= len) || (b >= len) {
        fail(a, b, len);
    }
}

impl<V> Index<ArchetypeId> for ArchetypeVec<V> {
    type Output = V;

    #[inline(always)]
    fn index(&self, index: ArchetypeId) -> &Self::Output {
        &self.0[index.index()]
    }
}

impl<V> IndexMut<ArchetypeId> for ArchetypeVec<V> {
    #[inline(always)]
    fn index_mut(&mut self, index: ArchetypeId) -> &mut Self::Output {
        &mut self.0[index.index()]
    }
}

pub(crate) type ArchetypeList = ArchetypeVec<Archetype>;

pub(crate) struct Archetypes {
    pub(crate) list: ArchetypeList,
    /// Insert edges out of each archetype, keyed by set. Parallel to `list`.
    pub(crate) inserts: ArchetypeVec<SetMap<InsertEdge>>,
    /// Remove edges out of each archetype, keyed by set. Parallel to `list`.
    pub(crate) removes: ArchetypeVec<SetMap<RemoveEdge>>,
    /// Edges out of the root archetype, indexed by set, taken by every write
    /// that creates a row.
    pub(crate) root_edges: Vec<Option<InsertEdge>>,
    /// Every archetype, found by its signature. Each entry is hashed from its
    /// archetype's signature with `hasher`.
    by_sig: HashTable<ArchetypeId>,
    hasher: RandomState,
}

impl Archetypes {
    /// The archetype with no components. Holds the rows of ids without
    /// components.
    pub const ROOT: ArchetypeId = ArchetypeId::from_raw(0).unwrap();

    pub(crate) fn new() -> Self {
        let list = ArchetypeVec(vec![Archetype::empty()]);
        let hasher = RandomState::new();
        let mut by_sig = HashTable::new();
        by_sig.insert_unique(hasher.hash_one(&*list[Self::ROOT].sig), Self::ROOT, |&id| {
            hasher.hash_one(&*list[id].sig)
        });

        Self {
            list,
            inserts: ArchetypeVec(vec![SetMap::default()]),
            removes: ArchetypeVec(vec![SetMap::default()]),
            root_edges: Vec::new(),
            by_sig,
            hasher,
        }
    }

    /// The archetype with signature `sig`, creating it if it doesn't exist.
    pub(crate) fn get_or_create(
        &mut self,
        components: &mut Components,
        sig: Signature,
    ) -> ArchetypeId {
        let hash = self.hasher.hash_one(&*sig);
        let list = &self.list;

        if let Some(&id) = self.by_sig.find(hash, |&id| *list[id].sig == *sig) {
            return id;
        }

        let id = ArchetypeId::from_raw(self.list.len() as u32).expect("too many archetypes");
        self.list.push(Archetype::create(id, components, sig));
        self.inserts.push(SetMap::default());
        self.removes.push(SetMap::default());

        let (list, hasher) = (&self.list, &self.hasher);
        self.by_sig
            .insert_unique(hash, id, |&id| hasher.hash_one(&*list[id].sig));
        id
    }

    #[inline]
    pub(crate) fn ids(&self, from: usize) -> impl Iterator<Item = ArchetypeId> {
        // SAFETY: All ids up to list.len() are non-max.
        (from..self.list.len()).map(|id| unsafe { ArchetypeId::new_unchecked(id as u32) })
    }
}

/// The transition taken by writing one set into one archetype. `dst` equal
/// to the source archetype means the values overwrite in place.
pub(crate) struct InsertEdge {
    pub(crate) dst: ArchetypeId,
    /// How many leading entries of `cols` are writes.
    n_writes: u32,
    /// The destination column of each sized field, in field order, followed
    /// by the `[source, destination]` column pairs carried across. There are
    /// no pairs when the values overwrite in place.
    cols: Box<[u32]>,
}

impl InsertEdge {
    fn new(dst: ArchetypeId, writes: &[u32], moves: &[[u32; 2]]) -> Self {
        let cols = writes
            .iter()
            .chain(moves.iter().flatten())
            .copied()
            .collect();
        Self {
            dst,
            n_writes: writes.len() as u32,
            cols,
        }
    }

    /// The destination column of each sized field, in field order.
    #[inline(always)]
    pub(crate) fn writes(&self) -> &[u32] {
        &self.cols[..(self.n_writes as usize)]
    }

    /// The `[source, destination]` column pairs carried across.
    #[inline(always)]
    pub(crate) fn moves(&self) -> &[[u32; 2]] {
        self.cols[(self.n_writes as usize)..].as_chunks::<2>().0
    }
}

/// The transition taken by removing one set from one archetype. `dst` equal
/// to the source archetype means the row holds none of the set.
pub(crate) struct RemoveEdge {
    pub(crate) dst: ArchetypeId,
    /// The `[source, destination]` column pairs the destination keeps.
    pub(crate) moves: Box<[[u32; 2]]>,
}

/// The column of each field in `cols`, in field order.
///
/// `cols` contains every field.
fn plan_in_place(cols: &[ComponentId], fields: &[(ComponentId, u32)]) -> Vec<u32> {
    let mut writes = vec![0; fields.len()];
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
) -> (Vec<u32>, Vec<[u32; 2]>) {
    let mut writes = vec![0; fields.len()];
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
                    moves.push([src as u32, col]);
                }
            }
        }
    }

    (writes, moves)
}

/// The `[source, destination]` pair of every column `dst_cols` keeps from
/// `src_cols`.
///
/// `dst_cols` is a subset of `src_cols`.
fn plan_remove(src_cols: &[ComponentId], dst_cols: &[ComponentId]) -> Box<[[u32; 2]]> {
    let mut kept = dst_cols.iter().enumerate().peekable();
    src_cols
        .iter()
        .enumerate()
        .filter_map(|(src, &c)| {
            kept.next_if(|&(_, &d)| d == c)
                .map(|(dst, _)| [src as u32, dst as u32])
        })
        .collect()
}

/// Builds the edge taken by writing the set `info` into archetype `src`,
/// creating the destination archetype if needed.
fn build_insert(
    info: &SetInfo,
    archetypes: &mut Archetypes,
    components: &mut Components,
    src: ArchetypeId,
) -> InsertEdge {
    match archetypes.list[src].sig.try_union(&info.sig) {
        None => InsertEdge::new(
            src,
            &plan_in_place(&archetypes.list[src].cols, &info.fields),
            &[],
        ),
        Some(sig) => {
            let dst = archetypes.get_or_create(components, sig);
            let (src_arch, dst_arch) = archetypes.list.get_2(src, dst);
            let (writes, moves) = plan_moved(&src_arch.cols, &dst_arch.cols, &info.fields);
            InsertEdge::new(dst, &writes, &moves)
        }
    }
}

/// Builds the edge taken by removing the set `info` from archetype `src`,
/// creating the destination archetype if needed.
fn build_remove(
    info: &SetInfo,
    archetypes: &mut Archetypes,
    components: &mut Components,
    src: ArchetypeId,
) -> RemoveEdge {
    match archetypes.list[src].sig.try_difference(&info.sig) {
        None => RemoveEdge {
            dst: src,
            moves: Box::new([]),
        },
        Some(sig) => {
            let dst = archetypes.get_or_create(components, sig);
            let (src_arch, dst_arch) = archetypes.list.get_2(src, dst);
            let moves = plan_remove(&src_arch.cols, &dst_arch.cols);
            RemoveEdge { dst, moves }
        }
    }
}

/// Writes `values` into the row at `r` as the set `set`, overwriting the
/// components the row has and moving it to the archetype that also holds
/// the rest.
///
/// # Safety
/// - `r` is live.
/// - `values` writes the sized fields of `set`, in field order.
#[inline(always)]
pub(crate) unsafe fn write(ecs: &mut Ecs, r: IdRecord, set: SetId, values: impl RowSource) {
    #[cold]
    #[inline(never)]
    unsafe fn slow(ecs: &mut Ecs, r: IdRecord, set: SetId, values: impl RowSource) {
        let info = ecs.sets.info(set, &ecs.components);
        let edge = build_insert(info, &mut ecs.archetypes, &mut ecs.components, r.archetype);
        let edge = ecs.archetypes.inserts[r.archetype]
            .entry(set)
            .or_insert(edge);
        // SAFETY: `r` is live, and the edge was built for `r.archetype` and `set`.
        unsafe { archetype::insert(&mut ecs.archetypes.list, &mut ecs.ids, r, edge, values) };
    }

    let Archetypes { inserts, list, .. } = &mut ecs.archetypes;

    match inserts[r.archetype].get(&set) {
        // SAFETY: `r` is live, and the edge was built for `r.archetype` and `set`.
        Some(edge) => unsafe { archetype::insert(list, &mut ecs.ids, r, edge, values) },
        // SAFETY: forwarded from the caller.
        None => unsafe { slow(ecs, r, set, values) },
    }
}

/// Removes the components of `set` from the row at `r`, ignoring any it
/// does not have.
///
/// `r` is live.
#[inline(always)]
pub(crate) fn remove(ecs: &mut Ecs, r: IdRecord, set: SetId) {
    #[cold]
    #[inline(never)]
    fn slow(ecs: &mut Ecs, r: IdRecord, set: SetId) {
        let info = ecs.sets.info(set, &ecs.components);
        let edge = build_remove(info, &mut ecs.archetypes, &mut ecs.components, r.archetype);
        let edge = ecs.archetypes.removes[r.archetype]
            .entry(set)
            .or_insert(edge);
        // SAFETY: `r` is live, and the edge was built for `r.archetype`.
        unsafe { archetype::remove(&mut ecs.archetypes.list, &mut ecs.ids, r, edge) };
    }

    let Archetypes { removes, list, .. } = &mut ecs.archetypes;

    match removes[r.archetype].get(&set) {
        // SAFETY: `r` is live, and the edge was built for `r.archetype`.
        Some(edge) => unsafe { archetype::remove(list, &mut ecs.ids, r, edge) },
        None => slow(ecs, r, set),
    }
}

/// Calls `f` with the edge out of the root archetype for `set`, building it
/// on first use.
#[inline(always)]
fn with_root_edge<R>(
    ecs: &mut Ecs,
    set: SetId,
    f: impl FnOnce(&mut ArchetypeList, &mut IdAllocator, &InsertEdge) -> R,
) -> R {
    #[cold]
    #[inline(never)]
    fn slow<R>(
        ecs: &mut Ecs,
        set: SetId,
        f: impl FnOnce(&mut ArchetypeList, &mut IdAllocator, &InsertEdge) -> R,
    ) -> R {
        let info = ecs.sets.info(set, &ecs.components);
        let edge = build_insert(
            info,
            &mut ecs.archetypes,
            &mut ecs.components,
            Archetypes::ROOT,
        );
        let edges = &mut ecs.archetypes.root_edges;

        if edges.len() <= set.index() {
            edges.resize_with(set.index() + 1, || None);
        }

        let edge = edges[set.index()].insert(edge);
        f(&mut ecs.archetypes.list, &mut ecs.ids, edge)
    }

    let Archetypes {
        root_edges, list, ..
    } = &mut ecs.archetypes;

    match root_edges.get(set.index()).and_then(Option::as_ref) {
        Some(edge) => f(list, &mut ecs.ids, edge),
        None => slow(ecs, set, f),
    }
}

/// Creates one id holding `values` as the set `set`.
///
/// # Safety
/// `values` writes the sized fields of `set`, in field order.
#[inline]
pub(crate) unsafe fn create(
    ecs: &mut Ecs,
    set: SetId,
    values: impl RowSource,
) -> Result<Id, IdsExhausted> {
    ecs.settle();
    with_root_edge(ecs, set, |list, ids, edge| {
        let archetype = &mut list[edge.dst];
        archetype.data.reserve(1);
        ids.new_id(|id| {
            // SAFETY:
            // - one row is reserved above.
            // - the root archetype has no columns, so an edge out of it
            //   writes every column of its destination, from `values`.
            let row = unsafe { archetype::create_row(archetype, id, edge.writes(), values) };
            IdRecord {
                archetype: edge.dst,
                row,
            }
        })
    })
}

/// Creates one id per slot of `out`, storing it there, each holding the
/// values `f` returns for its slot index and id, as the set `set`. Nothing
/// is created unless every id can be allocated.
///
/// # Safety
/// Every value `f` returns writes the sized fields of `set`, in field order.
#[inline]
pub(crate) unsafe fn create_many<V: RowSource>(
    ecs: &mut Ecs,
    set: SetId,
    out: &mut [Id],
    mut f: impl FnMut(usize, Id) -> V,
) -> Result<(), IdsExhausted> {
    ecs.settle();
    let n = u32::try_from(out.len()).map_err(|_| IdsExhausted)?;
    ecs.ids.ensure_available(n)?;

    with_root_edge(ecs, set, |list, ids, edge| {
        let archetype = &mut list[edge.dst];
        archetype.data.reserve(out.len());
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = ids.new_id(|id| {
                // SAFETY:
                // - `out.len()` rows are reserved above, one used per slot.
                // - the root archetype has no columns, so an edge out of it
                //   writes every column of its destination, from `f`'s values.
                let row = unsafe { archetype::create_row(archetype, id, edge.writes(), f(i, id)) };
                IdRecord {
                    archetype: edge.dst,
                    row,
                }
            })?;
        }
        Ok(())
    })
}
