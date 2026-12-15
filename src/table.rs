use std::{
    alloc::Layout,
    borrow::Cow,
    mem::MaybeUninit,
    ops::{Deref, DerefMut, Index, IndexMut},
    sync::LazyLock,
};

use crate::{
    InvalidValue, Native, Shape,
    id::{Id, IdMap, allocator::NotAlive},
    macros::declare_id,
    memory::RowLayout,
    memory::{Column, TableData},
    names::NameError,
    shape::Kind,
    types::{ShapeId, ShapeKind, Types},
    utils::{KeySlot, StaticKey, Statics},
};

declare_id!(TableId, "T");

/// A static table declared with `schema!`.
#[derive(Debug)]
pub struct TableKey {
    slot: &'static KeySlot,
    path: &'static str,
    aliases: &'static [&'static str],
    shape: &'static Shape,
    layout: TableLayout,
}

impl TableKey {
    #[doc(hidden)]
    pub const fn new(
        slot: &'static KeySlot,
        path: &'static str,
        aliases: &'static [&'static str],
        shape: &'static Shape,
        layout: TableLayout,
    ) -> Self {
        Self {
            slot,
            path,
            aliases,
            shape,
            layout,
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

    /// How the table stores its rows.
    #[inline]
    pub const fn layout(&self) -> TableLayout {
        self.layout
    }
}

/// How a table stores its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TableLayout {
    /// One column per field. Scanning one field reads only that field.
    Columns,
    /// One column of whole rows. Reading a whole row reads one place.
    Rows,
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

/// The row type of a table declared with `schema!`.
///
/// `Ref` and `Mut` view the whole table, with methods finding rows by id.
///
/// # Safety
/// - `Self::SHAPE` is a structure listing every field of `Self`, none
///   zero-sized.
/// - `KEY` is in `TABLE_KEYS`, with `Self::SHAPE` as its shape.
/// - `view` and `view_mut` read the columns as `KEY`'s layout stores them:
///   column `i` stores field `i`, or column 0 stores whole rows.
pub unsafe trait TableDef: Native {
    /// The table, read-only.
    type Ref<'a>;
    /// The table, with writable columns.
    type Mut<'a>;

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
    #[error(transparent)]
    Name(#[from] NameError),
    #[error("{0} is not a shape of this ecs")]
    UnknownShape(ShapeId),
    #[error("a table's row shape is a structure")]
    NotAStructure,
    #[error("field `{0}` is zero-sized")]
    ZeroSizedField(Box<str>),
    #[error("too many tables")]
    TooManyTables,
}

/// A table operation on bytes failed. Nothing was written.
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum TableError {
    #[error("{0} is not a table of this ecs")]
    Unknown(TableId),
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

/// Rows of a row shape, at most one per id.
pub(crate) struct Store {
    pub(crate) name: Cow<'static, str>,
    pub(crate) shape: ShapeId,
    /// The size of one row.
    size: usize,
    /// The offset and size of each field of `shape`.
    fields: Box<[(usize, usize)]>,
    /// Columns: column `i` stores field `i`. Rows: column 0 stores whole rows,
    /// when there are fields.
    pub(crate) layout: TableLayout,
    data: TableData,
    index: IdMap<u32>,
}

impl Store {
    /// The table of rows of `shape`, a structure whose fields have sizes.
    fn new(
        name: Cow<'static, str>,
        shape: ShapeId,
        row: Layout,
        fields: &[(usize, Layout)],
        layout: TableLayout,
    ) -> Self {
        let layouts = match layout {
            TableLayout::Rows if !fields.is_empty() => vec![row],
            _ => fields.iter().map(|&(_, l)| l).collect(),
        };

        let columns = layouts
            .into_iter()
            .map(|l| RowLayout::new(l).map(Column::new))
            .collect::<Option<Box<_>>>()
            .expect("a table's fields have sizes");

        Self {
            name,
            shape,
            size: row.size(),
            fields: fields.iter().map(|&(o, l)| (o, l.size())).collect(),
            layout,
            data: TableData::new(columns),
            index: IdMap::default(),
        }
    }

    /// The row of `id`, if the table holds one.
    #[inline(always)]
    fn row(&self, id: Id) -> Option<u32> {
        self.index.get(id)
    }

    #[inline(always)]
    fn index(&self) -> RowIndex<'_> {
        RowIndex {
            ids: self.data.ids(),
            index: &self.index,
        }
    }

    /// The table as `T`.
    ///
    /// # Safety
    /// This is `T`'s table.
    #[inline(always)]
    pub(crate) unsafe fn view<T: TableDef>(&self) -> T::Ref<'_> {
        // SAFETY: forwarded from the caller.
        unsafe { T::view(&self.data, self.index()) }
    }

    /// The table as `T`, with writable columns.
    ///
    /// # Safety
    /// This is `T`'s table, and nothing else accesses its columns while the
    /// result lives.
    #[inline(always)]
    pub(crate) unsafe fn view_mut<T: TableDef>(&self) -> T::Mut<'_> {
        // SAFETY: forwarded from the caller.
        unsafe { T::view_mut(&self.data, self.index()) }
    }

    /// Whether column 0 stores whole rows.
    #[inline(always)]
    fn whole(&self) -> bool {
        self.layout == TableLayout::Rows && !self.fields.is_empty()
    }

    /// Field `i` of `row`.
    ///
    /// # Safety
    /// `i` is a field, and `row` is within capacity.
    #[inline(always)]
    unsafe fn field(&self, i: usize, row: u32) -> *mut u8 {
        // SAFETY: the layout places field `i` in this column at this offset.
        unsafe {
            match self.whole() {
                false => self.data.column(i as u32).row(row).as_ptr(),
                true => self.data.column(0).row(row).as_ptr().add(self.fields[i].0),
            }
        }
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
            // SAFETY: one row is reserved, and every field is written below.
            let row = unsafe { self.data.push_row(id) };
            self.index.insert(id, row);
            row
        });

        if self.whole() {
            // SAFETY: column 0 stores whole rows, and `row` is within
            // capacity.
            unsafe {
                let dst = self.data.column(0).row(row).as_ptr();
                src.copy_to_nonoverlapping(dst, self.size);
            }
            return;
        }

        for (i, &(off, size)) in self.fields.iter().enumerate() {
            // SAFETY: field `i`'s value is at `src + offset`, and `row` is
            // within capacity.
            unsafe {
                src.add(off)
                    .copy_to_nonoverlapping(self.field(i, row), size)
            };
        }
    }

    /// Copies `id`'s row into `dst`, one value of `shape`. Returns whether
    /// the table holds a row for `id`.
    ///
    /// With `padding`, a whole stored row is copied in one piece, padding
    /// bytes included. Otherwise only fields are copied, and bytes of `dst`
    /// outside every field are left as they are.
    ///
    /// # Safety
    /// `dst` points to writable bytes for one value of `shape`, which may be
    /// left uninitialized when `padding` is set.
    unsafe fn read(&self, id: Id, dst: *mut u8, padding: bool) -> bool {
        let Some(row) = self.row(id) else {
            return false;
        };

        if padding && self.whole() {
            // SAFETY: column 0 stores whole rows, and `row` is a row of the
            // table.
            unsafe {
                let src = self.data.column(0).row(row).as_ptr();
                src.copy_to_nonoverlapping(dst, self.size);
            }
            return true;
        }

        for (i, &(off, size)) in self.fields.iter().enumerate() {
            // SAFETY: field `i`'s value goes to `dst + offset`, and `row` is a
            // row of the table.
            unsafe {
                self.field(i, row)
                    .copy_to_nonoverlapping(dst.add(off), size)
            };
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
            self.index.insert(moved, row);
        }

        self.index.remove(id.index);
        true
    }
}

