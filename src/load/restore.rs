use std::{alloc::Layout, fmt, num::NonZeroU32};

use ahash::{AHashMap, AHashSet};

use crate::{
    database::Database,
    id::{Id, allocator::IdsExhausted},
    load::{
        PLACEHOLDER, id_bytes, id_parts,
        migrate::{convert, convertible, for_each_id, same_layout},
        plan::{Args, ColumnAt, Group, ItemAt, Plan, PlanEdge, PlanError, Row, take},
        save::{ARRAY, LEAF, MAGIC, STR, STRUCT, UNION, VERSION},
    },
    schema::{
        Def, Leaf, RawField, RawKind, RawVariant, ShapeId, ShapeRef, Shapes, Strings, shape::Tag,
    },
    storage::{Arity, ComponentId, RegisterError, RelateError, RelationDesc, RelationId, TableId},
};

/// What a saved definition was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DefKind {
    Component = 0,
    Relation = 1,
    Table = 2,
}

/// Why saved values were not loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnboundReason {
    /// Nothing is declared under the saved name.
    Missing,
    /// The saved name declares something of another kind.
    Kind(Def),
    /// The saved shape does not convert to the declared one.
    Shape,
    /// Another saved definition was loaded into the same item.
    Duplicate,
    /// These values do not convert: a variant has no declared counterpart,
    /// or a field they lack has no default to fill it.
    Value,
}

/// Saved values of one definition that were not loaded.
#[derive(Debug, Clone)]
pub struct Unbound {
    pub kind: DefKind,
    pub name: Box<str>,
    /// The saved shape of the values, one of the load's own shapes.
    pub shape: ShapeId,
    pub reason: UnboundReason,
    /// The record each value belongs to: for a relation, each edge's
    /// source.
    pub ids: Vec<Id>,
    /// For a relation, each edge's target.
    pub targets: Vec<Id>,
    /// Each value, of the saved shape, end to end. An `Id` among them
    /// refers to the record loaded for it, or is dead if it referred to no
    /// saved record.
    pub values: Vec<u8>,
}

/// Why a saved edge was not related.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Broken {
    /// Its target is not among the saved records. The edge's target is the
    /// saved id.
    Dangling,
    /// Its source has another edge, and the relation allows one per source.
    Targets,
    /// Its target has another edge, and the relation allows one per target.
    Sources,
    /// It would close a cycle the relation forbids.
    Cycle,
}

/// A saved edge that was not related.
#[derive(Debug, Clone)]
pub struct BrokenEdge {
    pub relation: RelationId,
    pub source: Id,
    pub target: Id,
    /// A value of the relation's payload.
    pub payload: Vec<u8>,
    pub reason: Broken,
}

/// A saved `Id` that referred to no saved record, and was loaded as a dead
/// id.
#[derive(Debug, Clone)]
pub struct Dangling {
    /// The record holding it: for an edge's payload, the edge's source.
    pub holder: Id,
    pub kind: DefKind,
    /// The name of the definition holding it.
    pub name: Box<str>,
    /// The id as saved.
    pub saved: Id,
}

/// The records a load created, and what it could not restore.
pub struct Loaded {
    ids: Vec<Id>,
    /// The id each record was captured from, by record.
    origins: AHashMap<Id, u32>,
    unbound: Vec<Unbound>,
    broken: Vec<BrokenEdge>,
    dangling: Vec<Dangling>,
    /// The saved shapes.
    strings: Strings,
    shapes: Shapes,
}

impl Loaded {
    /// The record created for each saved record, in the order saved.
    #[inline]
    pub fn ids(&self) -> &[Id] {
        &self.ids
    }

    /// The record created for the one captured from `saved`.
    pub fn get(&self, saved: Id) -> Option<Id> {
        self.origins.get(&saved).map(|&r| self.ids[r as usize])
    }

    /// Saved values not loaded, one entry per definition and reason.
    #[inline]
    pub fn unbound(&self) -> &[Unbound] {
        &self.unbound
    }

    /// Saved edges not related.
    #[inline]
    pub fn broken_edges(&self) -> &[BrokenEdge] {
        &self.broken
    }

    /// Saved `Id`s that referred to no saved record.
    #[inline]
    pub fn dangling(&self) -> &[Dangling] {
        &self.dangling
    }

    /// Whether everything saved was restored.
    pub fn is_complete(&self) -> bool {
        self.unbound.is_empty() && self.broken.is_empty() && self.dangling.is_empty()
    }

    /// The saved shape `id`, such as an unbound definition's.
    pub fn shape(&self, id: ShapeId) -> Option<ShapeRef<'_>> {
        self.shapes
            .contains(id)
            .then(|| ShapeRef::new(&self.shapes, &self.strings, id))
    }
}

impl fmt::Debug for Loaded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Loaded")
            .field("ids", &self.ids)
            .field("unbound", &self.unbound)
            .field("broken", &self.broken)
            .field("dangling", &self.dangling)
            .finish_non_exhaustive()
    }
}

