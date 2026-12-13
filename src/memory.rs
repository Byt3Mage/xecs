use std::{
    alloc::{Layout, alloc, dealloc, handle_alloc_error, realloc},
    ptr::NonNull,
};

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
    #[inline(always)]
    pub const fn of<T: Copy + 'static>() -> Self {
        const { assert!(size_of::<T>() > 0, "ZSTs have no row layout") };
        Self(Layout::new::<T>())
    }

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
    pub const fn inner(self) -> Layout {
        self.0
    }

    #[inline(always)]
    pub const fn size(&self) -> usize {
        self.0.size()
    }

    #[inline(always)]
    pub const fn align(&self) -> usize {
        self.0.align()
    }

    #[inline(always)]
    pub const fn is_zst(&self) -> bool {
        self.0.size() == 0
    }

    /// `self` followed by `next`, padded to the combined alignment, and the
    /// offset of `next`.
    #[inline(always)]
    pub const fn extend(&self, next: Layout) -> Result<(Self, usize), LayoutOverflow> {
        match self.0.extend(next) {
            Ok((l, off)) => Ok((Self(l.pad_to_align()), off)),
            Err(_) => Err(LayoutOverflow),
        }
    }

    #[inline(always)]
    pub const fn pad_to_align(&self) -> Self {
        Self(self.0.pad_to_align())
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
