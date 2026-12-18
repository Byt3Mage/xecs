mod archetype;
mod component;
mod relation;
mod row_store;
mod set;
mod signature;
mod table;
mod tick;

use std::{
    hash::BuildHasherDefault,
    mem::{self, MaybeUninit},
    num::NonZeroU32,
    ptr::NonNull,
    sync::{
        Once,
        atomic::{AtomicU32, Ordering},
    },
};

use ahash::AHasher;
use hashbrown::HashSet;

pub(crate) use archetype::{Archetype, ArchetypeId, Archetypes, Transitions};
pub(crate) use component::ComponentRecord;
pub use component::{COMPONENT_KEYS, Component, ComponentDef, ComponentId, ComponentKey, DataOf};
pub use relation::{
    Ancestors, Arity, Cycles, Descendants, Edge, EdgeOf, EdgeShape, EdgesMut, ListStore, OnDelete,
    RELATION_KEYS, RelMut, RelRef, RelateError, Relation, RelationDef, RelationDesc, RelationId,
    RelationKey,
};
pub(crate) use relation::{RelationRecord, assert_not_symmetric};
pub use row_store::RowStore;
pub use set::{ComponentTuple, SET_KEYS, SetDef, SetId, SetKey, Tag, ValuesOf};
pub(crate) use set::{RowSource, Sets, Typed, assert_writable, write_one};
pub use signature::Signature;
pub(crate) use table::TableRows;
pub use table::{
    ColMut, ColRef, FieldDef, RowIndex, RowStorage, TABLE_KEYS, TableDef, TableId, TableKey,
    TableRow, TableTicks,
};
pub use tick::Tick;

use crate::{
    id::{
        Id,
        allocator::{EntryFlags, IdAllocator, IdRecord, IdsExhausted, NotAlive},
    },
    query::{
        self, GetError, Query, access, data::QueryData, data::ReadOnlyData, filter::QueryFilter,
    },
    schema::Catalog,
    utils::{IdVec, KeySlot},
};

/// Buffers kept between operations so they don't allocate.
#[derive(Default)]
struct Scratch {
    /// Ids still to visit in a cycle check.
    stack: Vec<Id>,
    /// Ids visited in a cycle check.
    seen: HashSet<Id, BuildHasherDefault<AHasher>>,
    /// Ids collected while clearing an id's edges.
    ids: Vec<Id>,
    /// Ids to delete with a deleted target.
    doomed: Vec<Id>,
}

/// Records, their components, and the relations and tables holding them.
pub struct Database {
    /// Distinguishes this database from every other in the process.
    id: u32,
    pub(crate) ids: IdAllocator,
    pub(crate) sets: Sets,
    pub(crate) components: IdVec<ComponentId, ComponentRecord>,
    pub(crate) archetypes: Archetypes,
    pub(crate) transitions: Transitions,
    pub(crate) relations: IdVec<RelationId, RelationRecord>,
    pub(crate) tables: IdVec<TableId, TableRows>,
    pub(crate) tick: u64,
    scratch: Scratch,
}

impl Default for Database {
    fn default() -> Self {
        Self::new()
    }
}

/// Gives every static declaration its id: its position in its slice. Static
/// sets follow the single-component sets of the static components. Runs
/// once per process.
pub(crate) fn assign_static_ids() {
    /// Assigns `first + i` to the `i`th of `slots`.
    fn assign(kind: &str, first: usize, slots: impl Iterator<Item = &'static KeySlot>) {
        for (i, slot) in slots.enumerate() {
            let id = u32::try_from(first + i)
                .ok()
                .filter(|&id| id != u32::MAX)
                .unwrap_or_else(|| panic!("too many static {kind}s"));
            assert!(slot.assign(id), "a static {kind} key appears twice");
        }
    }

    static ASSIGNED: Once = Once::new();
    ASSIGNED.call_once(|| {
        assign("component", 0, COMPONENT_KEYS.iter().map(|k| k.slot()));
        assign(
            "set",
            COMPONENT_KEYS.len(),
            SET_KEYS.iter().map(|k| k.slot()),
        );
        assign("relation", 0, RELATION_KEYS.iter().map(|k| k.slot()));
        assign("table", 0, TABLE_KEYS.iter().map(|k| k.slot()));
    });
}

