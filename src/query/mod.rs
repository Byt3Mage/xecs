pub mod access;
pub mod combine;
pub mod data;
pub mod filter;
pub mod table;

use std::marker::PhantomData;

use crate::{
    id::{Id, allocator::NotAlive},
    storage::{ArchetypeId, Storage, Tick},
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
    storage: &'w Storage,
    id: Id,
) -> Result<D::Value<'w>, GetError> {
    let r = storage.ids.row(id)?;
    let archetype = &storage.archetypes[r.archetype];
    let state = D::resolve(archetype).ok_or(GetError::NoMatch)?;
    // SAFETY:
    // - `state` was resolved for `id`'s archetype, and `r.row` is its row.
    // - the caller holds `D`'s access.
    unsafe { D::fetch_row(D::fetch(state, storage, archetype), r.row as usize) }
        .ok_or(GetError::NoMatch)
}

/// Error returned when fetching one id from a query fails.
#[derive(Debug, thiserror::Error)]
pub enum QueryGetError {
    #[error(transparent)]
    StorageMismatch(#[from] StorageMismatch),
    #[error(transparent)]
    GetFailed(#[from] GetError),
}

/// A query was run against a storage other than the one it was created for.
#[derive(Debug, thiserror::Error)]
#[error("storage mismatch: expected {expected}, got {received}")]
pub struct StorageMismatch {
    pub expected: u32,
    pub received: u32,
}

/// A cached archetype query fetching `D` from every id whose archetype matches
/// `D` and `F`. A `D` that writes something it also reads or writes elsewhere
/// fails to compile.
///
/// The query does not borrow the [`Storage`]; it is passed to each run, as
/// a `Storage` or anything holding one, such as a `Database`. Archetypes are
/// never removed, so each run only checks archetypes created since the
/// last.
pub struct Query<D: QueryData, F: QueryFilter = ()> {
    storage_id: u32,
    /// Every matched archetype, with the state `D` resolved for it.
    matched: Vec<(ArchetypeId, D::State)>,
    /// For each checked archetype, its index in `matched` if it matched.
    slots: Vec<Option<u32>>,
    marker: PhantomData<fn() -> F>,
}

impl<D: QueryData, F: QueryFilter> Query<D, F> {
    /// Creates an empty query for `storage`.
    pub fn new(storage: &(impl AsRef<Storage> + ?Sized)) -> Self {
        const { access::check(&D::ACCESS) };
        let storage = storage.as_ref();
        Self {
            storage_id: storage.storage_id(),
            matched: vec![],
            slots: vec![],
            marker: PhantomData,
        }
    }

    /// Checks every archetype created since the last update.
    fn update(&mut self, storage: &Storage) -> Result<(), StorageMismatch> {
        if self.storage_id != storage.storage_id() {
            return Err(StorageMismatch {
                expected: self.storage_id,
                received: storage.storage_id(),
            });
        }

        let archetypes = &storage.archetypes;
        let seen = self.slots.len();

        archetypes.ids_from(seen).for_each(|id| {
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
    unsafe fn run<'w>(&self, storage: &'w Storage, mut f: impl FnMut(D::Value<'w>)) {
        for &(id, state) in &self.matched {
            let archetype = &storage.archetypes[id];
            let len = archetype.num_rows() as usize;

            if len == 0 {
                continue;
            }

            // SAFETY: `state` was resolved for this archetype.
            let fetch = unsafe { D::fetch(state, storage, archetype) };

            for row in 0..len {
                // SAFETY:
                // - `row < len`
                // - archetype is unchanged during the run
                // - caller holds `D`'s access.
                if let Some(value) = unsafe { D::fetch_row(fetch, row) } {
                    f(value);
                }
            }
        }
    }

    /// Calls `f` with the slices of every non-empty matched archetype in
    /// which anything `D` reads or writes, or any row, changed at or after
    /// `since`.
    ///
    /// # Safety
    /// The caller holds the access `D` reports for `'w`.
    ///
    /// # Panics
    /// Panics if `since` is past the storage's tick, so it was not handed out
    /// by this storage.
    unsafe fn run_archetypes<'w>(
        &self,
        storage: &'w Storage,
        since: Tick,
        mut f: impl FnMut(D::Slice<'w>),
    ) where
        D: SliceData,
    {
        assert!(
            since <= storage.tick(),
            "`since` is past the storage's tick, so another storage handed it out"
        );

        let Tick(since) = since;
        for &(id, state) in &self.matched {
            let archetype = &storage.archetypes[id];
            let len = archetype.num_rows() as usize;

            if len == 0 {
                continue;
            }

            if since > 0 {
                let written = archetype
                    .data
                    .rows_written()
                    .max(D::written(state, storage, archetype));

                if written < since {
                    continue;
                }
            }

            // SAFETY:
            // - `state` was resolved for this archetype
            // - `len` is its row count
            // - caller holds `D`'s access
            f(unsafe { D::slice(D::fetch(state, storage, archetype), len) });
        }
    }

    /// The item of `id`.
    ///
    /// # Safety
    /// The caller holds the access `D` reports for `'w`, and this query was
    /// updated against `storage`.
    unsafe fn get_row<'w>(&self, storage: &'w Storage, id: Id) -> Result<D::Value<'w>, GetError> {
        let r = storage.ids.row(id)?;
        let idx = r.archetype.index();
        let Some(Some(slot)) = self.slots.get(idx) else {
            return Err(GetError::NoMatch);
        };
        let (aid, state) = self.matched[*slot as usize];
        let archetype = &storage.archetypes[aid];
        // SAFETY:
        // - `state` was resolved for this archetype,
        // - `r.row` is a live row
        // - caller holds `D`'s access.
        unsafe { D::fetch_row(D::fetch(state, storage, archetype), r.row as usize) }
            .ok_or(GetError::NoMatch)
    }

    /// Calls `f` with the item of every matched row. Each item lives for
    /// one call.
    pub fn each(
        &mut self,
        storage: &mut (impl AsMut<Storage> + ?Sized),
        f: impl for<'r> FnMut(D::Value<'r>),
    ) -> Result<(), StorageMismatch> {
        let storage = storage.as_mut();
        self.update(storage)?;
        // SAFETY: `storage` is borrowed uniquely, and each item is used only
        // until the next is produced.
        unsafe { self.run(storage, f) };
        Ok(())
    }

    /// Calls `f` with the item of every matched row, through a shared borrow.
    pub fn read<'w>(
        &mut self,
        storage: &'w (impl AsRef<Storage> + ?Sized),
        f: impl FnMut(D::Value<'w>),
    ) -> Result<(), StorageMismatch>
    where
        D: ReadOnlyData,
    {
        let storage = storage.as_ref();
        self.update(storage)?;
        // SAFETY: `D` only reads.
        unsafe { self.run(storage, f) };
        Ok(())
    }

    /// Calls `f` with the column slices of every non-empty matched archetype.
    pub fn each_archetype<'w>(
        &mut self,
        storage: &'w mut (impl AsMut<Storage> + ?Sized),
        f: impl FnMut(D::Slice<'w>),
    ) -> Result<(), StorageMismatch>
    where
        D: SliceData,
    {
        self.each_archetype_since(storage, Tick::ZERO, f)
    }

    /// Calls `f` with the column slices of every non-empty matched archetype
    /// in which anything `D` reads or writes, or any row, changed at or after
    /// tick `since`.
    pub fn each_archetype_since<'w>(
        &mut self,
        storage: &'w mut (impl AsMut<Storage> + ?Sized),
        since: Tick,
        f: impl FnMut(D::Slice<'w>),
    ) -> Result<(), StorageMismatch>
    where
        D: SliceData,
    {
        let storage = storage.as_mut();
        self.update(storage)?;
        // SAFETY: `storage` is borrowed uniquely for `'w`.
        unsafe { self.run_archetypes(storage, since, f) };
        Ok(())
    }

    /// Calls `f` with the column slices of every non-empty matched archetype,
    /// through a shared borrow.
    pub fn read_archetype<'w>(
        &mut self,
        storage: &'w (impl AsRef<Storage> + ?Sized),
        f: impl FnMut(D::Slice<'w>),
    ) -> Result<(), StorageMismatch>
    where
        D: SliceData + ReadOnlyData,
    {
        self.read_archetype_since(storage, Tick::ZERO, f)
    }

    /// Calls `f` with the column slices of every non-empty matched archetype
    /// in which anything `D` reads or writes, or any row, changed at or after
    /// `since`.
    ///
    /// # Panics
    /// Panics if `since` is past the storage's tick.
    pub fn read_archetype_since<'w>(
        &mut self,
        storage: &'w (impl AsRef<Storage> + ?Sized),
        since: Tick,
        f: impl FnMut(D::Slice<'w>),
    ) -> Result<(), StorageMismatch>
    where
        D: SliceData + ReadOnlyData,
    {
        let storage = storage.as_ref();
        self.update(storage)?;
        // SAFETY: `D` only reads.
        unsafe { self.run_archetypes(storage, since, f) };
        Ok(())
    }

    /// The item of `id`, through a shared borrow.
    pub fn get<'w>(
        &mut self,
        storage: &'w (impl AsRef<Storage> + ?Sized),
        id: Id,
    ) -> Result<D::Value<'w>, QueryGetError>
    where
        D: ReadOnlyData,
    {
        let storage = storage.as_ref();
        self.update(storage)?;
        // SAFETY: `D` only reads, and the query was just updated.
        Ok(unsafe { self.get_row(storage, id)? })
    }

    /// The value of `id`.
    pub fn get_mut<'w>(
        &mut self,
        storage: &'w mut (impl AsMut<Storage> + ?Sized),
        id: Id,
    ) -> Result<D::Value<'w>, QueryGetError> {
        let storage = storage.as_mut();
        self.update(storage)?;
        // SAFETY: `storage` is borrowed uniquely for `'w`, and the query was just updated.
        Ok(unsafe { self.get_row(storage, id)? })
    }
}
