//! The saved form of a plan, little-endian whatever the host:
//!
//! - `XECS`, then the format version, a `u32`.
//! - Strings: a count, then each as a length and UTF-8 bytes.
//! - Shapes, each after the shapes it holds: a kind byte, size and
//!   alignment as `u64`s, then the kind's parts, with names and aliases as
//!   string indices and children as shape indices.
//! - Definitions: a kind byte, a name, a shape, and a relation's
//!   constraints or a table's storage.
//! - Records: a count, then the id each was captured from, if any.
//! - Groups: each with its components, as definitions, its records, then
//!   one column per component with a size, each value laid out as its
//!   shape says.
//! - Table rows, then edges, each with its definition, its record, and its
//!   value.
//!
//! An `Id` is its index, then its version, as `u32`s. One referring to a
//! saved record has version 0 and the record as its index.

use ahash::AHashMap;

use crate::{
    database::Database,
    id::Id,
    load::{
        plan::{ColumnAt, ItemAt, Plan, take},
        restore::DefKind,
    },
    schema::{Fields, Schema, ShapeId, ShapeKind, ShapeRef},
    storage::{
        Arity, ComponentId, Cycles, OnDelete, RelationDesc, RelationId, RowStorage, TableId,
    },
};

pub(crate) const MAGIC: [u8; 4] = *b"XECS";
pub(crate) const VERSION: u32 = 1;

/// Shape kinds, as saved.
pub(crate) const LEAF: u8 = 0;
pub(crate) const STR: u8 = 1;
pub(crate) const ARRAY: u8 = 2;
pub(crate) const STRUCT: u8 = 3;
pub(crate) const UNION: u8 = 4;

/// A plan could not be saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SaveError {
    #[error("the plan belongs to another database")]
    StorageMismatch,
}

/// Little-endian output.
#[derive(Default)]
struct Writer {
    out: Vec<u8>,
}

impl Writer {
    fn u8(&mut self, n: u8) {
        self.out.push(n);
    }

    fn u32(&mut self, n: u32) {
        self.out.extend_from_slice(&n.to_le_bytes());
    }

    fn u64(&mut self, n: u64) {
        self.out.extend_from_slice(&n.to_le_bytes());
    }

    fn len(&mut self, n: usize) {
        self.u32(u32::try_from(n).expect("saved counts fit in a u32"));
    }

    fn id(&mut self, id: Id) {
        self.u32(id.index);
        self.u32(id.version.get());
    }

    /// A reference to the saved record `record`.
    fn record(&mut self, record: u32) {
        self.u32(record);
        self.u32(0);
    }

    /// Appends `values`, values of `shape` laid out in host order, as
    /// little-endian bytes. Returns where they start.
    #[cfg_attr(target_endian = "little", allow(unused_variables))]
    fn value(&mut self, shape: ShapeRef<'_>, values: &[u8]) -> usize {
        let start = self.out.len();
        self.out.extend_from_slice(values);
        #[cfg(target_endian = "big")]
        if shape.size() > 0 {
            for value in self.out[start..].chunks_exact_mut(shape.size()) {
                crate::load::migrate::swap(shape, value, false);
            }
        }
        start
    }

    /// Overwrites the `Id` at `at` with a reference to the record `record`.
    fn patch(&mut self, at: usize, record: u32) {
        self.out[at..(at + 4)].copy_from_slice(&record.to_le_bytes());
        self.out[(at + 4)..(at + 8)].copy_from_slice(&0u32.to_le_bytes());
    }
}

/// A definition a plan uses, as saved.
struct SavedDef<'a> {
    kind: DefKind,
    name: &'a str,
    shape: ShapeId,
    desc: Option<RelationDesc>,
    storage: Option<RowStorage>,
}

/// The definitions, shapes, and strings a plan uses, each numbered in the
/// order first used.
struct Used<'a> {
    schema: &'a Schema,
    strings: Vec<&'a str>,
    string_index: AHashMap<&'a str, u32>,
    shapes: Vec<ShapeRef<'a>>,
    shape_index: AHashMap<ShapeId, u32>,
    defs: Vec<SavedDef<'a>>,
    components: AHashMap<ComponentId, u32>,
    relations: AHashMap<RelationId, u32>,
    tables: AHashMap<TableId, u32>,
}

impl<'a> Used<'a> {
    fn new(schema: &'a Schema) -> Self {
        Self {
            schema,
            strings: Vec::new(),
            string_index: AHashMap::new(),
            shapes: Vec::new(),
            shape_index: AHashMap::new(),
            defs: Vec::new(),
            components: AHashMap::new(),
            relations: AHashMap::new(),
            tables: AHashMap::new(),
        }
    }

    fn string(&mut self, s: &'a str) -> u32 {
        if let Some(&i) = self.string_index.get(s) {
            return i;
        }
        let i = self.strings.len() as u32;
        self.strings.push(s);
        self.string_index.insert(s, i);
        i
    }

