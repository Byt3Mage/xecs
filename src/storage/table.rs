use std::{
    alloc::Layout,
    ops::{Deref, DerefMut, Index, IndexMut},
    ptr::NonNull,
};

use crate::{
    id::{Id, IdMap},
    macros::declare_id,
    memory::{Column, RowLayout, TableData},
    schema::{DefaultFn, Shape},
    storage::{Tick, component::unassigned},
    utils::KeySlot,
};

declare_id!(TableId, "T");

/// How a table stores its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowStorage {
    /// One column per field. Scanning one field reads only that field.
    Columns,
    /// One column of whole rows. Reading a whole row reads one place.
    Rows,
}

/// The ticks of one table: of the last row added or removed, and of the
/// last write to each column. Columns are in field order, or one column of
/// whole rows.
#[derive(Clone, Copy)]
pub struct TableTicks<'a>(pub(crate) &'a TableData);

impl TableTicks<'_> {
    /// The tick of the last row added or removed.
    #[inline]
    pub fn rows(&self) -> Tick {
        Tick(self.0.rows_written())
    }

    /// The tick of the last write to column `col`.
    #[inline]
    pub fn column(&self, col: usize) -> Option<Tick> {
        self.0.columns.get(col).map(|c| Tick(c.written()))
    }

    /// The latest tick of the rows and every column.
    #[inline]
    pub fn latest(&self) -> Tick {
        Tick(self.0.latest())
    }
}

/// One field of a table's row: where it lies and how it is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldDef {
    pub offset: usize,
    pub layout: Layout,
}

impl FieldDef {
    #[inline]
    pub const fn new(offset: usize, layout: Layout) -> Self {
        Self { offset, layout }
    }
}

/// What storage needs to store a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableDef<'a> {
    /// The layout of one row.
    pub row: Layout,
    /// The fields of a row, in order. A table without fields records only
    /// which ids it holds.
    pub fields: &'a [FieldDef],
    pub storage: RowStorage,
}

/// A table definition is not valid. `usize` values are field indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TableDefError {
    #[error("field {0} is zero-sized")]
    ZeroSized(usize),
    #[error("field {0} lies outside the row")]
    OutOfRow(usize),
    #[error("field {0} is not aligned for its layout")]
    Misaligned(usize),
    #[error("field {0} is aligned more strictly than the row")]
    OverAligned(usize),
    #[error("fields {0} and {1} overlap")]
    Overlap(usize, usize),
}

impl TableDef<'_> {
    /// Checks that every field has a size, lies within the row, is aligned
    /// for its layout and no more strictly than the row, and overlaps no
    /// other field.
    pub const fn check(&self) -> Result<(), TableDefError> {
        let mut i = 0;
        while i < self.fields.len() {
            let f = self.fields[i];
            if f.layout.size() == 0 {
                return Err(TableDefError::ZeroSized(i));
            }
            if f.layout.align() > self.row.align() {
                return Err(TableDefError::OverAligned(i));
            }
            if !f.offset.is_multiple_of(f.layout.align()) {
                return Err(TableDefError::Misaligned(i));
            }
            match f.offset.checked_add(f.layout.size()) {
                Some(end) if end <= self.row.size() => {}
                _ => return Err(TableDefError::OutOfRow(i)),
            }

            let mut j = 0;
            while j < i {
                let g = self.fields[j];
                let apart = ((f.offset + f.layout.size()) <= g.offset)
                    || ((g.offset + g.layout.size()) <= f.offset);
                if !apart {
                    return Err(TableDefError::Overlap(j, i));
                }
                j += 1;
            }
            i += 1;
        }
        Ok(())
    }
}

/// A static table: the slot holding its id, its path, which is its
/// identity, what storage registers, and what the schema registers.
#[derive(Debug)]
pub struct TableKey {
    slot: &'static KeySlot,
    path: &'static str,
    def: TableDef<'static>,
    aliases: &'static [&'static str],
    shape: &'static Shape,
    default: Option<DefaultFn>,
}

