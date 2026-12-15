use ahash::AHashMap;

use crate::{
    load::{
        PLACEHOLDER,
        plan::{ColumnAt, Group, ItemAt, Places, Plan, PlanEdge, Row},
    },
    storage::{ComponentId, RelationId, TableId},
};

/// What a place in a value stands for: a record of the draft, by index,
/// written as its `Id`, or a parameter of the template being compiled,
/// written as a whole value of the parameter's shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ref {
    Record(u32),
    Param(u32),
}

/// A value: its bytes, and the places in them, by offset, that stand for
/// records or parameters. Bytes at those places are placeholders.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Value {
    pub(crate) bytes: Vec<u8>,
    pub(crate) refs: Vec<(u32, Ref)>,
}

impl Value {
    /// The value with each record it refers to mapped by `record`, and each
    /// parameter replaced by its value in `args`.
    fn substitute(&self, record: impl Fn(u32) -> u32, args: &[Value]) -> Value {
        let mut out = Value {
            bytes: self.bytes.clone(),
            refs: Vec::with_capacity(self.refs.len()),
        };
        for &(at, r) in &self.refs {
            match r {
                Ref::Record(i) => out.refs.push((at, Ref::Record(record(i)))),
                Ref::Param(p) => {
                    let arg = &args[p as usize];
                    let start = at as usize;
                    out.bytes[start..(start + arg.bytes.len())].copy_from_slice(&arg.bytes);
                    out.refs
                        .extend(arg.refs.iter().map(|&(offset, r)| ((at + offset), r)));
                }
            }
        }
        out
    }
}

/// One record: its components and table rows, each sorted by id.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct DraftRecord {
    pub(crate) components: Vec<(ComponentId, Value)>,
    pub(crate) rows: Vec<(TableId, Value)>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DraftEdge {
    pub(crate) rel: RelationId,
    pub(crate) source: u32,
    pub(crate) target: Ref,
    pub(crate) payload: Value,
}

/// Records built up one entry at a time, as text declares them, then laid
/// out as a plan. A later value of a component or table replaces an earlier
/// one.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Draft {
    pub(crate) records: Vec<DraftRecord>,
    /// In the order they are related.
    pub(crate) edges: Vec<DraftEdge>,
}

/// Puts `value` under `key` in `entries`, sorted by key, replacing any
/// value there.
fn put<K: Ord + Copy>(entries: &mut Vec<(K, Value)>, key: K, value: Value) {
    match entries.binary_search_by_key(&key, |&(k, _)| k) {
        Ok(i) => entries[i].1 = value,
        Err(i) => entries.insert(i, (key, value)),
    }
}

impl Draft {
    /// A draft of `records` records holding nothing.
    pub(crate) fn new(records: usize) -> Self {
        Self {
            records: vec![DraftRecord::default(); records],
            edges: Vec::new(),
        }
    }

    pub(crate) fn set_component(&mut self, record: u32, c: ComponentId, value: Value) {
        put(&mut self.records[record as usize].components, c, value);
    }

    pub(crate) fn set_row(&mut self, record: u32, t: TableId, value: Value) {
        put(&mut self.records[record as usize].rows, t, value);
    }

    pub(crate) fn push_edge(&mut self, edge: DraftEdge) {
        self.edges.push(edge);
    }

    /// Spreads `template` into `record`: its root's values are written to
    /// `record`, replacing any there, its other records are added after
    /// this draft's, and its edges follow this draft's. Each parameter is
    /// replaced by its value in `args`, whose records are this draft's.
    pub(crate) fn spread(&mut self, record: u32, template: &Draft, args: &[Value]) {
        let base = self.records.len() as u32;
        let map = |i: u32| match i {
            0 => record,
            i => base + (i - 1),
        };

        let (root, others) = template
            .records
            .split_first()
            .expect("a template has a root record");
        for (c, value) in &root.components {
            self.set_component(record, *c, value.substitute(map, args));
        }
        for (t, value) in &root.rows {
            self.set_row(record, *t, value.substitute(map, args));
        }
        for other in others {
            self.records.push(DraftRecord {
                components: other
                    .components
                    .iter()
                    .map(|(c, v)| (*c, v.substitute(map, args)))
                    .collect(),
                rows: other
                    .rows
                    .iter()
                    .map(|(t, v)| (*t, v.substitute(map, args)))
                    .collect(),
            });
        }

        for e in &template.edges {
            let target = match e.target {
                Ref::Record(i) => Ref::Record(map(i)),
                Ref::Param(p) => match args[p as usize].refs.as_slice() {
                    &[(0, r)] => r,
                    _ => unreachable!("an `Id` value refers to one record or parameter"),
                },
            };
            self.edges.push(DraftEdge {
                rel: e.rel,
                source: map(e.source),
                target,
                payload: e.payload.substitute(map, args),
            });
        }
    }

