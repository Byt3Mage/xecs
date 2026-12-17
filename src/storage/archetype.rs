use std::ptr::NonNull;

use ahash::RandomState;
use hashbrown::HashTable;

use crate::{
    id::{
        Id,
        allocator::{IdAllocator, IdRecord},
    },
    macros::declare_id,
    memory::{Column, RowLayout, TableData},
    storage::{
        component::{ComponentId, ComponentRecord},
        set::{RowSource, SetId, Sets},
        signature::Signature,
    },
    utils::IdVec,
};

declare_id!(ArchetypeId, "A");

/// The rows of every id holding exactly one set of components.
pub struct Archetype {
    /// Every component the rows hold, tags included. The archetype's identity.
    pub(crate) sig: Signature,
    /// The components with a column, sorted. Column `i` stores `cols[i]`.
    pub(crate) cols: Box<[ComponentId]>,
    pub(crate) data: TableData,
}

impl Archetype {
    fn new(sig: Signature, components: &IdVec<ComponentId, ComponentRecord>) -> Self {
        let (cols, columns): (Vec<_>, Vec<_>) = sig
            .iter()
            .filter_map(|&c| Some((c, Column::new(RowLayout::new(components[c].def.layout())?))))
            .unzip();

        Self {
            sig,
            cols: cols.into(),
            data: TableData::new(columns.into()),
        }
    }

    #[inline(always)]
    pub(crate) fn num_rows(&self) -> u32 {
        self.data.len()
    }

    #[inline(always)]
    pub(crate) fn ids(&self) -> &[Id] {
        self.data.ids()
    }

    #[inline]
    pub(crate) fn has_component(&self, c: ComponentId) -> bool {
        self.sig.has_id(&c)
    }

    /// The column storing `c`, if the archetype has one.
    #[inline]
    pub(crate) fn column_index(&self, c: ComponentId) -> Option<u32> {
        self.cols.binary_search(&c).ok().map(|i| i as u32)
    }

    #[inline(always)]
    pub(crate) fn column(&self, col: u32) -> &Column {
        self.data.column(col)
    }

    #[inline(always)]
    pub(crate) fn column_ptr(&self, col: u32) -> NonNull<u8> {
        self.data.column(col).data.ptr()
    }
}

/// The archetypes of one storage. Archetypes are never removed.
pub(crate) struct Archetypes {
    list: IdVec<ArchetypeId, Archetype>,
    /// Every archetype, found by its signature. Each entry is hashed from its
    /// signature with `hasher`.
    by_sig: HashTable<ArchetypeId>,
    hasher: RandomState,
}

impl Archetypes {
    /// The archetype with no components, holding every id without one. It is
    /// the first archetype.
    pub(crate) const ROOT: ArchetypeId = ArchetypeId::from_raw(0).unwrap();

    pub(crate) fn new() -> Self {
        let mut archetypes = Self {
            list: IdVec::default(),
            by_sig: HashTable::new(),
            hasher: RandomState::new(),
        };
        archetypes.insert(Archetype {
            sig: Signature::from([]),
            cols: Box::new([]),
            data: TableData::new(Box::new([])),
        });
        archetypes
    }

    /// Every archetype id from `start` on, ascending.
    #[inline]
    pub(crate) fn ids_from(&self, start: usize) -> impl Iterator<Item = ArchetypeId> + use<> {
        self.list.ids_from(start)
    }

    /// The archetype with signature `sig`, created if it doesn't exist.
    fn get_or_create(
        &mut self,
        sig: Signature,
        components: &IdVec<ComponentId, ComponentRecord>,
    ) -> ArchetypeId {
        let hash = self.hasher.hash_one(&*sig);
        let list = &self.list;
        match self.by_sig.find(hash, |&a| list[a].sig == sig) {
            Some(&id) => id,
            None => self.insert(Archetype::new(sig, components)),
        }
    }

    /// Adds `archetype`, whose signature is not yet an archetype's.
    fn insert(&mut self, archetype: Archetype) -> ArchetypeId {
        let hash = self.hasher.hash_one(&*archetype.sig);
        let id = self.list.push(archetype).expect("too many archetypes");
        let (list, hasher) = (&self.list, &self.hasher);
        self.by_sig
            .insert_unique(hash, id, |&a| hasher.hash_one(&*list[a].sig));
        id
    }

    /// Writes `values` into the row at `r` through `t`, moving the row to
    /// `t.dst` when that is another archetype.
    ///
    /// # Safety
    /// - `r` is live.
    /// - `t` was built for `r.archetype` and the set `values` writes.
    #[inline]
    pub(crate) unsafe fn insert_row(
        &mut self,
        ids: &mut IdAllocator,
        r: IdRecord,
        t: &InsertTransition,
        values: impl RowSource,
        tick: u64,
    ) {
        if t.dst == r.archetype {
            let data = &mut self.list[r.archetype].data;
            // SAFETY: `r.row` is live, and `t.writes` holds the column of
            // each field of the set with a column, in field order.
            unsafe { values.write(data, &t.writes, r.row) };
            data.stamp(&t.writes, tick);
            return;
        }

        let (src, dst) = self.list.get_2_mut(r.archetype, t.dst);
        // SAFETY: `t.moves` pairs columns holding the same component, and
        // with `t.writes` covers every column of `dst`.
        let row = unsafe { move_row(ids, r, src, dst, t.dst, &t.moves, tick) };
        // SAFETY: `row` is within capacity, and `t.writes` is as above.
        unsafe { values.write(&mut dst.data, &t.writes, row) };
        dst.data.stamp(&t.writes, tick);
    }

