use std::{mem, num::NonZeroU32, sync::atomic::AtomicU32};

use crate::{
    GetError, IdsExhausted, Query, QueryData, QueryFilter, ReadOnlyData, Shape,
    archetype::{self, Archetype},
    archetypes::{self, Archetypes},
    component::{
        self, Component, ComponentDesc, ComponentId,
        registry::{Components, RegisterError},
        signature::Signature,
    },
    id::{
        Id,
        allocator::{EntryFlags, IdAllocator, IdRecord, NotAlive},
    },
    query::{self, access},
    row::{RowBuf, RowError, Staged},
    set::{SetDef, Sets, Typed, ValuesOf, assert_distinct},
    table::{NewTableError, Rows, RowsMut, TableDef, TableError, TableId, Tables},
};

fn ecs_id_allocate() -> u32 {
    static NEXT_ID: AtomicU32 = AtomicU32::new(0);
    NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub struct Ecs {
    ecs_id: u32,
    pub(crate) ids: IdAllocator,
    pub(crate) components: Components,
    pub(crate) sets: Sets,
    pub(crate) archetypes: Archetypes,
    pub(crate) tables: Tables,
    /// Scratch space for checked runtime rows, kept between writes.
    staged: Staged,
}

impl Default for Ecs {
    fn default() -> Self {
        Self::new()
    }
}

impl Ecs {
    pub fn new() -> Self {
        Self {
            ecs_id: ecs_id_allocate(),
            ids: IdAllocator::new(),
            components: Components::new(),
            sets: Sets::new(),
            archetypes: Archetypes::new(),
            tables: Tables::new(),
            staged: Staged::default(),
        }
    }

    #[inline(always)]
    pub fn ecs_id(&self) -> u32 {
        self.ecs_id
    }

    /// Creates a new runtime component and returns its [ComponentId].
    #[inline(always)]
    pub fn new_component(&mut self, desc: ComponentDesc) -> Result<ComponentId, RegisterError> {
        self.components.new_component(desc)
    }

    /// The name of the component `id`, if it is registered.
    #[inline]
    pub fn component_name(&self, id: ComponentId) -> Option<&str> {
        self.components.get(id).map(|info| &*info.name)
    }

    /// The component named or aliased `name`.
    #[inline]
    pub fn find_component(&self, name: &str) -> Option<ComponentId> {
        self.components.find(name)
    }

    /// Creates an [Id] with no components, as a row of the root archetype.
    #[inline]
    pub fn insert_empty(&mut self) -> Result<Id, IdsExhausted> {
        self.settle();
        let root = &mut self.archetypes.list[Archetypes::ROOT];
        self.ids.new_id(|id| push_root_row(root, id))
    }

    /// Makes every id reserved by a command buffer live, with no components.
    #[inline(always)]
    pub(crate) fn settle(&mut self) {
        #[cold]
        #[inline(never)]
        fn settle_reserved(ecs: &mut Ecs) {
            let root = &mut ecs.archetypes.list[Archetypes::ROOT];
            ecs.ids.settle(|id| push_root_row(root, id));
        }

        if self.ids.has_reserved() {
            settle_reserved(self);
        }
    }

    /// Creates an [Id] holding `values`, one per component of `S`.
    #[inline]
    pub fn insert<S: SetDef>(&mut self, values: ValuesOf<S>) -> Result<Id, IdsExhausted> {
        const { assert_distinct::<S::Components>() };
        // SAFETY: `S::id()` is the set of `S::Components`, and its typed
        // values write each sized component in field order.
        unsafe { archetypes::create(self, S::id(), Typed::<S::Components>(values)) }
    }

    #[inline]
    pub fn insert_n<const N: usize, S: SetDef>(
        &mut self,
        f: impl FnMut(usize, Id) -> ValuesOf<S>,
    ) -> Result<[Id; N], IdsExhausted> {
        const { assert_distinct::<S::Components>() };
        let mut ids = [Id::new(0, NonZeroU32::MIN); N];
        self.insert_many::<S>(&mut ids, f)?;
        Ok(ids)
    }
    /// Creates one [Id] per slot of `ids`, storing it there, each holding the
    /// values `f` returns for its slot index and id. Nothing is created
    /// unless every id can be allocated.
    #[inline]
    pub fn insert_many<S: SetDef>(
        &mut self,
        ids: &mut [Id],
        mut f: impl FnMut(usize, Id) -> ValuesOf<S>,
    ) -> Result<(), IdsExhausted> {
        const { assert_distinct::<S::Components>() };
        // SAFETY: as in `insert`, for every row.
        unsafe {
            archetypes::create_many(self, S::id(), ids, |i, id| Typed::<S::Components>(f(i, id)))
        }
    }

    /// Writes `values` to `id`'s components of `S`, adding those `id` lacks.
    #[inline(always)]
    pub fn write<S: SetDef>(&mut self, id: Id, values: ValuesOf<S>) -> Result<(), NotAlive> {
        const { assert_distinct::<S::Components>() };
        let r = self.ids.row(id)?;
        // SAFETY: `r` is live, and as in `insert` for the values.
        unsafe { archetypes::write(self, r, S::id(), Typed::<S::Components>(values)) };
        Ok(())
    }

    /// Removes `id`'s components of `S`, ignoring any it lacks.
    #[inline(always)]
    pub fn remove<S: SetDef>(&mut self, id: Id) -> Result<(), NotAlive> {
        const { assert_distinct::<S::Components>() };
        let r = self.ids.row(id)?;
        archetypes::remove(self, r, S::id());
        Ok(())
    }

    /// Creates an [Id] holding the values of `row`. Nothing is created when
    /// `row` fails its checks.
    pub fn insert_row(&mut self, row: &RowBuf) -> Result<Id, RowError> {
        let mut staged = mem::take(&mut self.staged);
        let result = staged.stage(row, &self.components).and_then(|()| {
            let set = self.sets.intern(row.components(), &self.components);
            // SAFETY: `staged` holds the value of each sized field of `set`,
            // in field order.
            unsafe { archetypes::create(self, set, &staged) }.map_err(RowError::from)
        });
        self.staged = staged;
        result
    }

    /// Writes the values of `row` to `id`, adding the components `id` lacks.
    /// Nothing is written when `row` fails its checks.
    pub fn write_row(&mut self, id: Id, row: &RowBuf) -> Result<(), RowError> {
        let r = self.ids.row(id)?;
        let mut staged = mem::take(&mut self.staged);
        let result = staged.stage(row, &self.components).map(|()| {
            let set = self.sets.intern(row.components(), &self.components);
            // SAFETY: `r` is live, and `staged` holds the value of each sized
            // field of `set`, in field order.
            unsafe { archetypes::write(self, r, set, &staged) };
        });
        self.staged = staged;
        result
    }

    /// Removes `id`'s `components`, ignoring any it lacks.
    pub fn remove_ids(&mut self, id: Id, components: &[ComponentId]) -> Result<(), RowError> {
        let r = self.ids.row(id)?;
        if let Some(&c) = components
            .iter()
            .find(|&&c| self.components.get(c).is_none())
        {
            return Err(RowError::UnknownComponent(c));
        }
        let sig = Signature::from(components);
        let set = self.sets.intern(&sig, &self.components);
        archetypes::remove(self, r, set);
        Ok(())
    }

    /// Puts `row` into `id`'s row of its table, replacing any row `id` has
    /// there.
    #[inline]
    pub fn put<T: TableDef>(&mut self, id: Id, row: T) -> Result<(), NotAlive> {
        self.ids.mark(id, EntryFlags::IN_TABLES)?;
        self.tables.put(id, row);
        Ok(())
    }

    /// `id`'s row of table `T`.
    #[inline]
    pub fn row<T: TableDef>(&self, id: Id) -> Option<T> {
        self.tables.row(id)
    }

    /// Removes `id`'s row of table `T`. Returns whether `T` held one.
    #[inline]
    pub fn evict<T: TableDef>(&mut self, id: Id) -> bool {
        self.tables[T::KEY].evict(id)
    }

    /// The ids and columns of table `T`.
    #[inline]
    pub fn table<T: TableDef>(&self) -> Rows<'_, T> {
        self.tables.rows()
    }

    /// The ids and writable columns of table `T`.
    #[inline]
    pub fn table_mut<T: TableDef>(&mut self) -> RowsMut<'_, T> {
        self.tables.rows_mut()
    }

    /// Creates a runtime table named `name`, whose rows are values of
    /// `shape`, a structure with one field per column.
    #[inline]
    pub fn new_table(
        &mut self,
        name: &str,
        shape: &'static Shape,
    ) -> Result<TableId, NewTableError> {
        self.tables.new_table(name, shape)
    }

    /// The table named or aliased `name`.
    #[inline]
    pub fn find_table(&self, name: &str) -> Option<TableId> {
        self.tables.find(name)
    }

    /// The name of the table `id`, if it is one of this `Ecs`'s.
    #[inline]
    pub fn table_name(&self, id: TableId) -> Option<&str> {
        self.tables.get(id).map(|t| &*t.name)
    }

    /// The row shape of the table `id`, if it is one of this `Ecs`'s.
    #[inline]
    pub fn table_shape(&self, id: TableId) -> Option<&'static Shape> {
        self.tables.get(id).map(|t| t.shape)
    }

    /// Puts the row `bytes`, one value of `table`'s row shape, into `id`'s
    /// row, replacing any row `id` has there.
    pub fn put_bytes(&mut self, table: TableId, id: Id, bytes: &[u8]) -> Result<(), TableError> {
        self.ids.mark(id, EntryFlags::IN_TABLES)?;
        self.tables.put_bytes(table, id, bytes)
    }

    /// Copies `id`'s row of `table` into `bytes`, one value of its row shape.
    /// Returns whether `table` holds a row for `id`.
    #[inline]
    pub fn read_bytes(&self, table: TableId, id: Id, bytes: &mut [u8]) -> Result<bool, TableError> {
        self.tables.read_bytes(table, id, bytes)
    }

    /// Removes `id`'s row of `table`. Returns whether `table` held one.
    #[inline]
    pub fn evict_from(&mut self, table: TableId, id: Id) -> Result<bool, TableError> {
        self.tables.evict(table, id)
    }

    /// Destroys `id`, its row, and its row in every table.
    pub fn delete(&mut self, id: Id) -> Result<(), NotAlive> {
        self.settle();

        let (r, flags) = self.ids.remove_id(id)?;
        archetype::remove_id(self, r);

        if flags.contains(EntryFlags::IN_TABLES) {
            self.tables.evict_all(id);
        }

        Ok(())
    }

    /// Checks if `id` has the `component`.
    #[inline(always)]
    pub fn has<C: Component>(&self, id: Id) -> Result<bool, NotAlive> {
        let r = self.ids.row(id)?;
        let c = component::id::<C>();
        Ok(self.archetypes.list[r.archetype].has_component(c))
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

    /// Creates a query fetching `D` from every matching id.
    #[inline]
    pub fn query<D: QueryData>(&self) -> Query<D> {
        Query::new(self)
    }

    /// Creates a query fetching `D` from every id matching `D` and `F`.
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

/// Appends a row for `id` to the root archetype.
#[inline]
fn push_root_row(root: &mut Archetype, id: Id) -> IdRecord {
    root.data.reserve(1);
    // SAFETY: one row is reserved, and the root archetype has no columns.
    let row = unsafe { root.data.push_row(id) };
    IdRecord {
        archetype: Archetypes::ROOT,
        row,
    }
}

// Ensures Ecs can be shared and moved across threads.
const _: () = {
    const fn shared_across_threads<T: Send + Sync>() {}
    shared_across_threads::<Ecs>();
};
