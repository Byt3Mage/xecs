use crate::{
    database::Database,
    id::{
        Id,
        allocator::{IdsExhausted, NotAlive},
    },
    memory::TableData,
    schema::{InvalidValue, ShapeId, ShapeKind},
    storage::{
        ComponentId, RegisterError, RelateError, RelationId, RowSource, SetId, TableError, TableId,
        TableTicks, Tick,
    },
};

/// An operation on values given as bytes failed. Nothing was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DynamicError {
    #[error(transparent)]
    NotAlive(#[from] NotAlive),
    #[error(transparent)]
    IdsExhausted(#[from] IdsExhausted),
    #[error("{0} is not a component of this database")]
    UnknownComponent(ComponentId),
    #[error("{0} is not a relation of this database")]
    UnknownRelation(RelationId),
    #[error("{0} is not a table of this database")]
    UnknownTable(TableId),
    #[error("{0} is given more than once")]
    Repeated(ComponentId),
    #[error("{0} holds a relation's edges; only relating writes it")]
    Managed(ComponentId),
    #[error("the value of {component} is not valid: {invalid}")]
    InvalidComponent {
        component: ComponentId,
        invalid: InvalidValue,
    },
    #[error("the value is not valid: {0}")]
    Invalid(InvalidValue),
    #[error("the buffer holds {got} bytes, and a value is {exp}")]
    BufferSize { exp: usize, got: usize },
    #[error("the edge would close a cycle")]
    Cycle,
    #[error(transparent)]
    Register(#[from] RegisterError),
}

impl From<RelateError> for DynamicError {
    #[inline]
    fn from(e: RelateError) -> Self {
        match e {
            RelateError::NotAlive(e) => Self::NotAlive(e),
            RelateError::Unknown(r) => Self::UnknownRelation(r),
            RelateError::Cycle => Self::Cycle,
        }
    }
}

impl From<TableError> for DynamicError {
    #[inline]
    fn from(e: TableError) -> Self {
        match e {
            TableError::NotAlive(e) => Self::NotAlive(e),
            TableError::Unknown(t) => Self::UnknownTable(t),
        }
    }
}

/// Component values given as bytes, one per component, to write to one id
/// together. A tag's value is empty. Values are checked when the row is
/// written.
#[derive(Debug, Clone, Default)]
pub struct RowBuf {
    /// The components given, ascending.
    components: Vec<ComponentId>,
    /// Where each component's value lies in `bytes`: start and length,
    /// parallel to `components`.
    spans: Vec<(usize, usize)>,
    bytes: Vec<u8>,
}

impl RowBuf {
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Removes every value, keeping the allocations.
    #[inline]
    pub fn clear(&mut self) {
        self.components.clear();
        self.spans.clear();
        self.bytes.clear();
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.components.is_empty()
    }

    /// The components given, ascending.
    #[inline]
    pub fn components(&self) -> &[ComponentId] {
        &self.components
    }

    /// Gives `component` the value `value`.
    pub fn put(&mut self, component: ComponentId, value: &[u8]) -> Result<&mut Self, DynamicError> {
        let Err(at) = self.components.binary_search(&component) else {
            return Err(DynamicError::Repeated(component));
        };
        self.components.insert(at, component);
        self.spans.insert(at, (self.bytes.len(), value.len()));
        self.bytes.extend_from_slice(value);
        Ok(self)
    }

    /// Each component with its value, ascending.
    fn values(&self) -> impl Iterator<Item = (ComponentId, &[u8])> {
        self.components
            .iter()
            .zip(&self.spans)
            .map(|(&c, &(start, len))| (c, &self.bytes[start..(start + len)]))
    }
}

/// The values of a row that `Database::check_row` accepted: one valid value
/// per component of its set, ascending, which is the set's field order.
struct CheckedRow<'a>(&'a RowBuf);

// SAFETY: a checked row's non-empty values are those of the set's components
// with a column, in field order, each a valid value of its component's size.
unsafe impl RowSource for CheckedRow<'_> {
    #[inline]
    unsafe fn write(self, data: &mut TableData, writes: &[u32], row: u32) {
        let values = self.0.values().filter(|(_, value)| !value.is_empty());
        for (&col, (_, value)) in writes.iter().zip(values) {
            // SAFETY: the column stores this component, whose values are
            // `value.len()` bytes, and `row` is within capacity.
            unsafe {
                let dst = data.column(col).row(row).as_ptr();
                value.as_ptr().copy_to_nonoverlapping(dst, value.len());
            }
        }
    }
}

