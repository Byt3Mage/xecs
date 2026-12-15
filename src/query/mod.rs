pub mod access;
pub mod combine;
pub mod data;
pub mod filter;

use std::marker::PhantomData;

use crate::{
    archetypes::ArchetypeId,
    ecs::Ecs,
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
    ecs: &'w Ecs,
    id: Id,
) -> Result<D::Value<'w>, GetError> {
    let r = ecs.ids.row(id)?;
    let archetype = &ecs.archetypes.list[r.archetype];
    let state = D::resolve(archetype).ok_or(GetError::NoMatch)?;
    // SAFETY:
    // - `state` was resolved for `id`'s archetype, and `r.row` is its row.
    // - the caller holds `D`'s access.
    Ok(unsafe { D::fetch_row(D::fetch(state, ecs, archetype), r.row as usize) })
}

/// Error returned when fetching one id from a query fails.
#[derive(Debug, thiserror::Error)]
pub enum QueryGetError {
    #[error(transparent)]
    EcsMismatch(#[from] EcsMismatch),
    #[error(transparent)]
    NotAlive(#[from] NotAlive),
    #[error("id does not match the query")]
    NoMatch,
}

impl From<GetError> for QueryGetError {
    #[inline]
    fn from(e: GetError) -> Self {
        match e {
            GetError::NotAlive(e) => Self::NotAlive(e),
            GetError::NoMatch => Self::NoMatch,
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("ecs mismatch: expected {expected}, got {received}")]
pub struct EcsMismatch {
    pub expected: u32,
    pub received: u32,
}

/// A cached archetype query fetching `D` from every id whose archetype matches
/// `D` and `F`. A `D` that writes something it also reads or writes elsewhere
/// fails to compile.
///
/// The query does not borrow the [`Ecs`]; it is passed to each run. Archetypes
/// are never removed, so each run only checks archetypes created since the last.
pub struct Query<D: QueryData, F: QueryFilter = ()> {
    ecs_id: u32,
    /// Every matched archetype, with the state `D` resolved for it.
    matched: Vec<(ArchetypeId, D::State)>,
    /// For each checked archetype, its index in `matched` if it matched.
    slots: Vec<Option<u32>>,
    marker: PhantomData<fn() -> F>,
}

impl<D: QueryData, F: QueryFilter> Query<D, F> {
    /// Creates an empty query for `ecs`.
    pub fn new(ecs: &Ecs) -> Self {
        const { access::check(&D::ACCESS) };
        Self {
            ecs_id: ecs.ecs_id(),
            matched: vec![],
            slots: vec![],
            marker: PhantomData,
        }
    }

    /// Checks every archetype created since the last update.
    fn update(&mut self, ecs: &Ecs) -> Result<(), EcsMismatch> {
        if self.ecs_id != ecs.ecs_id() {
            return Err(EcsMismatch {
                expected: self.ecs_id,
                received: ecs.ecs_id(),
            });
        }

        let archetypes = &ecs.archetypes.list;
        let seen = self.slots.len();

        ecs.archetypes.ids(seen).for_each(|id| {
            let archetype = &archetypes[id];
            let slot = if F::matches(archetype) {
                D::resolve(archetype).map(|state| {
                    let slot = self.matched.len() as u32;
                    self.matched.push((id, state));
                    slot
                })
            } else {
                None
            };
            self.slots.push(slot);
        });

        Ok(())
    }

    /// Calls `f` with the item of every matched row.
    ///
    /// # Safety
    /// The caller holds the access `D` reports for `'w`.
    unsafe fn run<'w>(&self, ecs: &'w Ecs, mut f: impl FnMut(D::Value<'w>)) {
        for &(id, state) in &self.matched {
            let archetype = &ecs.archetypes.list[id];
            let len = archetype.num_rows() as usize;

            if len == 0 {
                continue;
            }

            // SAFETY: `state` was resolved for this archetype.
            let fetch = unsafe { D::fetch(state, ecs, archetype) };

            for row in 0..len {
                // SAFETY:
                // - `row < len`
                // - archetype is unchanged during the run
                // - caller holds `D`'s access.
                f(unsafe { D::fetch_row(fetch, row) });
            }
        }
    }

    /// Calls `f` with the slices of every non-empty matched archetype.
    ///
    /// # Safety
    /// The caller holds the access `D` reports for `'w`.
    unsafe fn run_archetypes<'w>(&self, ecs: &'w Ecs, mut f: impl FnMut(D::Slice<'w>))
    where
        D: SliceData,
    {
        for &(id, state) in &self.matched {
            let archetype = &ecs.archetypes.list[id];
            let len = archetype.num_rows() as usize;

            if len == 0 {
                continue;
            }

            // SAFETY:
            // - `state` was resolved for this archetype
            // - `len` is its row count
            // - caller holds `D`'s access
            f(unsafe { D::slice(D::fetch(state, ecs, archetype), len) });
        }
    }

    /// The item of `id`.
    ///
    /// # Safety
    /// The caller holds the access `D` reports for `'w`, and this query was
    /// updated against `ecs`.
    unsafe fn get_row<'w>(&self, ecs: &'w Ecs, id: Id) -> Result<D::Value<'w>, GetError> {
        let r = ecs.ids.row(id)?;
        let idx = r.archetype.index();
        let Some(Some(slot)) = self.slots.get(idx) else {
            return Err(GetError::NoMatch);
        };
        let (aid, state) = self.matched[*slot as usize];
        let archetype = &ecs.archetypes.list[aid];
        // SAFETY:
        // - `state` was resolved for this archetype,
        // - `r.row` is a live row
        // - caller holds `D`'s access.
        Ok(unsafe { D::fetch_row(D::fetch(state, ecs, archetype), r.row as usize) })
    }

    /// Calls `f` with the item of every matched row. Each item lives for
    /// one call.
    pub fn each(
        &mut self,
        ecs: &mut Ecs,
        f: impl for<'r> FnMut(D::Value<'r>),
    ) -> Result<(), EcsMismatch> {
        self.update(ecs)?;
        // SAFETY: `ecs` is borrowed uniquely, and each item is used only
        // until the next is produced.
        unsafe { self.run(ecs, f) };
        Ok(())
    }

    /// Calls `f` with the item of every matched row, through a shared borrow.
    pub fn read<'w>(&mut self, ecs: &'w Ecs, f: impl FnMut(D::Value<'w>)) -> Result<(), EcsMismatch>
    where
        D: ReadOnlyData,
    {
        self.update(ecs)?;
        // SAFETY: `D` only reads.
        unsafe { self.run(ecs, f) };
        Ok(())
    }

    /// Calls `f` with the column slices of every non-empty matched archetype.
    pub fn each_archetype<'w>(
        &mut self,
        ecs: &'w mut Ecs,
        f: impl FnMut(D::Slice<'w>),
    ) -> Result<(), EcsMismatch>
    where
        D: SliceData,
    {
        self.update(ecs)?;
        // SAFETY: `ecs` is borrowed uniquely for `'w`.
        unsafe { self.run_archetypes(ecs, f) };
        Ok(())
    }

    /// Calls `f` with the column slices of every non-empty matched archetype,
    /// through a shared borrow.
    pub fn read_archetype<'w>(
        &mut self,
        ecs: &'w Ecs,
        f: impl FnMut(D::Slice<'w>),
    ) -> Result<(), EcsMismatch>
    where
        D: SliceData + ReadOnlyData,
    {
        self.update(ecs)?;
        // SAFETY: `D` only reads.
        unsafe { self.run_archetypes(ecs, f) };
        Ok(())
    }

    /// The item of `id`, through a shared borrow.
    pub fn get<'w>(&mut self, ecs: &'w Ecs, id: Id) -> Result<D::Value<'w>, QueryGetError>
    where
        D: ReadOnlyData,
    {
        self.update(ecs)?;
        // SAFETY: `D` only reads, and the query was just updated.
        Ok(unsafe { self.get_row(ecs, id)? })
    }

    /// The value of `id`.
    pub fn get_mut<'w>(&mut self, ecs: &'w mut Ecs, id: Id) -> Result<D::Value<'w>, QueryGetError> {
        self.update(ecs)?;
        // SAFETY: `ecs` is borrowed uniquely for `'w`, and the query was just updated.
        Ok(unsafe { self.get_row(ecs, id)? })
    }
}
