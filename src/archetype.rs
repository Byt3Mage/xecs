use std::ptr::NonNull;

use crate::{
    archetypes::{ArchetypeId, ArchetypeList, InsertEdge, RemoveEdge},
    component::{ComponentId, registry::Components, signature::Signature},
    ecs::Ecs,
    id::{
        Id,
        allocator::{IdAllocator, IdRecord},
    },
    memory::{RawBlock, RowLayout},
    row::RowSource,
};

pub(crate) struct Column {
    data: RawBlock,
    layout: RowLayout,
}

// SAFETY: a column uniquely owns its allocation, and holds only values of
// `HasMeta` types, which are `Send` and `Sync`, or values laid out by a runtime
// `Shape`, which are plain numbers and ids.
unsafe impl Send for Column {}
// SAFETY: as above; shared access only reads the values.
unsafe impl Sync for Column {}

impl Column {
    pub(crate) fn new(layout: RowLayout) -> Self {
        Self {
            data: layout.new_block(),
            layout,
        }
    }

    /// The value slot at `row`.
    ///
    /// # Safety
    /// `row` is within capacity.
    #[inline(always)]
    pub(crate) unsafe fn row(&self, row: u32) -> NonNull<u8> {
        unsafe { self.data.row(self.layout.size(), row) }
    }

    /// Release the allocation.
    ///
    /// # Safety
    /// `cap` is the column's current capacity.
    #[inline(always)]
    unsafe fn dealloc(&mut self, cap: u32) {
        unsafe { self.data.dealloc(self.layout, cap) };
    }

    #[inline(always)]
    pub(crate) unsafe fn grow(&mut self, old_cap: u32, new_cap: u32) {
        unsafe { self.data.grow(self.layout, old_cap, new_cap) };
    }
}

/// Rows of ids with one column per stored component.
pub struct TableData {
    ids: Vec<Id>,
    columns: Box<[Column]>,
}

impl TableData {
    pub(crate) fn new(columns: Box<[Column]>) -> Self {
        Self {
            ids: vec![],
            columns,
        }
    }

    #[inline(always)]
    pub(crate) fn ids(&self) -> &[Id] {
        &self.ids
    }

    #[inline(always)]
    pub(crate) fn len(&self) -> u32 {
        self.ids.len() as u32
    }

    #[inline(always)]
    pub(crate) fn num_cols(&self) -> usize {
        self.columns.len()
    }

    /// Borrow a column by index.
    #[inline(always)]
    pub(crate) fn column(&self, col: u32) -> &Column {
        &self.columns[col as usize]
    }

    /// The values of column `col`.
    ///
    /// # Safety
    /// Column `col` stores `T`.
    #[doc(hidden)]
    #[inline(always)]
    pub unsafe fn slice<T>(&self, col: usize) -> &[T] {
        // SAFETY: the column holds `len` initialized values of `T`.
        unsafe {
            std::slice::from_raw_parts(self.columns[col].data.ptr().cast().as_ptr(), self.ids.len())
        }
    }

    /// The values of column `col`, writable.
    ///
    /// # Safety
    /// Column `col` stores `T`, and nothing else accesses it while the
    /// result lives.
    #[doc(hidden)]
    #[inline(always)]
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn slice_mut<T>(&self, col: usize) -> &mut [T] {
        // SAFETY: the column holds `len` initialized values of `T`, and the
        // caller guarantees exclusive access.
        unsafe {
            std::slice::from_raw_parts_mut(
                self.columns[col].data.ptr().cast().as_ptr(),
                self.ids.len(),
            )
        }
    }

    /// The value of column `col` at `row`.
    ///
    /// # Safety
    /// Column `col` stores `T`, and `row` is within capacity.
    #[doc(hidden)]
    #[inline(always)]
    pub unsafe fn cell<T>(&self, col: usize, row: u32) -> NonNull<T> {
        // SAFETY: forwarded from the caller.
        unsafe { self.columns[col].row(row).cast() }
    }

    /// Ensure all columns have capacity for at least `additional` more rows.
    /// Column capacity always equals `ids.capacity()`.
    #[inline(always)]
    pub(crate) fn reserve(&mut self, additional: usize) {
        let old = self.ids.capacity() as u32;
        self.ids.reserve(additional);
        let new = self.ids.capacity() as u32;

        if new > old {
            // SAFETY: new > old, and old is the current capacity.
            self.columns
                .iter_mut()
                .for_each(|c| unsafe { c.grow(old, new) });
        }
    }

    /// Append a row slot for `id`. Columns are uninitialized at the new row.
    ///
    /// Returns the new row index.
    ///
    /// # Safety
    /// - The archetype has capacity for one more row (see [`reserve`](Self::reserve)).
    /// - Caller must initialize every column at the returned row before any read.
    pub(crate) unsafe fn push_row(&mut self, id: Id) -> u32 {
        let row = self.len();
        self.ids.push(id);
        row
    }

    /// Swap-remove `row`: the last row's values are copied into it and the
    /// archetype shrinks by one.
    ///
    /// Returns the id moved into `row`, if any.
    ///
    /// # Panics
    /// Panics if `row` is out of bounds.
    pub(crate) fn swap_remove_row(&mut self, row: u32) -> Option<Id> {
        let _ = self.ids.swap_remove(row as usize);
        let last = self.len();

        if row == last {
            return None;
        }

        for col in self.columns.iter_mut() {
            // SAFETY: `row < last`, and `last` was the final initialized row,
            // so both are within capacity.
            unsafe { col.data.swap_remove(col.layout.size(), row, last) };
        }

        Some(self.ids[row as usize])
    }
}

impl Drop for TableData {
    fn drop(&mut self) {
        let cap = self.ids.capacity() as u32;
        // SAFETY: `cap` is every column's capacity.
        self.columns
            .iter_mut()
            .for_each(|c| unsafe { c.dealloc(cap) });
    }
}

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