impl TableKey {
    /// The key of a table whose rows have the shape `shape`, with the default
    /// row `default` hands out, if any.
    #[doc(hidden)]
    pub const fn new(
        slot: &'static KeySlot,
        path: &'static str,
        aliases: &'static [&'static str],
        def: TableDef<'static>,
        shape: &'static Shape,
        default: Option<DefaultFn>,
    ) -> Self {
        if let Err(e) = def.check() {
            match e {
                TableDefError::ZeroSized(_) => panic!("a table's fields are not zero-sized"),
                _ => panic!("a table's fields lie apart within its row"),
            }
        }
        Self {
            slot,
            path,
            def,
            aliases,
            shape,
            default,
        }
    }

    /// The table's id, the same in every storage of the process.
    ///
    /// # Panics
    /// Panics if no storage has been created yet, or the key is not in
    /// `TABLE_KEYS`.
    #[inline(always)]
    pub fn id(&self) -> TableId {
        match TableId::from_raw(self.slot.load()) {
            Some(id) => id,
            None => unassigned("table", self.path),
        }
    }

    #[inline(always)]
    pub(crate) fn slot(&self) -> &'static KeySlot {
        self.slot
    }

    #[inline(always)]
    pub const fn path(&self) -> &'static str {
        self.path
    }

    #[inline(always)]
    pub const fn def(&self) -> TableDef<'static> {
        self.def
    }

    /// Former paths that still name this table.
    #[inline(always)]
    pub const fn aliases(&self) -> &'static [&'static str] {
        self.aliases
    }

    /// The shape of one row: a structure with one field per column.
    #[inline(always)]
    pub const fn shape(&self) -> &'static Shape {
        self.shape
    }

    /// What hands out the default row, if the table has one.
    #[inline(always)]
    pub const fn default(&self) -> Option<DefaultFn> {
        self.default
    }
}

/// Every static table. A table's id is its position.
#[linkme::distributed_slice]
pub static TABLE_KEYS: [&'static TableKey];

/// The row type of a table declared with `schema!`.
///
/// `Ref` and `Mut` view the whole table, with methods finding rows by id.
/// `RowRef` and `RowMut` view one row.
///
/// # Safety
/// - `KEY` is in `TABLE_KEYS`. Its row layout is `Self`'s, and its fields
///   are `Self`'s fields, in order, each at its offset with its layout.
/// - `view`, `view_mut`, `row`, and `row_mut` read the columns as `KEY`
///   stores them: column `i` holds field `i`, or column 0 holds whole rows.
/// - `row` and `row_mut` reach only the given row.
pub unsafe trait TableRow: Copy + 'static {
    /// The table, read-only.
    type Ref<'a>;
    /// The table, with writable columns.
    type Mut<'a>;
    /// One row, read-only.
    type RowRef<'a>;
    /// One row, writable.
    type RowMut<'a>;

    #[doc(hidden)]
    const KEY: &'static TableKey;

    /// # Safety
    /// `data` and `index` are this table's.
    #[doc(hidden)]
    unsafe fn view<'a>(data: &'a TableData, index: RowIndex<'a>) -> Self::Ref<'a>;

    /// # Safety
    /// `data` and `index` are this table's, and nothing else accesses its
    /// columns while the result lives.
    #[doc(hidden)]
    unsafe fn view_mut<'a>(data: &'a TableData, index: RowIndex<'a>) -> Self::Mut<'a>;

    /// # Safety
    /// `data` is this table's, and `row` is one of its rows.
    #[doc(hidden)]
    unsafe fn row<'a>(data: &'a TableData, row: u32) -> Self::RowRef<'a>;

    /// # Safety
    /// `data` is this table's, `row` is one of its rows, and nothing else
    /// accesses the row while the result lives.
    #[doc(hidden)]
    unsafe fn row_mut<'a>(data: &'a TableData, row: u32) -> Self::RowMut<'a>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct ColRef<'a, T>(pub &'a [T]);

impl<T> Deref for ColRef<'_, T> {
    type Target = [T];

    #[inline(always)]
    fn deref(&self) -> &[T] {
        self.0
    }
}