    /// Moves the row at `r` through `t`, carrying the components it keeps.
    ///
    /// # Safety
    /// - `r` is live.
    /// - `t` was built for `r.archetype`.
    #[inline]
    pub(crate) unsafe fn remove_row(
        &mut self,
        ids: &mut IdAllocator,
        r: IdRecord,
        t: &RemoveTransition,
        tick: u64,
    ) {
        if t.dst == r.archetype {
            return;
        }
        let (src, dst) = self.list.get_2_mut(r.archetype, t.dst);
        // SAFETY: `t.moves` pairs columns holding the same component, and
        // covers every column of `dst`.
        unsafe { move_row(ids, r, src, dst, t.dst, &t.moves, tick) };
    }

    /// Removes the row at `r`, moving the archetype's last row into its
    /// place.
    pub(crate) fn delete_row(&mut self, ids: &mut IdAllocator, r: IdRecord, tick: u64) {
        if let Some(moved) = self.list[r.archetype].data.swap_remove_row(r.row, tick) {
            ids.set_location(moved, r);
        }
    }

    /// Appends a row for `id` to the root archetype.
    #[inline]
    pub(crate) fn push_root(&mut self, id: Id, tick: u64) -> IdRecord {
        let root = &mut self.list[Self::ROOT];
        root.data.reserve(1);
        // SAFETY: one row is reserved, and the root archetype has no columns.
        let row = unsafe { root.data.push_row(id, tick) };
        IdRecord {
            archetype: Self::ROOT,
            row,
        }
    }
}

impl std::ops::Index<ArchetypeId> for Archetypes {
    type Output = Archetype;

    #[inline(always)]
    fn index(&self, id: ArchetypeId) -> &Archetype {
        &self.list[id]
    }
}

impl std::ops::IndexMut<ArchetypeId> for Archetypes {
    #[inline(always)]
    fn index_mut(&mut self, id: ArchetypeId) -> &mut Archetype {
        &mut self.list[id]
    }
}

/// Moves the row at `r` from `src` to `dst`, archetype `dst_id`, at `tick`,
/// copying the `[source, destination]` column pairs of `moves`. Returns the
/// new row, whose other columns are uninitialized.
///
/// # Safety
/// - `r` is live, and `src` is its archetype.
/// - Each pair of `moves` names columns holding the same component.
/// - Every column of `dst` outside `moves` is written before it is read.
#[inline]
unsafe fn move_row(
    ids: &mut IdAllocator,
    r: IdRecord,
    src: &mut Archetype,
    dst: &mut Archetype,
    dst_id: ArchetypeId,
    moves: &[[u32; 2]],
    tick: u64,
) -> u32 {
    let id = src.data.ids[r.row as usize];
    dst.data.reserve(1);
    // SAFETY: one row is reserved, and the caller writes every column not
    // moved below.
    let row = unsafe { dst.data.push_row(id, tick) };

    for &[s, d] in moves {
        let (s, d) = (src.column(s), dst.column(d));
        // SAFETY: both columns hold the same component, `r.row` is live in
        // `s`, and `row` is within `d`'s capacity.
        unsafe { s.data.copy_rows(s.layout.size(), r.row, &d.data, row, 1) };
    }

    if let Some(moved) = src.data.swap_remove_row(r.row, tick) {
        ids.set_location(moved, r);
    }
    ids.set_location(
        id,
        IdRecord {
            archetype: dst_id,
            row,
        },
    );
    row
}

/// The transition taken by writing one set into one archetype.
pub(crate) struct InsertTransition {
    src: ArchetypeId,
    set: SetId,
    /// The archetype the row ends in. Equal to `src` when the row already
    /// holds every component of the set.
    pub(crate) dst: ArchetypeId,
    /// The column of `dst` of each component of the set with a column, in
    /// field order.
    pub(crate) writes: Box<[u32]>,
    /// The `[source, destination]` column pairs carried across. Empty when
    /// `dst` is `src`.
    pub(crate) moves: Box<[[u32; 2]]>,
}

/// The transition taken by removing one set from one archetype.
pub(crate) struct RemoveTransition {
    src: ArchetypeId,
    set: SetId,
    /// The archetype the row ends in. Equal to `src` when the row holds none
    /// of the set.
    pub(crate) dst: ArchetypeId,
    /// The `[source, destination]` column pairs the row keeps.
    pub(crate) moves: Box<[[u32; 2]]>,
}