/// Operations on values given as bytes, each checked against the shape of
/// what it writes.
impl Database {
    /// Checks every value of `row` against its component's shape, and
    /// returns the set of its components, or `None` if it has none.
    fn check_row(&mut self, row: &RowBuf) -> Result<Option<SetId>, DynamicError> {
        for (c, value) in row.values() {
            let def = self
                .storage
                .component_def(c)
                .ok_or(DynamicError::UnknownComponent(c))?;
            if def.is_managed() {
                return Err(DynamicError::Managed(c));
            }
            let shape = self
                .schema
                .component_shape(c)
                .ok_or(DynamicError::UnknownComponent(c))?;
            self.schema.validate(shape, value).map_err(|invalid| {
                DynamicError::InvalidComponent {
                    component: c,
                    invalid,
                }
            })?;
        }

        if row.is_empty() {
            return Ok(None);
        }
        Ok(Some(self.storage.register_set(row.components())?))
    }

    /// The size of a value of `shape`, checked to be `len`, the size of the
    /// buffer it is read into.
    fn check_buffer(&self, shape: ShapeId, len: usize) -> Result<(), DynamicError> {
        let exp = self
            .schema
            .shape(shape)
            .expect("the schema holds the shapes of its definitions")
            .size();
        if exp == len {
            Ok(())
        } else {
            Err(DynamicError::BufferSize { exp, got: len })
        }
    }

    /// Creates an [Id] holding the values of `row`.
    pub fn insert_row(&mut self, row: &RowBuf) -> Result<Id, DynamicError> {
        let Some(set) = self.check_row(row)? else {
            return Ok(self.storage.insert_empty()?);
        };
        // SAFETY: `set` is the set of `row`'s components, whose values were
        // checked.
        Ok(unsafe { self.storage.create(set, CheckedRow(row)) }?)
    }

    /// Writes the values of `row` to `id`, adding the components `id` lacks.
    pub fn write_row(&mut self, id: Id, row: &RowBuf) -> Result<(), DynamicError> {
        let r = self.storage.ids.row(id)?;
        if let Some(set) = self.check_row(row)? {
            // SAFETY: `r` is live, and `set` is the set of `row`'s
            // components, whose values were checked.
            unsafe { self.storage.write_at(r, set, CheckedRow(row)) };
        }
        Ok(())
    }

    /// Removes `id`'s `components`, ignoring any it lacks.
    pub fn remove_components(
        &mut self,
        id: Id,
        components: &[ComponentId],
    ) -> Result<(), DynamicError> {
        let r = self.storage.ids.row(id)?;
        if components.is_empty() {
            return Ok(());
        }

        let Self {
            storage, removing, ..
        } = self;
        removing.clear();
        removing.extend_from_slice(components);
        removing.sort_unstable();

        for (i, &c) in removing.iter().enumerate() {
            if removing[..i].last() == Some(&c) {
                return Err(DynamicError::Repeated(c));
            }
            let def = storage
                .component_def(c)
                .ok_or(DynamicError::UnknownComponent(c))?;
            if def.is_managed() {
                return Err(DynamicError::Managed(c));
            }
        }

        let set = storage.register_set(removing)?;
        storage.remove_at(r, set);
        Ok(())
    }

    /// Copies `id`'s value of the component `c` into `out`, writing only the
    /// bytes its leaves cover; other bytes of `out` are left as they are.
    /// Returns whether `id` holds `c`.
    pub fn read_component(
        &self,
        id: Id,
        c: ComponentId,
        out: &mut [u8],
    ) -> Result<bool, DynamicError> {
        let shape = self
            .schema
            .component_shape(c)
            .ok_or(DynamicError::UnknownComponent(c))?;
        self.check_buffer(shape, out.len())?;

        if !self.storage.has_component(c, id)? {
            return Ok(false);
        }
        if let Some(value) = self.storage.component_ptr(c, id) {
            // SAFETY: `value` points to `id`'s value of `c`, whose shape is
            // `shape`, and `out` holds one.
            unsafe {
                self.schema
                    .copy_leaves(shape, value.as_ptr(), out.as_mut_ptr())
            };
        }
        Ok(true)
    }

    /// As [`Storage::has_component`](crate::Storage::has_component).
    #[inline]
    pub fn has_component(&self, c: ComponentId, id: Id) -> Result<bool, NotAlive> {
        self.storage.has_component(c, id)
    }

