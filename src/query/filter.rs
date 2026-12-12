use std::marker::PhantomData;

use crate::{ComponentTuple, archetype::Archetype};

/// A condition on an archetype's signature, checked once when the archetype is matched.
pub trait QueryFilter: 'static {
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
    #[inline]
    fn matches(archetype: &Archetype) -> bool {
        S::KEYS.iter().all(|k| archetype.sig.has_id(&k.id()))
    }
}

/// Matches archetypes holding no component of `S`.
pub struct Without<S: ComponentTuple>(PhantomData<fn() -> S>);

impl<S: ComponentTuple> QueryFilter for Without<S> {
    #[inline]
    fn matches(archetype: &Archetype) -> bool {
        !S::KEYS.iter().any(|k| archetype.sig.has_id(&k.id()))
    }
}

macro_rules! impl_tuple {
    ($($F:ident),+) => {
        impl<$($F: QueryFilter),+> QueryFilter for ($($F,)+) {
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
