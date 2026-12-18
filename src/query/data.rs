use std::{marker::PhantomData, ptr::NonNull};

use crate::{
    db::{
        Archetype, Component, ComponentTuple, Database, RelMut, RelRef, Relation, RowStore,
        TableRow, TableRows, assert_not_symmetric,
    },
    id::Id,
    query::{
        self,
        access::{Access, Match, Target},
        filter::QueryFilter,
    },
};

/// Data a query fetches for each matched row.
///
/// # Safety
/// - `ACCESS` reports everything the term reads or writes.
/// - `resolve` returns `Some` only for archetypes holding everything the term
///   needs, and the state it returns is valid for that archetype.
/// - `fetch_row` produces references only to data `ACCESS` reports, with
///   matching mutability. Values of different rows overlap only where
///   `ACCESS` reports reads, unless each is used only until the next is
///   produced.
/// - `resolve` returns `None` for every archetype `MATCH` does not hold for.
pub unsafe trait QueryData {
    type Value<'a>;
    /// Resolved once when an archetype is matched, such as column indices.
    type State: Copy;
    /// Built from `State` at the start of each run, such as column pointers.
    type Fetch: Copy;

    /// Everything the term reads and writes.
    const ACCESS: Access;

    const MATCH: Match = Match::Any;

    fn resolve(archetype: &Archetype) -> Option<Self::State>;

    /// # Safety
    /// `state` was resolved for `archetype`, an archetype of `db`.
    unsafe fn fetch(state: Self::State, db: &Database, archetype: &Archetype) -> Self::Fetch;

    /// The latest tick of what the term reads or writes in `archetype`, an
    /// archetype of `db` that `state` was resolved for. Rows added and
    /// removed are not counted; the query reads those from the archetype.
    fn written(state: Self::State, db: &Database, archetype: &Archetype) -> u64;

    /// The value at `row`, or `None` to skip the row, as a join does for a
    /// row with nothing to join.
    ///
    /// # Safety
    /// - `fetch` was built for an archetype that is unchanged and has more than
    ///   `row` rows, in a database that is structurally unchanged.
    /// - The caller holds the access `ACCESS` reports for `'a`.
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Option<Self::Value<'a>>;
}

/// Query data that never writes.
///
/// # Safety
/// `ACCESS` reports no writes.
pub unsafe trait ReadOnlyData: QueryData {}

/// Query data that can be handed out as slices over a whole archetype.
///
/// # Safety
/// `slice` produces references only to data `ACCESS` reports, with matching
/// mutability.
pub unsafe trait SliceData: QueryData {
    type Slice<'a>;

    /// # Safety
    /// - `fetch` was built for an archetype that is unchanged and has exactly
    ///   `len` rows, with `len > 0`.
    /// - The caller holds the access `ACCESS` reports for `'a`.
    unsafe fn slice<'a>(fetch: Self::Fetch, len: usize) -> Self::Slice<'a>;
}

/// Fails to compile for tags, which have no column; they are matched with
/// `With` and `Without`.
const fn assert_sized<K: Component>() {
    assert!(
        size_of::<K::Data>() > 0,
        "tags have no column; match them with `With`/`Without`"
    );
}

// SAFETY: reads `K`'s column, which `resolve` found in the archetype.
unsafe impl<K: Component> QueryData for &K {
    type Value<'a> = &'a K::Data;
    type State = u32;
    type Fetch = NonNull<K::Data>;

    const ACCESS: Access = {
        assert_sized::<K>();
        Access::Read(Target::Component(K::KEY))
    };

    const MATCH: Match = Match::Has(<K as ComponentTuple>::KEYS);

    #[inline]
    fn resolve(archetype: &Archetype) -> Option<Self::State> {
        archetype.column_index(K::KEY.id())
    }

    #[inline(always)]
    unsafe fn fetch(col: Self::State, _: &Database, archetype: &Archetype) -> Self::Fetch {
        archetype.column_ptr(col).cast()
    }