impl Database {
    /// An empty database holding every static definition.
    pub fn new() -> Self {
        static NEXT_ID: AtomicU32 = AtomicU32::new(0);
        Catalog::get();

        let components: IdVec<ComponentId, ComponentRecord> = COMPONENT_KEYS
            .iter()
            .map(|key| ComponentRecord {
                def: key.def(),
                single: SetId::single(key),
            })
            .collect();
        let sets = Sets::new(&components);
        let relations = RELATION_KEYS
            .iter()
            .map(|key| RelationRecord::new(key.def(), key.component().id()))
            .collect();
        let tables = TABLE_KEYS
            .iter()
            .map(|key| TableRows::new(key.def()))
            .collect();

        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            ids: IdAllocator::new(),
            sets,
            components,
            archetypes: Archetypes::new(),
            transitions: Transitions::new(),
            relations,
            tables,
            tick: 0,
            scratch: Scratch::default(),
        }
    }

    /// Distinguishes this database from every other in the process.
    #[inline(always)]
    pub fn db_id(&self) -> u32 {
        self.id
    }

    /// The tick every write is stamped with. A reader treats anything
    /// stamped at or after the tick it last read at as changed.
    #[inline(always)]
    pub fn tick(&self) -> Tick {
        Tick(self.tick)
    }

    /// Moves the tick forward and returns it. A reader calls this after
    /// reading and keeps the result as the tick it last read at, so later
    /// writes are stamped at or after it.
    #[inline(always)]
    pub fn advance_tick(&mut self) -> Tick {
        self.tick += 1;
        Tick(self.tick)
    }

    /// Makes every id reserved by a command buffer live, with no components.
    #[inline(always)]
    pub(crate) fn settle(&mut self) {
        #[cold]
        #[inline(never)]
        fn settle_reserved(db: &mut Database) {
            let Database {
                ids,
                archetypes,
                tick,
                ..
            } = db;
            ids.settle(|id| archetypes.push_root(id, *tick));
        }

        if self.ids.has_reserved() {
            settle_reserved(self);
        }
    }

    /// Writes `values` into the row at `r` as `set`, adding the components
    /// the row lacks.
    ///
    /// # Safety
    /// - `r` is live, and `set` is a set of this database.
    /// - `values` writes the components of `set` with a column, in field
    ///   order.
    #[inline(always)]
    pub(crate) unsafe fn write_at(&mut self, r: IdRecord, set: SetId, values: impl RowSource) {
        let Self {
            ids,
            components,
            sets,
            archetypes,
            transitions,
            tick,
            ..
        } = self;
        let t = transitions.insert(r.archetype, set, archetypes, sets, components);
        // SAFETY: `r` is live, and `t` was built for its archetype and `set`.
        unsafe { archetypes.insert_row(ids, r, t, values, *tick) };
    }

    /// Removes the components of `set` from the row at `r`, ignoring any it
    /// lacks.
    ///
    /// `r` is live, and `set` is a set of this database.
    #[inline(always)]
    pub(crate) fn remove_at(&mut self, r: IdRecord, set: SetId) {
        let Self {
            ids,
            components,
            sets,
            archetypes,
            transitions,
            tick,
            ..
        } = self;
        let t = transitions.remove(r.archetype, set, archetypes, sets, components);
        // SAFETY: `r` is live, and `t` was built for its archetype.
        unsafe { archetypes.remove_row(ids, r, t, *tick) };
    }

    /// Creates one id holding `values` as `set`.
    ///
    /// # Safety
    /// `set` is a set of this database, and `values` writes its components
    /// with a column, in field order.
    #[inline]
    pub(crate) unsafe fn create(
        &mut self,
        set: SetId,
        values: impl RowSource,
    ) -> Result<Id, IdsExhausted> {
        self.settle();
        let Self {
            ids,
            components,
            sets,
            archetypes,
            transitions,
            tick,
            ..
        } = self;
        let t = transitions.root(set, archetypes, sets, components);
        let dst = &mut archetypes[t.dst];
        dst.data.reserve(1);

        ids.new_id(|id| {
            // SAFETY: one row is reserved, and a transition out of the root
            // archetype writes every column of its destination.
            let row = unsafe { dst.data.push_row(id, *tick) };
            // SAFETY: `row` is within capacity, and `values` is as the caller
            // states.
            unsafe { values.write(&mut dst.data, &t.writes, row) };
            dst.data.stamp(&t.writes, *tick);
            IdRecord {
                archetype: t.dst,
                row,
            }
        })
    }

    /// Creates one id per slot of `out`, storing it there, each holding the
    /// values `f` returns for its slot index and id as `set`. Nothing is
    /// created unless every id can be allocated.
    ///
    /// # Safety
    /// `set` is a set of this database, and every value `f` returns writes
    /// its components with a column, in field order.
    #[inline]
    unsafe fn create_many<V: RowSource>(
        &mut self,
        set: SetId,
        out: &mut [Id],
        mut f: impl FnMut(usize, Id) -> V,
    ) -> Result<(), IdsExhausted> {
        self.settle();
        let n = u32::try_from(out.len()).map_err(|_| IdsExhausted)?;
        self.ids.ensure_available(n)?;

        let Self {
            ids,
            components,
            sets,
            archetypes,
            transitions,
            tick,
            ..
        } = self;

        let t = transitions.root(set, archetypes, sets, components);
        let dst = &mut archetypes[t.dst];
        dst.data.reserve(out.len());

        for (i, slot) in out.iter_mut().enumerate() {
            *slot = ids.new_id(|id| {
                // SAFETY: `out.len()` rows are reserved, one used per slot,
                // and a transition out of the root archetype writes every
                // column of its destination.
                let row = unsafe { dst.data.push_row(id, *tick) };
                // SAFETY: `row` is within capacity, and `f`'s values are as
                // the caller states.
                unsafe { f(i, id).write(&mut dst.data, &t.writes, row) };
                IdRecord {
                    archetype: t.dst,
                    row,
                }
            })?;
        }
        dst.data.stamp(&t.writes, *tick);
        Ok(())
    }

    /// Reserves `N` ids, whose records are created through the result. The
    /// ids exist before any record does, so a record's values may hold any
    /// of them. Nothing is reserved unless every id can be.
    #[inline]
    pub fn reserve<const N: usize>(&mut self) -> Result<Reserved<'_, N>, IdsExhausted> {
        self.settle();
        let mut ids = [Id::new(0, NonZeroU32::MIN); N];
        self.ids.take(&mut ids)?;
        Ok(Reserved {
            db: self,
            ids,
            placed: [false; N],
        })
    }

    /// Creates the row of the taken `id`, holding `values` as `set`.
    ///
    /// # Safety
    /// `set` is a set of this database, and `values` writes its components
    /// with a column, in field order.
    #[inline]
    unsafe fn place(&mut self, id: Id, set: SetId, values: impl RowSource) {
        let Self {
            ids,
            components,
            sets,
            archetypes,
            transitions,
            tick,
            ..
        } = self;
        let t = transitions.root(set, archetypes, sets, components);
        let dst = &mut archetypes[t.dst];
        dst.data.reserve(1);
        // SAFETY: one row is reserved, and a transition out of the root
        // archetype writes every column of its destination.
        let row = unsafe { dst.data.push_row(id, *tick) };
        // SAFETY: `row` is within capacity, and `values` is as the caller
        // states.
        unsafe { values.write(&mut dst.data, &t.writes, row) };
        dst.data.stamp(&t.writes, *tick);
        ids.place(
            id,
            IdRecord {
                archetype: t.dst,
                row,
            },
        );
    }

    /// Creates the rows of the taken `taken`, each holding its value of
    /// `values` as `set`.
    ///
    /// # Safety
    /// As `place`, for every value.
    #[inline]
    unsafe fn place_many(
        &mut self,
        set: SetId,
        taken: &[Id],
        values: impl IntoIterator<Item = impl RowSource>,
    ) {
        let Self {
            ids,
            components,
            sets,
            archetypes,
            transitions,
            tick,
            ..
        } = self;
        let t = transitions.root(set, archetypes, sets, components);
        let dst = &mut archetypes[t.dst];
        dst.data.reserve(taken.len());
        for (&id, values) in taken.iter().zip(values) {
            // SAFETY: `taken.len()` rows are reserved, one used per id, and a
            // transition out of the root archetype writes every column of its
            // destination.
            let row = unsafe { dst.data.push_row(id, *tick) };
            // SAFETY: `row` is within capacity, and `values` is as the caller
            // states.
            unsafe { values.write(&mut dst.data, &t.writes, row) };
            ids.place(
                id,
                IdRecord {
                    archetype: t.dst,
                    row,
                },
            );
        }
        dst.data.stamp(&t.writes, *tick);
    }

    /// Creates an [Id] with no components.
    #[inline]
    pub fn insert_empty(&mut self) -> Result<Id, IdsExhausted> {
        self.settle();
        let Self {
            ids,
            archetypes,
            tick,
            ..
        } = self;
        ids.new_id(|id| archetypes.push_root(id, *tick))
    }

    /// Creates an [Id] holding `values`, one per component of `S`.
    #[inline]
    pub fn insert<S: SetDef>(&mut self, values: ValuesOf<S>) -> Result<Id, IdsExhausted> {
        const { assert_writable::<S::Components>() };
        // SAFETY: `S::id()` is the set of `S::Components`, and its typed
        // values write each component with a column in field order.
        unsafe { self.create(S::id(), Typed::<S::Components>(values)) }
    }

    /// Creates `N` ids, each holding the values `f` returns for its index
    /// and id. Nothing is created unless every id can be allocated.
    #[inline]
    pub fn insert_n<const N: usize, S: SetDef>(
        &mut self,
        f: impl FnMut(usize, Id) -> ValuesOf<S>,
    ) -> Result<[Id; N], IdsExhausted> {
        let mut ids = [Id::new(0, NonZeroU32::MIN); N];
        self.insert_many::<S>(&mut ids, f)?;
        Ok(ids)
    }

    /// Creates one [Id] per slot of `ids`, storing it there, each holding
    /// the values `f` returns for its slot index and id. Nothing is created
    /// unless every id can be allocated.
    #[inline]
    pub fn insert_many<S: SetDef>(
        &mut self,
        ids: &mut [Id],
        mut f: impl FnMut(usize, Id) -> ValuesOf<S>,
    ) -> Result<(), IdsExhausted> {
        const { assert_writable::<S::Components>() };
        // SAFETY: as in `insert`, for every row.
        unsafe { self.create_many(S::id(), ids, |i, id| Typed::<S::Components>(f(i, id))) }
    }

    /// Writes `values` to `id`'s components of `S`, adding those `id` lacks.
    #[inline(always)]
    pub fn write<S: SetDef>(&mut self, id: Id, values: ValuesOf<S>) -> Result<(), NotAlive> {
        const { assert_writable::<S::Components>() };
        let r = self.ids.row(id)?;
        // SAFETY: `r` is live, and as in `insert` for the values.
        unsafe { self.write_at(r, S::id(), Typed::<S::Components>(values)) };
        Ok(())
    }

    /// Removes `id`'s components of `S`, ignoring any it lacks.
    #[inline(always)]
    pub fn remove<S: SetDef>(&mut self, id: Id) -> Result<(), NotAlive> {
        const { assert_writable::<S::Components>() };
        let r = self.ids.row(id)?;
        self.remove_at(r, S::id());
        Ok(())
    }

    /// The value of `id`'s component `c`, if it has one with a column.
    #[inline]
    pub(crate) fn component_ptr(&self, c: ComponentId, id: Id) -> Option<NonNull<u8>> {
        let r = self.ids.row(id).ok()?;
        let archetype = &self.archetypes[r.archetype];
        let col = archetype.column_index(c)?;
        // SAFETY: `r.row` is a live row of the archetype.
        Some(unsafe { archetype.column(col).row(r.row) })
    }

    /// Whether `id` holds the component `C`.
    #[inline(always)]
    pub fn has<C: Component>(&self, id: Id) -> Result<bool, NotAlive> {
        let r = self.ids.row(id)?;
        Ok(self.archetypes[r.archetype].has_component(C::KEY.id()))
    }

    /// Relates `src` to `tgt` in `R`, with the default payload. With one
    /// target per source, `src`'s edge is replaced; with one source per
    /// target, `tgt`'s edge is replaced. Relating an existing edge replaces
    /// its payload.
    #[inline]
    pub fn relate<R: Relation>(&mut self, src: Id, tgt: Id) -> Result<(), RelateError>
    where
        R::Payload: Default,
    {
        self.relate_with::<R>(src, tgt, R::Payload::default())
    }

    /// Relates `src` to `tgt` in `R`, with `payload`, as `relate` does.
    #[inline]
    pub fn relate_with<R: Relation>(
        &mut self,
        src: Id,
        tgt: Id,
        payload: R::Payload,
    ) -> Result<(), RelateError> {
        let def = R::DEF;
        // SAFETY: `def` is `R`'s definition, whose payload is `R::Payload`.
        unsafe { self.relate_def(R::RELATION.id(), def, src, tgt, (&raw const payload).cast()) }
    }

    /// Removes the edge from `src` to `tgt` in `R`. Returns whether there was
    /// one.
    #[inline]
    pub fn unrelate<R: Relation>(&mut self, src: Id, tgt: Id) -> Result<bool, NotAlive> {
        self.ids.row(src)?;
        let def = R::DEF;
        Ok(self.unrelate_def(R::RELATION.id(), def, src, tgt))
    }

    /// Removes every edge from `src` in `R`; in a symmetric relation, every
    /// edge `src` is an end of. Returns how many there were.
    pub fn unrelate_all<R: Relation>(&mut self, src: Id) -> Result<usize, NotAlive> {
        self.ids.row(src)?;
        let rel = R::RELATION.id();
        let def = R::DEF;
        let (first, len) = self.edges_def(rel, def, src);
        if len == 0 {
            return Ok(0);
        }
        let size = def.edge().layout.size();
        let mut targets = mem::take(&mut self.scratch.ids);
        targets.clear();
        // SAFETY: each of the `len` edges starts with its target.
        targets.extend((0..len).map(|i| unsafe { first.add(i * size).cast::<Id>().read() }));
        for &tgt in &targets {
            self.unrelate_def(rel, def, src, tgt);
        }
        self.scratch.ids = targets;
        Ok(len)
    }

    /// Replaces the payload of the edge from `src` to `tgt` in `R`, on both
    /// ends when `R` is symmetric. Returns whether there was one. No edge is
    /// added or replaced, and cycles are not checked.
    #[inline]
    pub fn set_payload<R: Relation>(
        &mut self,
        src: Id,
        tgt: Id,
        payload: R::Payload,
    ) -> Result<bool, NotAlive> {
        self.ids.row(src)?;
        let rel = R::RELATION.id();
        let def = R::DEF;
        let Some(e) = self.find_edge_mut(rel, def, src, tgt) else {
            return Ok(false);
        };
        // SAFETY: `e` is an edge of `R`, an `Edge<R::Payload>`, and `self` is
        // borrowed uniquely.
        unsafe { e.cast::<Edge<R::Payload>>().as_mut().payload = payload };
        if def.desc.symmetric && (src != tgt) {
            let mirror = self
                .find_edge_mut(rel, def, tgt, src)
                .expect("both ends hold a symmetric edge");
            // SAFETY: as above.
            unsafe { mirror.cast::<Edge<R::Payload>>().as_mut().payload = payload };
        }
        self.relations[rel].stamp(self.tick);
        Ok(true)
    }

    /// Puts `row` into `id`'s row of its table, replacing any row `id` has
    /// there.
    #[inline]
    pub fn put<T: TableRow>(&mut self, id: Id, row: T) -> Result<(), NotAlive> {
        self.ids.mark(id, EntryFlags::IN_TABLES)?;
        let def = const { T::KEY.def() };
        // SAFETY: `def` is `T`'s table's definition, which lays out a `T`.
        unsafe { self.tables[T::KEY.id()].put(def, id, (&raw const row).cast(), self.tick) };
        Ok(())
    }

    /// `id`'s row of table `T`.
    #[inline]
    pub fn row<T: TableRow>(&self, id: Id) -> Option<T> {
        let mut row = MaybeUninit::<T>::uninit();
        let def = const { T::KEY.def() };
        // SAFETY: `def` is `T`'s table's definition, which lists every field
        // of `T`, so a found row initializes every field of `row`.
        unsafe {
            self.tables[T::KEY.id()]
                .read(def, id, row.as_mut_ptr().cast())
                .then(|| row.assume_init())
        }
    }

    /// Removes `id`'s row of table `T`. Returns whether `T` held one.
    #[inline]
    pub fn evict<T: TableRow>(&mut self, id: Id) -> bool {
        self.tables[T::KEY.id()].evict(id, self.tick)
    }

    /// Table `T`.
    #[inline]
    pub fn table<T: TableRow>(&self) -> T::Ref<'_> {
        // SAFETY: these are `T`'s rows.
        unsafe { self.tables[T::KEY.id()].view::<T>() }
    }

    /// The ticks of table `T`.
    #[inline]
    pub fn table_ticks<T: TableRow>(&self) -> TableTicks<'_> {
        TableTicks(self.tables[T::KEY.id()].data())
    }

    /// The tick of the last edge added to or removed from relation `R`, or
    /// payload written.
    #[inline]
    pub fn relation_written<R: Relation>(&self) -> Tick {
        Tick(self.relations[R::RELATION.id()].written())
    }

    /// Table `T`, with writable columns.
    #[inline]
    pub fn table_mut<T: TableRow>(&mut self) -> T::Mut<'_> {
        let rows = &self.tables[T::KEY.id()];
        rows.data().stamp_all(self.tick);
        // SAFETY: these are `T`'s rows, and `self` is borrowed uniquely for
        // as long as the result.
        unsafe { rows.view_mut::<T>() }
    }

    /// Destroys `id`, its row, its row in every table, and its edges. Sources
    /// of `id` in a relation that deletes them with their target are deleted
    /// too.
    pub fn delete(&mut self, id: Id) -> Result<(), NotAlive> {
        self.settle();

        if !self.ids.flags(id)?.contains(EntryFlags::IN_RELATIONS) {
            self.destroy(id);
            return Ok(());
        }

        let mut doomed = mem::take(&mut self.scratch.doomed);
        doomed.push(id);
        while let Some(id) = doomed.pop() {
            if let Ok(flags) = self.ids.flags(id) {
                if flags.contains(EntryFlags::IN_RELATIONS) {
                    self.clear_edges(id, &mut doomed);
                }
                self.destroy(id);
            }
        }
        self.scratch.doomed = doomed;
        Ok(())
    }

    /// Destroys the live `id`, its row, and its row in every table.
    fn destroy(&mut self, id: Id) {
        let (r, flags) = self.ids.remove_id(id).expect("`id` is live");
        self.archetypes.delete_row(&mut self.ids, r, self.tick);

        if flags.contains(EntryFlags::IN_TABLES) {
            for table in self.tables.iter_mut() {
                table.evict(id, self.tick);
            }
        }
    }

    /// What `D` fetches from `id`, through a shared borrow.
    #[inline]
    pub fn get<D: ReadOnlyData>(&self, id: Id) -> Result<D::Value<'_>, GetError> {
        const { access::check(&D::ACCESS) };
        // SAFETY: `D` only reads.
        unsafe { query::fetch_one::<D>(self, id) }
    }

    /// What `D` fetches from `id`.
    #[inline]
    pub fn get_mut<D: QueryData>(&mut self, id: Id) -> Result<D::Value<'_>, GetError> {
        const { access::check(&D::ACCESS) };
        // SAFETY: `self` is borrowed uniquely for the value's lifetime, and
        // `D`'s access is checked above.
        unsafe { query::fetch_one::<D>(self, id) }
    }

    /// A query fetching `D` from every matching id.
    #[inline]
    pub fn query<D: QueryData>(&self) -> Query<D> {
        Query::new(self)
    }

    /// A query fetching `D` from every id matching `D` and `F`.
    #[inline]
    pub fn query_filtered<D: QueryData, F: QueryFilter>(&self) -> Query<D, F> {
        Query::new(self)
    }

    #[inline(always)]
    pub fn is_alive(&self, id: Id) -> bool {
        self.ids.is_alive(id)
    }

    #[inline(always)]
    pub fn live_count(&self) -> u32 {
        self.ids.num_live()
    }

    #[inline(always)]
    pub fn dead_count(&self) -> u32 {
        self.ids.num_dead()
    }
}

