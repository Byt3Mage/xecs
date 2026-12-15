use std::{ops::Range, ptr::NonNull};

use crate::{
    database::Database,
    id::{
        Id,
        allocator::{IdRecord, IdsExhausted},
    },
    load::{PLACEHOLDER, id_bytes, id_parts},
    storage::{ComponentId, RegisterError, RelateError, RelationId, SetId, Storage, TableId},
};

/// Records to create together, with their components, table rows, and
/// edges. Records holding the same components are stored together, one
/// column per component, and appended in one go.
///
/// A plan belongs to the database that made it, whose ids it holds. Every
/// value it holds is a valid value of what holds it. An `Id` in a value, or
/// an edge's target, that refers to a record of the plan is written once
/// that record exists.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The storage whose ids the plan holds.
    pub(crate) storage: u32,
    pub(crate) records: u32,
    /// The id each record was captured from, or none if it was not.
    pub(crate) origins: Vec<Id>,
    pub(crate) groups: Vec<Group>,
    pub(crate) rows: Vec<Row>,
    /// Every row's bytes, end to end.
    pub(crate) row_bytes: Vec<u8>,
    /// In the order they are related.
    pub(crate) edges: Vec<PlanEdge>,
    /// Every edge's payload, end to end.
    pub(crate) payload_bytes: Vec<u8>,
    /// The record each `Id` referring to one is patched to.
    pub(crate) refs: Places<u32>,
}

/// Records holding the same components.
#[derive(Debug, Clone)]
pub(crate) struct Group {
    /// Every component of the records, tags included, ascending.
    pub(crate) components: Vec<ComponentId>,
    pub(crate) records: Vec<u32>,
    /// One per component with a column, in the order of `components`: the
    /// component, and each record's value, end to end.
    pub(crate) columns: Vec<(ComponentId, Vec<u8>)>,
}

/// One record's row of a table.
#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub(crate) table: TableId,
    pub(crate) record: u32,
    pub(crate) bytes: Range<usize>,
}

/// An edge from a record of the plan.
#[derive(Debug, Clone)]
pub(crate) struct PlanEdge {
    pub(crate) rel: RelationId,
    pub(crate) source: u32,
    /// The target, unless a place patches it.
    pub(crate) target: Id,
    pub(crate) payload: Range<usize>,
}

/// A place in a column: `offset` bytes into the value at `row` of
/// `groups[group].columns[column]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ColumnAt {
    pub(crate) group: u32,
    pub(crate) column: u32,
    pub(crate) row: u32,
    pub(crate) offset: u32,
}

/// A place in an item, a table row or an edge: `offset` bytes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ItemAt {
    pub(crate) item: u32,
    pub(crate) offset: u32,
}

/// Values to write into a plan's records once they exist, each at a place,
/// sorted by place.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Places<T> {
    pub(crate) columns: Vec<(ColumnAt, T)>,
    pub(crate) rows: Vec<(ItemAt, T)>,
    pub(crate) payloads: Vec<(ItemAt, T)>,
    /// Edge targets, by edge, each at offset 0.
    pub(crate) targets: Vec<(ItemAt, T)>,
}

impl<T> Default for Places<T> {
    fn default() -> Self {
        Self {
            columns: Vec::new(),
            rows: Vec::new(),
            payloads: Vec::new(),
            targets: Vec::new(),
        }
    }
}

impl<T> Places<T> {
    pub(crate) fn sort(&mut self) {
        self.columns.sort_unstable_by_key(|&(at, _)| at);
        self.rows.sort_unstable_by_key(|&(at, _)| at);
        self.payloads.sort_unstable_by_key(|&(at, _)| at);
        self.targets.sort_unstable_by_key(|&(at, _)| at);
    }
}

/// The run of `places` for `item`, which starts at `cursor` if there is
/// one. Advances `cursor` past it. Items are visited in ascending order.
pub(crate) fn take<'p, T>(
    places: &'p [(ItemAt, T)],
    cursor: &mut usize,
    item: u32,
) -> &'p [(ItemAt, T)] {
    let start = *cursor;
    while places.get(*cursor).is_some_and(|(at, _)| at.item == item) {
        *cursor += 1;
    }
    &places[start..*cursor]
}