    #[inline(always)]
    fn written(col: Self::State, _: &Database, archetype: &Archetype) -> u64 {
        archetype.column(col).written()
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Option<Self::Value<'a>> {
        // SAFETY: `row` is in bounds, and the column holds `K::Value`.
        Some(unsafe { fetch.add(row).as_ref() })
    }
}

// SAFETY: only reads.
unsafe impl<K: Component> ReadOnlyData for &K {}

// SAFETY: a slice over `K`'s column, read-only.
unsafe impl<K: Component> SliceData for &K {
    type Slice<'a> = &'a [K::Data];

    #[inline(always)]
    unsafe fn slice<'a>(fetch: Self::Fetch, len: usize) -> Self::Slice<'a> {
        // SAFETY: the column holds `len` initialized values of `K::Value`.
        unsafe { std::slice::from_raw_parts(fetch.as_ptr(), len) }
    }
}

// SAFETY: writes `K`'s column, which `resolve` found in the archetype.
unsafe impl<K: Component> QueryData for &mut K {
    type Value<'a> = &'a mut K::Data;
    type State = u32;
    type Fetch = NonNull<K::Data>;

    const ACCESS: Access = {
        assert_sized::<K>();
        assert!(
            !K::KEY.def().is_managed(),
            "a relation's edges are written by relating, and their payloads through `Rel<&mut R>`"
        );
        Access::Write(Target::Component(K::KEY))
    };

    const MATCH: Match = Match::Has(<K as ComponentTuple>::KEYS);

    #[inline]
    fn resolve(archetype: &Archetype) -> Option<Self::State> {
        archetype.column_index(K::KEY.id())
    }

    #[inline(always)]
    unsafe fn fetch(col: Self::State, db: &Database, archetype: &Archetype) -> Self::Fetch {
        let column = archetype.column(col);
        column.stamp(db.tick);
        column.data.ptr().cast()
    }

    #[inline(always)]
    fn written(col: Self::State, _: &Database, archetype: &Archetype) -> u64 {
        archetype.column(col).written()
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Option<Self::Value<'a>> {
        // SAFETY: `row` is in bounds, the column holds `K::Value`, and no
        // other term accesses `K`.
        Some(unsafe { fetch.add(row).as_mut() })
    }
}

// SAFETY: a mutable slice over `K`'s column, which no other term accesses.
unsafe impl<K: Component> SliceData for &mut K {
    type Slice<'a> = &'a mut [K::Data];

    #[inline(always)]
    unsafe fn slice<'a>(fetch: Self::Fetch, len: usize) -> Self::Slice<'a> {
        // SAFETY: the column holds `len` initialized values of `K::Value`.
        unsafe { std::slice::from_raw_parts_mut(fetch.as_ptr(), len) }
    }
}

// SAFETY: reaches nothing, and every archetype matches.
unsafe impl QueryData for () {
    type Value<'a> = ();
    type State = ();
    type Fetch = ();

    const ACCESS: Access = Access::Nothing;

    #[inline]
    fn resolve(_: &Archetype) -> Option<Self::State> {
        Some(())
    }

    #[inline(always)]
    unsafe fn fetch(_: Self::State, _: &Database, _: &Archetype) -> Self::Fetch {}

    #[inline(always)]
    fn written(_: Self::State, _: &Database, _: &Archetype) -> u64 {
        0
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(_: Self::Fetch, _: usize) -> Option<Self::Value<'a>> {
        Some(())
    }
}

// SAFETY: reaches nothing.
unsafe impl ReadOnlyData for () {}

// SAFETY: reads the archetype's id array, which every archetype has.
unsafe impl QueryData for Id {
    type Value<'a> = Id;
    type State = ();
    type Fetch = NonNull<Id>;

    const ACCESS: Access = Access::Nothing;

    #[inline]
    fn resolve(_: &Archetype) -> Option<Self::State> {
        Some(())
    }