/// Ids reserved by [`Database::reserve`], each in a slot, whose records are
/// created by filling the slots. A record is live once its slot is filled.
/// Slots left unfilled when this is dropped become records with no
/// components.
pub struct Reserved<'s, const N: usize> {
    db: &'s mut Database,
    ids: [Id; N],
    /// Which slots hold a record.
    placed: [bool; N],
}

impl<const N: usize> Reserved<'_, N> {
    /// The id of each slot.
    #[inline(always)]
    pub fn ids(&self) -> &[Id; N] {
        &self.ids
    }

    /// The id of `slot`, which becomes filled.
    ///
    /// # Panics
    /// Panics if `slot` is out of range or already filled.
    #[inline]
    fn fill(&mut self, slot: usize) -> Id {
        assert!(
            !mem::replace(&mut self.placed[slot], true),
            "slot {slot} is already filled"
        );
        self.ids[slot]
    }

    /// Creates the record of `slot`, holding `values`, one per component of
    /// `S`.
    ///
    /// # Panics
    /// Panics if `slot` is out of range or already filled.
    #[inline]
    pub fn insert<S: SetDef>(&mut self, slot: usize, values: ValuesOf<S>) {
        const { assert_writable::<S::Components>() };
        let id = self.fill(slot);
        // SAFETY: `id` is taken and unplaced, `S::id()` is the set of
        // `S::Components`, and its typed values write each component with a
        // column in field order.
        unsafe { self.db.place(id, S::id(), Typed::<S::Components>(values)) };
    }

    /// Creates the record of each of `slots`, holding its value of `values`.
    ///
    /// # Panics
    /// Panics if a slot is out of range or already filled, before any record
    /// is created.
    #[inline]
    pub fn insert_many<S: SetDef, const K: usize>(
        &mut self,
        slots: [usize; K],
        values: [ValuesOf<S>; K],
    ) {
        const { assert_writable::<S::Components>() };
        for (i, &slot) in slots.iter().enumerate() {
            assert!(
                !self.placed[slot] && !slots[..i].contains(&slot),
                "slot {slot} is already filled"
            );
        }
        let taken = slots.map(|slot| self.fill(slot));
        // SAFETY: as in `insert`, for every slot.
        unsafe {
            self.db
                .place_many(S::id(), &taken, values.map(Typed::<S::Components>))
        };
    }

    /// Creates the record of each of `slots` from its value of `values`,
    /// which `write` writes, as the set `set`.
    ///
    /// # Safety
    /// `set` is a set of this database, and `write` writes, for each
    /// component of the set in field order, one value with
    /// [`RowWriter::component`](crate::RowWriter::component), and nothing
    /// else.
    ///
    /// # Panics
    /// Panics if a slot is out of range or already filled, before any record
    /// is created.
    #[doc(hidden)]
    #[inline]
    pub unsafe fn __place<V, const K: usize>(
        &mut self,
        set: SetId,
        slots: [usize; K],
        values: &[V; K],
        write: impl Fn(&V, &mut crate::RowWriter<'_>),
    ) {
        for (i, &slot) in slots.iter().enumerate() {
            assert!(
                !self.placed[slot] && !slots[..i].contains(&slot),
                "slot {slot} is already filled"
            );
        }
        let taken = slots.map(|slot| self.fill(slot));
        let rows = values.iter().map(|value| Written {
            value,
            write: &write,
        });
        // SAFETY: each id is taken and unplaced, and each row writes the
        // set's components in field order, as the caller states.
        unsafe { self.db.place_many(set, &taken, rows) };
    }

    /// Fills every slot left unfilled with a record with no components.
    #[inline]
    pub fn finish(self) {}
}

