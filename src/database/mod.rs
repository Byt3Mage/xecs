mod dynamic;

pub use dynamic::{DynamicError, RowBuf};

use crate::{
    id::{
        Id,
        allocator::{IdsExhausted, NotAlive},
    },
    load::{Template, TemplateId},
    query::{
        GetError, Query,
        data::{QueryData, ReadOnlyData},
        filter::QueryFilter,
    },
    schema::{Def, InvalidValue, NameError, Schema, ShapeError, ShapeId, ShapeKind},
    storage::{
        Arity, Component, ComponentDef, ComponentId, FieldDef, RegisterError, RelMut, RelRef,
        RelateError, Relation, RelationDef, RelationDesc, RelationId, Reserved, RowStorage, SetDef,
        Storage, TableDef, TableId, TableRow, TableTicks, Tick, ValuesOf,
    },
    utils::IdVec,
};

/// A declaration failed. Nothing was declared.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeclareError {
    #[error(transparent)]
    Name(#[from] NameError),
    #[error(transparent)]
    Shape(#[from] ShapeError),
    #[error("{0} is not a structure, and a table's row is one")]
    RowNotStruct(ShapeId),
    #[error("the default is not a value of its shape: {0}")]
    InvalidDefault(InvalidValue),
    #[error(transparent)]
    Register(#[from] RegisterError),
}

/// A storage and the schema describing it.
///
/// Typed operations are forwarded to the storage as they are. Operations on
/// values given as bytes are checked against the schema's shapes; values
/// are read back leaf by leaf, so padding never reaches the caller.
pub struct Database {
    pub(crate) storage: Storage,
    pub(crate) schema: Schema,
    pub(crate) templates: IdVec<TemplateId, Template>,
    /// Components being removed, sorted.
    removing: Vec<ComponentId>,
}

impl AsRef<Storage> for Database {
    #[inline(always)]
    fn as_ref(&self) -> &Storage {
        &self.storage
    }
}

impl AsMut<Storage> for Database {
    #[inline(always)]
    fn as_mut(&mut self) -> &mut Storage {
        &mut self.storage
    }
}

impl Default for Database {
    fn default() -> Self {
        Self::new()
    }
}

impl Database {
    /// An empty database holding every static declaration.
    ///
    /// # Panics
    /// Panics if two static declarations claim one name.
    pub fn new() -> Self {
        Self {
            storage: Storage::new(),
            schema: Schema::new(),
            templates: IdVec::default(),
            removing: Vec::new(),
        }
    }

    #[inline]
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    #[inline]
    pub fn storage_mut(&mut self) -> &mut Storage {
        &mut self.storage
    }

    #[inline]
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    #[inline]
    pub fn schema_mut(&mut self) -> &mut Schema {
        &mut self.schema
    }

    /// Names `shape` `name`. Declaring a name again with the same shape does
    /// nothing.
    pub fn declare_type(&mut self, name: &str, shape: ShapeId) -> Result<(), DeclareError> {
        if !self.check_type(name, shape)? {
            self.schema.claim(name, &[], Def::Type(shape));
        }
        Ok(())
    }

    /// Whether `name` already names `shape`. Fails if `name` cannot name it.
    pub(crate) fn check_type(&self, name: &str, shape: ShapeId) -> Result<bool, DeclareError> {
        self.schema.layout(shape)?;
        match self.schema.declared(name, &[])? {
            Some(Def::Type(s)) if s == shape => Ok(true),
            Some(by) => Err(taken(name, by)),
            None => Ok(false),
        }
    }

    /// Declares the component `name`, also found by `aliases`, whose values
    /// are laid out as `shape`, with the default value `default`, if any.
    /// Declaring it again exactly as before returns the same id.
    pub fn declare_component(
        &mut self,
        name: &str,
        aliases: &[&str],
        shape: ShapeId,
        default: Option<&[u8]>,
    ) -> Result<ComponentId, DeclareError> {
        self.schema.layout(shape)?;
        let default = self.canonical(shape, default)?;
        match self.check_component(name, aliases, shape, default.as_deref())? {
            Some(c) => Ok(c),
            None => self.add_component(name, aliases, shape, default.as_deref()),
        }
    }

    /// The component declared exactly as given, or `None` if its names are
    /// free. `shape` is one of the schema's, and `default` is canonical.
    pub(crate) fn check_component(
        &self,
        name: &str,
        aliases: &[&str],
        shape: ShapeId,
        default: Option<&[u8]>,
    ) -> Result<Option<ComponentId>, DeclareError> {
        match self.schema.declared(name, aliases)? {
            Some(Def::Component(c))
                if (self.schema.component_shape(c) == Some(shape))
                    && (self.schema.component_default(c) == default) =>
            {
                Ok(Some(c))
            }
            Some(by) => Err(taken(name, by)),
            None => Ok(None),
        }
    }

    /// Registers the component `name`, whose names `check_component` found
    /// free.
    pub(crate) fn add_component(
        &mut self,
        name: &str,
        aliases: &[&str],
        shape: ShapeId,
        default: Option<&[u8]>,
    ) -> Result<ComponentId, DeclareError> {
        let layout = self.schema.layout(shape)?;
        let c = self.storage.register_component(ComponentDef::new(layout))?;
        self.schema.claim(name, aliases, Def::Component(c));
        self.schema.set_component(c, name, shape, default);
        Ok(c)
    }

    /// Declares the relation `name`, also found by `aliases`, with the
    /// constraints `desc`, whose edges each carry a value laid out as
    /// `payload`, with the default payload `default`, if any. Declaring it
    /// again exactly as before returns the same id.
    pub fn declare_relation(
        &mut self,
        name: &str,
        aliases: &[&str],
        desc: RelationDesc,
        payload: ShapeId,
        default: Option<&[u8]>,
    ) -> Result<RelationId, DeclareError> {
        self.schema.layout(payload)?;
        let default = self.canonical(payload, default)?;
        match self.check_relation(name, aliases, desc, payload, default.as_deref())? {
            Some(r) => Ok(r),
            None => self.add_relation(name, aliases, desc, payload, default.as_deref()),
        }
    }

    /// The relation declared exactly as given, or `None` if its names are
    /// free and it can be registered. `payload` is one of the schema's, and
    /// `default` is canonical.
    pub(crate) fn check_relation(
        &self,
        name: &str,
        aliases: &[&str],
        desc: RelationDesc,
        payload: ShapeId,
        default: Option<&[u8]>,
    ) -> Result<Option<RelationId>, DeclareError> {
        let def = RelationDef {
            desc,
            payload: self.schema.layout(payload)?,
        };
        match self.schema.declared(name, aliases)? {
            Some(Def::Relation(r))
                if (self.storage.relation_def(r) == Some(def))
                    && (self.schema.relation_payload(r) == Some(payload))
                    && (self.schema.relation_default(r) == default) =>
            {
                Ok(Some(r))
            }
            Some(by) => Err(taken(name, by)),
            None if !def.is_valid() => Err(RegisterError::EdgeTooLarge.into()),
            None => Ok(None),
        }
    }

    /// Registers the relation `name`, which `check_relation` found free.
    pub(crate) fn add_relation(
        &mut self,
        name: &str,
        aliases: &[&str],
        desc: RelationDesc,
        payload: ShapeId,
        default: Option<&[u8]>,
    ) -> Result<RelationId, DeclareError> {
        let def = RelationDef {
            desc,
            payload: self.schema.layout(payload)?,
        };
        let edge = self.schema.edge_shape(payload)?;
        let component = match desc.targets {
            Arity::One => edge,
            Arity::Many => self.schema.shape_of::<()>(),
        };
        debug_assert_eq!(
            self.schema.layout(edge),
            Ok(def.edge().layout),
            "an edge's shape lays it out as storage does"
        );

        let r = self.storage.register_relation(def)?;
        let c = self
            .storage
            .relation_component(r)
            .expect("a registered relation has a component");
        self.schema.claim(name, aliases, Def::Relation(r));
        self.schema.set_relation(r, name, payload, edge, default);
        self.schema.set_component(c, name, component, None);
        Ok(r)
    }

    /// Declares the table `name`, also found by `aliases`, whose rows are
    /// laid out as `row`, a structure with one column per field, stored as
    /// `storage` says, with the default row `default`, if any. Declaring it
    /// again exactly as before returns the same id.
    pub fn declare_table(
        &mut self,
        name: &str,
        aliases: &[&str],
        row: ShapeId,
        storage: RowStorage,
        default: Option<&[u8]>,
    ) -> Result<TableId, DeclareError> {
        self.schema.layout(row)?;
        let default = self.canonical(row, default)?;
        match self.check_table(name, aliases, row, storage, default.as_deref())? {
            Some(t) => Ok(t),
            None => self.add_table(name, aliases, row, storage, default.as_deref()),
        }
    }

    /// The fields of `row`, as storage lays them out, if it is a structure.
    fn table_fields(&self, row: ShapeId) -> Result<Vec<FieldDef>, DeclareError> {
        let shape = self
            .schema
            .shape(row)
            .ok_or(ShapeError::UnknownShape(row))?;
        let ShapeKind::Struct(fields) = shape.kind() else {
            return Err(DeclareError::RowNotStruct(row));
        };
        Ok(fields
            .iter()
            .map(|f| FieldDef::new(f.offset(), f.shape().layout()))
            .collect())
    }

    /// The table declared exactly as given, or `None` if its names are free
    /// and it can be registered. `row` is one of the schema's, and `default`
    /// is canonical.
    pub(crate) fn check_table(
        &self,
        name: &str,
        aliases: &[&str],
        row: ShapeId,
        storage: RowStorage,
        default: Option<&[u8]>,
    ) -> Result<Option<TableId>, DeclareError> {
        let fields = self.table_fields(row)?;
        let def = TableDef {
            row: self.schema.layout(row)?,
            fields: &fields,
            storage,
        };
        match self.schema.declared(name, aliases)? {
            Some(Def::Table(t))
                if (self.schema.table_row(t) == Some(row))
                    && (self.storage.table_def(t).map(|d| d.storage) == Some(storage))
                    && (self.schema.table_default(t) == default) =>
            {
                Ok(Some(t))
            }
            Some(by) => Err(taken(name, by)),
            None => {
                def.check().map_err(RegisterError::from)?;
                Ok(None)
            }
        }
    }

    /// Registers the table `name`, which `check_table` found free.
    pub(crate) fn add_table(
        &mut self,
        name: &str,
        aliases: &[&str],
        row: ShapeId,
        storage: RowStorage,
        default: Option<&[u8]>,
    ) -> Result<TableId, DeclareError> {
        let fields = self.table_fields(row)?;
        let def = TableDef {
            row: self.schema.layout(row)?,
            fields: &fields,
            storage,
        };
        let t = self.storage.register_table(def)?;
        self.schema.claim(name, aliases, Def::Table(t));
        self.schema.set_table(t, name, row, default);
        Ok(t)
    }

    /// `default`, if given, checked to be a valid value of `shape` and
    /// with every byte outside its leaves zeroed. `shape` is one of the
    /// schema's.
    fn canonical(
        &self,
        shape: ShapeId,
        default: Option<&[u8]>,
    ) -> Result<Option<Vec<u8>>, DeclareError> {
        default
            .map(|bytes| self.schema.canonical(shape, bytes))
            .transpose()
            .map_err(DeclareError::InvalidDefault)
    }
}

/// The typed operations of [`Storage`], forwarded.
impl Database {
    /// As [`Storage::insert_empty`].
    #[inline(always)]
    pub fn insert_empty(&mut self) -> Result<Id, IdsExhausted> {
        self.storage.insert_empty()
    }

    /// As [`Storage::tick`].
    #[inline(always)]
    pub fn tick(&self) -> Tick {
        self.storage.tick()
    }

    /// As [`Storage::advance_tick`].
    #[inline(always)]
    pub fn advance_tick(&mut self) -> Tick {
        self.storage.advance_tick()
    }

    /// As [`Storage::reserve`].
    #[inline(always)]
    pub fn reserve<const N: usize>(&mut self) -> Result<Reserved<'_, N>, IdsExhausted> {
        self.storage.reserve::<N>()
    }

    /// As [`Storage::insert`].
    #[inline(always)]
    pub fn insert<S: SetDef>(&mut self, values: ValuesOf<S>) -> Result<Id, IdsExhausted> {
        self.storage.insert::<S>(values)
    }

    /// As [`Storage::insert_n`].
    #[inline(always)]
    pub fn insert_n<const N: usize, S: SetDef>(
        &mut self,
        f: impl FnMut(usize, Id) -> ValuesOf<S>,
    ) -> Result<[Id; N], IdsExhausted> {
        self.storage.insert_n::<N, S>(f)
    }

    /// As [`Storage::insert_many`].
    #[inline(always)]
    pub fn insert_many<S: SetDef>(
        &mut self,
        ids: &mut [Id],
        f: impl FnMut(usize, Id) -> ValuesOf<S>,
    ) -> Result<(), IdsExhausted> {
        self.storage.insert_many::<S>(ids, f)
    }

    /// As [`Storage::write`].
    #[inline(always)]
    pub fn write<S: SetDef>(&mut self, id: Id, values: ValuesOf<S>) -> Result<(), NotAlive> {
        self.storage.write::<S>(id, values)
    }

    /// As [`Storage::remove`].
    #[inline(always)]
    pub fn remove<S: SetDef>(&mut self, id: Id) -> Result<(), NotAlive> {
        self.storage.remove::<S>(id)
    }

    /// As [`Storage::has`].
    #[inline(always)]
    pub fn has<C: Component>(&self, id: Id) -> Result<bool, NotAlive> {
        self.storage.has::<C>(id)
    }

    /// As [`Storage::delete`].
    #[inline(always)]
    pub fn delete(&mut self, id: Id) -> Result<(), NotAlive> {
        self.storage.delete(id)
    }

    /// As [`Storage::relate`].
    #[inline(always)]
    pub fn relate<R: Relation>(&mut self, src: Id, tgt: Id) -> Result<(), RelateError>
    where
        R::Payload: Default,
    {
        self.storage.relate::<R>(src, tgt)
    }

    /// As [`Storage::relate_with`].
    #[inline(always)]
    pub fn relate_with<R: Relation>(
        &mut self,
        src: Id,
        tgt: Id,
        payload: R::Payload,
    ) -> Result<(), RelateError> {
        self.storage.relate_with::<R>(src, tgt, payload)
    }

    /// As [`Storage::unrelate`].
    #[inline(always)]
    pub fn unrelate<R: Relation>(&mut self, src: Id, tgt: Id) -> Result<bool, NotAlive> {
        self.storage.unrelate::<R>(src, tgt)
    }

    /// As [`Storage::relation`].
    #[inline(always)]
    pub fn relation<R: Relation>(&self) -> RelRef<'_, R> {
        self.storage.relation::<R>()
    }

    /// As [`Storage::relation_mut`].
    #[inline(always)]
    pub fn relation_mut<R: Relation>(&mut self) -> RelMut<'_, R> {
        self.storage.relation_mut::<R>()
    }

    /// As [`Storage::put`].
    #[inline(always)]
    pub fn put<T: TableRow>(&mut self, id: Id, row: T) -> Result<(), NotAlive> {
        self.storage.put(id, row)
    }

    /// As [`Storage::row`].
    #[inline(always)]
    pub fn row<T: TableRow>(&self, id: Id) -> Option<T> {
        self.storage.row::<T>(id)
    }

    /// As [`Storage::evict`].
    #[inline(always)]
    pub fn evict<T: TableRow>(&mut self, id: Id) -> bool {
        self.storage.evict::<T>(id)
    }

    /// As [`Storage::table`].
    #[inline(always)]
    pub fn table<T: TableRow>(&self) -> T::Ref<'_> {
        self.storage.table::<T>()
    }

    /// As [`Storage::table_ticks`].
    #[inline(always)]
    pub fn table_ticks<T: TableRow>(&self) -> TableTicks<'_> {
        self.storage.table_ticks::<T>()
    }

    /// As [`Storage::relation_written`].
    #[inline(always)]
    pub fn relation_written<R: Relation>(&self) -> Tick {
        self.storage.relation_written::<R>()
    }

    /// As [`Storage::table_mut`].
    #[inline(always)]
    pub fn table_mut<T: TableRow>(&mut self) -> T::Mut<'_> {
        self.storage.table_mut::<T>()
    }

    /// As [`Storage::get`].
    #[inline(always)]
    pub fn get<D: ReadOnlyData>(&self, id: Id) -> Result<D::Value<'_>, GetError> {
        self.storage.get::<D>(id)
    }

    /// As [`Storage::get_mut`].
    #[inline(always)]
    pub fn get_mut<D: QueryData>(&mut self, id: Id) -> Result<D::Value<'_>, GetError> {
        self.storage.get_mut::<D>(id)
    }

    /// As [`Storage::query`].
    #[inline(always)]
    pub fn query<D: QueryData>(&self) -> Query<D> {
        self.storage.query::<D>()
    }

    /// As [`Storage::query_filtered`].
    #[inline(always)]
    pub fn query_filtered<D: QueryData, F: QueryFilter>(&self) -> Query<D, F> {
        self.storage.query_filtered::<D, F>()
    }

    /// As [`Storage::is_alive`].
    #[inline(always)]
    pub fn is_alive(&self, id: Id) -> bool {
        self.storage.is_alive(id)
    }

    /// As [`Storage::live_count`].
    #[inline(always)]
    pub fn live_count(&self) -> u32 {
        self.storage.live_count()
    }

    /// As [`Storage::dead_count`].
    #[inline(always)]
    pub fn dead_count(&self) -> u32 {
        self.storage.dead_count()
    }
}

/// `name` is already `by`, declared otherwise.
#[inline]
fn taken(name: &str, by: Def) -> DeclareError {
    NameError::Taken {
        name: name.into(),
        by,
    }
    .into()
}
