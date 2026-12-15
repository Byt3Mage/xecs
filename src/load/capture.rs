use std::ptr::NonNull;

use ahash::AHashMap;

use crate::{
    database::Database,
    id::{
        Id,
        allocator::{EntryFlags, NotAlive},
    },
    load::{
        id_parts,
        migrate::for_each_id,
        plan::{ColumnAt, Group, ItemAt, Plan, PlanEdge, Row},
    },
    schema::{Schema, ShapeId, ShapeKind},
    storage::{ArchetypeId, ComponentId, RelationId, TableId},
};

/// Records could not be captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CaptureError {
    #[error(transparent)]
    NotAlive(#[from] NotAlive),
    #[error("{0} is given more than once")]
    Repeated(Id),
    #[error("{0} has no shape in the schema")]
    Component(ComponentId),
    #[error("{0} has no shape in the schema")]
    Relation(RelationId),
    #[error("{0} has no shape in the schema")]
    Table(TableId),
}

impl Database {
    /// A plan creating copies of the records `ids`: their components, their
    /// rows in every table, and their edges, in order. An `Id` among their
    /// values, or an edge's target, that is one of `ids` refers to that
    /// record's copy; any other is kept as it is.
    pub fn capture(&self, ids: &[Id]) -> Result<Plan, CaptureError> {
        let mut records: AHashMap<Id, u32> = AHashMap::with_capacity(ids.len());
        for (i, &id) in ids.iter().enumerate() {
            if records.insert(id, i as u32).is_some() {
                return Err(CaptureError::Repeated(id));
            }
        }

        let mut c = Capture {
            db: self,
            records: &records,
            plan: Plan::new(self.storage.storage_id(), ids.len() as u32),
        };
        c.plan.origins = ids.to_vec();
        c.components(ids)?;
        c.rows(ids)?;
        c.edges(ids)?;
        c.plan.refs.sort();
        Ok(c.plan)
    }
}

struct Capture<'a> {
    db: &'a Database,
    /// The record of each id captured.
    records: &'a AHashMap<Id, u32>,
    plan: Plan,
}