    #[inline(always)]
    fn written(_: Self::State, _: &Database, _: &Archetype) -> u64 {
        0
    }

    #[inline(always)]
    unsafe fn fetch(_: Self::State, _: &Database, archetype: &Archetype) -> Self::Fetch {
        NonNull::from(archetype.ids()).cast()
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Option<Self::Value<'a>> {
        // SAFETY: `row` is in bounds of the id array.
        Some(unsafe { fetch.add(row).read() })
    }
}

// SAFETY: only reads.
unsafe impl ReadOnlyData for Id {}

// SAFETY: a slice over the archetype's id array, read-only.
unsafe impl SliceData for Id {
    type Slice<'a> = &'a [Id];

    #[inline(always)]
    unsafe fn slice<'a>(fetch: Self::Fetch, len: usize) -> Self::Slice<'a> {
        // SAFETY: the archetype has `len` ids.
        unsafe { std::slice::from_raw_parts(fetch.as_ptr(), len) }
    }
}

// SAFETY: forwards to `T` when `T` resolves, and yields `None` otherwise.
unsafe impl<T: QueryData> QueryData for Option<T> {
    type Value<'a> = Option<T::Value<'a>>;
    type State = Option<T::State>;
    type Fetch = Option<T::Fetch>;

    const ACCESS: Access = T::ACCESS;

    #[inline]
    fn resolve(archetype: &Archetype) -> Option<Self::State> {
        Some(T::resolve(archetype))
    }

    #[inline(always)]
    unsafe fn fetch(state: Self::State, db: &Database, archetype: &Archetype) -> Self::Fetch {
        // SAFETY: an inner state was resolved for `archetype`.
        state.map(|s| unsafe { T::fetch(s, db, archetype) })
    }

    #[inline(always)]
    fn written(state: Self::State, db: &Database, archetype: &Archetype) -> u64 {
        state.map_or(0, |s| T::written(s, db, archetype))
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Option<Self::Value<'a>> {
        // SAFETY: forwarded from the caller.
        Some(fetch.and_then(|f| unsafe { T::fetch_row(f, row) }))
    }
}

// SAFETY: only reads when `T` only reads.
unsafe impl<T: ReadOnlyData> ReadOnlyData for Option<T> {}

// SAFETY: forwards to `T` when `T` resolved.
unsafe impl<T: SliceData> SliceData for Option<T> {
    type Slice<'a> = Option<T::Slice<'a>>;

    #[inline(always)]
    unsafe fn slice<'a>(fetch: Self::Fetch, len: usize) -> Self::Slice<'a> {
        // SAFETY: forwarded from the caller.
        fetch.map(|f| unsafe { T::slice(f, len) })
    }
}

/// Table `T`, the same for every row: `Table<&T>` reads it and
/// `Table<&mut T>` writes it. Every archetype matches.
pub struct Table<T>(PhantomData<fn() -> T>);

#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct TableFetch(NonNull<TableRows>);

impl TableFetch {
    #[inline(always)]
    fn new<T: TableRow>(db: &Database) -> Self {
        Self(NonNull::from(&db.tables[T::KEY.id()]))
    }

    /// The latest tick of table `T`'s rows and columns.
    #[inline(always)]
    fn written<T: TableRow>(db: &Database) -> u64 {
        db.tables[T::KEY.id()].data().latest()
    }
}

// SAFETY: reads `T`'s table.
unsafe impl<T: TableRow> QueryData for Table<&T> {
    type Value<'a> = T::Ref<'a>;
    type State = ();
    type Fetch = TableFetch;

    const ACCESS: Access = Access::Read(Target::Table(T::KEY));

    #[inline]
    fn resolve(_: &Archetype) -> Option<Self::State> {
        Some(())
    }

    #[inline(always)]
    unsafe fn fetch(_: Self::State, db: &Database, _: &Archetype) -> Self::Fetch {
        TableFetch::new::<T>(db)
    }