/// Saved bytes could not be loaded. Nothing was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LoadError {
    #[error("the bytes are not a valid save: {0}")]
    Corrupt(&'static str),
    #[error("the save is format version {0}, which this build does not read")]
    Version(u32),
    #[error(transparent)]
    IdsExhausted(#[from] IdsExhausted),
    #[error(transparent)]
    Register(#[from] RegisterError),
}

impl From<PlanError> for LoadError {
    fn from(e: PlanError) -> Self {
        match e {
            PlanError::IdsExhausted(e) => Self::IdsExhausted(e),
            PlanError::Register(e) => Self::Register(e),
            PlanError::StorageMismatch | PlanError::Relate { .. } => {
                unreachable!("a load's plan is its database's, and its edges are reported")
            }
        }
    }
}

fn corrupt(why: &'static str) -> LoadError {
    LoadError::Corrupt(why)
}

/// Little-endian input.
struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], LoadError> {
        if n > self.bytes.len() {
            return Err(corrupt("it ends early"));
        }
        let (head, rest) = self.bytes.split_at(n);
        self.bytes = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], LoadError> {
        Ok(self.take(N)?.try_into().expect("N bytes"))
    }

    fn u8(&mut self) -> Result<u8, LoadError> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32, LoadError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, LoadError> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn usize(&mut self) -> Result<usize, LoadError> {
        usize::try_from(self.u64()?).map_err(|_| corrupt("a size does not fit in memory"))
    }

    fn count(&mut self) -> Result<usize, LoadError> {
        Ok(self.u32()? as usize)
    }

    /// An index into `len` items.
    fn index(&mut self, len: usize) -> Result<usize, LoadError> {
        let i = self.count()?;
        if i < len {
            Ok(i)
        } else {
            Err(corrupt("an index is out of range"))
        }
    }

    /// A saved `Id`.
    fn id(&mut self) -> Result<(u32, u32), LoadError> {
        Ok((self.u32()?, self.u32()?))
    }

    /// `n` values of `size` bytes, in host order.
    fn values(&mut self, size: usize, n: usize) -> Result<&'a [u8], LoadError> {
        let len = size
            .checked_mul(n)
            .ok_or(corrupt("a column does not fit in memory"))?;
        self.take(len)
    }
}

/// A saved `Id`: a saved record, or an id from outside the save.
#[derive(Debug, Clone, Copy)]
enum Saved {
    Record(u32),
    Outside(Id),
}

/// What a saved definition was loaded into.
#[derive(Debug, Clone, Copy)]
enum Bind {
    Component {
        id: ComponentId,
        shape: ShapeId,
        same: bool,
    },
    Relation {
        id: RelationId,
        payload: ShapeId,
        desc: RelationDesc,
        same: bool,
    },
    Table {
        id: TableId,
        row: ShapeId,
        same: bool,
    },
    Unbound(UnboundReason),
}

struct SavedDef {
    kind: DefKind,
    name: Box<str>,
    shape: ShapeId,
    bind: Bind,
}

/// Unbound values, with ids not yet known.
struct PendingUnbound {
    def: usize,
    reason: UnboundReason,
    records: Vec<u32>,
    targets: Vec<Saved>,
    values: Vec<u8>,
}

/// A broken edge, with ids not yet known.
struct PendingBroken {
    relation: RelationId,
    source: u32,
    target: Saved,
    payload: Vec<u8>,
    /// Places in the payload referring to saved records.
    refs: Vec<(u32, u32)>,
    reason: Broken,
}

/// A dangling id, with its holder not yet known.
struct PendingDangling {
    holder: u32,
    def: usize,
    saved: Id,
}

impl Database {
    /// Loads bytes [`save`](Database::save) wrote, in any process, as new
    /// records.
    ///
    /// Each saved definition is matched by name or alias to one declared
    /// here of the same kind. Values whose shape is unchanged are copied as
    /// they are; others are converted field by field, matched by name or
    /// alias, with fields the saved values lack filled from the declared
    /// default. What cannot be loaded is reported in the result, never
    /// failing the load: values with no matching definition, `Id`s referring
    /// to no saved record, which are loaded as a dead id, and edges the
    /// relation's constraints now reject.
    ///
    /// Fails only if the bytes are not a valid save, or records cannot be
    /// created; then nothing is created.
    pub fn load(&mut self, bytes: &[u8]) -> Result<Loaded, LoadError> {
        let mut r = Reader { bytes };
        if r.take(4)? != MAGIC {
            return Err(corrupt("it does not start as a save"));
        }
        let version = r.u32()?;
        if version != VERSION {
            return Err(LoadError::Version(version));
        }

        let mut restore = Restore::read_schema(self, &mut r)?;
        restore.read_records(&mut r)?;
        if !r.bytes.is_empty() {
            return Err(corrupt("bytes follow the save"));
        }
        restore.finish()
    }
}