impl Capture<'_> {
    /// Copies each record's components, grouping records by archetype.
    fn components(&mut self, ids: &[Id]) -> Result<(), CaptureError> {
        let storage = &self.db.storage;
        let mut groups: AHashMap<ArchetypeId, u32> = AHashMap::new();
        for (r, &id) in ids.iter().enumerate() {
            let at = storage.ids.row(id)?;
            let g = match groups.get(&at.archetype) {
                Some(&g) => g,
                None => {
                    let g = self.group(at.archetype)?;
                    groups.insert(at.archetype, g);
                    g
                }
            };

            let group = &mut self.plan.groups[g as usize];
            let row = group.records.len() as u32;
            group.records.push(r as u32);
            let columns = group.columns.len();
            let archetype = &storage.archetypes[at.archetype];
            for column in 0..columns {
                let c = self.plan.groups[g as usize].columns[column].0;
                let shape = self
                    .db
                    .schema
                    .component_shape(c)
                    .expect("checked by `group`");
                let col = archetype.column_index(c).expect("the archetype stores it");
                // SAFETY: `at.row` is a live row of the archetype.
                let src = unsafe { archetype.column(col).row(at.row) };
                let bytes = &mut self.plan.groups[g as usize].columns[column].1;
                let value = copy_value(&self.db.schema, shape, src, bytes);

                let place = |offset| ColumnAt {
                    group: g,
                    column: column as u32,
                    row,
                    offset,
                };
                let refs = &mut self.plan.refs.columns;
                find_refs(
                    &self.db.schema,
                    shape,
                    value,
                    self.records,
                    &mut |offset, r| refs.push((place(offset), r)),
                );
            }
        }
        Ok(())
    }

    /// A new group for the records of `archetype`.
    fn group(&mut self, archetype: ArchetypeId) -> Result<u32, CaptureError> {
        let storage = &self.db.storage;
        let mut components = Vec::new();
        let mut columns = Vec::new();
        for &c in storage.archetypes[archetype].sig.iter() {
            let def = storage
                .component_def(c)
                .expect("the archetype's components exist");
            if def.is_managed() {
                continue;
            }
            let shape = self
                .db
                .schema
                .component_shape(c)
                .ok_or(CaptureError::Component(c))?;
            components.push(c);
            if self.db.schema.layout(shape).map(|l| l.size()) != Ok(0) {
                columns.push((c, Vec::new()));
            }
        }
        self.plan.groups.push(Group {
            components,
            records: Vec::new(),
            columns,
        });
        Ok((self.plan.groups.len() - 1) as u32)
    }

    /// Copies each record's row in every table.
    fn rows(&mut self, ids: &[Id]) -> Result<(), CaptureError> {
        let storage = &self.db.storage;
        for (r, &id) in ids.iter().enumerate() {
            if !storage.ids.flags(id)?.contains(EntryFlags::IN_TABLES) {
                continue;
            }
            for t in storage.tables.ids_from(0) {
                let Some(shape) = self.db.schema.table_row(t) else {
                    if storage.table_fields(t, id, |_, _| {}) == Ok(true) {
                        return Err(CaptureError::Table(t));
                    }
                    continue;
                };
                let row = self
                    .db
                    .schema
                    .shape(shape)
                    .expect("the schema holds table rows");
                let ShapeKind::Struct(fields) = row.kind() else {
                    unreachable!("a table's row is a structure");
                };

                let start = self.plan.row_bytes.len();
                self.plan.row_bytes.resize(start + row.size(), 0);
                let bytes = &mut self.plan.row_bytes[start..];
                let dst = bytes.as_mut_ptr();
                let held = storage.table_fields(t, id, |offset, value| {
                    let field = fields
                        .iter()
                        .find(|f| f.offset() == offset)
                        .expect("each field of a table is a field of its row");
                    // SAFETY: `value` points to `id`'s value of the field,
                    // whose shape is the field's, and it lies at `offset`
                    // within the row.
                    unsafe {
                        self.db.schema.copy_leaves(
                            field.shape().id(),
                            value.as_ptr(),
                            dst.add(offset),
                        )
                    };
                });
                if held != Ok(true) {
                    self.plan.row_bytes.truncate(start);
                    continue;
                }

                let item = self.plan.rows.len() as u32;
                self.plan.rows.push(Row {
                    table: t,
                    record: r as u32,
                    bytes: start..self.plan.row_bytes.len(),
                });
                let refs = &mut self.plan.refs.rows;
                let value = &self.plan.row_bytes[start..];
                find_refs(
                    &self.db.schema,
                    shape,
                    value,
                    self.records,
                    &mut |offset, r| refs.push((ItemAt { item, offset }, r)),
                );
            }
        }
        Ok(())
    }

    /// Copies each record's edges in every relation, in the order they were
    /// added.
    fn edges(&mut self, ids: &[Id]) -> Result<(), CaptureError> {
        let storage = &self.db.storage;
        for (r, &id) in ids.iter().enumerate() {
            if !storage.ids.flags(id)?.contains(EntryFlags::IN_RELATIONS) {
                continue;
            }
            for rel in storage.relations.ids_from(0) {
                let (first, len) = storage.edges_in(rel, id).expect("the relation exists");
                if len == 0 {
                    continue;
                }
                let payload = self
                    .db
                    .schema
                    .relation_payload(rel)
                    .ok_or(CaptureError::Relation(rel))?;
                let edge = storage
                    .relation_def(rel)
                    .expect("the relation exists")
                    .edge();

                for i in 0..len {
                    // SAFETY: the edges are `len` consecutive values of the
                    // relation's edge layout, each starting with its target.
                    let at = unsafe { first.add(i * edge.layout.size()) };
                    let target = unsafe { at.cast::<Id>().read_unaligned() };
                    let src = unsafe { at.add(edge.payload_offset) };

                    let item = self.plan.edges.len() as u32;
                    let start = self.plan.payload_bytes.len();
                    let value =
                        copy_value(&self.db.schema, payload, src, &mut self.plan.payload_bytes);
                    let refs = &mut self.plan.refs.payloads;
                    find_refs(
                        &self.db.schema,
                        payload,
                        value,
                        self.records,
                        &mut |offset, r| refs.push((ItemAt { item, offset }, r)),
                    );

                    if let Some(&t) = self.records.get(&target) {
                        let at = ItemAt { item, offset: 0 };
                        self.plan.refs.targets.push((at, t));
                    }
                    self.plan.edges.push(PlanEdge {
                        rel,
                        source: r as u32,
                        target,
                        payload: start..self.plan.payload_bytes.len(),
                    });
                }
            }
        }
        Ok(())
    }
}

/// Appends the value of `shape` at `src` to `bytes`, its leaves copied and
/// its other bytes zeroed. Returns the value appended.
fn copy_value<'b>(
    schema: &Schema,
    shape: ShapeId,
    src: NonNull<u8>,
    bytes: &'b mut Vec<u8>,
) -> &'b [u8] {
    let start = bytes.len();
    let size = schema
        .layout(shape)
        .expect("the schema holds its shapes")
        .size();
    bytes.resize(start + size, 0);
    // SAFETY: `src` points to a valid value of `shape`, and the bytes
    // appended hold one.
    unsafe { schema.copy_leaves(shape, src.as_ptr(), bytes.as_mut_ptr().add(start)) };
    &bytes[start..]
}

/// Calls `f` with the offset of each `Id` in `value`, a valid value of
/// `shape`, that refers to one of `records`, and its record.
fn find_refs(
    schema: &Schema,
    shape: ShapeId,
    value: &[u8],
    records: &AHashMap<Id, u32>,
    f: &mut impl FnMut(u32, u32),
) {
    let shape = schema.shape(shape).expect("the schema holds its shapes");
    for_each_id(shape, value, 0, &mut |offset| {
        let (index, version) = id_parts(&value[offset..]);
        let id = std::num::NonZeroU32::new(version).map(|v| Id::new(index, v));
        if let Some(&r) = id.and_then(|id| records.get(&id)) {
            f(offset as u32, r);
        }
    });
}