impl<T> Index<u32> for ColRef<'_, T> {
    type Output = T;

    #[inline(always)]
    fn index(&self, index: u32) -> &T {
        &self.0[index as usize]
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct ColMut<'a, T>(pub &'a mut [T]);

impl<T> Deref for ColMut<'_, T> {
    type Target = [T];

    #[inline(always)]
    fn deref(&self) -> &[T] {
        self.0
    }
}

impl<T> DerefMut for ColMut<'_, T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T] {
        self.0
    }
}

impl<T> Index<u32> for ColMut<'_, T> {
    type Output = T;

    #[inline(always)]
    fn index(&self, index: u32) -> &T {
        &self.0[index as usize]
    }
}

impl<T> IndexMut<u32> for ColMut<'_, T> {
    #[inline(always)]
    fn index_mut(&mut self, index: u32) -> &mut T {
        &mut self.0[index as usize]
    }
}

/// The ids of a table's rows and the row of each id.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct RowIndex<'a> {
    ids: &'a [Id],
    index: &'a IdMap<u32>,
}

impl<'a> RowIndex<'a> {
    /// The id of each row.
    #[inline(always)]
    pub fn ids(self) -> &'a [Id] {
        self.ids
    }

    /// The row of `id`, if the table holds one.
    #[inline(always)]
    pub fn find(self, id: Id) -> Option<u32> {
        self.index.get(id)
    }
}

/// One registered table.
pub(crate) struct TableRecord {
    row: Layout,
    fields: Box<[FieldDef]>,
    storage: RowStorage,
    pub(crate) rows: TableRows,
}

impl TableRecord {
    /// The record of a table defined by `def`, which is valid.
    pub(crate) fn new(def: TableDef<'_>) -> Self {
        Self {
            row: def.row,
            fields: def.fields.into(),
            storage: def.storage,
            rows: TableRows::new(def),
        }
    }

    #[inline(always)]
    pub(crate) fn def(&self) -> TableDef<'_> {
        TableDef {
            row: self.row,
            fields: &self.fields,
            storage: self.storage,
        }
    }

    /// The table's definition and its rows, writable.
    #[inline(always)]
    pub(crate) fn split_mut(&mut self) -> (TableDef<'_>, &mut TableRows) {
        let def = TableDef {
            row: self.row,
            fields: &self.fields,
            storage: self.storage,
        };
        (def, &mut self.rows)
    }
}

/// The rows of one table, at most one per id.
pub(crate) struct TableRows {
    data: TableData,
    index: IdMap<u32>,
}

impl TableRows {
    /// No rows, stored as `def` describes.
    fn new(def: TableDef<'_>) -> Self {
        let columns: Box<[Column]> = match def.storage {
            RowStorage::Columns => def
                .fields
                .iter()
                .map(|f| Column::new(RowLayout::new(f.layout).expect("fields have sizes")))
                .collect(),
            RowStorage::Rows => RowLayout::new(def.row)
                .map(Column::new)
                .into_iter()
                .collect(),
        };
        Self {
            data: TableData::new(columns),
            index: IdMap::default(),
        }
    }

