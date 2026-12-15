use std::ptr::NonNull;

use crate::{
    archetypes::{ArchetypeId, ArchetypeList, InsertEdge, RemoveEdge},
    component::{ComponentId, registry::Components, signature::Signature},
    ecs::Ecs,
    id::{
        Id,
        allocator::{IdAllocator, IdRecord},
    },
    memory::{Column, TableData},
    row::RowSource,
};

pub struct Archetype {
    /// Every component the archetype holds, tags included. The archetype's identity.
    pub(crate) sig: Signature,
    /// Components with a column, ascending. `cols[i]` is stored in column `i`.
    pub(crate) cols: Box<[ComponentId]>,
    pub(crate) data: TableData,
}

impl Archetype {
    pub(crate) fn create(id: ArchetypeId, components: &mut Components, sig: Signature) -> Self {
        let mut cols = Vec::new();
        let mut columns = Vec::new();

        for &cid in sig.iter() {
            let ci = &mut components[cid];
            ci.insert_archetype(id);
            if let Some(row) = ci.row {
                cols.push(cid);
                columns.push(Column::new(row));
            }
        }

        Self {
            sig,
            cols: cols.into(),
            data: TableData::new(columns.into()),
        }
    }

    /// The archetype with no components.
    pub(crate) fn empty() -> Self {
        Self {
            sig: Signature::from([]),
            cols: Box::new([]),
            data: TableData::new(Box::new([])),
        }
    }

    #[inline]
    pub fn num_rows(&self) -> u32 {
        self.data.len()
    }

    #[inline]
    pub fn num_cols(&self) -> usize {
        self.data.num_cols()
    }

    #[inline(always)]
    pub(crate) fn ids(&self) -> &[Id] {
        self.data.ids()
    }

    #[inline]
    pub(crate) fn has_component(&self, id: ComponentId) -> bool {
        self.sig.has_id(&id)
    }

    /// The column index storing `id`, if this archetype has a column for it.
    #[inline]
    pub(crate) fn column_index(&self, id: ComponentId) -> Option<u32> {
        self.cols.binary_search(&id).ok().map(|i| i as u32)
    }

    /// Borrow a column by index.
    #[inline(always)]
    pub(crate) fn column(&self, col: u32) -> &Column {
        self.data.column(col)
    }

    #[inline(always)]
    pub(crate) fn column_ptr(&self, col: u32) -> NonNull<u8> {
        self.data.columns[col as usize].data.ptr()
    }
}

/// Writes `values` into the row at `r`, moving the row to `edge.dst` when
/// that is a different archetype.
///
/// # Safety
/// - `r` is live.
/// - `edge` was built for `r.archetype` and the set `values` writes.
pub(crate) unsafe fn insert(
    archetypes: &mut ArchetypeList,
    ids: &mut IdAllocator,
    r: IdRecord,
    edge: &InsertEdge,
    values: impl RowSource,
) {
    if edge.dst == r.archetype {
        // SAFETY: `r.row` is live, and the edge holds the column of each
        // sized field of the set, in field order.
        unsafe { values.write(&mut archetypes[r.archetype].data, edge.writes(), r.row) };
        return;
    }

    let (src, dst) = archetypes.get_2_mut(r.archetype, edge.dst);
    let id = src.data.ids[r.row as usize];

    dst.data.reserve(1);

    // SAFETY: one row is reserved, and every destination column is written
    // below.
    let dst_row = unsafe { dst.data.push_row(id) };

    for &[s, d] in edge.moves() {
        let (s, d) = (src.column(s), dst.column(d));
        // SAFETY:
        // - both columns hold the same component.
        // - `r.row` is live in `s`, and `dst_row` is within `d`'s capacity.
        unsafe {
            s.data
                .copy_rows(s.layout.size(), r.row, &d.data, dst_row, 1)
        };
    }

    // SAFETY: `dst_row` is within capacity, and the edge holds the column of
    // each sized field of the set, in field order.
    unsafe { values.write(&mut dst.data, edge.writes(), dst_row) };

    if let Some(moved) = src.data.swap_remove_row(r.row) {
        ids.set_location(moved, r);
    }

    ids.set_location(
        id,
        IdRecord {
            archetype: edge.dst,
            row: dst_row,
        },
    );
}

/// Moves `id`'s row to `edge.dst`, carrying the components it keeps. Does
/// nothing when `edge.dst` is the current archetype.
///
/// # Safety
/// - `id` is live at `r`.
/// - `edge` was built for `r.archetype`.
pub(crate) unsafe fn remove(
    archetypes: &mut ArchetypeList,
    ids: &mut IdAllocator,
    r: IdRecord,
    edge: &RemoveEdge,
) {
    if edge.dst == r.archetype {
        return;
    }

    let (src, dst) = archetypes.get_2_mut(r.archetype, edge.dst);
    let id = src.data.ids[r.row as usize];

    dst.data.reserve(1);

    // SAFETY: `edge.moves` covers every destination column and is applied below.
    let dst_row = unsafe { dst.data.push_row(id) };

    for &[s, d] in edge.moves.iter() {
        let (s, d) = (src.column(s), dst.column(d));
        // SAFETY:
        // - both columns hold the same component.
        // - `r.row` is live in `s`, and `dst_row` is within `d`'s capacity.
        unsafe {
            s.data
                .copy_rows(s.layout.size(), r.row, &d.data, dst_row, 1)
        };
    }

    if let Some(moved) = src.data.swap_remove_row(r.row) {
        ids.set_location(moved, r);
    }

    ids.set_location(
        id,
        IdRecord {
            archetype: edge.dst,
            row: dst_row,
        },
    );
}

/// Removes the row at `r`, moving the archetype's last row into its place.
///
/// # Panics
/// Panics if `r.row` is out of bounds for `r.archetype`.
pub(crate) fn remove_id(ecs: &mut Ecs, r: IdRecord) {
    if let Some(moved) = ecs.archetypes.list[r.archetype].data.swap_remove_row(r.row) {
        ecs.ids.set_location(moved, r);
    }
}

/// Appends a row for `id` holding `values`. Returns the new row index.
///
/// # Safety
/// - `archetype` has capacity for one more row.
/// - `writes` holds the column of each sized field of the set `values`
///   writes, in field order, and together they cover every column of
///   `archetype`.
pub(crate) unsafe fn create_row(
    archetype: &mut Archetype,
    id: Id,
    writes: &[u32],
    values: impl RowSource,
) -> u32 {
    // SAFETY: every column is written below, through `writes`.
    let row = unsafe { archetype.data.push_row(id) };
    // SAFETY: `row` is within capacity, and `writes` is as the caller states.
    unsafe { values.write(&mut archetype.data, writes, row) };
    row
}