/// Every transition of one storage, built on first use.
pub(crate) struct Transitions {
    /// Insert transitions, found by source archetype and set.
    inserts: HashTable<InsertTransition>,
    /// Remove transitions, found by source archetype and set.
    removes: HashTable<RemoveTransition>,
    /// Insert transitions out of the root archetype, by set: the transition
    /// every creation takes.
    roots: Vec<Option<InsertTransition>>,
    hasher: RandomState,
}

impl Transitions {
    pub(crate) fn new() -> Self {
        Self {
            inserts: HashTable::new(),
            removes: HashTable::new(),
            roots: Vec::new(),
            hasher: RandomState::new(),
        }
    }

    /// The transition taken by writing `set` into `src`.
    #[inline]
    pub(crate) fn insert(
        &mut self,
        src: ArchetypeId,
        set: SetId,
        archetypes: &mut Archetypes,
        sets: &Sets,
        components: &IdVec<ComponentId, ComponentRecord>,
    ) -> &InsertTransition {
        let Self {
            inserts, hasher, ..
        } = self;
        inserts
            .entry(
                hasher.hash_one((src, set)),
                |t| (t.src == src) && (t.set == set),
                |t| hasher.hash_one((t.src, t.set)),
            )
            .or_insert_with(|| build_insert(src, set, archetypes, sets, components))
            .into_mut()
    }

    /// The transition taken by removing `set` from `src`.
    #[inline]
    pub(crate) fn remove(
        &mut self,
        src: ArchetypeId,
        set: SetId,
        archetypes: &mut Archetypes,
        sets: &Sets,
        components: &IdVec<ComponentId, ComponentRecord>,
    ) -> &RemoveTransition {
        let Self {
            removes, hasher, ..
        } = self;
        removes
            .entry(
                hasher.hash_one((src, set)),
                |t| (t.src == src) && (t.set == set),
                |t| hasher.hash_one((t.src, t.set)),
            )
            .or_insert_with(|| build_remove(src, set, archetypes, sets, components))
            .into_mut()
    }

    /// The transition taken by creating a row holding `set`.
    #[inline]
    pub(crate) fn root(
        &mut self,
        set: SetId,
        archetypes: &mut Archetypes,
        sets: &Sets,
        components: &IdVec<ComponentId, ComponentRecord>,
    ) -> &InsertTransition {
        let i = set.index();
        if self.roots.len() <= i {
            self.roots.resize_with(i + 1, || None);
        }
        self.roots[i].get_or_insert_with(|| {
            build_insert(Archetypes::ROOT, set, archetypes, sets, components)
        })
    }
}

/// Builds the transition taken by writing `set` into `src`, creating the
/// destination archetype if needed.
#[cold]
#[inline(never)]
fn build_insert(
    src: ArchetypeId,
    set: SetId,
    archetypes: &mut Archetypes,
    sets: &Sets,
    components: &IdVec<ComponentId, ComponentRecord>,
) -> InsertTransition {
    let record = &sets[set];

    let Some(sig) = archetypes[src].sig.try_union(&record.sig) else {
        return InsertTransition {
            src,
            set,
            dst: src,
            writes: plan_in_place(&archetypes[src].cols, &record.sized),
            moves: Box::new([]),
        };
    };

    let dst = archetypes.get_or_create(sig, components);
    let (writes, moves) = plan_moved(&archetypes[src].cols, &archetypes[dst].cols, &record.sized);
    InsertTransition {
        src,
        set,
        dst,
        writes,
        moves,
    }
}

/// Builds the transition taken by removing `set` from `src`, creating the
/// destination archetype if needed.
#[cold]
#[inline(never)]
fn build_remove(
    src: ArchetypeId,
    set: SetId,
    archetypes: &mut Archetypes,
    sets: &Sets,
    components: &IdVec<ComponentId, ComponentRecord>,
) -> RemoveTransition {
    let Some(sig) = archetypes[src].sig.try_difference(&sets[set].sig) else {
        return RemoveTransition {
            src,
            set,
            dst: src,
            moves: Box::new([]),
        };
    };

    let dst = archetypes.get_or_create(sig, components);
    RemoveTransition {
        src,
        set,
        dst,
        moves: plan_kept(&archetypes[src].cols, &archetypes[dst].cols),
    }
}

/// The column of each of `fields`, in field order. `cols` holds every field.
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

/// Fills each column of `dst_cols`, which is `src_cols` joined with
/// `fields`: from its field when the set has that component, otherwise
/// from the source.
fn plan_moved(
    src_cols: &[ComponentId],
    dst_cols: &[ComponentId],
    fields: &[(ComponentId, u32)],
) -> (Box<[u32]>, Box<[[u32; 2]]>) {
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
                    moves.push([src as u32, col]);
                }
            }
        }
    }
    (writes, moves.into_boxed_slice())
}

/// The `[source, destination]` pair of every column `dst_cols` keeps from
/// `src_cols`. `dst_cols` is a subset of `src_cols`.
fn plan_kept(src_cols: &[ComponentId], dst_cols: &[ComponentId]) -> Box<[[u32; 2]]> {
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
