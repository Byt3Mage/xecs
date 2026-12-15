use std::{marker::PhantomData, ptr::NonNull};

use crate::{
    Component, ComponentTuple, RelMut, RelRef, Relation, TableDef,
    archetype::Archetype,
    component,
    ecs::Ecs,
    id::Id,
    query::access::{Access, Match, Target},
    table::Store,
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
    /// `state` was resolved for `archetype`, a member of `ecs`.
    unsafe fn fetch(state: Self::State, ecs: &Ecs, archetype: &Archetype) -> Self::Fetch;

    /// # Safety
    /// - `fetch` was built for an archetype that is unchanged and has more than
    ///   `row` rows, in an `Ecs` that is structurally unchanged.
    /// - The caller holds the access `ACCESS` reports for `'a`.
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Self::Value<'a>;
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

/// Column index of `K` in `archetype`.
#[inline]
fn column_of<K: Component>(archetype: &Archetype) -> Option<u32> {
    archetype.column_index(component::id::<K>())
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
        column_of::<K>(archetype)
    }

    #[inline(always)]
    unsafe fn fetch(col: Self::State, _: &Ecs, archetype: &Archetype) -> Self::Fetch {
        archetype.column_ptr(col).cast()
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Self::Value<'a> {
        // SAFETY: `row` is in bounds, and the column holds `K::Value`.
        unsafe { fetch.add(row).as_ref() }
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
            !K::KEY.is_managed(),
            "a relation's edges are written by relating, and their payloads through `Rel<&mut R>`"
        );
        Access::Write(Target::Component(K::KEY))
    };

    const MATCH: Match = Match::Has(<K as ComponentTuple>::KEYS);

    #[inline]
    fn resolve(archetype: &Archetype) -> Option<Self::State> {
        column_of::<K>(archetype)
    }

    #[inline(always)]
    unsafe fn fetch(col: Self::State, _: &Ecs, archetype: &Archetype) -> Self::Fetch {
        archetype.column_ptr(col).cast()
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Self::Value<'a> {
        // SAFETY: `row` is in bounds, the column holds `K::Value`, and no
        // other term accesses `K`.
        unsafe { fetch.add(row).as_mut() }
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
    unsafe fn fetch(_: Self::State, _: &Ecs, archetype: &Archetype) -> Self::Fetch {
        NonNull::from(archetype.ids()).cast()
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Self::Value<'a> {
        // SAFETY: `row` is in bounds of the id array.
        unsafe { fetch.add(row).read() }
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
    unsafe fn fetch(state: Self::State, ecs: &Ecs, archetype: &Archetype) -> Self::Fetch {
        // SAFETY: an inner state was resolved for `archetype`.
        state.map(|s| unsafe { T::fetch(s, ecs, archetype) })
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Self::Value<'a> {
        // SAFETY: forwarded from the caller.
        fetch.map(|f| unsafe { T::fetch_row(f, row) })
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
pub struct TableFetch(NonNull<Store>);

impl TableFetch {
    /// # Safety
    /// `T`'s table is in `ecs`.
    #[inline(always)]
    unsafe fn new<T: TableDef>(ecs: &Ecs) -> Self {
        Self(NonNull::from(&ecs.tables[T::KEY]))
    }
}

// SAFETY: reads `T`'s table.
unsafe impl<T: TableDef> QueryData for Table<&T> {
    type Value<'a> = T::Ref<'a>;
    type State = ();
    type Fetch = TableFetch;

    const ACCESS: Access = Access::Read(Target::Table(T::KEY));

    #[inline]
    fn resolve(_: &Archetype) -> Option<Self::State> {
        Some(())
    }

    #[inline(always)]
    unsafe fn fetch(_: Self::State, ecs: &Ecs, _: &Archetype) -> Self::Fetch {
        // SAFETY: forwarded from the caller.
        unsafe { TableFetch::new::<T>(ecs) }
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, _: usize) -> Self::Value<'a> {
        // SAFETY: the table is `T`'s, alive and unchanged for `'a`.
        unsafe { fetch.0.as_ref().view::<T>() }
    }
}

// SAFETY: only reads.
unsafe impl<T: TableDef> ReadOnlyData for Table<&T> {}

// SAFETY: writes `T`'s table. Every row gets the whole table, so each value
// is used only until the next is produced.
unsafe impl<T: TableDef> QueryData for Table<&mut T> {
    type Value<'a> = T::Mut<'a>;
    type State = ();
    type Fetch = TableFetch;

    const ACCESS: Access = Access::Write(Target::Table(T::KEY));

    #[inline]
    fn resolve(_: &Archetype) -> Option<Self::State> {
        Some(())
    }

    #[inline(always)]
    unsafe fn fetch(_: Self::State, ecs: &Ecs, _: &Archetype) -> Self::Fetch {
        // SAFETY: forwarded from the caller.
        unsafe { TableFetch::new::<T>(ecs) }
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, _: usize) -> Self::Value<'a> {
        // SAFETY: the table is `T`'s, alive and unchanged for `'a`, and the
        // caller holds write access to it.
        unsafe { fetch.0.as_ref().view_mut::<T>() }
    }
}

/// Relation `R`, the same for every row: `Rel<&R>` reads it and `Rel<&mut R>`
/// writes its payloads. Every archetype matches.
pub struct Rel<T>(PhantomData<fn() -> T>);

#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct RelFetch(NonNull<Ecs>);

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
    unsafe fn fetch(_: Self::State, ecs: &Ecs, _: &Archetype) -> Self::Fetch {
        RelFetch(NonNull::from(ecs))
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, _: usize) -> Self::Value<'a> {
        // SAFETY: the `Ecs` is alive and unchanged for `'a`, and the caller
        // holds read access to `R`.
        unsafe { RelRef::new(fetch.0.as_ref()) }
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

    const ACCESS: Access = Access::Write(Target::Relation(R::RELATION));

    #[inline]
    fn resolve(_: &Archetype) -> Option<Self::State> {
        Some(())
    }

    #[inline(always)]
    unsafe fn fetch(_: Self::State, ecs: &Ecs, _: &Archetype) -> Self::Fetch {
        RelFetch(NonNull::from(ecs))
    }

    #[inline(always)]
    unsafe fn fetch_row<'a>(fetch: Self::Fetch, _: usize) -> Self::Value<'a> {
        // SAFETY: the `Ecs` is alive and unchanged for `'a`, and the caller
        // holds write access to `R`.
        unsafe { RelMut::new(fetch.0.as_ref()) }
    }
}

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
            unsafe fn fetch(state: Self::State, ecs: &Ecs, archetype: &Archetype) -> Self::Fetch {
                #[allow(non_snake_case)]
                let ($($T,)+) = state;
                // SAFETY: each member's state was resolved for `archetype`.
                unsafe { ($($T::fetch($T, ecs, archetype),)+) }
            }

            #[inline(always)]
            unsafe fn fetch_row<'a>(fetch: Self::Fetch, row: usize) -> Self::Value<'a> {
                #[allow(non_snake_case)]
                let ($($T,)+) = fetch;
                // SAFETY: forwarded from the caller.
                unsafe { ($($T::fetch_row($T, row),)+) }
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
