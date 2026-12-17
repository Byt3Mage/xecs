use std::{
    alloc::{Layout, alloc, dealloc, handle_alloc_error, realloc},
    ptr::NonNull,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::Id;

/// The layout would exceed `isize::MAX` bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, thiserror::Error)]
#[error("layout size overflows isize")]
pub struct LayoutOverflow;

/// One element's layout, padded to its alignment so that `size * n`
/// addresses row `n`.
///
/// Held once by the structure that owns a block rather than per buffer,
/// so a block is one pointer.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[repr(transparent)]
pub struct RowLayout(Layout);

impl RowLayout {
    /// The row layout of `layout`, padded to its alignment, or `None` when
    /// `layout` is zero-sized.
    #[inline]
    pub const fn new(layout: Layout) -> Option<Self> {
        match layout.size() {
            0 => None,
            _ => Some(Self(layout.pad_to_align())),
        }
    }

    #[inline(always)]
    pub const fn size(&self) -> usize {
        self.0.size()
    }

    #[inline(always)]
    pub const fn align(&self) -> usize {
        self.0.align()
    }

    /// Layout of `n` contiguous rows.
    #[inline]
    pub const fn array(&self, n: u32) -> Result<Layout, LayoutOverflow> {
        match self.size().checked_mul(n as usize) {
            Some(size) => match Layout::from_size_align(size, self.align()) {
                Ok(layout) => Ok(layout),
                Err(_) => Err(LayoutOverflow),
            },
            None => Err(LayoutOverflow),
        }
    }

    #[inline(always)]
    pub(crate) fn dangling_ptr(&self) -> NonNull<u8> {
        self.0.dangling_ptr()
    }

    #[inline(always)]
    pub(crate) fn new_block(&self) -> RawBlock {
        RawBlock {
            ptr: self.0.dangling_ptr(),
        }
    }
}

/// Untyped storage for rows of one `RowLayout`. Capacity is tracked by
/// the owner. At capacity zero nothing is allocated, and the pointer is
/// dangling and aligned for the layout.
///
/// Elements are `Copy`, so rows are plain bytes. A row may be overwritten
/// or abandoned without any cleanup, and relocation is a byte copy.
#[repr(transparent)]
pub(crate) struct RawBlock {
    ptr: NonNull<u8>,
}

impl RawBlock {
    #[inline(always)]
    pub(crate) fn ptr(&self) -> NonNull<u8> {
        self.ptr
    }

    /// Grow to hold exactly `new_cap` rows.
    ///
    /// # Safety
    /// - `old_cap` is this block's current capacity under `rl`.
    /// - `new_cap > old_cap`.
    pub(crate) unsafe fn grow(&mut self, rl: RowLayout, old_cap: u32, new_cap: u32) {
        debug_assert!(new_cap > old_cap);

        let layout = rl.array(new_cap).expect("capacity overflow");

        // SAFETY: `layout` has non-zero size, since `new_cap > 0` and rows
        // are never zero-sized. On the realloc path `self.ptr` came from
        // `rl.array(old_cap)` per the caller's obligation.
        let ptr = unsafe {
            match old_cap {
                0 => alloc(layout),
                old => realloc(
                    self.ptr.as_ptr(),
                    rl.array(old).expect("capacity overflow"),
                    layout.size(),
                ),
            }
        };

        self.ptr = NonNull::new(ptr).unwrap_or_else(|| handle_alloc_error(layout));
    }

    /// Release the allocation.
    ///
    /// # Safety
    /// `cap` is this block's current capacity under `rl`.
    pub(crate) unsafe fn dealloc(&mut self, rl: RowLayout, cap: u32) {
        if cap == 0 {
            return;
        }
        // SAFETY: `self.ptr` came from `rl.array(cap)`
        unsafe { dealloc(self.ptr.as_ptr(), rl.array(cap).expect("capacity overflow")) };
        self.ptr = rl.dangling_ptr();
    }

    /// The address of row `i`.
    ///
    /// # Safety
    /// `i <= cap`, and `stride` is the size of this block's row layout.
    #[inline(always)]
    pub(crate) unsafe fn row(&self, stride: usize, i: u32) -> NonNull<u8> {
        // SAFETY: the offset stays within or one past the allocation.
        unsafe { self.ptr.add(i as usize * stride) }
    }

    /// Copy `count` rows within this block. Ranges may overlap.
    ///
    /// # Safety
    /// Both ranges are within capacity, and `stride` is the size of this
    /// block's row layout.
    #[inline]
    pub(crate) unsafe fn shift(&mut self, stride: usize, src: u32, dst: u32, count: u32) {
        unsafe {
            let src = self.row(stride, src);
            let dst = self.row(stride, dst);
            src.copy_to(dst, (count as usize) * stride);
        }
    }

    /// Copy `count` rows into another block.
    ///
    /// # Safety
    /// Both blocks have row size `stride`; both ranges are within their
    /// capacities; the blocks are distinct allocations.
    #[inline]
    pub(crate) unsafe fn copy_rows(
        &self,
        stride: usize,
        src: u32,
        dest: &RawBlock,
        dst: u32,
        count: u32,
    ) {
        unsafe {
            let src = self.row(stride, src);
            let dst = dest.row(stride, dst);
            src.copy_to_nonoverlapping(dst, (count as usize) * stride);
        }
    }

    /// Overwrite row `at` with row `last`, mirroring `Vec::swap_remove`
    /// for an owner whose length is tracked elsewhere. The owner's length
    /// becomes `last`.
    ///
    /// # Safety
    /// `at <= last`, both are within capacity, and `stride` is the size of
    /// this block's row layout.
    #[inline]
    pub(crate) unsafe fn swap_remove(&mut self, stride: usize, at: u32, last: u32) {
        unsafe { self.shift(stride, last, at, 1) };
    }
}

pub(crate) struct Column {
    pub(crate) data: RawBlock,
    pub(crate) layout: RowLayout,
    /// The tick of the last write to any value of the column.
    written: AtomicU64,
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
            written: AtomicU64::new(0),
        }
    }

    /// Records a write to the column at `tick`.
    #[inline(always)]
    pub(crate) fn stamp(&self, tick: u64) {
        self.written.store(tick, Ordering::Relaxed);
    }

    /// The tick of the last write to the column.
    #[inline(always)]
    pub(crate) fn written(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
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
    pub(crate) ids: Vec<Id>,
    pub(crate) columns: Box<[Column]>,
    /// The tick of the last row added or removed.
    rows: u64,
}