    /// The index of `shape`, numbering the shapes it holds first.
    fn shape(&mut self, shape: ShapeId) -> u32 {
        if let Some(&i) = self.shape_index.get(&shape) {
            return i;
        }
        let s = self
            .schema
            .shape(shape)
            .expect("the schema holds its shapes");
        match s.kind() {
            ShapeKind::Leaf(_) | ShapeKind::Str(_) => {}
            ShapeKind::Array(elem, _) => {
                self.shape(elem.id());
            }
            ShapeKind::Struct(fields) => {
                self.field_names(fields);
            }
            ShapeKind::Union(_, variants) => {
                for v in variants.iter() {
                    self.string(v.name());
                    for a in v.aliases() {
                        self.string(a);
                    }
                    self.field_names(v.fields());
                }
            }
        }
        let i = self.shapes.len() as u32;
        self.shapes.push(s);
        self.shape_index.insert(shape, i);
        i
    }

    /// Numbers the names and aliases of `fields`, and their shapes.
    fn field_names(&mut self, fields: Fields<'a>) {
        for f in fields.iter() {
            self.string(f.name());
            for a in f.aliases() {
                self.string(a);
            }
            self.shape(f.shape().id());
        }
    }

    fn def(&mut self, def: SavedDef<'a>) -> u32 {
        self.string(def.name);
        self.shape(def.shape);
        self.defs.push(def);
        (self.defs.len() - 1) as u32
    }

    fn component(&mut self, c: ComponentId) -> u32 {
        if let Some(&i) = self.components.get(&c) {
            return i;
        }
        let schema = self.schema;
        let i = self.def(SavedDef {
            kind: DefKind::Component,
            name: schema
                .component_name(c)
                .expect("a plan's components are described"),
            shape: schema
                .component_shape(c)
                .expect("a plan's components are described"),
            desc: None,
            storage: None,
        });
        self.components.insert(c, i);
        i
    }

    fn relation(&mut self, r: RelationId, desc: RelationDesc) -> u32 {
        if let Some(&i) = self.relations.get(&r) {
            return i;
        }
        let schema = self.schema;
        let i = self.def(SavedDef {
            kind: DefKind::Relation,
            name: schema
                .relation_name(r)
                .expect("a plan's relations are described"),
            shape: schema
                .relation_payload(r)
                .expect("a plan's relations are described"),
            desc: Some(desc),
            storage: None,
        });
        self.relations.insert(r, i);
        i
    }

    fn table(&mut self, t: TableId, storage: RowStorage) -> u32 {
        if let Some(&i) = self.tables.get(&t) {
            return i;
        }
        let schema = self.schema;
        let i = self.def(SavedDef {
            kind: DefKind::Table,
            name: schema.table_name(t).expect("a plan's tables are described"),
            shape: schema.table_row(t).expect("a plan's tables are described"),
            desc: None,
            storage: Some(storage),
        });
        self.tables.insert(t, i);
        i
    }

    /// Writes the strings, shapes, and definitions.
    fn write(&self, w: &mut Writer) {
        w.len(self.strings.len());
        for s in &self.strings {
            w.len(s.len());
            w.out.extend_from_slice(s.as_bytes());
        }

        w.len(self.shapes.len());
        for s in &self.shapes {
            let kind = s.kind();
            w.u8(match kind {
                ShapeKind::Leaf(_) => LEAF,
                ShapeKind::Str(_) => STR,
                ShapeKind::Array(..) => ARRAY,
                ShapeKind::Struct(_) => STRUCT,
                ShapeKind::Union(..) => UNION,
            });
            w.u64(s.size() as u64);
            w.u64(s.align() as u64);
            match kind {
                ShapeKind::Leaf(leaf) => w.u8(leaf.code()),
                ShapeKind::Str(_) => {}
                ShapeKind::Array(elem, len) => {
                    w.u32(self.shape_index[&elem.id()]);
                    w.u64(len as u64);
                }
                ShapeKind::Struct(fields) => self.write_fields(w, fields),
                ShapeKind::Union(tag, variants) => {
                    w.u8(tag.size() as u8);
                    w.len(variants.len());
                    for v in variants.iter() {
                        w.u32(self.string_index[v.name()]);
                        w.len(v.aliases().len());
                        v.aliases().for_each(|a| w.u32(self.string_index[a]));
                        w.u64(v.value());
                        self.write_fields(w, v.fields());
                    }
                }
            }
        }

        w.len(self.defs.len());
        for d in &self.defs {
            w.u8(d.kind as u8);
            w.u32(self.string_index[d.name]);
            w.u32(self.shape_index[&d.shape]);
            if let Some(desc) = d.desc {
                w.u8(match desc.targets {
                    Arity::One => 0,
                    Arity::Many => 1,
                });
                w.u8(match desc.sources {
                    Arity::One => 0,
                    Arity::Many => 1,
                });
                w.u8(match desc.cycles {
                    Cycles::Allowed => 0,
                    Cycles::Forbidden => 1,
                });
                w.u8(match desc.on_target_delete {
                    OnDelete::Remove => 0,
                    OnDelete::Delete => 1,
                });
            }
            if let Some(storage) = d.storage {
                w.u8(match storage {
                    RowStorage::Columns => 0,
                    RowStorage::Rows => 1,
                });
            }
        }
    }

