use std::marker::PhantomData;

use crate::{
    db::{Archetype, ComponentTuple, Relation},
    query::access::Match,
};

/// A condition on an archetype's signature, checked once when the archetype
/// is matched, and the order in which matched archetypes are visited.
///
/// `MATCH` holds for every archetype `matches` accepts.
pub trait QueryFilter: 'static {
    /// What the archetypes the filter accepts hold.
    const MATCH: Match = Match::Any;

    /// Whether runs visit matched archetypes in ascending `order`, those of
    /// equal order in the order they were matched. Otherwise runs visit them
    /// in the order they were matched.
    #[doc(hidden)]
    const ORDERED: bool = false;

    fn matches(archetype: &Archetype) -> bool;

    /// Where `archetype` falls in the order runs visit, when `ORDERED`.
    #[doc(hidden)]
    #[inline(always)]
    fn order(_: &Archetype) -> u32 {
        0
    }
}

/// Visits archetypes parents first in the hierarchy `R`: those without its
/// edge, the roots at depth 0, then by ascending depth. It matches every
/// archetype. With `Up<R, ..>` in the same query, each row reads a parent
/// already visited:
///
/// ```ignore
/// Query::<(&Local, &mut World, Option<Up<ChildOf, &World>>), Cascade<ChildOf>>::new(&db)
///     .each(&mut db, |(local, world, parent)| {
///         *world = parent.map_or(*local, |p| *p * *local);
///     })?;
/// ```
///
/// A query cascades in one relation. `R` must be a hierarchy:
///
/// ```compile_fail
/// # use xecs::{Cascade, Database, Query, schema};
/// # schema! { namespace doc::cascade_plain; component Pos: f32; relation Holds { targets: one, cycles: forbidden } }
/// # let db = Database::new();
/// let _ = Query::<&Pos, Cascade<Holds>>::new(&db);
/// ```
///
/// ```compile_fail
/// # use xecs::{Cascade, Database, Query, schema};
/// # schema! { namespace doc::cascade_two; component Pos: f32; relation A { hierarchy } relation B { hierarchy } }
/// # let db = Database::new();
/// let _ = Query::<&Pos, (Cascade<A>, Cascade<B>)>::new(&db);
/// ```
pub struct Cascade<R: Relation>(PhantomData<fn() -> R>);

impl<R: Relation> QueryFilter for Cascade<R> {
    const ORDERED: bool = {
        assert!(R::DEF.desc.hierarchy, "`Cascade` takes a hierarchy");
        true
    };

    #[inline]
    fn matches(_: &Archetype) -> bool {
        true
    }

    #[inline]
    fn order(archetype: &Archetype) -> u32 {
        archetype.depth(R::KEY.id())
    }
}

impl QueryFilter for () {
    #[inline]
    fn matches(_: &Archetype) -> bool {
        true
    }
}

/// Matches archetypes holding every component of `S`.
pub struct With<S: ComponentTuple>(PhantomData<fn() -> S>);

impl<S: ComponentTuple> QueryFilter for With<S> {
    const MATCH: Match = Match::Has(S::KEYS);

    #[inline]
    fn matches(archetype: &Archetype) -> bool {
        S::KEYS.iter().all(|k| archetype.sig.has_id(&k.id()))
    }
}

/// Matches archetypes holding no component of `S`.
pub struct Without<S: ComponentTuple>(PhantomData<fn() -> S>);

impl<S: ComponentTuple> QueryFilter for Without<S> {
    const MATCH: Match = Match::Lacks(S::KEYS);

    #[inline]
    fn matches(archetype: &Archetype) -> bool {
        !S::KEYS.iter().any(|k| archetype.sig.has_id(&k.id()))
    }
}

macro_rules! impl_tuple {
    ($($F:ident),+) => {
        impl<$($F: QueryFilter),+> QueryFilter for ($($F,)+) {
            const MATCH: Match = Match::All(&[$($F::MATCH),+]);

            const ORDERED: bool = {
                let ordered = 0 $(+ ($F::ORDERED as u32))+;
                assert!(ordered <= 1, "a query cascades in one relation");
                ordered == 1
            };

            #[inline]
            fn matches(archetype: &Archetype) -> bool {
                true $(&& $F::matches(archetype))+
            }

            #[inline]
            fn order(archetype: &Archetype) -> u32 {
                $(
                    if $F::ORDERED {
                        return $F::order(archetype);
                    }
                )+
                0
            }
        }
    };
}

impl_tuple!(F0);
impl_tuple!(F0, F1);
impl_tuple!(F0, F1, F2);
impl_tuple!(F0, F1, F2, F3);
impl_tuple!(F0, F1, F2, F3, F4);
impl_tuple!(F0, F1, F2, F3, F4, F5);
impl_tuple!(F0, F1, F2, F3, F4, F5, F6);
impl_tuple!(F0, F1, F2, F3, F4, F5, F6, F7);
