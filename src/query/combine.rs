use crate::{
    db::Database,
    id::Id,
    query::{
        DatabaseMismatch, GetError, Query,
        access::{self, Term},
        data::{QueryData, ReadOnlyData, Row, RowAccess},
        filter::QueryFilter,
        table::TableQuery,
    },
};

/// A query that can be part of a combination: a `Query` or a `TableQuery`,
/// owned or borrowed.
pub trait QueryParam {
    /// The query lent for one run.
    type Handle<'w>
    where
        Self: 'w;

    /// What the query accesses and matches.
    #[doc(hidden)]
    const TERM: Term;

    /// Checks every archetype created since the last update.
    #[doc(hidden)]
    fn update(&mut self, db: &Database) -> Result<(), DatabaseMismatch>;

    /// The query lent for one run against `db`, which it was updated
    /// against.
    #[doc(hidden)]
    fn handle<'w>(&'w mut self, db: &'w Database) -> Self::Handle<'w>;
}

impl<D: QueryData, F: QueryFilter> QueryParam for Query<D, F> {
    type Handle<'w>
        = QueryHandle<'w, D, F>
    where
        Self: 'w;

    const TERM: Term = Term {
        access: D::ACCESS,
        data: D::MATCH,
        filter: F::MATCH,
    };

    #[inline(always)]
    fn update(&mut self, db: &Database) -> Result<(), DatabaseMismatch> {
        Query::update(self, db)
    }

    #[inline(always)]
    fn handle<'w>(&'w mut self, db: &'w Database) -> QueryHandle<'w, D, F> {
        QueryHandle { query: self, db }
    }
}

impl<D: QueryData, F: QueryFilter> QueryParam for &mut Query<D, F> {
    type Handle<'w>
        = QueryHandle<'w, D, F>
    where
        Self: 'w;

    const TERM: Term = <Query<D, F> as QueryParam>::TERM;

    #[inline(always)]
    fn update(&mut self, db: &Database) -> Result<(), DatabaseMismatch> {
        Query::update(self, db)
    }

    #[inline(always)]
    fn handle<'w>(&'w mut self, db: &'w Database) -> QueryHandle<'w, D, F> {
        QueryHandle { query: self, db }
    }
}

impl<A: RowAccess, D: QueryData, F: QueryFilter> QueryParam for TableQuery<A, D, F> {
    type Handle<'w>
        = TableQueryHandle<'w, A, D, F>
    where
        Self: 'w;

    const TERM: Term = Term {
        access: TableQuery::<A, D, F>::ACCESS,
        data: D::MATCH,
        filter: F::MATCH,
    };

    #[inline(always)]
    fn update(&mut self, db: &Database) -> Result<(), DatabaseMismatch> {
        TableQuery::update(self, db)
    }

    #[inline(always)]
    fn handle<'w>(&'w mut self, db: &'w Database) -> TableQueryHandle<'w, A, D, F> {
        TableQueryHandle { query: self, db }
    }
}

impl<A: RowAccess, D: QueryData, F: QueryFilter> QueryParam for &mut TableQuery<A, D, F> {
    type Handle<'w>
        = TableQueryHandle<'w, A, D, F>
    where
        Self: 'w;

    const TERM: Term = <TableQuery<A, D, F> as QueryParam>::TERM;

    #[inline(always)]
    fn update(&mut self, db: &Database) -> Result<(), DatabaseMismatch> {
        TableQuery::update(self, db)
    }

    #[inline(always)]
    fn handle<'w>(&'w mut self, db: &'w Database) -> TableQueryHandle<'w, A, D, F> {
        TableQueryHandle { query: self, db }
    }
}

/// A tuple of two or more queries run together.
///
/// # Safety
/// `TERMS` holds the access and matches of every query, in order, and
/// `handles` returns one handle per query, in the same order.
pub unsafe trait QuerySet {
    /// One handle per query.
    type Handles<'w>
    where
        Self: 'w;

    #[doc(hidden)]
    const TERMS: &'static [Term];

    /// One handle per query, each living while `self` and `db` are
    /// borrowed. Every query first checks the archetypes created since its
    /// last update.
    #[doc(hidden)]
    fn handles<'w>(
        &'w mut self,
        db: &'w mut Database,
    ) -> Result<Self::Handles<'w>, DatabaseMismatch>;
}

macro_rules! impl_query_set {
    ($($Q:ident),+) => {
        // SAFETY: one term and one handle per member, in order.
        unsafe impl<$($Q: QueryParam),+> QuerySet for ($($Q,)+) {
            type Handles<'w> = ($($Q::Handle<'w>,)+) where Self: 'w;

            const TERMS: &'static [Term] = &[$($Q::TERM),+];

            #[inline]
            fn handles<'w>(&'w mut self, db: &'w mut Database) -> Result<Self::Handles<'w>, DatabaseMismatch> {
                const { access::check_combined(Self::TERMS) };
                let db: &'w Database = db;
                #[allow(non_snake_case)]
                let ($($Q,)+) = self;
                $($Q.update(db)?;)+
                Ok(($($Q.handle(db),)+))
            }
        }
    };
}