    #[inline(always)]
    pub(crate) fn index(&self) -> RowIndex<'_> {
        RowIndex {
            ids: self.data.ids(),
            index: &self.index,
        }
    }

    /// The table as `T`.
    ///
    /// # Safety
    /// These are `T`'s rows.
    #[inline(always)]
    pub(crate) unsafe fn view<T: TableRow>(&self) -> T::Ref<'_> {
        // SAFETY: forwarded from the caller.
        unsafe { T::view(&self.data, self.index()) }
    }

    /// The table as `T`, with writable columns.
    ///
    /// # Safety
    /// These are `T`'s rows, and nothing else accesses their columns while
    /// the result lives.
    #[inline(always)]
    pub(crate) unsafe fn view_mut<T: TableRow>(&self) -> T::Mut<'_> {
        // SAFETY: forwarded from the caller.
        unsafe { T::view_mut(&self.data, self.index()) }
    }

    /// The rows' storage, for their ticks.
    #[inline(always)]
    pub(crate) fn data(&self) -> &TableData {
        &self.data
    }

    /// Copies the row at `src` into `id`'s row, adding one when the table
    /// holds none for `id`.
    ///
    /// # Safety
    /// - `def` is the table's definition.
    /// - `src` points to one valid row, laid out as `def` describes.
    #[inline(always)]
    pub(crate) unsafe fn put(&mut self, def: TableDef<'_>, id: Id, src: *const u8, tick: u64) {
        let row = match self.index.get(id) {
            Some(row) => row,
            None => {
                self.data.reserve(1);
                // SAFETY: one row is reserved, and every column is written
                // below.
                let row = unsafe { self.data.push_row(id, tick) };
                self.index.insert(id, row);
                row
            }
        };

        self.data.stamp_all(tick);

        match def.storage {
            RowStorage::Rows => {
                if def.row.size() != 0 {
                    // SAFETY: column 0 stores whole rows, and `row` is within
                    // capacity.
                    unsafe {
                        let dst = self.data.column(0).row(row).as_ptr();
                        src.copy_to_nonoverlapping(dst, def.row.size());
                    }
                }
            }
            RowStorage::Columns => {
                for (i, f) in def.fields.iter().enumerate() {
                    // SAFETY: column `i` stores field `i`, which lies at its
                    // offset in `src`, and `row` is within capacity.
                    unsafe {
                        let dst = self.data.column(i as u32).row(row).as_ptr();
                        src.add(f.offset)
                            .copy_to_nonoverlapping(dst, f.layout.size());
                    }
                }
            }
        }
    }

    /// Copies `id`'s row into `dst`. Returns whether the table holds a row
    /// for `id`. Whole stored rows are copied in one piece, padding included;
    /// stored columns are copied field by field, leaving bytes of `dst`
    /// outside every field as they are.
    ///
    /// # Safety
    /// - `def` is the table's definition.
    /// - `dst` is writable for one row, laid out as `def` describes.
    #[inline(always)]
    pub(crate) unsafe fn read(&self, def: TableDef<'_>, id: Id, dst: *mut u8) -> bool {
        let Some(row) = self.index.get(id) else {
            return false;
        };

        match def.storage {
            RowStorage::Rows => {
                if def.row.size() != 0 {
                    // SAFETY: column 0 stores whole rows, and `row` is a row
                    // of the table.
                    unsafe {
                        let src = self.data.column(0).row(row).as_ptr();
                        src.copy_to_nonoverlapping(dst, def.row.size());
                    }
                }
            }
            RowStorage::Columns => {
                for (i, f) in def.fields.iter().enumerate() {
                    // SAFETY: column `i` stores field `i`, which goes to its
                    // offset in `dst`, and `row` is a row of the table.
                    unsafe {
                        let src = self.data.column(i as u32).row(row).as_ptr();
                        src.copy_to_nonoverlapping(dst.add(f.offset), f.layout.size());
                    }
                }
            }
        }
        true
    }

    /// Calls `f` with each field's offset within a row and where `id`'s
    /// value of it lies. Returns whether the table holds a row for `id`.
    ///
    /// `def` is the table's definition.
    pub(crate) fn fields_of(
        &self,
        def: TableDef<'_>,
        id: Id,
        mut f: impl FnMut(usize, NonNull<u8>),
    ) -> bool {
        let Some(row) = self.index.get(id) else {
            return false;
        };

        for (i, field) in def.fields.iter().enumerate() {
            // SAFETY: `row` is a row of the table, and the field lies at its
            // offset within a whole stored row, or alone in its column.
            let value = unsafe {
                match def.storage {
                    RowStorage::Rows => self.data.column(0).row(row).add(field.offset),
                    RowStorage::Columns => self.data.column(i as u32).row(row),
                }
            };
            f(field.offset, value);
        }
        true
    }

    /// Removes `id`'s row, moving the last row into its place. Returns
    /// whether the table held a row for `id`.
    pub(crate) fn evict(&mut self, id: Id, tick: u64) -> bool {
        let Some(row) = self.index.get(id) else {
            return false;
        };
        if let Some(moved) = self.data.swap_remove_row(row, tick) {
            self.index.insert(moved, row);
        }
        self.index.remove(id.index);
        true
    }
}
