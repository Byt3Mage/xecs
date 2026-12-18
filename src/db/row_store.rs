use std::ptr::NonNull;

use crate::{
    db::{Database, TableRow, TableRows},
    id::Id,
    query::{access::Target, filter::QueryFilter},
};

/// Rows kept by id outside archetypes, at most one per id, which queries
/// join by id: `Row<&S>` per archetype row, and `TableQuery` walking the
/// rows themselves.
///
/// # Safety
/// - `TARGET` names everything `get` and `get_mut` reach, per row.
/// - `Filter` accepts the archetype of every id the store holds a row for.
/// - `store` returns a handle valid while the database is structurally
///   unchanged.
/// - `find` returns only slots of rows the store holds, the slot of `id`'s
///   row, and `for_each` visits each row once with its id and slot.
/// - `get` and `get_mut` reach only the row at `slot`.
pub unsafe trait RowStore: 'static {
    /// One row, read-only.
    type Row<'a>;
    /// One row, writable.
    type RowMut<'a>;

    #[doc(hidden)]
    type Store: Copy;
    #[doc(hidden)]
    type Slot: Copy;

    /// The archetypes `Row<&Self>` matches.
    #[doc(hidden)]
    type Filter: QueryFilter;

    /// What a term reading or writing rows of this store accesses.
    #[doc(hidden)]
    const TARGET: Target;

    /// Whether the rows are only read: `Row<&mut Self>` and
    /// `TableQuery<&mut Self>` fail to compile.
    #[doc(hidden)]
    const READ_ONLY: bool = false;

    #[doc(hidden)]
    fn store(db: &Database) -> Self::Store;

    /// The latest tick of the store's rows and values.
    #[doc(hidden)]
    fn written(db: &Database) -> u64;

    /// Records a write to the store's values at the database's tick.
    #[doc(hidden)]
    fn stamp(db: &Database);

    /// # Safety
    /// `store` is valid.
    #[doc(hidden)]
    unsafe fn find(store: Self::Store, id: Id) -> Option<Self::Slot>;

    /// # Safety
    /// `store` is valid for `'a`, and `slot` is one of its rows.
    #[doc(hidden)]
    unsafe fn get<'a>(store: Self::Store, slot: Self::Slot) -> Self::Row<'a>;

    /// # Safety
    /// `store` is valid for `'a`, `slot` is one of its rows, and nothing
    /// else accesses the row while the result lives.
    #[doc(hidden)]
    unsafe fn get_mut<'a>(store: Self::Store, slot: Self::Slot) -> Self::RowMut<'a>;

    /// Calls `f` with the id and slot of every row.
    ///
    /// # Safety
    /// `store` is valid, and `f` adds or removes no rows.
    #[doc(hidden)]
    unsafe fn for_each(store: Self::Store, f: impl FnMut(Id, Self::Slot));
}

/// A declared table, held by one query run.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct TableStore(NonNull<TableRows>);

// SAFETY: a table's rows are found through its index, reached only by
// `TableRow::row` and `TableRow::row_mut` at one row, and walked in order.
// Every archetype is accepted.
unsafe impl<T: TableRow> RowStore for T {
    type Row<'a> = T::RowRef<'a>;
    type RowMut<'a> = T::RowMut<'a>;
    type Store = TableStore;
    type Slot = u32;
    type Filter = ();

    const TARGET: Target = Target::TableRows(T::KEY);

    #[inline(always)]
    fn store(db: &Database) -> TableStore {
        TableStore(NonNull::from(&db.tables[T::KEY.id()]))
    }

    #[inline(always)]
    fn written(db: &Database) -> u64 {
        db.tables[T::KEY.id()].data().latest()
    }

    #[inline(always)]
    fn stamp(db: &Database) {
        db.tables[T::KEY.id()].data().stamp_all(db.tick);
    }

    #[inline(always)]
    unsafe fn find(store: TableStore, id: Id) -> Option<u32> {
        // SAFETY: the caller guarantees the store is valid.
        unsafe { store.0.as_ref() }.index().find(id)
    }

    #[inline(always)]
    unsafe fn get<'a>(store: TableStore, slot: u32) -> T::RowRef<'a> {
        // SAFETY: the rows are `T`'s, valid for `'a`, and `slot` is a row.
        unsafe { T::row(store.0.as_ref().data(), slot) }
    }

    #[inline(always)]
    unsafe fn get_mut<'a>(store: TableStore, slot: u32) -> T::RowMut<'a> {
        // SAFETY: the rows are `T`'s, valid for `'a`, `slot` is a row, and
        // the caller guarantees exclusive access to it.
        unsafe { T::row_mut(store.0.as_ref().data(), slot) }
    }

    #[inline(always)]
    unsafe fn for_each(store: TableStore, mut f: impl FnMut(Id, u32)) {
        // SAFETY: the caller guarantees the store is valid and unchanged.
        let ids = unsafe { store.0.as_ref() }.index().ids();
        for (row, &id) in ids.iter().enumerate() {
            f(id, row as u32);
        }
    }
}
