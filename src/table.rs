use std::{
    borrow::Cow,
    mem::MaybeUninit,
    ops::{Deref, DerefMut, Index, IndexMut},
    sync::LazyLock,
};

use ahash::AHashMap;

use crate::{
    InvalidValue, Native, Shape,
    archetype::{Column, TableData},
    component::is_valid_name,
    id::{Id, allocator::NotAlive},
    macros::declare_id,
    memory::RowLayout,
    shape::{Field, Kind},
    utils::{KeySlot, NonMaxU32, StaticKey, Statics},
};

declare_id!(TableId, "T");

/// A static table declared with `schema!`.
#[derive(Debug)]
pub struct TableKey {
    slot: &'static KeySlot,
    path: &'static str,
    aliases: &'static [&'static str],
    shape: &'static Shape,
}

impl TableKey {
    #[doc(hidden)]
    pub const fn new(
        slot: &'static KeySlot,
        path: &'static str,
        aliases: &'static [&'static str],
        shape: &'static Shape,
    ) -> Self {
        Self {
            slot,
            path,
            aliases,
            shape,
        }
    }

    /// The table's id, identical in every `Ecs`.
    ///
    /// # Panics
    /// Panics if this key is not in `TABLE_KEYS`.
    #[inline(always)]
    pub fn id(&self) -> TableId {
        match TableId::from_raw(self.slot.load()) {
            Some(t) => t,
            None => self.init_id(),
        }
    }

    #[cold]
    #[inline(never)]
    fn init_id(&self) -> TableId {
        statics();
        match TableId::from_raw(self.slot.load()) {
            Some(t) => t,
            None => panic!("key `{}` is not in TABLE_KEYS", self.path),
        }
    }

    #[inline]
    pub const fn path(&self) -> &'static str {
        self.path
    }

    /// The shape of one row: a structure with one field per column.
    #[inline]
    pub const fn shape(&self) -> &'static Shape {
        self.shape
    }
}

impl StaticKey for TableKey {
    const KIND: &'static str = "table";

    #[inline]
    fn slot(&self) -> &KeySlot {
        self.slot
    }

    #[inline]
    fn path(&self) -> &'static str {
        self.path
    }

    #[inline]
    fn aliases(&self) -> &'static [&'static str] {
        self.aliases
    }
}

/// Every static table declared with `schema!`.
#[linkme::distributed_slice]
pub static TABLE_KEYS: [&'static TableKey];

fn statics() -> &'static Statics<TableKey> {
    static STATICS: LazyLock<Statics<TableKey>> = LazyLock::new(|| Statics::new(&TABLE_KEYS));
    &STATICS
}

/// Every static table, sorted by name. A table's id is its index.
pub fn static_tables() -> &'static [&'static TableKey] {
    &statics().keys
}

/// The row type of a table declared with `schema!`. Each field is stored in
/// its own column.
///
/// # Safety
/// - `Self::SHAPE` is a structure listing every field of `Self`, none
///   zero-sized.
/// - `KEY` is in `TABLE_KEYS`, with `Self::SHAPE` as its shape.
/// - `cols`, `cols_mut`, `row_ref`, and `row_mut` view column `i` as the
///   field `i` of `SHAPE`.
pub unsafe trait TableDef: Native {
    /// A shared slice of each column, named by its field.
    type Cols<'a>;
    /// A unique slice of each column, named by its field.
    type ColsMut<'a>;
    /// A shared reference to each field of one row.
    type Ref<'a>;
    /// A unique reference to each field of one row.
    type Mut<'a>;

    #[doc(hidden)]
    const KEY: &'static TableKey;

    /// # Safety
    /// `data` holds the columns of this table.
    #[doc(hidden)]
    unsafe fn cols(data: &TableData) -> Self::Cols<'_>;

    /// # Safety
    /// `data` holds the columns of this table, and nothing else accesses
    /// them while the result lives.
    #[doc(hidden)]
    unsafe fn cols_mut(data: &TableData) -> Self::ColsMut<'_>;

    /// # Safety
    /// `data` holds the columns of this table, and `row` is one of its rows.
    #[doc(hidden)]
    unsafe fn row_ref(data: &TableData, row: u32) -> Self::Ref<'_>;

    /// # Safety
    /// `data` holds the columns of this table, `row` is one of its rows, and
    /// nothing else accesses that row while the result lives.
    #[doc(hidden)]
    unsafe fn row_mut(data: &TableData, row: u32) -> Self::Mut<'_>;
}

/// Fails compilation unless every field of `shape`, a structure, has a size.
#[doc(hidden)]
pub const fn assert_columns(shape: &Shape) {
    let Kind::Struct(fields) = shape.kind() else {
        panic!("a table's row is a structure")
    };
    let mut i = 0;
    while i < fields.len() {
        assert!(
            fields[i].shape.size() > 0,
            "a table's fields are not zero-sized"
        );
        i += 1;
    }
}