struct Restore<'a> {
    db: &'a mut Database,
    strings: Strings,
    shapes: Shapes,
    defs: Vec<SavedDef>,
    records: u32,
    origins: Vec<Id>,
    plan: Plan,
    /// The plan's group for each list of components.
    groups: AHashMap<Vec<ComponentId>, u32>,
    /// Whether each record is in a group.
    placed: Vec<bool>,
    /// The entry of `unbound` for each definition.
    unbound_of: AHashMap<usize, usize>,
    unbound: Vec<PendingUnbound>,
    broken: Vec<PendingBroken>,
    dangling: Vec<PendingDangling>,
    /// Sources of relations with one target per source, and targets of
    /// relations with one source per target, that have an edge.
    sources: AHashSet<(RelationId, u32)>,
    targets: AHashSet<(RelationId, u32)>,
    /// An id allocated and freed, standing for ids outside the save.
    dead: Option<Id>,
}

impl<'a> Restore<'a> {
    /// Reads the strings, shapes, and definitions, binding each definition.
    fn read_schema(db: &'a mut Database, r: &mut Reader<'_>) -> Result<Self, LoadError> {
        let mut names: Vec<String> = Vec::new();
        for _ in 0..r.count()? {
            let len = r.count()?;
            let s =
                std::str::from_utf8(r.take(len)?).map_err(|_| corrupt("a name is not UTF-8"))?;
            names.push(s.to_string());
        }

        let mut strings = Strings::default();
        let mut shapes = Shapes::default();
        let mut ids: Vec<ShapeId> = Vec::new();
        for _ in 0..r.count()? {
            let id = read_shape(r, &names, &ids, &mut strings, &mut shapes)?;
            ids.push(id);
        }

        let mut restore = Self {
            db,
            strings,
            shapes,
            defs: Vec::new(),
            records: 0,
            origins: Vec::new(),
            plan: Plan::new(0, 0),
            groups: AHashMap::new(),
            placed: Vec::new(),
            unbound_of: AHashMap::new(),
            unbound: Vec::new(),
            broken: Vec::new(),
            dangling: Vec::new(),
            sources: AHashSet::new(),
            targets: AHashSet::new(),
            dead: None,
        };

        for _ in 0..r.count()? {
            let kind = match r.u8()? {
                0 => DefKind::Component,
                1 => DefKind::Relation,
                2 => DefKind::Table,
                _ => return Err(corrupt("a definition's kind is unknown")),
            };
            let name = &names[r.index(names.len())?];
            let shape = ids[r.index(ids.len())?];
            match kind {
                DefKind::Relation => {
                    for _ in 0..4 {
                        if r.u8()? > 1 {
                            return Err(corrupt("a relation's constraint is unknown"));
                        }
                    }
                }
                DefKind::Table => {
                    if r.u8()? > 1 {
                        return Err(corrupt("a table's storage is unknown"));
                    }
                }
                DefKind::Component => {}
            }
            let bind = restore.bind(kind, name, shape);
            restore.defs.push(SavedDef {
                kind,
                name: name.as_str().into(),
                shape,
                bind,
            });
        }

        // Two saved definitions loaded into one item: the first is kept.
        let mut taken: AHashSet<(DefKind, u32)> = AHashSet::new();
        for def in &mut restore.defs {
            let item = match def.bind {
                Bind::Component { id, .. } => (DefKind::Component, id.raw()),
                Bind::Relation { id, .. } => (DefKind::Relation, id.raw()),
                Bind::Table { id, .. } => (DefKind::Table, id.raw()),
                Bind::Unbound(_) => continue,
            };
            if !taken.insert(item) {
                def.bind = Bind::Unbound(UnboundReason::Duplicate);
            }
        }
        Ok(restore)
    }

