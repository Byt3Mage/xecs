use std::marker::PhantomData;

use crate::{
    query::access::Match,
    storage::{Archetype, ComponentTuple},
};

/// A condition on an archetype's signature, checked once when the archetype
/// is matched.
///
/// `MATCH` holds for every archetype `matches` accepts.
pub trait QueryFilter: 'static {
    /// What the archetypes the filter accepts hold.
    const MATCH: Match = Match::Any;

    fn matches(archetype: &Archetype) -> bool;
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

            #[inline]
            fn matches(archetype: &Archetype) -> bool {
                true $(&& $F::matches(archetype))+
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