/// A runtime table could not be registered. Nothing was registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NewTableError {
    #[error("`{0}` is not a table name: expected identifiers joined by `::`")]
    InvalidName(Box<str>),
    #[error("table name `{0}` is already claimed by {1}")]
    NameTaken(Box<str>, TableId),
    #[error("a table's row shape is a structure")]
    NotAStructure,
    #[error("field `{0}` is zero-sized")]
    ZeroSizedField(&'static str),
    #[error("too many tables")]
    TooManyTables,
}

/// A table operation on bytes failed. Nothing was written.
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum TableError {
    #[error("{0} is not a table of this ecs")]
    UnknownTable(TableId),
    #[error(transparent)]
    NotAlive(#[from] NotAlive),
    #[error(transparent)]
    Invalid(#[from] InvalidValue),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct ColRef<'a, T>(pub &'a [T]);

impl<'a, T> Deref for ColRef<'a, T> {
    type Target = [T];

    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl<'a, T> Index<u32> for ColRef<'a, T> {
    type Output = T;

    #[inline(always)]
    fn index(&self, index: u32) -> &Self::Output {
        &self.0[index as usize]
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct ColMut<'a, T>(pub &'a mut [T]);

impl<'a, T> DerefMut for ColMut<'a, T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
    }
}

impl<'a, T> Deref for ColMut<'a, T> {
    type Target = [T];

    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl<'a, T> IndexMut<u32> for ColMut<'a, T> {
    #[inline(always)]
    fn index_mut(&mut self, index: u32) -> &mut Self::Output {
        &mut self.0[index as usize]
    }
}

impl<'a, T> Index<u32> for ColMut<'a, T> {
    type Output = T;

    #[inline(always)]
    fn index(&self, index: u32) -> &Self::Output {
        &self.0[index as usize]
    }
}

/// The ids and columns of table `T`.
pub struct Rows<'a, T: TableDef> {
    /// The id of each row.
    pub ids: &'a [Id],
    pub cols: T::Cols<'a>,
    index: &'a PagedIndex,
}

impl<T: TableDef> Rows<'_, T> {
    /// The row of `id`, if the table holds one.
    #[inline]
    pub fn row(&self, id: Id) -> Option<u32> {
        find(self.index, self.ids, id)
    }
}

/// The ids and columns of table `T`, with the columns writable.
pub struct RowsMut<'a, T: TableDef> {
    /// The id of each row.
    pub ids: &'a [Id],
    pub cols: T::ColsMut<'a>,
    index: &'a PagedIndex,
}

impl<T: TableDef> RowsMut<'_, T> {
    /// The row of `id`, if the table holds one.
    #[inline]
    pub fn row(&self, id: Id) -> Option<u32> {
        find(self.index, self.ids, id)
    }
}

/// Rows with one column per field of a row shape, at most one row per id.
pub(crate) struct Table {
    pub(crate) name: Cow<'static, str>,
    pub(crate) shape: &'static Shape,
    /// The fields of `shape`. Column `i` stores field `i`.
    fields: &'static [Field],
    data: TableData,
    index: PagedIndex,
}

impl Table {
    /// The table of rows of `shape`, a structure whose fields have sizes.
    fn new(name: Cow<'static, str>, shape: &'static Shape) -> Self {
        let Kind::Struct(fields) = shape.kind() else {
            unreachable!("a table's row is a structure")
        };

        let columns = fields
            .iter()
            .map(|f| RowLayout::new(f.shape.layout()).map(Column::new))
            .collect::<Option<Box<_>>>()
            .expect("a table's fields have sizes");

        Self {
            name,
            shape,
            fields,
            data: TableData::new(columns),
            index: PagedIndex::default(),
        }
    }

    /// The row of `id`, if the table holds one.
    #[inline(always)]
    pub(crate) fn row(&self, id: Id) -> Option<u32> {
        find(&self.index, self.data.ids(), id)
    }

    #[inline(always)]
    pub(crate) fn data(&self) -> &TableData {
        &self.data
    }

    /// Copies the row at `src`, one value of `shape`, into `id`'s row,
    /// creating the row when the table holds none for `id`.
    ///
    /// # Safety
    /// - `id` is live.
    /// - `src` points to a valid value of `shape`.
    unsafe fn put(&mut self, id: Id, src: *const u8) {
        let row = self.row(id).unwrap_or_else(|| {
            self.data.reserve(1);
            // SAFETY: one row is reserved, and every column is written below.
            let row = unsafe { self.data.push_row(id) };
            self.index.insert(id.index, row);
            row
        });

        for (i, f) in self.fields.iter().enumerate() {
            // SAFETY: column `i` stores field `i`, whose value is at
            // `src + offset`, and `row` is within capacity.
            unsafe {
                let src = src.add(f.offset);
                let dst = self.data.column(i as u32).row(row).as_ptr();
                src.copy_to_nonoverlapping(dst, f.shape.size());
            }
        }
    }

