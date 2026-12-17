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
pub(crate) use relation::RelationRecord;
pub use relation::{
    Arity, Cycles, Edge, EdgeOf, EdgeShape, OnDelete, RELATION_KEYS, RelMut, RelRef, RelateError,
    Relation, RelationDef, RelationDesc, RelationId, RelationKey,
};
pub use row_store::RowStore;
pub use set::{ComponentTuple, SET_KEYS, SetDef, SetError, SetId, SetKey, Tag, ValuesOf};
pub(crate) use set::{RawValues, RowSource, Sets, Typed, assert_writable, check_list};
pub use signature::Signature;
pub use table::{
    ColMut, ColRef, FieldDef, RowIndex, RowStorage, TABLE_KEYS, TableDef, TableDefError, TableId,
    TableKey, TableRow, TableTicks,
};
pub(crate) use table::{TableRecord, TableRows};
pub use tick::Tick;

use crate::{
    id::{
        Id,
        allocator::{EntryFlags, IdAllocator, IdRecord, IdsExhausted, NotAlive},
    },
    query::{
        self, GetError, Query, access, data::QueryData, data::ReadOnlyData, filter::QueryFilter,
    },
    utils::{IdVec, KeySlot},
};

/// A definition could not be registered. Nothing was registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RegisterError {
    #[error("too many components")]
    TooManyComponents,
    #[error("too many sets")]
    TooManySets,
    #[error("too many relations")]
    TooManyRelations,
    #[error("too many tables")]
    TooManyTables,
    #[error("an edge of the relation overflows its size")]
    EdgeTooLarge,
    #[error(transparent)]
    Set(#[from] SetError),
    #[error(transparent)]
    Table(#[from] TableDefError),
}

/// A write of a set by id failed. Nothing was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RowError {
    #[error(transparent)]
    NotAlive(#[from] NotAlive),
    #[error(transparent)]
    IdsExhausted(#[from] IdsExhausted),
    #[error("{0} is not a set of this storage")]
    UnknownSet(SetId),
    #[error("{0} holds a relation's edge column; only relating writes it")]
    Managed(SetId),
}

/// An operation on a table by id failed. Nothing was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TableError {
    #[error(transparent)]
    NotAlive(#[from] NotAlive),
    #[error("{0} is not a table of this storage")]
    Unknown(TableId),
}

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
pub struct Storage {
    /// Distinguishes this storage from every other in the process.
    id: u32,
    pub(crate) ids: IdAllocator,
    pub(crate) sets: Sets,
    pub(crate) components: IdVec<ComponentId, ComponentRecord>,
    pub(crate) archetypes: Archetypes,
    pub(crate) transitions: Transitions,
    pub(crate) relations: IdVec<RelationId, RelationRecord>,
    pub(crate) tables: IdVec<TableId, TableRecord>,
    pub(crate) tick: u64,
    scratch: Scratch,
}

impl Default for Storage {
    fn default() -> Self {
        Self::new()
    }
}

impl AsRef<Storage> for Storage {
    #[inline(always)]
    fn as_ref(&self) -> &Storage {
        self
    }
}

impl AsMut<Storage> for Storage {
    #[inline(always)]
    fn as_mut(&mut self) -> &mut Storage {
        self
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

impl Storage {
    /// An empty storage holding every static definition.
    pub fn new() -> Self {
        static NEXT_ID: AtomicU32 = AtomicU32::new(0);
        assign_static_ids();

        let mut storage = Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            ids: IdAllocator::new(),
            components: IdVec::default(),
            sets: Sets::new(),
            archetypes: Archetypes::new(),
            transitions: Transitions::new(),
            relations: IdVec::default(),
            tables: IdVec::default(),
            tick: 0,
            scratch: Scratch::default(),
        };

        for key in COMPONENT_KEYS {
            let id = storage
                .register_component(key.def())
                .expect("static ids are below u32::MAX");
            assert!(
                (id == key.id()) && (storage.components[id].single == SetId::single(key)),
                "static components are registered first, in slice order"
            );
        }

        for key in SET_KEYS {
            let list: Vec<ComponentId> = key.keys().iter().map(|k| k.id()).collect();
            let id = storage.sets.push(&list, |c| storage.components[c].def);
            assert!(
                id == Some(key.id()),
                "static sets follow single-component sets"
            );
        }

        for key in RELATION_KEYS {
            let record = RelationRecord::new(key.def(), key.component().id());
            let id = storage.relations.push(record);
            assert!(
                id == Some(key.id()),
                "static relations are registered in slice order"
            );
        }

        for key in TABLE_KEYS {
            let id = storage.tables.push(TableRecord::new(key.def()));
            assert!(
                id == Some(key.id()),
                "static tables are registered in slice order"
            );
        }

        storage
    }

    /// Distinguishes this storage from every other in the process.
    #[inline(always)]
    pub fn storage_id(&self) -> u32 {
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

    /// Registers a component defined by `def`.
    pub fn register_component(&mut self, def: ComponentDef) -> Result<ComponentId, RegisterError> {
        let id = self
            .components
            .next_id()
            .ok_or(RegisterError::TooManyComponents)?;
        let single = self
            .sets
            .push(&[id], |_| def)
            .ok_or(RegisterError::TooManySets)?;
        self.components.push(ComponentRecord { def, single });
        Ok(id)
    }

    /// The set whose components, in field order, are `list`, registered on
    /// first use.
    pub fn register_set(&mut self, list: &[ComponentId]) -> Result<SetId, RegisterError> {
        check_list(list, &self.components)?;
        if let Some(id) = self.sets.find(list) {
            return Ok(id);
        }
        let components = &self.components;
        self.sets
            .push(list, |c| components[c].def)
            .ok_or(RegisterError::TooManySets)
    }

    /// Registers a relation defined by `def`, with its component on each
    /// source with edges.
    pub fn register_relation(&mut self, def: RelationDef) -> Result<RelationId, RegisterError> {
        if !def.is_valid() {
            return Err(RegisterError::EdgeTooLarge);
        }
        self.relations
            .next_id()
            .ok_or(RegisterError::TooManyRelations)?;
        let component = self.register_component(def.component())?;
        Ok(self
            .relations
            .push(RelationRecord::new(def, component))
            .expect("the id was available"))
    }

    /// Registers a table defined by `def`.
    pub fn register_table(&mut self, def: TableDef<'_>) -> Result<TableId, RegisterError> {
        def.check()?;
        self.tables
            .push(TableRecord::new(def))
            .ok_or(RegisterError::TooManyTables)
    }

    /// The definition of the component `c`, if it is one of this storage's.
    #[inline]
    pub fn component_def(&self, c: ComponentId) -> Option<ComponentDef> {
        self.components.get(c).map(|r| r.def)
    }

    /// The components of the set `set`, in field order, if it is one of
    /// this storage's.
    #[inline]
    pub fn set_components(&self, set: SetId) -> Option<&[ComponentId]> {
        self.sets.get(set).map(|r| &*r.list)
    }

    /// The definition of the relation `rel`, if it is one of this storage's.
    #[inline]
    pub fn relation_def(&self, rel: RelationId) -> Option<RelationDef> {
        self.relations.get(rel).map(|r| r.def)
    }

    /// The component of the relation `rel` on each source with edges, if
    /// `rel` is one of this storage's.
    #[inline]
    pub fn relation_component(&self, rel: RelationId) -> Option<ComponentId> {
        self.relations.get(rel).map(|r| r.component)
    }

    /// The definition of the table `table`, if it is one of this storage's.
    #[inline]
    pub fn table_def(&self, table: TableId) -> Option<TableDef<'_>> {
        self.tables.get(table).map(TableRecord::def)
    }

    /// Makes every id reserved by a command buffer live, with no components.
    #[inline(always)]
    pub(crate) fn settle(&mut self) {
        #[cold]
        #[inline(never)]
        fn settle_reserved(storage: &mut Storage) {
            let Storage {
                ids,
                archetypes,
                tick,
                ..
            } = storage;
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
    /// - `r` is live, and `set` is a set of this storage.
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
    /// `r` is live, and `set` is a set of this storage.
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
    /// `set` is a set of this storage, and `values` writes its components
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
    /// `set` is a set of this storage, and every value `f` returns writes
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
            storage: self,
            ids,
            placed: [false; N],
        })
    }

    /// Creates the row of the taken `id`, holding `values` as `set`.
    ///
    /// # Safety
    /// `set` is a set of this storage, and `values` writes its components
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

    /// The set `set`, if it is one of this storage's and holds no relation's
    /// edge column.
    #[inline]
    fn writable_set(&self, set: SetId) -> Result<(), RowError> {
        match self.sets.get(set) {
            None => Err(RowError::UnknownSet(set)),
            Some(record) if record.managed => Err(RowError::Managed(set)),
            Some(_) => Ok(()),
        }
    }

    /// Creates an [Id] holding `values` as `set`.
    ///
    /// # Safety
    /// `values` holds one pointer per component of `set` with a column, in
    /// field order, each to a valid value of its component.
    pub unsafe fn insert_raw(
        &mut self,
        set: SetId,
        values: &[NonNull<u8>],
    ) -> Result<Id, RowError> {
        self.writable_set(set)?;
        // SAFETY: `set` is a set of this storage, and `values` is as the
        // caller states.
        Ok(unsafe { self.create(set, RawValues(values)) }?)
    }

    /// Creates one id per slot of `ids`, storing it there, holding the
    /// values of `columns` as `set`. Nothing is created unless every id can
    /// be allocated.
    ///
    /// # Safety
    /// `columns` holds one pointer per component of `set` with a column, in
    /// field order, each to `ids.len()` consecutive valid values of its
    /// component.
    pub unsafe fn insert_many_raw(
        &mut self,
        set: SetId,
        ids: &mut [Id],
        columns: &[NonNull<u8>],
    ) -> Result<(), RowError> {
        self.writable_set(set)?;
        // SAFETY: `set` is a writable set of this storage, and `columns` is
        // as the caller states.
        unsafe { self.append(set, ids, columns) }?;
        Ok(())
    }

    /// Creates one id per slot of `ids`, storing it there, holding the
    /// values of `columns` as `set`. The rows are appended to one archetype
    /// in slot order; returns where the first lies. Nothing is created
    /// unless every id can be allocated.
    ///
    /// # Safety
    /// `set` is a set of this storage holding no relation's edge column, and
    /// `columns` holds one pointer per component of `set` with a column, in
    /// field order, each to `ids.len()` consecutive valid values of its
    /// component.
    pub(crate) unsafe fn append(
        &mut self,
        set: SetId,
        ids: &mut [Id],
        columns: &[NonNull<u8>],
    ) -> Result<IdRecord, IdsExhausted> {
        self.settle();
        let n = u32::try_from(ids.len()).map_err(|_| IdsExhausted)?;
        self.ids.ensure_available(n)?;

        let Self {
            ids: alloc,
            components,
            sets,
            archetypes,
            transitions,
            tick,
            ..
        } = self;
        let t = transitions.root(set, archetypes, sets, components);
        let dst = &mut archetypes[t.dst];
        dst.data.reserve(ids.len());
        let first = dst.num_rows();

        for slot in ids.iter_mut() {
            *slot = alloc.new_id(|id| IdRecord {
                archetype: t.dst,
                // SAFETY: `ids.len()` rows are reserved, one used per slot,
                // and every column is written below before any read.
                row: unsafe { dst.data.push_row(id, *tick) },
            })?;
        }

        for (&col, &src) in t.writes.iter().zip(columns) {
            let column = dst.column(col);
            // SAFETY: `src` holds `ids.len()` values of the column's
            // component, and rows `first..` are within capacity.
            unsafe {
                src.copy_to_nonoverlapping(column.row(first), column.layout.size() * ids.len())
            };
        }
        dst.data.stamp(&t.writes, *tick);
        Ok(IdRecord {
            archetype: t.dst,
            row: first,
        })
    }

    /// Writes `values` to `id` as `set`, adding the components `id` lacks.
    ///
    /// # Safety
    /// `values` holds one pointer per component of `set` with a column, in
    /// field order, each to a valid value of its component.
    pub unsafe fn write_raw(
        &mut self,
        id: Id,
        set: SetId,
        values: &[NonNull<u8>],
    ) -> Result<(), RowError> {
        self.writable_set(set)?;
        let r = self.ids.row(id)?;
        // SAFETY: `r` is live, `set` is a set of this storage, and `values`
        // is as the caller states.
        unsafe { self.write_at(r, set, RawValues(values)) };
        Ok(())
    }

    /// Removes `id`'s components of `set`, ignoring any it lacks.
    pub fn remove_in(&mut self, id: Id, set: SetId) -> Result<(), RowError> {
        self.writable_set(set)?;
        let r = self.ids.row(id)?;
        self.remove_at(r, set);
        Ok(())
    }

    /// The value of `id`'s component `c`, if it has one with a column.
    #[inline]
    pub fn component_ptr(&self, c: ComponentId, id: Id) -> Option<NonNull<u8>> {
        let r = self.ids.row(id).ok()?;
        let archetype = &self.archetypes[r.archetype];
        let col = archetype.column_index(c)?;
        // SAFETY: `r.row` is a live row of the archetype.
        Some(unsafe { archetype.column(col).row(r.row) })
    }

    /// Whether `id` holds the component `C`.
    #[inline(always)]
    pub fn has<C: Component>(&self, id: Id) -> Result<bool, NotAlive> {
        self.has_component(C::KEY.id(), id)
    }

    /// Whether `id` holds the component `c`.
    #[inline]
    pub fn has_component(&self, c: ComponentId, id: Id) -> Result<bool, NotAlive> {
        let r = self.ids.row(id)?;
        Ok(self.archetypes[r.archetype].has_component(c))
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

    /// The definition of `rel`, if it is one of this storage's.
    #[inline]
    fn known_relation(&self, rel: RelationId) -> Result<RelationDef, RelateError> {
        self.relation_def(rel).ok_or(RelateError::Unknown(rel))
    }

    /// Relates `src` to `tgt` in `rel`, with the payload at `payload`, as
    /// `relate` does.
    ///
    /// # Safety
    /// `payload` points to one valid value of `rel`'s payload.
    pub unsafe fn relate_raw(
        &mut self,
        rel: RelationId,
        src: Id,
        tgt: Id,
        payload: *const u8,
    ) -> Result<(), RelateError> {
        let def = self.known_relation(rel)?;
        // SAFETY: `def` is `rel`'s definition, and `payload` is as the caller
        // states.
        unsafe { self.relate_def(rel, def, src, tgt, payload) }
    }

    /// Removes the edge from `src` to `tgt` in `rel`. Returns whether there
    /// was one.
    pub fn unrelate_in(&mut self, rel: RelationId, src: Id, tgt: Id) -> Result<bool, RelateError> {
        let def = self.known_relation(rel)?;
        self.ids.row(src)?;
        Ok(self.unrelate_def(rel, def, src, tgt))
    }

    /// `id`'s edges in `rel`, in the order they were added: the first, and
    /// how many, each laid out as `rel`'s edge shape lays it out. Dangling
    /// when there are none. The edges stay put until this storage next
    /// changes.
    pub fn edges_in(&self, rel: RelationId, id: Id) -> Result<(NonNull<u8>, usize), RelateError> {
        let def = self.known_relation(rel)?;
        Ok(self.edges_def(rel, def, id))
    }

    /// The sources of `id`'s incoming edges in `rel`, in the order they were
    /// added.
    pub fn sources_in(&self, rel: RelationId, id: Id) -> Result<&[Id], RelateError> {
        self.known_relation(rel)?;
        Ok(self.sources(rel, id))
    }

    /// Puts `row` into `id`'s row of its table, replacing any row `id` has
    /// there.
    #[inline]
    pub fn put<T: TableRow>(&mut self, id: Id, row: T) -> Result<(), NotAlive> {
        self.ids.mark(id, EntryFlags::IN_TABLES)?;
        let def = const { T::KEY.def() };
        // SAFETY: `def` is `T`'s table's definition, which lays out a `T`.
        unsafe {
            self.tables[T::KEY.id()]
                .rows
                .put(def, id, (&raw const row).cast(), self.tick)
        };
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
                .rows
                .read(def, id, row.as_mut_ptr().cast())
                .then(|| row.assume_init())
        }
    }

    /// Removes `id`'s row of table `T`. Returns whether `T` held one.
    #[inline]
    pub fn evict<T: TableRow>(&mut self, id: Id) -> bool {
        self.tables[T::KEY.id()].rows.evict(id, self.tick)
    }

    /// Table `T`.
    #[inline]
    pub fn table<T: TableRow>(&self) -> T::Ref<'_> {
        // SAFETY: these are `T`'s rows.
        unsafe { self.tables[T::KEY.id()].rows.view::<T>() }
    }

    /// The ticks of table `T`.
    #[inline]
    pub fn table_ticks<T: TableRow>(&self) -> TableTicks<'_> {
        TableTicks(self.tables[T::KEY.id()].rows.data())
    }

    /// The ticks of `table`.
    #[inline]
    pub fn table_ticks_in(&self, table: TableId) -> Result<TableTicks<'_>, TableError> {
        let record = self.tables.get(table).ok_or(TableError::Unknown(table))?;
        Ok(TableTicks(record.rows.data()))
    }

    /// The tick of the last edge added to or removed from relation `R`, or
    /// payload written.
    #[inline]
    pub fn relation_written<R: Relation>(&self) -> Tick {
        Tick(self.relations[R::RELATION.id()].written())
    }

    /// The tick of the last edge added to or removed from `rel`, or payload
    /// written.
    #[inline]
    pub fn relation_written_in(&self, rel: RelationId) -> Result<Tick, RelateError> {
        self.known_relation(rel)?;
        Ok(Tick(self.relations[rel].written()))
    }

    /// Table `T`, with writable columns.
    #[inline]
    pub fn table_mut<T: TableRow>(&mut self) -> T::Mut<'_> {
        let rows = &self.tables[T::KEY.id()].rows;
        rows.data().stamp_all(self.tick);
        // SAFETY: these are `T`'s rows, and `self` is borrowed uniquely for
        // as long as the result.
        unsafe { rows.view_mut::<T>() }
    }

    /// Puts the row at `src` into `id`'s row of `table`, replacing any row
    /// `id` has there.
    ///
    /// # Safety
    /// `src` points to one valid row of `table`.
    pub unsafe fn put_raw(
        &mut self,
        table: TableId,
        id: Id,
        src: *const u8,
    ) -> Result<(), TableError> {
        let record = self
            .tables
            .get_mut(table)
            .ok_or(TableError::Unknown(table))?;
        self.ids.mark(id, EntryFlags::IN_TABLES)?;
        let (def, rows) = record.split_mut();
        // SAFETY: `def` is the table's definition, and `src` is as the caller
        // states.
        unsafe { rows.put(def, id, src, self.tick) };
        Ok(())
    }

    /// Copies `id`'s row of `table` into `dst`. Returns whether `table` holds
    /// a row for `id`. A table storing whole rows copies them in one piece,
    /// padding included; one storing columns copies only the fields, leaving
    /// the other bytes of `dst` as they are.
    ///
    /// # Safety
    /// `dst` is writable for one row of `table`.
    pub unsafe fn read_raw(
        &self,
        table: TableId,
        id: Id,
        dst: *mut u8,
    ) -> Result<bool, TableError> {
        let record = self.tables.get(table).ok_or(TableError::Unknown(table))?;
        // SAFETY: `def` is the table's definition, and `dst` is as the caller
        // states.
        Ok(unsafe { record.rows.read(record.def(), id, dst) })
    }

    /// Calls `f` with the offset within a row of each field of `table`, and
    /// where `id`'s value of that field lies. Returns whether `table` holds a
    /// row for `id`.
    pub(crate) fn table_fields(
        &self,
        table: TableId,
        id: Id,
        f: impl FnMut(usize, NonNull<u8>),
    ) -> Result<bool, TableError> {
        let record = self.tables.get(table).ok_or(TableError::Unknown(table))?;
        Ok(record.rows.fields_of(record.def(), id, f))
    }

    /// Removes `id`'s row of `table`. Returns whether `table` held one.
    pub fn evict_in(&mut self, table: TableId, id: Id) -> Result<bool, TableError> {
        let record = self
            .tables
            .get_mut(table)
            .ok_or(TableError::Unknown(table))?;
        Ok(record.rows.evict(id, self.tick))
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
                table.rows.evict(id, self.tick);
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

/// Ids reserved by [`Storage::reserve`], each in a slot, whose records are
/// created by filling the slots. A record is live once its slot is filled.
/// Slots left unfilled when this is dropped become records with no
/// components.
pub struct Reserved<'s, const N: usize> {
    storage: &'s mut Storage,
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
        unsafe {
            self.storage
                .place(id, S::id(), Typed::<S::Components>(values))
        };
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
            self.storage
                .place_many(S::id(), &taken, values.map(Typed::<S::Components>))
        };
    }

    /// Fills every slot left unfilled with a record with no components.
    #[inline]
    pub fn finish(self) {}
}

impl<const N: usize> Drop for Reserved<'_, N> {
    fn drop(&mut self) {
        let Storage {
            ids,
            archetypes,
            tick,
            ..
        } = self.storage;

        for (&id, &placed) in self.ids.iter().zip(&self.placed) {
            if !placed {
                ids.place(id, archetypes.push_root(id, *tick));
            }
        }
    }
}

// Storage can be shared and moved across threads.
const _: () = {
    const fn shared_across_threads<T: Send + Sync>() {}
    shared_across_threads::<Storage>();
};
