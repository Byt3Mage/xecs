use crate::utils::NonMaxU32;

const PAGE_BITS: u32 = 10;
const PAGE_SIZE: usize = 1 << PAGE_BITS;
const PAGE_MASK: u32 = (PAGE_SIZE as u32) - 1;

type Page = [Option<NonMaxU32>; PAGE_SIZE];

/// Rows keyed by id index. Pages of `PAGE_LEN` slots are allocated on first
/// use, so memory follows the index ranges in use rather than the largest
/// index.
#[derive(Default)]
pub(crate) struct PagedIndex {
    pages: Vec<Option<Box<Page>>>,
}

impl PagedIndex {
    /// The row stored for `index`.
    #[inline(always)]
    pub(crate) fn get(&self, index: u32) -> Option<u32> {
        let page = self.pages.get((index >> PAGE_BITS) as usize)?.as_deref()?;
        page[(index & PAGE_MASK) as usize].map(NonMaxU32::get)
    }

    /// Stores `row` for `index`, replacing any row stored for it.
    ///
    /// # Panics
    /// Panics if `row` is `u32::MAX`.
    #[inline]
    pub(crate) fn insert(&mut self, index: u32, row: u32) {
        let page = (index >> PAGE_BITS) as usize;

        if self.pages.len() <= page {
            self.pages.resize_with(page + 1, || None);
        }

        let page = self.pages[page].get_or_insert_with(|| {
            // SAFETY: an all-zero `Option<NonMaxU32>` is `None`.
            unsafe { Box::<Page>::new_zeroed().assume_init() }
        });

        page[(index & PAGE_MASK) as usize] =
            Some(NonMaxU32::new(row).expect("row index is u32::MAX"));
    }

    /// Removes the row stored for `index`, if any.
    #[inline]
    pub(crate) fn remove(&mut self, index: u32) {
        if let Some(Some(page)) = self.pages.get_mut((index >> PAGE_BITS) as usize) {
            page[(index & PAGE_MASK) as usize] = None;
        }
    }
}

const _: () = assert!(size_of::<Option<NonMaxU32>>() == size_of::<NonMaxU32>());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_resolve_across_pages() {
        let mut index = PagedIndex::default();
        let page = PAGE_SIZE as u32;
        let keys = [0, 1, page - 1, page, (5 * page) + 7];

        for (row, &k) in keys.iter().enumerate() {
            assert_eq!(index.get(k), None);
            index.insert(k, row as u32);
        }
        for (row, &k) in keys.iter().enumerate() {
            assert_eq!(index.get(k), Some(row as u32));
        }

        index.remove(page);
        index.remove(9 * page);
        assert_eq!(index.get(page), None);
        assert_eq!(index.get(3 * page), None);
        assert_eq!(index.get((5 * page) + 7), Some(4));
    }
}