    /// Copies `id`'s row into `dst`, one value of `shape`. Returns whether
    /// the table holds a row for `id`. Bytes of `dst` outside every field are
    /// left as they are.
    ///
    /// # Safety
    /// `dst` points to writable bytes for one value of `shape`.
    unsafe fn read(&self, id: Id, dst: *mut u8) -> bool {
        let Some(row) = self.row(id) else {
            return false;
        };

        for (i, f) in self.fields.iter().enumerate() {
            // SAFETY: column `i` stores field `i`, whose value goes to
            // `dst + offset`, and `row` is a row of the table.
            unsafe {
                let src = self.data.column(i as u32).row(row).as_ptr();
                let dst = dst.add(f.offset);
                src.copy_to_nonoverlapping(dst, f.shape.size());
            }
        }
        true
    }

    /// Removes `id`'s row, moving the last row into its place. Returns
    /// whether the table held a row for `id`.
    pub(crate) fn evict(&mut self, id: Id) -> bool {
        let Some(row) = self.row(id) else {
            return false;
        };

        if let Some(moved) = self.data.swap_remove_row(row) {
            self.index.insert(moved.index, row);
        }

        self.index.remove(id.index);
        true
    }
}

/// The tables of one `Ecs`: every static table, by its id, followed by the
/// runtime tables.
pub(crate) struct Tables {
    list: Vec<Table>,
    /// Names and aliases of runtime tables.
    names: AHashMap<Box<str>, TableId>,
}

impl Tables {
    pub(crate) fn new() -> Self {
        let list = static_tables()
            .iter()
            .map(|k| Table::new(Cow::Borrowed(k.path), k.shape))
            .collect();
        Self {
            list,
            names: AHashMap::new(),
        }
    }

    /// The table `id`, if it is one of this `Ecs`'s.
    #[inline]
    pub(crate) fn get(&self, id: TableId) -> Option<&Table> {
        self.list.get(id.index())
    }

    /// The table named or aliased `name`.
    #[inline]
    pub(crate) fn find(&self, name: &str) -> Option<TableId> {
        match statics().find(name) {
            Some(i) => TableId::from_raw(i),
            None => self.names.get(name).copied(),
        }
    }

    /// Registers a table named `name` whose rows are values of `shape`.
    pub(crate) fn new_table(
        &mut self,
        name: &str,
        shape: &'static Shape,
    ) -> Result<TableId, NewTableError> {
        if !is_valid_name(name) {
            return Err(NewTableError::InvalidName(name.into()));
        }
        if let Some(by) = self.find(name) {
            return Err(NewTableError::NameTaken(name.into(), by));
        }

        let Kind::Struct(fields) = shape.kind() else {
            return Err(NewTableError::NotAStructure);
        };
        if let Some(f) = fields.iter().find(|f| f.shape.size() == 0) {
            return Err(NewTableError::ZeroSizedField(f.name));
        }

        let id = TableId::from_raw(self.list.len() as u32).ok_or(NewTableError::TooManyTables)?;
        self.names.insert(name.into(), id);
        self.list.push(Table::new(Cow::Owned(name.into()), shape));
        Ok(id)
    }

    /// Puts `row` into `id`'s row of `T`, creating the row when `T` holds
    /// none for `id`.
    ///
    /// `id` is live.
    #[inline]
    pub(crate) fn put<T: TableDef>(&mut self, id: Id, row: T) {
        // SAFETY: `id` is live, and `T`'s table has `T::SHAPE` as its shape.
        unsafe { self[T::KEY].put(id, (&raw const row).cast()) };
    }

    /// Puts the row `bytes`, one value of `table`'s row shape, into `id`'s
    /// row, creating the row when `table` holds none for `id`.
    ///
    /// `id` is live.
    pub(crate) fn put_bytes(
        &mut self,
        table: TableId,
        id: Id,
        bytes: &[u8],
    ) -> Result<(), TableError> {
        let t = self
            .list
            .get_mut(table.index())
            .ok_or(TableError::UnknownTable(table))?;

        t.shape.validate(bytes)?;
        // SAFETY: `id` is live, and `bytes` is a valid value of the shape.
        unsafe { t.put(id, bytes.as_ptr()) };
        Ok(())
    }

    /// `id`'s row of `T`.
    #[inline]
    pub(crate) fn row<T: TableDef>(&self, id: Id) -> Option<T> {
        let mut row = MaybeUninit::<T>::uninit();
        // SAFETY: `T`'s table has `T::SHAPE` as its shape, which lists every
        // field of `T`, so a found row initializes `row`.
        unsafe {
            self[T::KEY]
                .read(id, row.as_mut_ptr().cast())
                .then(|| row.assume_init())
        }
    }