    #[inline(always)]
    fn written(_: Self::State, db: &Database, _: &Archetype) -> u64 {
        TableFetch::written::<T>(db)
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, _: usize) -> Option<Self::Value<'a>> {
        // SAFETY: the rows are `T`'s, alive and unchanged for `'a`.
        Some(unsafe { fetch.0.as_ref().view::<T>() })
    }
}

// SAFETY: only reads.
unsafe impl<T: TableRow> ReadOnlyData for Table<&T> {}

// SAFETY: writes `T`'s table. Every row gets the whole table, so each value
// is used only until the next is produced.
unsafe impl<T: TableRow> QueryData for Table<&mut T> {
    type Value<'a> = T::Mut<'a>;
    type State = ();
    type Fetch = TableFetch;

    const ACCESS: Access = Access::Write(Target::Table(T::KEY));

    #[inline]
    fn resolve(_: &Archetype) -> Option<Self::State> {
        Some(())
    }

    #[inline(always)]
    unsafe fn fetch(_: Self::State, db: &Database, _: &Archetype) -> Self::Fetch {
        let fetch = TableFetch::new::<T>(db);
        // SAFETY: the rows are `T`'s, alive for the call.
        unsafe { fetch.0.as_ref() }.data().stamp_all(db.tick);
        fetch
    }

    #[inline(always)]
    fn written(_: Self::State, db: &Database, _: &Archetype) -> u64 {
        TableFetch::written::<T>(db)
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, _: usize) -> Option<Self::Value<'a>> {
        // SAFETY: the rows are `T`'s, alive and unchanged for `'a`, and the
        // caller holds write access to them.
        Some(unsafe { fetch.0.as_ref().view_mut::<T>() })
    }
}

/// `D` fetched from each row's parent in `R`, the target of its edge: the
/// row is skipped when the parent does not match `D`. Matches archetypes
/// holding `R`'s edge, so roots need `Option<Up<R, D>>`. `R` has one target
/// per source and forbids cycles, so a parent is never the row itself; `D`
/// only reads, and may read what the query writes on its own rows. Under
/// `Cascade<R>`, every parent is visited before its children.
///
/// Each row costs one id lookup on top of `D`, and `Up` has no slice form.
///
/// `R` must forbid cycles, and `D` only reads:
///
/// ```compile_fail
/// # use xecs::{Database, Query, Up, schema};
/// # schema! { namespace doc::up_cycles; component Pos: f32; relation Near { targets: one } }
/// # let db = Database::new();
/// let _ = Query::<Up<Near, &Pos>>::new(&db);
/// ```
///
/// ```compile_fail
/// # use xecs::{Database, Query, Up, schema};
/// # schema! { namespace doc::up_write; component Pos: f32; relation ChildOf { hierarchy } }
/// # let db = Database::new();
/// let _ = Query::<Up<ChildOf, &mut Pos>>::new(&db);
/// ```
///
/// A parent's read of a whole table or relation still conflicts with the
/// query writing it:
///
/// ```compile_fail
/// # use xecs::{Database, Query, Rel, Up, schema};
/// # schema! { namespace doc::up_whole; relation ChildOf { hierarchy } relation Likes { payload: u32 } }
/// # let db = Database::new();
/// let _ = Query::<(Rel<&mut Likes>, Up<ChildOf, Rel<&Likes>>)>::new(&db);
/// ```
pub struct Up<R, D>(PhantomData<fn() -> (R, D)>);

#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct UpFetch {
    edges: NonNull<u8>,
    /// The size of one edge.
    stride: usize,
    db: NonNull<Database>,
}

/// Fails compilation where `R` may lead a row back to itself, or gives a
/// row more than one parent.
const fn assert_tree<R: Relation>() {
    assert!(
        matches!(R::DEF.desc.targets, crate::db::Arity::One)
            && matches!(R::DEF.desc.cycles, crate::db::Cycles::Forbidden)
            && !R::DEF.desc.symmetric,
        "`Up` takes a relation with one target per source that forbids cycles"
    );
}