/// The tables of one `Ecs`: every static table, by its id, followed by the
/// runtime tables.
pub(crate) struct Tables {
    list: Vec<Store>,
}

impl Tables {
    pub(crate) fn new(types: &mut Types) -> Self {
        let list = static_tables()
            .iter()
            .map(|k| {
                let Kind::Struct(fields) = k.shape.kind() else {
                    unreachable!("a table's row is a structure")
                };
                let fields: Vec<_> = fields
                    .iter()
                    .map(|f| (f.offset, f.shape.layout()))
                    .collect();
                let shape = types.intern(k.shape);
                Store::new(
                    Cow::Borrowed(k.path),
                    shape,
                    k.shape.layout(),
                    &fields,
                    k.layout,
                )
            })
            .collect();
        Self { list }
    }

    /// The table `id`, if it is one of this `Ecs`'s.
    #[inline]
    pub(crate) fn get(&self, id: TableId) -> Option<&Store> {
        self.list.get(id.index())
    }

    /// Adds a table named `name`, whose rows are values of `shape`, stored
    /// in `layout`. The name is claimed by the caller.
    pub(crate) fn push(
        &mut self,
        name: &str,
        types: &Types,
        shape: ShapeId,
        layout: TableLayout,
    ) -> Result<TableId, NewTableError> {
        let row = types.get(shape).ok_or(NewTableError::UnknownShape(shape))?;
        let ShapeKind::Struct(fields) = row.kind() else {
            return Err(NewTableError::NotAStructure);
        };
        if let Some(f) = fields.iter().find(|f| row.child(f.shape).size() == 0) {
            return Err(NewTableError::ZeroSizedField(f.name.clone()));
        }

        let id = TableId::from_raw(self.list.len() as u32).ok_or(NewTableError::TooManyTables)?;
        let fields: Vec<_> = fields
            .iter()
            .map(|f| (f.offset, row.child(f.shape).layout()))
            .collect();
        self.list.push(Store::new(
            Cow::Owned(name.into()),
            shape,
            row.layout(),
            &fields,
            layout,
        ));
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
        types: &Types,
        table: TableId,
        id: Id,
        bytes: &[u8],
    ) -> Result<(), TableError> {
        let t = self
            .list
            .get_mut(table.index())
            .ok_or(TableError::Unknown(table))?;

        types.validate(t.shape, bytes)?;
        // SAFETY: `id` is live, and `bytes` is a valid value of the shape.
        unsafe { t.put(id, bytes.as_ptr()) };
        Ok(())
    }