    /// Copies `id`'s row of `table` into `bytes`, one value of its row shape.
    /// Returns whether `table` holds a row for `id`.
    pub(crate) fn read_bytes(
        &self,
        table: TableId,
        id: Id,
        bytes: &mut [u8],
    ) -> Result<bool, TableError> {
        let t = self.get(table).ok_or(TableError::UnknownTable(table))?;
        check_size(t.shape, bytes.len())?;
        // SAFETY: `bytes` holds one value of the shape.
        Ok(unsafe { t.read(id, bytes.as_mut_ptr()) })
    }

    /// The ids and columns of `T`.
    #[inline]
    pub(crate) fn rows<T: TableDef>(&self) -> Rows<'_, T> {
        let t = &self[T::KEY];
        // SAFETY: `t` is `T`'s table.
        Rows {
            ids: t.data.ids(),
            cols: unsafe { T::cols(&t.data) },
            index: &t.index,
        }
    }

    /// The ids and writable columns of `T`.
    #[inline]
    pub(crate) fn rows_mut<T: TableDef>(&mut self) -> RowsMut<'_, T> {
        let t = &self[T::KEY];
        // SAFETY: `t` is `T`'s table, and `self` is borrowed uniquely for as
        // long as the columns.
        RowsMut {
            ids: t.data.ids(),
            cols: unsafe { T::cols_mut(&t.data) },
            index: &t.index,
        }
    }

    /// Removes `id`'s row of `table`. Returns whether `table` held one.
    pub(crate) fn evict(&mut self, table: TableId, id: Id) -> Result<bool, TableError> {
        self.list
            .get_mut(table.index())
            .map(|t| t.evict(id))
            .ok_or(TableError::UnknownTable(table))
    }

    /// Removes `id`'s row from every table holding one.
    pub(crate) fn evict_all(&mut self, id: Id) {
        self.list.iter_mut().for_each(|t| {
            t.evict(id);
        });
    }
}

impl std::ops::Index<TableId> for Tables {
    type Output = Table;

    #[inline(always)]
    fn index(&self, index: TableId) -> &Table {
        &self.list[index.index()]
    }
}

impl std::ops::IndexMut<TableId> for Tables {
    #[inline(always)]
    fn index_mut(&mut self, index: TableId) -> &mut Table {
        &mut self.list[index.index()]
    }
}

impl std::ops::Index<&'static TableKey> for Tables {
    type Output = Table;

    #[inline(always)]
    fn index(&self, index: &'static TableKey) -> &Table {
        &self[index.id()]
    }
}

impl std::ops::IndexMut<&'static TableKey> for Tables {
    #[inline(always)]
    fn index_mut(&mut self, index: &'static TableKey) -> &mut Table {
        &mut self[index.id()]
    }
}

/// Fails unless `len` bytes are one value of `shape`.
#[inline]
fn check_size(shape: &Shape, got: usize) -> Result<(), InvalidValue> {
    let exp = shape.size();
    match exp == got {
        true => Ok(()),
        false => Err(InvalidValue::SizeMismatch { exp, got }),
    }
}

/// The row of `id` in a table whose rows have the ids `ids`.
#[inline(always)]
fn find(index: &PagedIndex, ids: &[Id], id: Id) -> Option<u32> {
    index.get(id.index).filter(|&r| ids[r as usize] == id)
}

const PAGE_BITS: u32 = 10;
const PAGE_LEN: usize = 1 << PAGE_BITS;
const PAGE_MASK: u32 = (PAGE_LEN as u32) - 1;

type Page = [Option<NonMaxU32>; PAGE_LEN];

/// Rows keyed by id index. Pages of `PAGE_LEN` slots are allocated on first
/// use. Every row in a table belongs to a live id, so a slot holding a row
/// belongs to the live id at its index.
#[derive(Default)]
struct PagedIndex {
    pages: Vec<Option<Box<Page>>>,
}

impl PagedIndex {
    /// The row stored for `index`.
    #[inline(always)]
    fn get(&self, index: u32) -> Option<u32> {
        let page = self.pages.get((index >> PAGE_BITS) as usize)?.as_deref()?;
        page[(index & PAGE_MASK) as usize].map(NonMaxU32::get)
    }

    /// Stores `row` for `index`, replacing any row stored for it.
    ///
    /// # Panics
    /// Panics if `row` is `u32::MAX`.
    fn insert(&mut self, index: u32, row: u32) {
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
    fn remove(&mut self, index: u32) {
        if let Some(Some(page)) = self.pages.get_mut((index >> PAGE_BITS) as usize) {
            page[(index & PAGE_MASK) as usize] = None;
        }
    }
}