// SAFETY: reads `R`'s edge on the matched row, and `D` on its parent, which
// is another row since `R` forbids cycles; `D` reports only reads.
unsafe impl<R: Relation, D: ReadOnlyData> QueryData for Up<R, D> {
    type Value<'a> = D::Value<'a>;
    type State = u32;
    type Fetch = UpFetch;

    const ACCESS: Access = {
        assert_tree::<R>();
        Access::All(&[
            Access::Read(Target::Component(R::KEY)),
            Access::Neighbor(&D::ACCESS),
        ])
    };

    const MATCH: Match = Match::Has(<R as ComponentTuple>::KEYS);

    #[inline]
    fn resolve(archetype: &Archetype) -> Option<Self::State> {
        archetype.column_index(R::KEY.id())
    }

    #[inline(always)]
    unsafe fn fetch(col: Self::State, db: &Database, archetype: &Archetype) -> Self::Fetch {
        UpFetch {
            edges: archetype.column_ptr(col),
            stride: archetype.column(col).layout.size(),
            db: NonNull::from(db),
        }
    }

    #[inline(always)]
    fn written(col: Self::State, _: &Database, archetype: &Archetype) -> u64 {
        archetype.column(col).written()
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Option<Self::Value<'a>> {
        // SAFETY: `row` is in bounds, and each edge starts with its target.
        let parent = unsafe { fetch.edges.add(row * fetch.stride).cast::<Id>().read() };
        // SAFETY: the database is alive and structurally unchanged for `'a`,
        // and the caller holds `D`'s read access.
        unsafe { query::fetch_one::<D>(fetch.db.as_ref(), parent) }.ok()
    }
}

// SAFETY: only reads.
unsafe impl<R: Relation, D: ReadOnlyData> ReadOnlyData for Up<R, D> {}

/// Relation `R`, the same for every row: `Rel<&R>` reads it and `Rel<&mut R>`
/// writes its payloads. Every archetype matches.
pub struct Rel<T>(PhantomData<fn() -> T>);

#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct RelFetch(NonNull<Database>);

// SAFETY: reads `R`'s edges, payloads, and component.
unsafe impl<R: Relation> QueryData for Rel<&R> {
    type Value<'a> = RelRef<'a, R>;
    type State = ();
    type Fetch = RelFetch;

    const ACCESS: Access = Access::Read(Target::Relation(R::RELATION));

    #[inline]
    fn resolve(_: &Archetype) -> Option<Self::State> {
        Some(())
    }

    #[inline(always)]
    unsafe fn fetch(_: Self::State, db: &Database, _: &Archetype) -> Self::Fetch {
        RelFetch(NonNull::from(db))
    }

    #[inline(always)]
    fn written(_: Self::State, db: &Database, _: &Archetype) -> u64 {
        db.relations[R::RELATION.id()].written()
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, _: usize) -> Option<Self::Value<'a>> {
        // SAFETY: the database is alive and unchanged for `'a`, and the caller
        // holds read access to `R`.
        Some(unsafe { RelRef::new(fetch.0.as_ref()) })
    }
}

// SAFETY: only reads.
unsafe impl<R: Relation> ReadOnlyData for Rel<&R> {}

// SAFETY: writes `R`'s payloads, and reads its edges. Every row gets the
// whole relation, so each value is used only until the next is produced.
unsafe impl<R: Relation> QueryData for Rel<&mut R> {
    type Value<'a> = RelMut<'a, R>;
    type State = ();
    type Fetch = RelFetch;

    const ACCESS: Access = {
        assert_not_symmetric::<R>();
        Access::Write(Target::Relation(R::RELATION))
    };

    #[inline]
    fn resolve(_: &Archetype) -> Option<Self::State> {
        Some(())
    }