    /// The saved shape `id`.
    fn saved(&self, id: ShapeId) -> ShapeRef<'_> {
        ShapeRef::new(&self.shapes, &self.strings, id)
    }

    /// What the definition `name`, a `kind` saved with the shape `saved`,
    /// loads into.
    fn bind(&self, kind: DefKind, name: &str, saved: ShapeId) -> Bind {
        let schema = &self.db.schema;
        match (kind, schema.find(name)) {
            (_, None | Some(Def::Namespace)) => Bind::Unbound(UnboundReason::Missing),
            (DefKind::Component, Some(Def::Component(c))) => {
                let shape = schema
                    .component_shape(c)
                    .expect("a declared component has a shape");
                self.compare(saved, shape, schema.component_default(c), |same| {
                    Bind::Component { id: c, shape, same }
                })
            }
            (DefKind::Relation, Some(Def::Relation(r))) => {
                let payload = schema
                    .relation_payload(r)
                    .expect("a declared relation has a payload");
                let desc = self
                    .db
                    .storage
                    .relation_def(r)
                    .expect("the relation exists")
                    .desc;
                self.compare(saved, payload, schema.relation_default(r), |same| {
                    Bind::Relation {
                        id: r,
                        payload,
                        desc,
                        same,
                    }
                })
            }
            (DefKind::Table, Some(Def::Table(t))) => {
                let row = schema.table_row(t).expect("a declared table has a row");
                self.compare(saved, row, schema.table_default(t), |same| Bind::Table {
                    id: t,
                    row,
                    same,
                })
            }
            (_, Some(other)) => Bind::Unbound(UnboundReason::Kind(other)),
        }
    }

    /// `bind(true)` if values of `saved` are values of `live`, `bind(false)`
    /// if they convert to them, with `default` filling what they lack.
    fn compare(
        &self,
        saved: ShapeId,
        live: ShapeId,
        default: Option<&[u8]>,
        bind: impl FnOnce(bool) -> Bind,
    ) -> Bind {
        let saved = self.saved(saved);
        let live = self
            .db
            .schema
            .shape(live)
            .expect("the schema holds its shapes");
        if same_layout(saved, live) {
            bind(true)
        } else if convertible(saved, live, default.is_some()) {
            bind(false)
        } else {
            Bind::Unbound(UnboundReason::Shape)
        }
    }

    /// Reads the records, their groups, table rows, and edges into the
    /// plan, setting aside what cannot be loaded.
    fn read_records(&mut self, r: &mut Reader<'_>) -> Result<(), LoadError> {
        self.records = r.u32()?;
        self.plan = Plan::new(self.db.storage.storage_id(), self.records);
        self.placed = vec![false; self.records as usize];

        let origins = r.count()?;
        if (origins != 0) && (origins != (self.records as usize)) {
            return Err(corrupt("records are captured from some ids and not others"));
        }
        for _ in 0..origins {
            let (index, version) = r.id()?;
            let version = NonZeroU32::new(version).ok_or(corrupt("a captured id is not valid"))?;
            self.origins.push(Id::new(index, version));
        }

        for _ in 0..r.count()? {
            self.read_group(r)?;
        }
        let empty: Vec<u32> = (0..self.records)
            .filter(|&i| !self.placed[i as usize])
            .collect();
        if !empty.is_empty() {
            self.plan.groups.push(Group {
                components: Vec::new(),
                records: empty,
                columns: Vec::new(),
            });
        }
        for _ in 0..r.count()? {
            self.read_row(r)?;
        }
        for _ in 0..r.count()? {
            self.read_edge(r)?;
        }
        self.plan.refs.sort();
        Ok(())
    }

    /// A saved record.
    fn record(&self, r: &mut Reader<'_>) -> Result<u32, LoadError> {
        Ok(r.index(self.records as usize)? as u32)
    }

    /// A saved definition of `kind`.
    fn def(&self, r: &mut Reader<'_>, kind: DefKind) -> Result<usize, LoadError> {
        let d = r.index(self.defs.len())?;
        if self.defs[d].kind != kind {
            return Err(corrupt("a definition is used as another kind"));
        }
        Ok(d)
    }

    fn read_group(&mut self, r: &mut Reader<'_>) -> Result<(), LoadError> {
        let mut defs: Vec<usize> = Vec::new();
        for _ in 0..r.count()? {
            let d = self.def(r, DefKind::Component)?;
            if defs.contains(&d) {
                return Err(corrupt("a group holds a component twice"));
            }
            defs.push(d);
        }
        let mut records: Vec<u32> = Vec::new();
        for _ in 0..r.count()? {
            let record = self.record(r)?;
            if std::mem::replace(&mut self.placed[record as usize], true) {
                return Err(corrupt("a record is in two groups"));
            }
            records.push(record);
        }
        let mut columns: Vec<Vec<u8>> = Vec::with_capacity(defs.len());
        for &d in &defs {
            let saved = self.saved(self.defs[d].shape);
            let mut bytes = r.values(saved.size(), records.len())?.to_vec();
            to_host(saved, &mut bytes);
            columns.push(bytes);
        }

        // The values of components not loaded are set aside whole.
        let mut bound = Vec::new();
        for (k, &d) in defs.iter().enumerate() {
            match self.defs[d].bind {
                Bind::Component { id, shape, same } => bound.push((k, d, id, shape, same)),
                Bind::Unbound(reason) => {
                    let size = self.saved(self.defs[d].shape).size();
                    for (row, &record) in records.iter().enumerate() {
                        let value = &columns[k][(row * size)..((row + 1) * size)];
                        self.push_unbound(d, reason, record, None, value)?;
                    }
                }
                _ => unreachable!("a component definition binds to a component"),
            }
        }
        bound.sort_unstable_by_key(|&(_, _, c, _, _)| c);

        let mut refs = Vec::new();
        if bound.iter().all(|&(.., same)| same) {
            // Every record keeps every component: copy whole columns.
            let components: Vec<ComponentId> = bound.iter().map(|&(_, _, c, _, _)| c).collect();
            let g = self.plan_group(&components);
            let base = self.plan.groups[g as usize].records.len();
            self.plan.groups[g as usize]
                .records
                .extend_from_slice(&records);

            let sized: Vec<_> = bound
                .iter()
                .filter(|&&(_, _, _, shape, _)| self.live_size(shape) > 0)
                .collect();
            for (column, &&(k, d, _, shape, _)) in sized.iter().enumerate() {
                let mut bytes = std::mem::take(&mut columns[k]);
                if self.walks(shape) {
                    let size = self.live_size(shape);
                    for (row, &record) in records.iter().enumerate() {
                        let value = &mut bytes[(row * size)..((row + 1) * size)];
                        self.take_ids(shape, value, record, d, &mut refs)?;
                        let row = (base + row) as u32;
                        self.push_column_refs(g, column as u32, row, &refs);
                    }
                }
                self.plan.groups[g as usize].columns[column]
                    .1
                    .extend_from_slice(&bytes);
            }
            return Ok(());
        }

        // Some values convert: each record keeps the components whose
        // values convert.
        for (row, &record) in records.iter().enumerate() {
            let mut values: Vec<(ComponentId, usize, ShapeId, Vec<u8>)> = Vec::new();
            for &(k, d, c, shape, _) in &bound {
                let size = self.saved(self.defs[d].shape).size();
                let src = &columns[k][(row * size)..((row + 1) * size)];
                match self.live_value(d, src) {
                    Some(value) => values.push((c, d, shape, value)),
                    None => self.push_unbound(d, UnboundReason::Value, record, None, src)?,
                }
            }

            let components: Vec<ComponentId> = values.iter().map(|&(c, ..)| c).collect();
            let g = self.plan_group(&components);
            let group_row = self.plan.groups[g as usize].records.len() as u32;
            self.plan.groups[g as usize].records.push(record);
            let sized = values.into_iter().filter(|(.., value)| !value.is_empty());
            for (column, (_, d, shape, mut value)) in sized.enumerate() {
                self.take_ids(shape, &mut value, record, d, &mut refs)?;
                self.push_column_refs(g, column as u32, group_row, &refs);
                self.plan.groups[g as usize].columns[column]
                    .1
                    .extend_from_slice(&value);
            }
        }
        Ok(())
    }

    fn push_column_refs(&mut self, group: u32, column: u32, row: u32, refs: &[(u32, u32)]) {
        self.plan
            .refs
            .columns
            .extend(refs.iter().map(|&(offset, record)| {
                let at = ColumnAt {
                    group,
                    column,
                    row,
                    offset,
                };
                (at, record)
            }));
    }

    /// The plan's group of records holding `components`, ascending.
    fn plan_group(&mut self, components: &[ComponentId]) -> u32 {
        if let Some(&g) = self.groups.get(components) {
            return g;
        }
        let columns = components
            .iter()
            .filter(|&&c| {
                let shape = self
                    .db
                    .schema
                    .component_shape(c)
                    .expect("a bound component has a shape");
                self.live_size(shape) > 0
            })
            .map(|&c| (c, Vec::new()))
            .collect();
        self.plan.groups.push(Group {
            components: components.to_vec(),
            records: Vec::new(),
            columns,
        });
        let g = (self.plan.groups.len() - 1) as u32;
        self.groups.insert(components.to_vec(), g);
        g
    }

    fn read_row(&mut self, r: &mut Reader<'_>) -> Result<(), LoadError> {
        let d = self.def(r, DefKind::Table)?;
        let record = self.record(r)?;
        let saved = self.saved(self.defs[d].shape);
        let mut src = r.values(saved.size(), 1)?.to_vec();
        to_host(saved, &mut src);

        let (table, row) = match self.defs[d].bind {
            Bind::Table { id, row, .. } => (id, row),
            Bind::Unbound(reason) => return self.push_unbound(d, reason, record, None, &src),
            _ => unreachable!("a table definition binds to a table"),
        };
        let Some(mut value) = self.live_value(d, &src) else {
            return self.push_unbound(d, UnboundReason::Value, record, None, &src);
        };
        let mut refs = Vec::new();
        self.take_ids(row, &mut value, record, d, &mut refs)?;

        let item = self.plan.rows.len() as u32;
        let start = self.plan.row_bytes.len();
        self.plan.row_bytes.extend_from_slice(&value);
        self.plan.rows.push(Row {
            table,
            record,
            bytes: start..self.plan.row_bytes.len(),
        });
        self.plan
            .refs
            .rows
            .extend(refs.iter().map(|&(offset, r)| (ItemAt { item, offset }, r)));
        Ok(())
    }

    fn read_edge(&mut self, r: &mut Reader<'_>) -> Result<(), LoadError> {
        let d = self.def(r, DefKind::Relation)?;
        let source = self.record(r)?;
        let target = match r.id()? {
            (index, 0) if index < self.records => Saved::Record(index),
            (_, 0) => return Err(corrupt("an id refers past the records")),
            (index, version) => {
                let version = NonZeroU32::new(version).expect("not zero");
                Saved::Outside(Id::new(index, version))
            }
        };
        let saved = self.saved(self.defs[d].shape);
        let mut src = r.values(saved.size(), 1)?.to_vec();
        to_host(saved, &mut src);

        let (rel, payload, desc) = match self.defs[d].bind {
            Bind::Relation {
                id, payload, desc, ..
            } => (id, payload, desc),
            Bind::Unbound(reason) => {
                return self.push_unbound(d, reason, source, Some(target), &src);
            }
            _ => unreachable!("a relation definition binds to a relation"),
        };
        let Some(mut value) = self.live_value(d, &src) else {
            return self.push_unbound(d, UnboundReason::Value, source, Some(target), &src);
        };
        let mut refs = Vec::new();
        self.take_ids(payload, &mut value, source, d, &mut refs)?;

        let reason = match target {
            Saved::Outside(_) => Some(Broken::Dangling),
            Saved::Record(t) => {
                let one_target = desc.targets == Arity::One;
                let one_source = desc.sources == Arity::One;
                if one_target && self.sources.contains(&(rel, source)) {
                    Some(Broken::Targets)
                } else if one_source && self.targets.contains(&(rel, t)) {
                    Some(Broken::Sources)
                } else {
                    if one_target {
                        self.sources.insert((rel, source));
                    }
                    if one_source {
                        self.targets.insert((rel, t));
                    }
                    None
                }
            }
        };
        if let Some(reason) = reason {
            self.broken.push(PendingBroken {
                relation: rel,
                source,
                target,
                payload: value,
                refs,
                reason,
            });
            return Ok(());
        }

        let Saved::Record(t) = target else {
            unreachable!("an edge to outside the save is broken")
        };
        let item = self.plan.edges.len() as u32;
        let start = self.plan.payload_bytes.len();
        self.plan.payload_bytes.extend_from_slice(&value);
        self.plan.edges.push(PlanEdge {
            rel,
            source,
            target: PLACEHOLDER,
            payload: start..self.plan.payload_bytes.len(),
        });
        self.plan.refs.targets.push((ItemAt { item, offset: 0 }, t));
        self.plan
            .refs
            .payloads
            .extend(refs.iter().map(|&(offset, r)| (ItemAt { item, offset }, r)));
        Ok(())
    }

    /// The size of a value of the live shape `shape`.
    fn live_size(&self, shape: ShapeId) -> usize {
        self.db
            .schema
            .layout(shape)
            .expect("the schema holds its shapes")
            .size()
    }

    /// Whether values of the live shape `shape` hold `Id`s or need checking.
    fn walks(&self, shape: ShapeId) -> bool {
        let shape = self
            .db
            .schema
            .shape(shape)
            .expect("the schema holds its shapes");
        shape.has_ids() || shape.needs_validation()
    }

    /// `src`, a saved value of the definition `d`, as a value of what `d`
    /// is bound to, or `None` if it does not convert.
    fn live_value(&self, d: usize, src: &[u8]) -> Option<Vec<u8>> {
        let schema = &self.db.schema;
        let (live, same, default) = match self.defs[d].bind {
            Bind::Component { id, shape, same } => (shape, same, schema.component_default(id)),
            Bind::Relation {
                id, payload, same, ..
            } => (payload, same, schema.relation_default(id)),
            Bind::Table { id, row, same } => (row, same, schema.table_default(id)),
            Bind::Unbound(_) => unreachable!("only bound definitions have live values"),
        };
        if same {
            return Some(src.to_vec());
        }
        let live = schema.shape(live).expect("the schema holds its shapes");
        let mut out = vec![0; live.size()];
        convert(self.saved(self.defs[d].shape), src, live, &mut out, default).then_some(out)
    }

    /// Readies `value`, a value of the live shape `shape` whose `Id`s are
    /// as saved: each referring to a saved record gets a placeholder and is
    /// pushed to `refs`, with its offset; each other is replaced by the dead
    /// id, and reported as held by `holder` for the definition `d`. Then
    /// checks that the value is valid.
    fn take_ids(
        &mut self,
        shape: ShapeId,
        value: &mut [u8],
        holder: u32,
        d: usize,
        refs: &mut Vec<(u32, u32)>,
    ) -> Result<(), LoadError> {
        refs.clear();
        if !self.walks(shape) {
            return Ok(());
        }

        let mut offsets = Vec::new();
        let live = self
            .db
            .schema
            .shape(shape)
            .expect("the schema holds its shapes");
        for_each_id(live, value, 0, &mut |offset| offsets.push(offset));
        for offset in offsets {
            let at = &mut value[offset..(offset + 8)];
            match id_parts(at) {
                (index, 0) if index < self.records => {
                    at.copy_from_slice(&id_bytes(PLACEHOLDER));
                    refs.push((offset as u32, index));
                }
                (_, 0) => return Err(corrupt("an id refers past the records")),
                (index, version) => {
                    let saved = Id::new(index, NonZeroU32::new(version).expect("not zero"));
                    let dead = self.dead()?;
                    value[offset..(offset + 8)].copy_from_slice(&id_bytes(dead));
                    self.dangling.push(PendingDangling {
                        holder,
                        def: d,
                        saved,
                    });
                }
            }
        }
        self.db
            .schema
            .validate(shape, value)
            .map_err(|_| corrupt("a value is not valid"))
    }

    /// An id allocated and freed, standing for every id outside the save.
    fn dead(&mut self) -> Result<Id, LoadError> {
        if let Some(id) = self.dead {
            return Ok(id);
        }
        let id = self.db.storage.insert_empty()?;
        self.db.storage.delete(id).expect("the id was just created");
        self.dead = Some(id);
        Ok(id)
    }

    /// Sets aside `value`, a saved value of the definition `d`, held by
    /// `record`, with `target` for an edge.
    fn push_unbound(
        &mut self,
        d: usize,
        reason: UnboundReason,
        record: u32,
        target: Option<Saved>,
        value: &[u8],
    ) -> Result<(), LoadError> {
        let saved = self.saved(self.defs[d].shape);
        let mut past = false;
        for_each_id(saved, value, 0, &mut |offset| {
            let (index, version) = id_parts(&value[offset..]);
            past = past || ((version == 0) && (index >= self.records));
        });
        if past {
            return Err(corrupt("an id refers past the records"));
        }

        let unbound = &mut self.unbound;
        let i = *self.unbound_of.entry(d).or_insert_with(|| {
            unbound.push(PendingUnbound {
                def: d,
                reason,
                records: Vec::new(),
                targets: Vec::new(),
                values: Vec::new(),
            });
            unbound.len() - 1
        });
        let entry = &mut self.unbound[i];
        entry.records.push(record);
        entry.targets.extend(target);
        entry.values.extend_from_slice(value);
        Ok(())
    }

    /// Creates the plan's records, and reports what was set aside with the
    /// ids created.
    fn finish(mut self) -> Result<Loaded, LoadError> {
        let mut failed = Vec::new();
        let ids = self
            .db
            .storage
            .insert_plan_with(&self.plan, Args::NONE, &mut failed)?;

        let mut broken = Vec::with_capacity(self.broken.len() + failed.len());
        for b in std::mem::take(&mut self.broken) {
            let mut payload = b.payload;
            for &(offset, r) in &b.refs {
                let at = offset as usize;
                payload[at..(at + 8)].copy_from_slice(&id_bytes(ids[r as usize]));
            }
            broken.push(BrokenEdge {
                relation: b.relation,
                source: ids[b.source as usize],
                target: match b.target {
                    Saved::Record(t) => ids[t as usize],
                    Saved::Outside(id) => id,
                },
                payload,
                reason: b.reason,
            });
        }
        for (edge, error) in failed {
            let reason = match error {
                RelateError::Cycle => Broken::Cycle,
                RelateError::NotAlive(_) | RelateError::Unknown(_) => {
                    unreachable!("a load relates its own records in relations it found")
                }
            };
            let e = &self.plan.edges[edge as usize];
            let mut payload = self.plan.payload_bytes[e.payload.clone()].to_vec();
            let refs = &self.plan.refs.payloads;
            let mut cursor = refs.partition_point(|(at, _)| at.item < edge);
            for &(at, r) in take(refs, &mut cursor, edge) {
                let at = at.offset as usize;
                payload[at..(at + 8)].copy_from_slice(&id_bytes(ids[r as usize]));
            }
            let targets = &self.plan.refs.targets;
            let t = targets[targets.partition_point(|(at, _)| at.item < edge)].1;
            broken.push(BrokenEdge {
                relation: e.rel,
                source: ids[e.source as usize],
                target: ids[t as usize],
                payload,
                reason,
            });
        }

        let mut unbound = Vec::with_capacity(self.unbound.len());
        for u in std::mem::take(&mut self.unbound) {
            let mut values = u.values;
            let size = self.saved(self.defs[u.def].shape).size();
            if size > 0 {
                for (j, value) in values.chunks_exact_mut(size).enumerate() {
                    self.resolve_ids(u.def, value, u.records[j], &ids)?;
                }
            }
            let mut targets = Vec::with_capacity(u.targets.len());
            for (j, &target) in u.targets.iter().enumerate() {
                targets.push(match target {
                    Saved::Record(t) => ids[t as usize],
                    Saved::Outside(saved) => {
                        self.dangling.push(PendingDangling {
                            holder: u.records[j],
                            def: u.def,
                            saved,
                        });
                        self.dead()?
                    }
                });
            }
            let def = &self.defs[u.def];
            unbound.push(Unbound {
                kind: def.kind,
                name: def.name.clone(),
                shape: def.shape,
                reason: u.reason,
                ids: u.records.iter().map(|&r| ids[r as usize]).collect(),
                targets,
                values,
            });
        }

        let dangling = self
            .dangling
            .iter()
            .map(|d| Dangling {
                holder: ids[d.holder as usize],
                kind: self.defs[d.def].kind,
                name: self.defs[d.def].name.clone(),
                saved: d.saved,
            })
            .collect();
        let origins = self
            .origins
            .iter()
            .enumerate()
            .map(|(r, &id)| (id, r as u32))
            .collect();
        Ok(Loaded {
            ids,
            origins,
            unbound,
            broken,
            dangling,
            strings: self.strings,
            shapes: self.shapes,
        })
    }

    /// Writes the `Id`s of `value`, a saved value of the definition `d`
    /// held by `record`: the record created for each saved record it refers
    /// to, and the dead id for each other.
    fn resolve_ids(
        &mut self,
        d: usize,
        value: &mut [u8],
        record: u32,
        ids: &[Id],
    ) -> Result<(), LoadError> {
        let mut offsets = Vec::new();
        for_each_id(self.saved(self.defs[d].shape), value, 0, &mut |offset| {
            offsets.push(offset)
        });
        for offset in offsets {
            let at = offset..(offset + 8);
            let id = match id_parts(&value[at.clone()]) {
                (index, 0) => ids[index as usize],
                (index, version) => {
                    let saved = Id::new(index, NonZeroU32::new(version).expect("not zero"));
                    self.dangling.push(PendingDangling {
                        holder: record,
                        def: d,
                        saved,
                    });
                    self.dead()?
                }
            };
            value[at].copy_from_slice(&id_bytes(id));
        }
        Ok(())
    }
}