impl_query_set!(Q0, Q1);
impl_query_set!(Q0, Q1, Q2);
impl_query_set!(Q0, Q1, Q2, Q3);
impl_query_set!(Q0, Q1, Q2, Q3, Q4);
impl_query_set!(Q0, Q1, Q2, Q3, Q4, Q5);
impl_query_set!(Q0, Q1, Q2, Q3, Q4, Q5, Q6);
impl_query_set!(Q0, Q1, Q2, Q3, Q4, Q5, Q6, Q7);

/// Queries run together. Their accesses are checked together at compile
/// time: a target one query writes may not be accessed by another, unless
/// both reach it one row at a time, as a component or a table's rows joined
/// by id, and their matches cannot hold for the same archetype, such as one
/// query requiring a component the other excludes.
pub struct Combined<T>(T);

/// Combines `queries`, each a `Query` or a `TableQuery`, owned or borrowed.
#[inline]
pub fn combine<T: QuerySet>(queries: T) -> Combined<T> {
    const { access::check_combined(T::TERMS) };
    Combined(queries)
}

/// Releases the combined queries into their original values.
#[inline]
pub fn release<T: QuerySet>(queries: Combined<T>) -> T {
    queries.0
}

impl<T: QuerySet> Combined<T> {
    /// One handle per query, each living while `self` and `db` are
    /// borrowed. Every query first checks the archetypes created since its
    /// last update.
    pub fn run<'w>(&'w mut self, db: &'w mut Database) -> Result<T::Handles<'w>, DatabaseMismatch> {
        self.0.handles(db)
    }
}

/// One query of a combination, lent for one run.
pub struct QueryHandle<'w, D: QueryData, F: QueryFilter> {
    query: &'w Query<D, F>,
    db: &'w Database,
}

impl<'w, D: QueryData, F: QueryFilter> QueryHandle<'w, D, F> {
    /// Calls `f` with the item of every matched row. Each item lives for
    /// one call.
    pub fn each(&mut self, f: impl for<'r> FnMut(D::Value<'r>)) {
        // SAFETY: the query and the database outlive `'w`, the query was
        // updated, the run holds its access, and `self` is borrowed uniquely
        // while each item lives.
        unsafe { self.query.run(self.db, f) };
    }

    /// Calls `f` with the item of every matched row.
    pub fn read(&self, f: impl FnMut(D::Value<'w>))
    where
        D: ReadOnlyData,
    {
        // SAFETY: as in `each`, and `D` only reads.
        unsafe { self.query.run(self.db, f) };
    }

    /// The item of `id`.
    pub fn get(&self, id: Id) -> Result<D::Value<'w>, GetError>
    where
        D: ReadOnlyData,
    {
        // SAFETY: as in `read`.
        unsafe { self.query.get_row(self.db, id) }
    }

    /// The item of `id`, living while `self` is borrowed.
    pub fn get_mut(&mut self, id: Id) -> Result<D::Value<'_>, GetError> {
        // SAFETY: as in `each`, with `self` borrowed uniquely while the item
        // lives.
        unsafe { self.query.get_row(self.db, id) }
    }
}

/// One table query of a combination, lent for one run.
pub struct TableQueryHandle<'w, A: RowAccess, D: QueryData, F: QueryFilter> {
    query: &'w mut TableQuery<A, D, F>,
    db: &'w Database,
}

impl<'w, A: RowAccess, D: QueryData, F: QueryFilter> TableQueryHandle<'w, A, D, F> {
    /// Calls `f` with the row and item of every row whose id matches. Each
    /// item lives for one call.
    pub fn each(&mut self, f: impl for<'r> FnMut((A::Value<'r>, D::Value<'r>))) {
        // SAFETY: the query and the database outlive `'w`, the query was
        // updated, the run holds its access, and `self` is borrowed uniquely
        // while each item lives.
        unsafe { self.query.run(self.db, f) };
    }

    /// Calls `f` with the row and item of every row whose id matches.
    pub fn read(&mut self, f: impl FnMut((A::Value<'w>, D::Value<'w>)))
    where
        Row<A>: ReadOnlyData,
        D: ReadOnlyData,
    {
        // SAFETY: as in `each`, and the query only reads.
        unsafe { self.query.run(self.db, f) };
    }

    /// The row and item of `id`.
    pub fn get(&self, id: Id) -> Result<(A::Value<'w>, D::Value<'w>), GetError>
    where
        Row<A>: ReadOnlyData,
        D: ReadOnlyData,
    {
        // SAFETY: as in `read`.
        unsafe { self.query.get_row(self.db, id) }
    }

    /// The row and item of `id`, living while `self` is borrowed.
    pub fn get_mut(&mut self, id: Id) -> Result<(A::Value<'_>, D::Value<'_>), GetError> {
        // SAFETY: as in `each`, with `self` borrowed uniquely while the item
        // lives.
        unsafe { self.query.get_row(self.db, id) }
    }
}