    #[inline(always)]
    unsafe fn fetch(_: Self::State, db: &Database, _: &Archetype) -> Self::Fetch {
        RelFetch(NonNull::from(db))
    }

    #[inline(always)]
    fn written(_: Self::State, db: &Database, _: &Archetype) -> u64 {
        db.relations[R::RELATION.id()].written()
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, _: usize) -> Option<Self::Value<'a>> {
        // SAFETY: the database is alive and unchanged for `'a`, and the caller
        // holds write access to `R`.
        Some(unsafe { RelMut::new(fetch.0.as_ref()) })
    }
}

/// How a term reaches the rows of a store: `&S` reads them, and `&mut S`
/// writes them.
///
/// # Safety
/// `ACCESS` reports what `get` reaches, as a write only if `get` hands out
/// writable rows, and `begin` stamps the store if `get` does.
pub unsafe trait RowAccess {
    type Store: RowStore;
    type Value<'a>;

    const ACCESS: Access;

    /// Called once per run, before any `get`.
    #[doc(hidden)]
    fn begin(db: &Database);

    /// # Safety
    /// As [`RowStore::get_mut`] when `ACCESS` writes, else as
    /// [`RowStore::get`].
    #[doc(hidden)]
    unsafe fn get<'a>(
        store: <Self::Store as RowStore>::Store,
        slot: <Self::Store as RowStore>::Slot,
    ) -> Self::Value<'a>;
}

// SAFETY: reads rows of `S`.
unsafe impl<S: RowStore> RowAccess for &S {
    type Store = S;
    type Value<'a> = S::Row<'a>;

    const ACCESS: Access = Access::Read(S::TARGET);

    #[inline(always)]
    fn begin(_: &Database) {}

    #[inline(always)]
    unsafe fn get<'a>(store: S::Store, slot: S::Slot) -> S::Row<'a> {
        // SAFETY: forwarded from the caller.
        unsafe { S::get(store, slot) }
    }
}

// SAFETY: writes rows of `S`, stamping it once per run.
unsafe impl<S: RowStore> RowAccess for &mut S {
    type Store = S;
    type Value<'a> = S::RowMut<'a>;

    const ACCESS: Access = {
        assert!(
            !S::READ_ONLY,
            "a symmetric relation's payloads are written with `set_payload`"
        );
        Access::Write(S::TARGET)
    };

    #[inline(always)]
    fn begin(db: &Database) {
        S::stamp(db);
    }

    #[inline(always)]
    unsafe fn get<'a>(store: S::Store, slot: S::Slot) -> S::RowMut<'a> {
        // SAFETY: forwarded from the caller.
        unsafe { S::get_mut(store, slot) }
    }
}