/// Puts each value of `shape` in `bytes`, saved little-endian, in host
/// order.
#[cfg_attr(target_endian = "little", allow(unused_variables))]
fn to_host(shape: ShapeRef<'_>, bytes: &mut [u8]) {
    #[cfg(target_endian = "big")]
    if shape.size() > 0 {
        for value in bytes.chunks_exact_mut(shape.size()) {
            crate::load::migrate::swap(shape, value, true);
        }
    }
}

/// A saved field, with its names as indices into the saved strings.
struct SavedField {
    name: usize,
    aliases: Vec<usize>,
    offset: usize,
    shape: ShapeId,
}

/// Indices into `len` strings: a count, then each.
fn read_names(r: &mut Reader<'_>, len: usize) -> Result<Vec<usize>, LoadError> {
    (0..r.count()?).map(|_| r.index(len)).collect()
}

fn read_fields(
    r: &mut Reader<'_>,
    names: &[String],
    ids: &[ShapeId],
) -> Result<Vec<SavedField>, LoadError> {
    let mut fields = Vec::new();
    for _ in 0..r.count()? {
        fields.push(SavedField {
            name: r.index(names.len())?,
            aliases: read_names(r, names.len())?,
            offset: r.usize()?,
            shape: ids[r.index(ids.len())?],
        });
    }
    Ok(fields)
}

