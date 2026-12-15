use std::{mem, num::NonZeroU32, sync::atomic::AtomicU32};

use xecs_blueprint::Template;

use crate::{
    DataType, GetError, IdsExhausted, Query, QueryData, QueryFilter, ReadOnlyData,
    archetype::{self, Archetype},
    archetypes::{self, Archetypes},
    component::{
        self, Component, ComponentDesc, ComponentId, ComponentInfo,
        registry::{Components, RegisterError},
        signature::Signature,
    },
    id::{
        Id,
        allocator::{EntryFlags, IdAllocator, IdRecord, NotAlive},
    },
    names::{Def, NameError, Names},
    query::{self, access},
    relation::{
        self, NewRelationError, RelMut, RelRef, RelateError, Relation, RelationDesc, RelationId,
        Relations,
    },
    row::{RowBuf, RowError, Staged},
    set::{SetDef, Sets, Typed, ValuesOf, assert_writable},
    table::{NewTableError, TableDef, TableError, TableId, TableLayout, Tables},
    types::{ShapeId, ShapeRef, Types},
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
    pub(crate) relations: Relations,
    /// Every shape, interned.
    pub(crate) types: Types,
    /// Every name, and what it defines.
    pub(crate) names: Names,
    /// Templates declared by loaded blueprints, by id.
    pub(crate) templates: Vec<Template>,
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
        let mut types = Types::new();
        let components = Components::new(&mut types);
        let tables = Tables::new(&mut types);
        let relations = Relations::new(&mut types);
        let names = Names::new(&mut types);

        Self {
            ecs_id: ecs_id_allocate(),
            ids: IdAllocator::new(),
            components,
            sets: Sets::new(),
            archetypes: Archetypes::new(),
            tables,
            relations,
            types,
            names,
            templates: Vec::new(),
            staged: Staged::default(),
        }
    }

    #[inline(always)]
    pub fn ecs_id(&self) -> u32 {
        self.ecs_id
    }

    /// The shapes of this `Ecs`.
    #[inline]
    pub fn types(&self) -> &Types {
        &self.types
    }

    /// The shapes of this `Ecs`, to build new ones.
    #[inline]
    pub fn types_mut(&mut self) -> &mut Types {
        &mut self.types
    }

    /// The shape `id`, if it is one of this `Ecs`'s.
    #[inline]
    pub fn shape(&self, id: ShapeId) -> Option<ShapeRef<'_>> {
        self.types.get(id)
    }

    /// The shape of the data type `T`.
    #[inline]
    pub fn shape_of<T: DataType>(&mut self) -> ShapeId {
        self.types.intern(T::SHAPE)
    }

    /// The names of this `Ecs`.
    #[inline]
    pub fn names(&self) -> &Names {
        &self.names
    }

    /// What `name` defines.
    #[inline]
    pub fn find_def(&self, name: &str) -> Option<Def> {
        self.names.find(name)
    }

    /// Names the shape `shape` as the type `name`.
    pub fn new_type(&mut self, name: &str, shape: ShapeId) -> Result<(), NewTypeError> {
        self.names.check(&[name])?;
        self.types
            .get(shape)
            .ok_or(NewTypeError::UnknownShape(shape))?;
        self.names.insert(&[name], Def::Type(shape));
        Ok(())
    }

    /// Creates a new runtime component and returns its [ComponentId].
    pub fn new_component(&mut self, desc: ComponentDesc) -> Result<ComponentId, RegisterError> {
        let claims = desc.claims();
        self.names.check(&claims)?;
        let layout = self
            .types
            .get(desc.shape)
            .ok_or(RegisterError::UnknownShape(desc.shape))?
            .layout();
        let info = ComponentInfo::new(desc.name.clone(), desc.shape, layout, false);
        let id = self.components.push(info)?;
        self.names.insert(&claims, Def::Component(id));
        Ok(id)
    }

    /// The component named or aliased `name`.
    #[inline]
    pub fn find_component(&self, name: &str) -> Option<ComponentId> {
        match self.names.find(name)? {
            Def::Component(c) => Some(c),
            _ => None,
        }
    }

    /// Creates a runtime table named `name`, whose rows are values of
    /// `shape`, a structure with one field per column, stored in `layout`.
    #[inline]
    pub fn new_table(
        &mut self,
        name: &str,
        shape: ShapeId,
        layout: TableLayout,
    ) -> Result<TableId, NewTableError> {
        self.names.check(&[name])?;
        let id = self.tables.push(name, &self.types, shape, layout)?;
        self.names.insert(&[name], Def::Table(id));
        Ok(id)
    }

    /// The table named or aliased `name`.
    #[inline]
    pub fn find_table(&self, name: &str) -> Option<TableId> {
        match self.names.find(name)? {
            Def::Table(t) => Some(t),
            _ => None,
        }
    }

    /// Creates a runtime relation named `name`, whose edges carry values of
    /// `payload`, with a component on each source with edges.
    #[inline]
    pub fn new_relation(
        &mut self,
        name: &str,
        desc: RelationDesc,
        payload: ShapeId,
    ) -> Result<RelationId, NewRelationError> {
        relation::new_relation(self, name, desc, payload)
    }

    /// The relation named or aliased `name`.
    #[inline]
    pub fn find_relation(&self, name: &str) -> Option<RelationId> {
        match self.names.find(name)? {
            Def::Relation(r) => Some(r),
            _ => None,
        }
    }

    /// The shape of the value each edge of the relation `rel` carries, if
    /// it is one of this `Ecs`'s.
    #[inline]
    pub fn relation_payload(&self, rel: RelationId) -> Option<ShapeId> {
        self.relations.get(rel).map(|r| r.payload)
    }

    /// The name of the component `id`, if it is registered.
    #[inline]
    pub fn component_name(&self, id: ComponentId) -> Option<&str> {
        self.components.get(id).map(|info| &*info.name)
    }

    /// The data shape of the component `id`, if it is registered.
    #[inline]
    pub fn component_shape(&self, id: ComponentId) -> Option<ShapeId> {
        self.components.get(id).map(|info| info.shape)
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
        const { assert_writable::<S::Components>() };
        // SAFETY: `S::id()` is the set of `S::Components`, and its typed
        // values write each sized component in field order.
        unsafe { archetypes::create(self, S::id(), Typed::<S::Components>(values)) }
    }

    #[inline]
    pub fn insert_n<const N: usize, S: SetDef>(
        &mut self,
        f: impl FnMut(usize, Id) -> ValuesOf<S>,
    ) -> Result<[Id; N], IdsExhausted> {
        const { assert_writable::<S::Components>() };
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
        const { assert_writable::<S::Components>() };
        // SAFETY: as in `insert`, for every row.
        unsafe {
            archetypes::create_many(self, S::id(), ids, |i, id| Typed::<S::Components>(f(i, id)))
        }
    }

    /// Writes `values` to `id`'s components of `S`, adding those `id` lacks.
    #[inline(always)]
    pub fn write<S: SetDef>(&mut self, id: Id, values: ValuesOf<S>) -> Result<(), NotAlive> {
        const { assert_writable::<S::Components>() };
        let r = self.ids.row(id)?;
        // SAFETY: `r` is live, and as in `insert` for the values.
        unsafe { archetypes::write(self, r, S::id(), Typed::<S::Components>(values)) };
        Ok(())
    }

    /// Removes `id`'s components of `S`, ignoring any it lacks.
    #[inline(always)]
    pub fn remove<S: SetDef>(&mut self, id: Id) -> Result<(), NotAlive> {
        const { assert_writable::<S::Components>() };
        let r = self.ids.row(id)?;
        archetypes::remove(self, r, S::id());
        Ok(())
    }

    /// Creates an [Id] holding the values of `row`. Nothing is created when
    /// `row` fails its checks.
    pub fn insert_row(&mut self, row: &RowBuf) -> Result<Id, RowError> {
        let mut staged = mem::take(&mut self.staged);
        let result = staged
            .stage(row, &self.components, &self.types)
            .and_then(|()| {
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
        let result = staged.stage(row, &self.components, &self.types).map(|()| {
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
        for &c in components {
            match self.components.get(c) {
                None => return Err(RowError::UnknownComponent(c)),
                Some(info) if info.managed => return Err(RowError::Managed(c)),
                Some(_) => {}
            }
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

    /// Table `T`.
    #[inline]
    pub fn table<T: TableDef>(&self) -> T::Ref<'_> {
        self.tables.view::<T>()
    }

    /// Table `T`, with writable columns.
    #[inline]
    pub fn table_mut<T: TableDef>(&mut self) -> T::Mut<'_> {
        self.tables.view_mut::<T>()
    }

    /// The name of the table `id`, if it is one of this `Ecs`'s.
    #[inline]
    pub fn table_name(&self, id: TableId) -> Option<&str> {
        self.tables.get(id).map(|t| &*t.name)
    }

    /// The row shape of the table `id`, if it is one of this `Ecs`'s.
    #[inline]
    pub fn table_shape(&self, id: TableId) -> Option<ShapeId> {
        self.tables.get(id).map(|t| t.shape)
    }

    /// Puts the row `bytes`, one value of `table`'s row shape, into `id`'s
    /// row, replacing any row `id` has there.
    pub fn put_bytes(&mut self, table: TableId, id: Id, bytes: &[u8]) -> Result<(), TableError> {
        self.ids.mark(id, EntryFlags::IN_TABLES)?;
        self.tables.put_bytes(&self.types, table, id, bytes)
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

    /// Destroys `id`, its row, its row in every table, and its edges. Sources
    /// of `id` in a relation that deletes them with their target are
    /// destroyed too.
    pub fn delete(&mut self, id: Id) -> Result<(), NotAlive> {
        self.settle();

        if !self.ids.flags(id)?.contains(EntryFlags::IN_RELATIONS) {
            self.destroy(id);
            return Ok(());
        }

        let mut doomed = vec![id];
        while let Some(id) = doomed.pop() {
            if let Ok(flags) = self.ids.flags(id) {
                if flags.contains(EntryFlags::IN_RELATIONS) {
                    relation::clear(self, id, &mut doomed);
                }
                self.destroy(id);
            }
        }
        Ok(())
    }

    /// Destroys the live `id`, its row, and its row in every table.
    fn destroy(&mut self, id: Id) {
        let (r, flags) = self.ids.remove_id(id).expect("`id` is live");
        archetype::remove_id(self, r);

        if flags.contains(EntryFlags::IN_TABLES) {
            self.tables.evict_all(id);
        }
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
        let rel = R::RELATION.id().index();
        // SAFETY: `R` is a relation of every `Ecs`, and its payload shape is
        // `R::Payload::SHAPE`.
        unsafe { relation::relate(self, rel, src, tgt, (&raw const payload).cast()) }
    }

    /// Removes the edge from `src` to `tgt` in `R`. Returns whether there was
    /// one.
    #[inline]
    pub fn unrelate<R: Relation>(&mut self, src: Id, tgt: Id) -> Result<bool, NotAlive> {
        self.ids.row(src)?;
        Ok(relation::unrelate(self, R::RELATION.id().index(), src, tgt))
    }

    /// Relation `R`.
    #[inline]
    pub fn relation<R: Relation>(&self) -> RelRef<'_, R> {
        // SAFETY: `self` is borrowed for as long as the result, so nothing
        // writes `R`.
        unsafe { RelRef::new(self) }
    }

    /// Relation `R`, with writable payloads.
    #[inline]
    pub fn relation_mut<R: Relation>(&mut self) -> RelMut<'_, R> {
        // SAFETY: `self` is borrowed uniquely for as long as the result.
        unsafe { RelMut::new(self) }
    }

    /// The name of the relation `rel`, if it is one of this `Ecs`'s.
    #[inline]
    pub fn relation_name(&self, rel: RelationId) -> Option<&str> {
        self.relations.get(rel).map(|r| &*r.name)
    }

    /// The properties of the relation `rel`, if it is one of this `Ecs`'s.
    #[inline]
    pub fn relation_desc(&self, rel: RelationId) -> Option<&RelationDesc> {
        self.relations.get(rel).map(|r| &r.desc)
    }

    /// The component of the relation `rel`, if it is one of this `Ecs`'s.
    #[inline]
    pub fn relation_component(&self, rel: RelationId) -> Option<ComponentId> {
        self.relations.get(rel).map(|r| r.component)
    }

    /// Relates `src` to `tgt` in `rel`, with the payload `bytes`, one value
    /// of its payload shape, as `relate` does.
    pub fn relate_bytes(
        &mut self,
        rel: RelationId,
        src: Id,
        tgt: Id,
        bytes: &[u8],
    ) -> Result<(), RelateError> {
        let store = self.relations.get(rel).ok_or(RelateError::Unknown(rel))?;
        self.types.validate(store.payload, bytes)?;
        // SAFETY: `rel` is a relation of `self`, and `bytes` is a valid value
        // of its payload shape.
        unsafe { relation::relate(self, rel.index(), src, tgt, bytes.as_ptr()) }
    }

    /// Removes the edge from `src` to `tgt` in `rel`. Returns whether there
    /// was one.
    pub fn unrelate_from(
        &mut self,
        rel: RelationId,
        src: Id,
        tgt: Id,
    ) -> Result<bool, RelateError> {
        self.relations.get(rel).ok_or(RelateError::Unknown(rel))?;
        self.ids.row(src)?;
        Ok(relation::unrelate(self, rel.index(), src, tgt))
    }

    /// The shape of one edge of the relation `rel`, if it is one of this
    /// `Ecs`'s: the target, then the payload.
    #[inline]
    pub fn relation_edge(&self, rel: RelationId) -> Option<ShapeId> {
        self.relations.get(rel).map(|r| r.edge)
    }

    /// Copies `id`'s edges in `rel`, in the order they were added, into
    /// `out` as values of its edge shape, one after another, replacing what
    /// `out` held. Padding bytes are zero. Returns how many edges were copied.
    pub fn edges_into(
        &self,
        rel: RelationId,
        id: Id,
        out: &mut Vec<u8>,
    ) -> Result<usize, RelateError> {
        let store = self.relations.get(rel).ok_or(RelateError::Unknown(rel))?;
        let (first, len) = relation::edges(self, rel.index(), id);
        let size = store.writer.size;

        out.clear();
        out.resize(len * size, 0);

        for i in 0..len {
            // SAFETY: edge `i` is a valid value of the edge shape, and `out`
            // holds `len` of them.
            unsafe {
                let at = i * size;
                let src = first.add(at).as_ptr();
                let dst = out.as_mut_ptr().add(at);
                self.types.copy_value(store.edge, src, dst);
            };
        }
        Ok(len)
    }

    /// The sources of `id`'s incoming edges in `rel`, in the order they were
    /// added.
    pub fn sources_of(&self, rel: RelationId, id: Id) -> Result<&[Id], RelateError> {
        self.relations.get(rel).ok_or(RelateError::Unknown(rel))?;
        Ok(relation::sources(self, rel.index(), id))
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

/// A type could not be named. Nothing was named.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NewTypeError {
    #[error(transparent)]
    Name(#[from] NameError),
    #[error("{0} is not a shape of this ecs")]
    UnknownShape(ShapeId),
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