impl TableData {
    pub(crate) fn new(columns: Box<[Column]>) -> Self {
        Self {
            ids: vec![],
            columns,
            rows: 0,
        }
    }

    /// The tick of the last row added or removed.
    #[inline(always)]
    pub(crate) fn rows_written(&self) -> u64 {
        self.rows
    }

    /// The latest tick of the rows and every column.
    #[inline]
    pub(crate) fn latest(&self) -> u64 {
        self.columns
            .iter()
            .map(Column::written)
            .fold(self.rows, u64::max)
    }

    /// Records a write at `tick` to each column of `cols`.
    #[inline(always)]
    pub(crate) fn stamp(&self, cols: &[u32], tick: u64) {
        for &col in cols {
            self.columns[col as usize].stamp(tick);
        }
    }

    /// Records a write at `tick` to every column.
    #[inline(always)]
    pub(crate) fn stamp_all(&self, tick: u64) {
        for column in &self.columns {
            column.stamp(tick);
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
    /// Column `col` stores `T`, and `row` is a row of the table.
    #[doc(hidden)]
    #[inline(always)]
    pub unsafe fn at<T>(&self, col: usize, row: u32) -> &T {
        // SAFETY: the column holds an initialized `T` at `row`.
        unsafe { self.columns[col].row(row).cast().as_ref() }
    }

    /// The value of column `col` at `row`, writable.
    ///
    /// # Safety
    /// Column `col` stores `T`, `row` is a row of the table, and nothing
    /// else accesses the value while the result lives.
    #[doc(hidden)]
    #[inline(always)]
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn at_mut<T>(&self, col: usize, row: u32) -> &mut T {
        // SAFETY: the column holds an initialized `T` at `row`, and the
        // caller guarantees exclusive access.
        unsafe { self.columns[col].row(row).cast().as_mut() }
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

    /// Append a row slot for `id` at `tick`. Columns are uninitialized at the
    /// new row.
    ///
    /// Returns the new row index.
    ///
    /// # Safety
    /// - The archetype has capacity for one more row (see [`reserve`](Self::reserve)).
    /// - Caller must initialize every column at the returned row before any read.
    pub(crate) unsafe fn push_row(&mut self, id: Id, tick: u64) -> u32 {
        let row = self.len();
        self.ids.push(id);
        self.rows = tick;
        row
    }

    /// Swap-remove `row`: the last row's values are copied into it and the
    /// archetype shrinks by one.
    ///
    /// Returns the id moved into `row`, if any.
    ///
    /// # Panics
    /// Panics if `row` is out of bounds.
    pub(crate) fn swap_remove_row(&mut self, row: u32, tick: u64) -> Option<Id> {
        let _ = self.ids.swap_remove(row as usize);
        self.rows = tick;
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