/// The row of each matched row's id in store `S`: `Row<&S>` reads it and
/// `Row<&mut S>` writes it. The archetypes the store's filter accepts match:
/// every archetype for a table, and those holding the relation's tag for a
/// relation with many targets per source. Rows whose id has no row in `S`
/// are skipped, and `Option<Row<_>>` keeps them as `None`.
///
/// Writing a table's rows conflicts with any other access to the table in
/// the same query. Queries combined with disjoint matches reach different
/// ids, so they may share a table's rows:
///
/// ```
/// # use xecs::{Database, Query, Row, TableQuery, With, Without, combine, schema};
/// # schema! { namespace doc::rows_ok; pub component Enemy; pub table Threat { level: u32 } }
/// # let mut db = Database::new();
/// let mut q = combine((
///     TableQuery::<&mut Threat, (), With<Enemy>>::new(&db),
///     Query::<Row<&mut Threat>, Without<Enemy>>::new(&db),
/// ));
/// let (mut enemies, mut others) = q.run(&mut db).unwrap();
/// enemies.each(|(t, ())| *t.level += 1);
/// others.each(|t| *t.level += 2);
/// ```
///
/// ```compile_fail
/// # use xecs::{Database, Query, Row, Table, schema};
/// # schema! { namespace doc::rows_whole; pub table Threat { level: u32 } }
/// # let db = Database::new();
/// let q = Query::<(Row<&mut Threat>, Table<&Threat>)>::new(&db);
/// ```
///
/// ```compile_fail
/// # use xecs::{Database, Query, Row, TableQuery, combine, schema};
/// # schema! { namespace doc::rows_overlap; pub table Threat { level: u32 } }
/// # let db = Database::new();
/// let q = combine((
///     TableQuery::<&mut Threat>::new(&db),
///     Query::<Row<&Threat>>::new(&db),
/// ));
/// ```
///
/// ```compile_fail
/// # use xecs::{Database, Query, Row, Table, With, Without, combine, schema};
/// # schema! { namespace doc::rows_table; pub component Enemy; pub table Threat { level: u32 } }
/// # let db = Database::new();
/// let q = combine((
///     Query::<Row<&mut Threat>, With<Enemy>>::new(&db),
///     Query::<Table<&Threat>, Without<Enemy>>::new(&db),
/// ));
/// ```
///
/// A relation's rows follow the same rules:
///
/// ```
/// # use xecs::{Database, Query, Row, Without, With, combine, schema};
/// # schema! { namespace doc::rel_rows_ok; pub component Enemy; pub relation Sees { payload: u32 } }
/// # let mut db = Database::new();
/// let mut q = combine((
///     Query::<Row<&mut Sees>, With<Enemy>>::new(&db),
///     Query::<Row<&mut Sees>, Without<Enemy>>::new(&db),
/// ));
/// let (mut enemies, mut others) = q.run(&mut db).unwrap();
/// enemies.each(|mut e| e.iter_mut().for_each(|(_, p)| *p += 1));
/// others.each(|mut e| e.iter_mut().for_each(|(_, p)| *p += 2));
/// ```
///
/// ```compile_fail
/// # use xecs::{Database, Query, Rel, Row, schema};
/// # schema! { namespace doc::rel_rows_whole; pub relation Sees { payload: u32 } }
/// # let db = Database::new();
/// let q = Query::<(Row<&mut Sees>, Rel<&Sees>)>::new(&db);
/// ```
///
/// Relations with one target per source have no rows to join; `&R` reads
/// each row's edge:
///
/// ```compile_fail
/// # use xecs::{Database, Query, Row, schema};
/// # schema! { namespace doc::rel_rows_one; pub relation Holds { targets: one } }
/// # let db = Database::new();
/// let q = Query::<Row<&Holds>>::new(&db);
/// ```
pub struct Row<A>(PhantomData<fn() -> A>);

#[doc(hidden)]
pub struct RowFetch<A: RowAccess> {
    ids: NonNull<Id>,
    store: <A::Store as RowStore>::Store,
}

impl<A: RowAccess> Clone for RowFetch<A> {
    #[inline(always)]
    fn clone(&self) -> Self {
        *self
    }
}

impl<A: RowAccess> Copy for RowFetch<A> {}

// SAFETY: reaches only the row of each matched row's id, as `A` reports.
// Two matched rows never share an id, so they never share a row. `resolve`
// accepts exactly the archetypes the store's filter accepts, as `MATCH`
// states.
unsafe impl<A: RowAccess> QueryData for Row<A> {
    type Value<'a> = A::Value<'a>;
    type State = ();
    type Fetch = RowFetch<A>;

    const ACCESS: Access = A::ACCESS;
    const MATCH: Match = <<A::Store as RowStore>::Filter as QueryFilter>::MATCH;

    #[inline]
    fn resolve(archetype: &Archetype) -> Option<Self::State> {
        <<A::Store as RowStore>::Filter as QueryFilter>::matches(archetype).then_some(())
    }

    #[inline(always)]
    unsafe fn fetch(_: Self::State, db: &Database, archetype: &Archetype) -> Self::Fetch {
        A::begin(db);
        RowFetch {
            ids: NonNull::from(archetype.ids()).cast(),
            store: A::Store::store(db),
        }
    }