/// The aliases of each of `fields`, as strings.
fn field_aliases<'n>(fields: &[SavedField], names: &'n [String]) -> Vec<Vec<&'n str>> {
    fields
        .iter()
        .map(|f| f.aliases.iter().map(|&a| names[a].as_str()).collect())
        .collect()
}

/// `fields` as the schema reads them, with `aliases` from `field_aliases`.
fn raw_fields<'n>(
    fields: &[SavedField],
    aliases: &'n [Vec<&'n str>],
    names: &'n [String],
) -> Vec<RawField<'n>> {
    fields
        .iter()
        .zip(aliases)
        .map(|(f, aliases)| RawField {
            name: &names[f.name],
            aliases,
            offset: f.offset,
            shape: f.shape,
        })
        .collect()
}

/// Reads one saved shape, whose children are among `ids`, and interns it.
fn read_shape(
    r: &mut Reader<'_>,
    names: &[String],
    ids: &[ShapeId],
    strings: &mut Strings,
    shapes: &mut Shapes,
) -> Result<ShapeId, LoadError> {
    let kind = r.u8()?;
    let size = r.usize()?;
    let align = r.usize()?;
    let layout = Layout::from_size_align(size, align)
        .map_err(|_| corrupt("a shape's layout is not valid"))?;
    let raw = match kind {
        LEAF => {
            let code = r.u8()?;
            let leaf = Leaf::ALL
                .into_iter()
                .find(|l| l.code() == code)
                .ok_or(corrupt("a leaf is of no known type"))?;
            shapes.raw(strings, layout, RawKind::Leaf(leaf))
        }
        STR => shapes.raw(strings, layout, RawKind::Str),
        ARRAY => {
            let elem = ids[r.index(ids.len())?];
            let len = r.usize()?;
            shapes.raw(strings, layout, RawKind::Array(elem, len))
        }
        STRUCT => {
            let fields = read_fields(r, names, ids)?;
            let aliases = field_aliases(&fields, names);
            let fields = raw_fields(&fields, &aliases, names);
            shapes.raw(strings, layout, RawKind::Struct(&fields))
        }
        UNION => {
            let tag = match r.u8()? {
                1 => Tag::U8,
                2 => Tag::U16,
                4 => Tag::U32,
                8 => Tag::U64,
                _ => return Err(corrupt("a union's tag is of no known size")),
            };
            let mut variants = Vec::new();
            for _ in 0..r.count()? {
                let name = r.index(names.len())?;
                let aliases = read_names(r, names.len())?;
                let value = r.u64()?;
                let fields = read_fields(r, names, ids)?;
                variants.push((name, aliases, value, fields));
            }
            let variant_aliases: Vec<Vec<&str>> = variants
                .iter()
                .map(|(_, aliases, ..)| aliases.iter().map(|&a| names[a].as_str()).collect())
                .collect();
            let fields_aliases: Vec<Vec<Vec<&str>>> = variants
                .iter()
                .map(|(.., fields)| field_aliases(fields, names))
                .collect();
            let fields: Vec<Vec<RawField<'_>>> = variants
                .iter()
                .zip(&fields_aliases)
                .map(|((.., fields), aliases)| raw_fields(fields, aliases, names))
                .collect();
            let raw: Vec<RawVariant<'_>> = variants
                .iter()
                .zip(&variant_aliases)
                .zip(&fields)
                .map(|(((name, _, value, _), aliases), fields)| RawVariant {
                    name: &names[*name],
                    aliases,
                    value: *value,
                    fields,
                })
                .collect();
            shapes.raw(strings, layout, RawKind::Union(tag, &raw))
        }
        _ => return Err(corrupt("a shape is of no known kind")),
    };
    raw.map_err(|_| corrupt("a shape lays values out impossibly"))
}
