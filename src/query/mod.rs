pub mod access;
pub mod combine;
pub mod data;
pub mod filter;
pub mod table;

use std::marker::PhantomData;

use crate::{
    db::{ArchetypeId, Database, Tick},
    id::{Id, allocator::NotAlive},
};

use data::{QueryData, ReadOnlyData, SliceData};
use filter::QueryFilter;

/// Error returned when fetching one id fails.
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum GetError {
    #[error(transparent)]
    NotAlive(#[from] NotAlive),
    #[error("id does not match the query")]
    NoMatch,
}

/// What `D` fetches from `id`.
///
/// # Safety
/// The caller holds the access `D` reports for `'w`.
#[inline]
pub(crate) unsafe fn fetch_one<'w, D: QueryData>(
    db: &'w Database,
    id: Id,
) -> Result<D::Value<'w>, GetError> {
    let r = db.ids.row(id)?;
    let archetype = &db.archetypes[r.archetype];
    let state = D::resolve(archetype).ok_or(GetError::NoMatch)?;
    // SAFETY:
    // - `state` was resolved for `id`'s archetype, and `r.row` is its row.
    // - the caller holds `D`'s access.
    unsafe { D::fetch_row(D::fetch(state, db, archetype), r.row as usize) }.ok_or(GetError::NoMatch)
}

/// Error returned when fetching one id from a query fails.
#[derive(Debug, thiserror::Error)]
pub enum QueryGetError {
    #[error(transparent)]
    Mismatch(#[from] DatabaseMismatch),
    #[error(transparent)]
    GetFailed(#[from] GetError),
}

/// A query was run against a database other than the one it was created for.
#[derive(Debug, thiserror::Error)]
#[error("database mismatch: expected {expected}, got {received}")]
pub struct DatabaseMismatch {
    pub expected: u32,
    pub received: u32,
}

/// A cached archetype query fetching `D` from every id whose archetype matches
/// `D` and `F`. A `D` that writes something it also reads or writes elsewhere
/// fails to compile.
///
/// The query does not borrow the [`Database`]; it is passed to each run.
/// Archetypes are never removed, so each run only checks archetypes created
/// since the last.
pub struct Query<D: QueryData, F: QueryFilter = ()> {
    db_id: u32,
    /// Every matched archetype, with the state `D` resolved for it, in the
    /// order they were matched.
    matched: Vec<(ArchetypeId, D::State)>,
    /// For each checked archetype, its index in `matched` if it matched.
    slots: Vec<Option<u32>>,
    /// When `F` is ordered, each matched archetype's order and index in
    /// `matched`, sorted by order and, within one order, by index.
    order: Vec<(u32, u32)>,
    marker: PhantomData<fn() -> F>,
}

impl<D: QueryData, F: QueryFilter> Query<D, F> {
    /// Creates an empty query for `db`.
    pub fn new(db: &Database) -> Self {
        const {
            access::check(&D::ACCESS);
            let _ = F::ORDERED;
        };
        Self {
            db_id: db.db_id(),
            matched: vec![],
            slots: vec![],
            order: vec![],
            marker: PhantomData,
        }
    }

    /// Checks every archetype created since the last update.
    fn update(&mut self, db: &Database) -> Result<(), DatabaseMismatch> {
        if self.db_id != db.db_id() {
            return Err(DatabaseMismatch {
                expected: self.db_id,
                received: db.db_id(),
            });
        }

        let archetypes = &db.archetypes;
        let seen = self.slots.len();

        archetypes.ids_from(seen).for_each(|id| {
            let archetype = &archetypes[id];
            let slot = if F::matches(archetype) {
                D::resolve(archetype).map(|state| {
                    let slot = self.matched.len() as u32;
                    self.matched.push((id, state));
                    if F::ORDERED {
                        let key = F::order(archetype);
                        let at = self.order.partition_point(|&(k, _)| k <= key);
                        self.order.insert(at, (key, slot));
                    }
                    slot
                })
            } else {
                None
            };
            self.slots.push(slot);
        });

        Ok(())
    }

    /// Calls `f` with every matched archetype and its state, in the order
    /// runs visit them.
    #[inline(always)]
    fn visit(&self, mut f: impl FnMut(ArchetypeId, D::State)) {
        if F::ORDERED {
            for &(_, i) in &self.order {
                let (id, state) = self.matched[i as usize];
                f(id, state);
            }
        } else {
            for &(id, state) in &self.matched {
                f(id, state);
            }
        }
    }

    /// Calls `f` with the item of every matched row.
    ///
    /// # Safety
    /// The caller holds the access `D` reports for `'w`.
    unsafe fn run<'w>(&self, db: &'w Database, mut f: impl FnMut(D::Value<'w>)) {
        self.visit(|id, state| {
            let archetype = &db.archetypes[id];
            let len = archetype.num_rows() as usize;

            if len == 0 {
                return;
            }

            // SAFETY: `state` was resolved for this archetype.
            let fetch = unsafe { D::fetch(state, db, archetype) };

            for row in 0..len {
                // SAFETY:
                // - `row < len`
                // - archetype is unchanged during the run
                // - caller holds `D`'s access.
                if let Some(value) = unsafe { D::fetch_row(fetch, row) } {
                    f(value);
                }
            }
        });
    }

    /// Calls `f` with the slices of every non-empty matched archetype in
    /// which anything `D` reads or writes, or any row, changed at or after
    /// `since`.
    ///
    /// # Safety
    /// The caller holds the access `D` reports for `'w`.
    ///
    /// # Panics
    /// Panics if `since` is past the database's tick, so it was not handed out
    /// by this database.
    unsafe fn run_archetypes<'w>(
        &self,
        db: &'w Database,
        since: Tick,
        mut f: impl FnMut(D::Slice<'w>),
    ) where
        D: SliceData,
    {
        assert!(
            since <= db.tick(),
            "`since` is past the database's tick, so another database handed it out"
        );

        let Tick(since) = since;
        self.visit(|id, state| {
            let archetype = &db.archetypes[id];
            let len = archetype.num_rows() as usize;

            if len == 0 {
                return;
            }

            if since > 0 {
                let written = archetype
                    .data
                    .rows_written()
                    .max(D::written(state, db, archetype));

                if written < since {
                    return;
                }
            }

            // SAFETY:
            // - `state` was resolved for this archetype
            // - `len` is its row count
            // - caller holds `D`'s access
            f(unsafe { D::slice(D::fetch(state, db, archetype), len) });
        });
    }

    /// The item of `id`.
    ///
    /// # Safety
    /// The caller holds the access `D` reports for `'w`, and this query was
    /// updated against `db`.
    unsafe fn get_row<'w>(&self, db: &'w Database, id: Id) -> Result<D::Value<'w>, GetError> {
        let r = db.ids.row(id)?;
        let idx = r.archetype.index();
        let Some(Some(slot)) = self.slots.get(idx) else {
            return Err(GetError::NoMatch);
        };
        let (aid, state) = self.matched[*slot as usize];
        let archetype = &db.archetypes[aid];
        // SAFETY:
        // - `state` was resolved for this archetype,
        // - `r.row` is a live row
        // - caller holds `D`'s access.
        unsafe { D::fetch_row(D::fetch(state, db, archetype), r.row as usize) }
            .ok_or(GetError::NoMatch)
    }