    #[inline(always)]
    fn written(_: Self::State, db: &Database, _: &Archetype) -> u64 {
        A::Store::written(db)
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Option<Self::Value<'a>> {
        // SAFETY: `row` is in bounds of the id array, and the store is valid.
        let slot = unsafe { A::Store::find(fetch.store, fetch.ids.add(row).read()) }?;
        // SAFETY: `slot` is a row of the store, valid for `'a`, and the
        // caller holds the access `A` reports.
        Some(unsafe { A::get(fetch.store, slot) })
    }
}

// SAFETY: only reads.
unsafe impl<S: RowStore> ReadOnlyData for Row<&S> {}

macro_rules! impl_tuple {
    ($($T:ident),+) => {
        // SAFETY: every member upholds the contract. A query checks `ACCESS`
        // of all members together, so no two members alias.
        unsafe impl<$($T: QueryData),+> QueryData for ($($T,)+) {
            type Value<'a> = ($(<$T as QueryData>::Value<'a>,)+);
            type State = ($($T::State,)+);
            type Fetch = ($($T::Fetch,)+);

            const ACCESS: Access = Access::All(&[$($T::ACCESS),+]);

            const MATCH: Match = Match::All(&[$($T::MATCH),+]);

            #[inline]
            fn resolve(archetype: &Archetype) -> Option<Self::State> {
                Some(($($T::resolve(archetype)?,)+))
            }

            #[inline(always)]
            unsafe fn fetch(state: Self::State, db: &Database, archetype: &Archetype) -> Self::Fetch {
                #[allow(non_snake_case)]
                let ($($T,)+) = state;
                // SAFETY: each member's state was resolved for `archetype`.
                unsafe { ($($T::fetch($T, db, archetype),)+) }
            }

            #[inline(always)]
            fn written(state: Self::State, db: &Database, archetype: &Archetype) -> u64 {
                #[allow(non_snake_case)]
                let ($($T,)+) = state;
                0 $(.max($T::written($T, db, archetype)))+
            }

            #[inline(always)]
            unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Option<Self::Value<'a>> {
                #[allow(non_snake_case)]
                let ($($T,)+) = fetch;
                // SAFETY: forwarded from the caller.
                unsafe { Some(($($T::fetch_row($T, row)?,)+)) }
            }
        }

        // SAFETY: only reads when every member only reads.
        unsafe impl<$($T: ReadOnlyData),+> ReadOnlyData for ($($T,)+) {}

        // SAFETY: every member upholds the contract.
        unsafe impl<$($T: SliceData),+> SliceData for ($($T,)+) {
            type Slice<'a> = ($(<$T as SliceData>::Slice<'a>,)+);

            #[inline(always)]
            unsafe fn slice<'a>(fetch: Self::Fetch, len: usize) -> Self::Slice<'a> {
                #[allow(non_snake_case)]
                let ($($T,)+) = fetch;
                // SAFETY: forwarded from the caller.
                unsafe { ($($T::slice($T, len),)+) }
            }
        }
    };
}

impl_tuple!(T0);
impl_tuple!(T0, T1);
impl_tuple!(T0, T1, T2);
impl_tuple!(T0, T1, T2, T3);
impl_tuple!(T0, T1, T2, T3, T4);
impl_tuple!(T0, T1, T2, T3, T4, T5);
impl_tuple!(T0, T1, T2, T3, T4, T5, T6);
impl_tuple!(T0, T1, T2, T3, T4, T5, T6, T7);
impl_tuple!(T0, T1, T2, T3, T4, T5, T6, T7, T8);
impl_tuple!(T0, T1, T2, T3, T4, T5, T6, T7, T8, T9);
impl_tuple!(T0, T1, T2, T3, T4, T5, T6, T7, T8, T9, T10);
impl_tuple!(T0, T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11);