impl Plan {
    /// An empty plan for `records` records of `storage`.
    pub(crate) fn new(storage: u32, records: u32) -> Self {
        Self {
            storage,
            records,
            origins: Vec::new(),
            groups: Vec::new(),
            rows: Vec::new(),
            row_bytes: Vec::new(),
            edges: Vec::new(),
            payload_bytes: Vec::new(),
            refs: Places::default(),
        }
    }

    /// How many records the plan creates.
    #[inline]
    pub fn len(&self) -> u32 {
        self.records
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.records == 0
    }
}

/// A plan could not be inserted. Nothing was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    #[error("the plan belongs to another database")]
    StorageMismatch,
    #[error(transparent)]
    IdsExhausted(#[from] IdsExhausted),
    #[error(transparent)]
    Register(#[from] RegisterError),
    #[error("edge {edge} could not be related: {error}")]
    Relate { edge: u32, error: RelateError },
}

/// Where a plan's arguments go: places, each with the argument written
/// there, and the arguments' bytes.
#[derive(Clone, Copy)]
pub(crate) struct Args<'a> {
    pub(crate) slots: &'a Places<u32>,
    pub(crate) values: &'a [&'a [u8]],
}

impl Args<'_> {
    pub(crate) const NONE: Args<'static> = Args {
        slots: &Places {
            columns: Vec::new(),
            rows: Vec::new(),
            payloads: Vec::new(),
            targets: Vec::new(),
        },
        values: &[],
    };
}

impl Storage {
    /// Creates the records of `plan`, writing `args` at their places, and
    /// returns their ids, by record. Every value is written, then every
    /// table row put, then every edge related; an edge that cannot be
    /// related is pushed to `failed`, by index, and the others are related
    /// still.
    ///
    /// Each argument is a valid value of the shape at its places.
    pub(crate) fn insert_plan_with(
        &mut self,
        plan: &Plan,
        args: Args<'_>,
        failed: &mut Vec<(u32, RelateError)>,
    ) -> Result<Vec<Id>, PlanError> {
        if plan.storage != self.storage_id() {
            return Err(PlanError::StorageMismatch);
        }
        let sets: Vec<Option<SetId>> = plan
            .groups
            .iter()
            .map(|g| match g.components.is_empty() {
                true => Ok(None),
                false => self.register_set(&g.components).map(Some),
            })
            .collect::<Result<_, _>>()?;
        self.settle();
        self.ids.ensure_available(plan.records)?;

        let mut ids = vec![PLACEHOLDER; plan.records as usize];
        let mut firsts: Vec<Option<IdRecord>> = Vec::with_capacity(plan.groups.len());
        let mut created: Vec<Id> = Vec::new();
        let mut columns: Vec<NonNull<u8>> = Vec::new();
        for (group, set) in plan.groups.iter().zip(sets) {
            created.clear();
            created.resize(group.records.len(), PLACEHOLDER);
            let first = match set {
                None => {
                    for slot in &mut created {
                        *slot = self.insert_empty()?;
                    }
                    None
                }
                Some(set) => {
                    columns.clear();
                    columns.extend(
                        group
                            .columns
                            .iter()
                            .map(|(_, bytes)| NonNull::from(bytes.as_slice()).cast()),
                    );
                    // SAFETY: `set` is the set of the group's components,
                    // none managed, and each column holds a valid value of
                    // its component per record, in field order.
                    Some(unsafe { self.append(set, &mut created, &columns) }?)
                }
            };
            for (&r, &id) in group.records.iter().zip(&created) {
                ids[r as usize] = id;
            }
            firsts.push(first);
        }

        for &(at, r) in &plan.refs.columns {
            self.patch_column(plan, &firsts, at, &id_bytes(ids[r as usize]));
        }
        for &(at, p) in &args.slots.columns {
            self.patch_column(plan, &firsts, at, args.values[p as usize]);
        }

        let mut buf = Vec::new();
        let (mut refs, mut slots) = (0, 0);
        for (i, row) in plan.rows.iter().enumerate() {
            let i = i as u32;
            let bytes = &plan.row_bytes[row.bytes.clone()];
            let refs = take(&plan.refs.rows, &mut refs, i);
            let slots = take(&args.slots.rows, &mut slots, i);
            let src = patched(&mut buf, bytes, refs, slots, &ids, args.values);
            // SAFETY: the row is a valid row of its table, patched with ids
            // and arguments of the shapes at their places.
            unsafe { self.put_raw(row.table, ids[row.record as usize], src) }
                .expect("a plan's tables are its storage's, and its records are alive");
        }

        let (mut refs, mut slots) = (0, 0);
        let (mut ref_targets, mut slot_targets) = (0, 0);
        for (i, edge) in plan.edges.iter().enumerate() {
            let i = i as u32;
            let bytes = &plan.payload_bytes[edge.payload.clone()];
            let refs = take(&plan.refs.payloads, &mut refs, i);
            let slots = take(&args.slots.payloads, &mut slots, i);
            let payload = patched(&mut buf, bytes, refs, slots, &ids, args.values);

            let target = match (
                take(&plan.refs.targets, &mut ref_targets, i),
                take(&args.slots.targets, &mut slot_targets, i),
            ) {
                ([(_, r)], _) => ids[*r as usize],
                (_, [(_, p)]) => arg_id(args.values[*p as usize]),
                _ => edge.target,
            };

            let source = ids[edge.source as usize];
            // SAFETY: the payload is a valid payload of the edge's relation,
            // patched with ids and arguments of the shapes at their places.
            if let Err(error) = unsafe { self.relate_raw(edge.rel, source, target, payload) } {
                failed.push((i, error));
            }
        }
        Ok(ids)
    }

