use std::marker::PhantomData;

use crate::{
    db::{Database, RowStore},
    id::Id,
    query::{
        DatabaseMismatch, GetError, Query, QueryGetError,
        access::{self, Access},
        data::{QueryData, ReadOnlyData, Row, RowAccess},
        filter::QueryFilter,
    },
};

/// A query driven by the rows of a store, walked in the store's order. Each
/// row is joined with `D` from its id's archetype, and rows whose archetype
/// does not match `D` and `F` are skipped. `A` is `&S` to read the rows or
/// `&mut S` to write them.
pub struct TableQuery<A: RowAccess, D: QueryData = (), F: QueryFilter = ()> {
    query: Query<D, F>,
    /// For each matched archetype, its fetch in the current run once one of
    /// its rows has been reached.
    fetches: Vec<Option<D::Fetch>>,
    marker: PhantomData<fn() -> A>,
}

impl<A: RowAccess, D: QueryData, F: QueryFilter> TableQuery<A, D, F> {
    /// Everything the query reads and writes.
    pub(crate) const ACCESS: Access = Access::All(&[A::ACCESS, D::ACCESS]);

    /// Creates an empty query for `db`.
    pub fn new(db: &Database) -> Self {
        const { access::check(&Self::ACCESS) };
        Self {
            query: Query::new(db),
            fetches: vec![],
            marker: PhantomData,
        }
    }

    /// Checks every archetype created since the last update.
    #[inline]
    pub(crate) fn update(&mut self, db: &Database) -> Result<(), DatabaseMismatch> {
        self.query.update(db)
    }

    /// Calls `f` with the row and item of every row whose id matches.
    ///
    /// # Safety
    /// The caller holds the access `ACCESS` reports for `'w`, and this query
    /// was updated against `db`.
    pub(crate) unsafe fn run<'w>(
        &mut self,
        db: &'w Database,
        mut f: impl FnMut((A::Value<'w>, D::Value<'w>)),
    ) {
        A::begin(db);
        let store = A::Store::store(db);
        let Self { query, fetches, .. } = self;
        fetches.clear();
        fetches.resize(query.matched.len(), None);

        let visit = |id: Id, slot| {
            let r = db.ids.row(id).expect("a store holds rows of live ids");
            let Some(&Some(m)) = query.slots.get(r.archetype.index()) else {
                return;
            };
            let fetch = match fetches[m as usize] {
                Some(fetch) => fetch,
                None => {
                    let (aid, state) = query.matched[m as usize];
                    // SAFETY: `state` was resolved for this archetype.
                    let fetch = unsafe { D::fetch(state, db, &db.archetypes[aid]) };
                    fetches[m as usize] = Some(fetch);
                    fetch
                }
            };
            // SAFETY:
            // - `r.row` is a row of the archetype `fetch` was built for, and
            //   nothing changes during the run.
            // - the caller holds `D`'s access.
            if let Some(value) = unsafe { D::fetch_row(fetch, r.row as usize) } {
                // SAFETY: `slot` is a row of the store, visited once, and the
                // caller holds `A`'s access.
                f((unsafe { A::get(store, slot) }, value));
            }
        };
        // SAFETY: the store is valid, and nothing adds or removes rows
        // during the run.
        unsafe { A::Store::for_each(store, visit) };
    }

    /// The row and item of `id`.
    ///
    /// # Safety
    /// The caller holds the access `ACCESS` reports for `'w`, and this query
    /// was updated against `db`.
    pub(crate) unsafe fn get_row<'w>(
        &self,
        db: &'w Database,
        id: Id,
    ) -> Result<(A::Value<'w>, D::Value<'w>), GetError> {
        let store = A::Store::store(db);
        // SAFETY: the store is valid.
        let slot = unsafe { A::Store::find(store, id) }.ok_or(GetError::NoMatch)?;
        // SAFETY: forwarded from the caller.
        let value = unsafe { self.query.get_row(db, id) }?;
        A::begin(db);
        // SAFETY: `slot` is `id`'s row, and the caller holds `A`'s access.
        Ok((unsafe { A::get(store, slot) }, value))
    }

    /// Calls `f` with the row and item of every row whose id matches. Each
    /// item lives for one call.
    pub fn each(
        &mut self,
        db: &mut Database,
        f: impl for<'r> FnMut((A::Value<'r>, D::Value<'r>)),
    ) -> Result<(), DatabaseMismatch> {
        self.update(db)?;
        // SAFETY: `db` is borrowed uniquely, and each item is used only
        // until the next is produced.
        unsafe { self.run(db, f) };
        Ok(())
    }

    /// Calls `f` with the row and item of every row whose id matches,
    /// through a shared borrow.
    pub fn read<'w>(
        &mut self,
        db: &'w Database,
        f: impl FnMut((A::Value<'w>, D::Value<'w>)),
    ) -> Result<(), DatabaseMismatch>
    where
        Row<A>: ReadOnlyData,
        D: ReadOnlyData,
    {
        self.update(db)?;
        // SAFETY: the query only reads.
        unsafe { self.run(db, f) };
        Ok(())
    }

    /// The row and item of `id`, through a shared borrow.
    pub fn get<'w>(
        &mut self,
        db: &'w Database,
        id: Id,
    ) -> Result<(A::Value<'w>, D::Value<'w>), QueryGetError>
    where
        Row<A>: ReadOnlyData,
        D: ReadOnlyData,
    {
        self.update(db)?;
        // SAFETY: the query only reads, and it was just updated.
        Ok(unsafe { self.get_row(db, id)? })
    }

    /// The row and item of `id`.
    pub fn get_mut<'w>(
        &mut self,
        db: &'w mut Database,
        id: Id,
    ) -> Result<(A::Value<'w>, D::Value<'w>), QueryGetError> {
        self.update(db)?;
        // SAFETY: `db` is borrowed uniquely for `'w`, and the query was
        // just updated.
        Ok(unsafe { self.get_row(db, id)? })
    }
}