    /// Calls `f` with the item of every matched row. Each item lives for
    /// one call.
    pub fn each(
        &mut self,
        db: &mut Database,
        f: impl for<'r> FnMut(D::Value<'r>),
    ) -> Result<(), DatabaseMismatch> {
        self.update(db)?;
        // SAFETY: `db` is borrowed uniquely, and each item is used only
        // until the next is produced.
        unsafe { self.run(db, f) };
        Ok(())
    }

    /// Calls `f` with the item of every matched row, through a shared borrow.
    pub fn read<'w>(
        &mut self,
        db: &'w Database,
        f: impl FnMut(D::Value<'w>),
    ) -> Result<(), DatabaseMismatch>
    where
        D: ReadOnlyData,
    {
        self.update(db)?;
        // SAFETY: `D` only reads.
        unsafe { self.run(db, f) };
        Ok(())
    }

    /// Calls `f` with the column slices of every non-empty matched archetype.
    pub fn each_archetype<'w>(
        &mut self,
        db: &'w mut Database,
        f: impl FnMut(D::Slice<'w>),
    ) -> Result<(), DatabaseMismatch>
    where
        D: SliceData,
    {
        self.each_archetype_since(db, Tick::ZERO, f)
    }

    /// Calls `f` with the column slices of every non-empty matched archetype
    /// in which anything `D` reads or writes, or any row, changed at or after
    /// tick `since`.
    pub fn each_archetype_since<'w>(
        &mut self,
        db: &'w mut Database,
        since: Tick,
        f: impl FnMut(D::Slice<'w>),
    ) -> Result<(), DatabaseMismatch>
    where
        D: SliceData,
    {
        self.update(db)?;
        // SAFETY: `db` is borrowed uniquely for `'w`.
        unsafe { self.run_archetypes(db, since, f) };
        Ok(())
    }

    /// Calls `f` with the column slices of every non-empty matched archetype,
    /// through a shared borrow.
    pub fn read_archetype<'w>(
        &mut self,
        db: &'w Database,
        f: impl FnMut(D::Slice<'w>),
    ) -> Result<(), DatabaseMismatch>
    where
        D: SliceData + ReadOnlyData,
    {
        self.read_archetype_since(db, Tick::ZERO, f)
    }

    /// Calls `f` with the column slices of every non-empty matched archetype
    /// in which anything `D` reads or writes, or any row, changed at or after
    /// `since`.
    ///
    /// # Panics
    /// Panics if `since` is past the database's tick.
    pub fn read_archetype_since<'w>(
        &mut self,
        db: &'w Database,
        since: Tick,
        f: impl FnMut(D::Slice<'w>),
    ) -> Result<(), DatabaseMismatch>
    where
        D: SliceData + ReadOnlyData,
    {
        self.update(db)?;
        // SAFETY: `D` only reads.
        unsafe { self.run_archetypes(db, since, f) };
        Ok(())
    }

    /// The item of `id`, through a shared borrow.
    pub fn get<'w>(&mut self, db: &'w Database, id: Id) -> Result<D::Value<'w>, QueryGetError>
    where
        D: ReadOnlyData,
    {
        self.update(db)?;
        // SAFETY: `D` only reads, and the query was just updated.
        Ok(unsafe { self.get_row(db, id)? })
    }

    /// The value of `id`.
    pub fn get_mut<'w>(
        &mut self,
        db: &'w mut Database,
        id: Id,
    ) -> Result<D::Value<'w>, QueryGetError> {
        self.update(db)?;
        // SAFETY: `db` is borrowed uniquely for `'w`, and the query was just updated.
        Ok(unsafe { self.get_row(db, id)? })
    }
}