    fn write_fields(&self, w: &mut Writer, fields: Fields<'_>) {
        w.len(fields.len());
        for f in fields.iter() {
            w.u32(self.string_index[f.name()]);
            w.len(f.aliases().len());
            f.aliases().for_each(|a| w.u32(self.string_index[a]));
            w.u64(f.offset() as u64);
            w.u32(self.shape_index[&f.shape().id()]);
        }
    }
}

impl Database {
    /// The records of `plan`, which this database made, as bytes that
    /// [`load`](Database::load) reads back in any process, with the
    /// definitions they use and their shapes. An `Id` among the values, or
    /// an edge's target, referring to a record of the plan is saved as a
    /// reference to that record; any other is saved as it is.
    pub fn save(&self, plan: &Plan) -> Result<Vec<u8>, SaveError> {
        if plan.storage != self.storage.storage_id() {
            return Err(SaveError::StorageMismatch);
        }

        let mut used = Used::new(&self.schema);
        let groups: Vec<Vec<u32>> = plan
            .groups
            .iter()
            .map(|g| g.components.iter().map(|&c| used.component(c)).collect())
            .collect();
        let rows: Vec<u32> = plan
            .rows
            .iter()
            .map(|row| {
                let storage = self
                    .storage
                    .table_def(row.table)
                    .expect("the table exists")
                    .storage;
                used.table(row.table, storage)
            })
            .collect();
        let edges: Vec<u32> = plan
            .edges
            .iter()
            .map(|e| {
                let desc = self
                    .storage
                    .relation_def(e.rel)
                    .expect("the relation exists")
                    .desc;
                used.relation(e.rel, desc)
            })
            .collect();

        let mut w = Writer::default();
        w.out.extend_from_slice(&MAGIC);
        w.u32(VERSION);
        used.write(&mut w);

        w.u32(plan.records);
        w.len(plan.origins.len());
        plan.origins.iter().for_each(|&id| w.id(id));

        w.len(plan.groups.len());
        let mut refs = plan.refs.columns.iter().peekable();
        for (g, (group, defs)) in plan.groups.iter().zip(&groups).enumerate() {
            w.len(defs.len());
            defs.iter().for_each(|&d| w.u32(d));
            w.len(group.records.len());
            group.records.iter().for_each(|&r| w.u32(r));

            for (column, (c, bytes)) in group.columns.iter().enumerate() {
                let shape = self.shape_of(self.schema.component_shape(*c));
                let start = w.value(shape, bytes);
                let here = |at: &ColumnAt| (at.group, at.column) == (g as u32, column as u32);
                while let Some((at, r)) = refs.next_if(|(at, _)| here(at)) {
                    let row = (at.row as usize) * shape.size();
                    w.patch(start + row + (at.offset as usize), *r);
                }
            }
        }

        w.len(plan.rows.len());
        let mut cursor = 0;
        for (i, (row, &def)) in plan.rows.iter().zip(&rows).enumerate() {
            w.u32(def);
            w.u32(row.record);
            let shape = self.shape_of(self.schema.table_row(row.table));
            let start = w.value(shape, &plan.row_bytes[row.bytes.clone()]);
            for &(at, r) in take(&plan.refs.rows, &mut cursor, i as u32) {
                w.patch(start + (at.offset as usize), r);
            }
        }

        w.len(plan.edges.len());
        let (mut payloads, mut targets) = (0, 0);
        for (i, (edge, &def)) in plan.edges.iter().zip(&edges).enumerate() {
            let i = i as u32;
            w.u32(def);
            w.u32(edge.source);
            match take(&plan.refs.targets, &mut targets, i) {
                [(_, r)] => w.record(*r),
                _ => w.id(edge.target),
            }
            let shape = self.shape_of(self.schema.relation_payload(edge.rel));
            let start = w.value(shape, &plan.payload_bytes[edge.payload.clone()]);
            for &(ItemAt { offset, .. }, r) in take(&plan.refs.payloads, &mut payloads, i) {
                w.patch(start + (offset as usize), r);
            }
        }
        Ok(w.out)
    }

    /// The shape of a definition of a plan.
    fn shape_of(&self, shape: Option<ShapeId>) -> ShapeRef<'_> {
        shape
            .and_then(|s| self.schema.shape(s))
            .expect("a plan's definitions are described")
    }
}