impl Database {
    /// Writes `value`, which `write` writes, to `id`'s components of the
    /// set `set`, adding those `id` lacks.
    ///
    /// # Safety
    /// `set` is a set of this database, and `write` writes, for each
    /// component of the set in field order, one value with
    /// [`RowWriter::component`](crate::RowWriter::component), and nothing
    /// else.
    #[doc(hidden)]
    #[inline]
    pub unsafe fn __write<V>(
        &mut self,
        id: Id,
        set: SetId,
        value: &V,
        write: impl Fn(&V, &mut crate::RowWriter<'_>),
    ) -> Result<(), NotAlive> {
        let r = self.ids.row(id)?;
        let row = Written {
            value,
            write: &write,
        };
        // SAFETY: `r` is live, and the row writes the set's components in
        // field order, as the caller states.
        unsafe { self.write_at(r, set, row) };
        Ok(())
    }
}

/// One row's value, written by a blueprint's writer.
struct Written<'v, V, F> {
    value: &'v V,
    write: &'v F,
}

// SAFETY: `write` writes each component of the set with a column, in field
// order, through `RowWriter::component`, as the callers of
// `Reserved::__place` and `Database::__write` state.
unsafe impl<V, F: Fn(&V, &mut crate::RowWriter<'_>)> RowSource for Written<'_, V, F> {
    #[inline(always)]
    unsafe fn write(self, data: &mut crate::memory::TableData, writes: &[u32], row: u32) {
        let mut w = crate::RowWriter {
            data,
            writes,
            next: 0,
            row,
        };
        (self.write)(self.value, &mut w);
    }
}

impl<const N: usize> Drop for Reserved<'_, N> {
    fn drop(&mut self) {
        let Database {
            ids,
            archetypes,
            tick,
            ..
        } = self.db;

        for (&id, &placed) in self.ids.iter().zip(&self.placed) {
            if !placed {
                ids.place(id, archetypes.push_root(id, *tick));
            }
        }
    }
}

// `Database` can be shared and moved across threads.
const _: () = {
    const fn shared_across_threads<T: Send + Sync>() {}
    shared_across_threads::<Database>();
};