    /// Relates `src` to `tgt` in `rel`, with the payload `payload`, as
    /// [`Storage::relate`](crate::Storage::relate) does.
    pub fn relate_in(
        &mut self,
        rel: RelationId,
        src: Id,
        tgt: Id,
        payload: &[u8],
    ) -> Result<(), DynamicError> {
        let shape = self
            .schema
            .relation_payload(rel)
            .ok_or(DynamicError::UnknownRelation(rel))?;
        self.schema
            .validate(shape, payload)
            .map_err(DynamicError::Invalid)?;
        // SAFETY: `payload` is a valid value of `rel`'s payload.
        Ok(unsafe { self.storage.relate_raw(rel, src, tgt, payload.as_ptr()) }?)
    }

    /// As [`Storage::unrelate_in`](crate::Storage::unrelate_in).
    #[inline]
    pub fn unrelate_in(&mut self, rel: RelationId, src: Id, tgt: Id) -> Result<bool, RelateError> {
        self.storage.unrelate_in(rel, src, tgt)
    }

    /// Copies `id`'s edges in `rel`, in the order they were added, into
    /// `out`, replacing what it held: values of the relation's edge shape,
    /// one after another, with every byte outside their leaves zeroed.
    /// Returns how many edges were copied.
    pub fn read_edges(
        &self,
        rel: RelationId,
        id: Id,
        out: &mut Vec<u8>,
    ) -> Result<usize, DynamicError> {
        let edge = self
            .schema
            .relation_edge(rel)
            .ok_or(DynamicError::UnknownRelation(rel))?;
        let size = self
            .schema
            .shape(edge)
            .expect("the schema holds the shapes of its definitions")
            .size();
        let (first, len) = self.storage.edges_in(rel, id)?;

        out.clear();
        out.resize(len * size, 0);
        for i in 0..len {
            let at = i * size;
            // SAFETY: the edges are `len` consecutive values of the edge
            // shape, and `out` holds as many.
            unsafe {
                self.schema
                    .copy_leaves(edge, first.add(at).as_ptr(), out.as_mut_ptr().add(at))
            };
        }
        Ok(len)
    }

    /// As [`Storage::sources_in`](crate::Storage::sources_in).
    #[inline]
    pub fn sources_in(&self, rel: RelationId, id: Id) -> Result<&[Id], RelateError> {
        self.storage.sources_in(rel, id)
    }

    /// Puts `row` into `id`'s row of `table`, replacing any row `id` has
    /// there.
    pub fn put_in(&mut self, table: TableId, id: Id, row: &[u8]) -> Result<(), DynamicError> {
        let shape = self
            .schema
            .table_row(table)
            .ok_or(DynamicError::UnknownTable(table))?;
        self.schema
            .validate(shape, row)
            .map_err(DynamicError::Invalid)?;
        // SAFETY: `row` is a valid row of `table`.
        Ok(unsafe { self.storage.put_raw(table, id, row.as_ptr()) }?)
    }

    /// Copies `id`'s row of `table` into `out`, writing only the bytes its
    /// leaves cover; other bytes of `out` are left as they are. Returns
    /// whether `table` holds a row for `id`.
    pub fn read_row(&self, table: TableId, id: Id, out: &mut [u8]) -> Result<bool, DynamicError> {
        let row = self
            .schema
            .table_row(table)
            .ok_or(DynamicError::UnknownTable(table))?;
        self.check_buffer(row, out.len())?;
        let shape = self.schema.shape(row).expect("the schema holds table rows");
        let ShapeKind::Struct(fields) = shape.kind() else {
            unreachable!("a table's row is a structure");
        };

        let dst = out.as_mut_ptr();
        Ok(self.storage.table_fields(table, id, |offset, value| {
            let field = fields
                .iter()
                .find(|f| f.offset() == offset)
                .expect("each field of a table is a field of its row");
            // SAFETY: `value` points to `id`'s value of the field, whose
            // shape is the field's, and it lies at `offset` within `out`.
            unsafe {
                self.schema
                    .copy_leaves(field.shape().id(), value.as_ptr(), dst.add(offset))
            };
        })?)
    }

    /// As [`Storage::evict_in`](crate::Storage::evict_in).
    #[inline]
    pub fn evict_in(&mut self, table: TableId, id: Id) -> Result<bool, TableError> {
        self.storage.evict_in(table, id)
    }

    /// As [`Storage::table_ticks_in`](crate::Storage::table_ticks_in).
    #[inline]
    pub fn table_ticks_in(&self, table: TableId) -> Result<TableTicks<'_>, TableError> {
        self.storage.table_ticks_in(table)
    }

    /// As [`Storage::relation_written_in`](crate::Storage::relation_written_in).
    #[inline]
    pub fn relation_written_in(&self, rel: RelationId) -> Result<Tick, RelateError> {
        self.storage.relation_written_in(rel)
    }
}