    /// `id`'s row of `T`.
    #[inline]
    pub(crate) fn row<T: TableDef>(&self, id: Id) -> Option<T> {
        let mut row = MaybeUninit::<T>::uninit();
        // SAFETY: `T`'s table has `T::SHAPE` as its shape, which lists every
        // field of `T`, so a found row initializes `row`, whose padding may
        // be uninitialized.
        unsafe {
            self[T::KEY]
                .read(id, row.as_mut_ptr().cast(), true)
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
        let t = self.get(table).ok_or(TableError::Unknown(table))?;

        if t.size != bytes.len() {
            return Err(TableError::Invalid(InvalidValue::SizeMismatch {
                exp: t.size,
                got: bytes.len(),
            }));
        }

        // SAFETY: `bytes` holds one value of the shape, and its bytes stay
        // initialized as only fields are copied.
        Ok(unsafe { t.read(id, bytes.as_mut_ptr(), false) })
    }

    /// Table `T`.
    #[inline]
    pub(crate) fn view<T: TableDef>(&self) -> T::Ref<'_> {
        // SAFETY: this is `T`'s table.
        unsafe { self[T::KEY].view::<T>() }
    }

    /// Table `T`, with writable columns.
    #[inline]
    pub(crate) fn view_mut<T: TableDef>(&mut self) -> T::Mut<'_> {
        // SAFETY: this is `T`'s table, and `self` is borrowed uniquely for as
        // long as the result.
        unsafe { self[T::KEY].view_mut::<T>() }
    }

    /// Removes `id`'s row of `table`. Returns whether `table` held one.
    pub(crate) fn evict(&mut self, table: TableId, id: Id) -> Result<bool, TableError> {
        self.list
            .get_mut(table.index())
            .map(|t| t.evict(id))
            .ok_or(TableError::Unknown(table))
    }

    /// Removes `id`'s row from every table holding one.
    pub(crate) fn evict_all(&mut self, id: Id) {
        self.list.iter_mut().for_each(|t| {
            t.evict(id);
        });
    }
}

impl std::ops::Index<TableId> for Tables {
    type Output = Store;

    #[inline(always)]
    fn index(&self, index: TableId) -> &Store {
        &self.list[index.index()]
    }
}

impl std::ops::IndexMut<TableId> for Tables {
    #[inline(always)]
    fn index_mut(&mut self, index: TableId) -> &mut Store {
        &mut self.list[index.index()]
    }
}

impl std::ops::Index<&'static TableKey> for Tables {
    type Output = Store;

    #[inline(always)]
    fn index(&self, index: &'static TableKey) -> &Store {
        &self[index.id()]
    }
}

impl std::ops::IndexMut<&'static TableKey> for Tables {
    #[inline(always)]
    fn index_mut(&mut self, index: &'static TableKey) -> &mut Store {
        &mut self[index.id()]
    }
}