    /// Writes `bytes` at `at`, in the row its group's records were appended
    /// to.
    fn patch_column(
        &mut self,
        plan: &Plan,
        firsts: &[Option<IdRecord>],
        at: ColumnAt,
        bytes: &[u8],
    ) {
        let group = &plan.groups[at.group as usize];
        let first = firsts[at.group as usize].expect("a group with columns has rows");
        let c = group.columns[at.column as usize].0;
        let archetype = &mut self.archetypes[first.archetype];
        let col = archetype
            .column_index(c)
            .expect("a group's archetype stores each of its columns");
        // SAFETY: the group's rows follow `first`, and the place lies within
        // the value of its column at its row.
        unsafe {
            archetype
                .column(col)
                .row(first.row + at.row)
                .add(at.offset as usize)
                .copy_from_nonoverlapping(NonNull::from(bytes).cast(), bytes.len())
        };
    }
}

/// `bytes` with the ids of `refs` and the arguments of `slots` written in:
/// `bytes` as they are if there are none, or a copy in `buf`.
fn patched(
    buf: &mut Vec<u8>,
    bytes: &[u8],
    refs: &[(ItemAt, u32)],
    slots: &[(ItemAt, u32)],
    ids: &[Id],
    args: &[&[u8]],
) -> *const u8 {
    if refs.is_empty() && slots.is_empty() {
        return bytes.as_ptr();
    }
    buf.clear();
    buf.extend_from_slice(bytes);
    for &(at, r) in refs {
        let at = at.offset as usize;
        buf[at..(at + 8)].copy_from_slice(&id_bytes(ids[r as usize]));
    }
    for &(at, p) in slots {
        let at = at.offset as usize;
        let arg = args[p as usize];
        buf[at..(at + arg.len())].copy_from_slice(arg);
    }
    buf.as_ptr()
}

/// The id an argument of shape `Id` holds.
fn arg_id(bytes: &[u8]) -> Id {
    let (index, version) = id_parts(bytes);
    let version = std::num::NonZeroU32::new(version).expect("arguments are valid values");
    Id::new(index, version)
}

impl Database {
    /// Creates the records of `plan`, which this database made, and returns
    /// their ids, by record. `Id`s among the values that refer to records of
    /// the plan refer to the new records. Creates nothing if an edge cannot
    /// be related.
    pub fn insert_plan(&mut self, plan: &Plan) -> Result<Vec<Id>, PlanError> {
        let mut failed = Vec::new();
        let ids = self
            .storage
            .insert_plan_with(plan, Args::NONE, &mut failed)?;
        match failed.first() {
            None => Ok(ids),
            Some(&(edge, error)) => {
                self.storage.delete_all(&ids);
                Err(PlanError::Relate { edge, error })
            }
        }
    }
}

impl Storage {
    /// Deletes every one of `ids` still alive.
    pub(crate) fn delete_all(&mut self, ids: &[Id]) {
        for &id in ids.iter().rev() {
            // Deleting one may have deleted others with it.
            let _ = self.delete(id);
        }
    }
}