    /// The draft laid out as a plan of `storage`, and the places in it that
    /// stand for parameters, each with its parameter.
    pub(crate) fn finish(&self, storage: u32) -> (Plan, Places<u32>) {
        let mut plan = Plan::new(storage, self.records.len() as u32);
        let mut slots = Places::default();

        let mut groups: AHashMap<Vec<ComponentId>, u32> = AHashMap::new();
        for (r, record) in self.records.iter().enumerate() {
            let components: Vec<ComponentId> = record.components.iter().map(|&(c, _)| c).collect();
            let g = *groups.entry(components).or_insert_with_key(|components| {
                plan.groups.push(Group {
                    components: components.clone(),
                    records: Vec::new(),
                    columns: record
                        .components
                        .iter()
                        .filter(|(_, v)| !v.bytes.is_empty())
                        .map(|&(c, _)| (c, Vec::new()))
                        .collect(),
                });
                (plan.groups.len() - 1) as u32
            });

            let group = &mut plan.groups[g as usize];
            let row = group.records.len() as u32;
            group.records.push(r as u32);
            let sized = record
                .components
                .iter()
                .filter(|(_, v)| !v.bytes.is_empty());
            for (column, (_, value)) in sized.enumerate() {
                group.columns[column].1.extend_from_slice(&value.bytes);
                for &(offset, at) in &value.refs {
                    let place = ColumnAt {
                        group: g,
                        column: column as u32,
                        row,
                        offset,
                    };
                    match at {
                        Ref::Record(i) => plan.refs.columns.push((place, i)),
                        Ref::Param(p) => slots.columns.push((place, p)),
                    }
                }
            }

            for (t, value) in &record.rows {
                let item = plan.rows.len() as u32;
                let start = plan.row_bytes.len();
                plan.row_bytes.extend_from_slice(&value.bytes);
                plan.rows.push(Row {
                    table: *t,
                    record: r as u32,
                    bytes: start..plan.row_bytes.len(),
                });
                place_refs(value, item, &mut plan.refs.rows, &mut slots.rows);
            }
        }

        for (i, e) in self.edges.iter().enumerate() {
            let item = i as u32;
            let start = plan.payload_bytes.len();
            plan.payload_bytes.extend_from_slice(&e.payload.bytes);
            plan.edges.push(PlanEdge {
                rel: e.rel,
                source: e.source,
                target: PLACEHOLDER,
                payload: start..plan.payload_bytes.len(),
            });
            place_refs(
                &e.payload,
                item,
                &mut plan.refs.payloads,
                &mut slots.payloads,
            );
            let at = ItemAt { item, offset: 0 };
            match e.target {
                Ref::Record(r) => plan.refs.targets.push((at, r)),
                Ref::Param(p) => slots.targets.push((at, p)),
            }
        }

        plan.refs.sort();
        slots.sort();
        (plan, slots)
    }
}

/// Adds the places of `value`, in item `item`, to `refs` or `slots`.
fn place_refs(
    value: &Value,
    item: u32,
    refs: &mut Vec<(ItemAt, u32)>,
    slots: &mut Vec<(ItemAt, u32)>,
) {
    for &(offset, at) in &value.refs {
        let place = ItemAt { item, offset };
        match at {
            Ref::Record(i) => refs.push((place, i)),
            Ref::Param(p) => slots.push((place, p)),
        }
    }
}
