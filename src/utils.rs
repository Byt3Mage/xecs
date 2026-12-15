use core::fmt;
use std::{cmp::Ordering, num::NonZeroU32, sync::atomic::AtomicU32};

use ahash::AHashMap;

/// A non-max 32-bit id
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct NonMaxU32(NonZeroU32);

impl NonMaxU32 {
    /// Stores `!n`, so `u32::MAX` maps to zero and is rejected; this gives
    /// `Option<NonMaxU32>` the same size as `u32`.
    #[inline(always)]
    pub const fn new(n: u32) -> Option<Self> {
        match NonZeroU32::new(!n) {
            Some(n) => Some(Self(n)),
            None => None,
        }
    }

    /// # Safety
    /// Caller must ensure that `n` is not equal to u32::MAX
    #[inline(always)]
    pub const unsafe fn new_unchecked(n: u32) -> Self {
        Self(unsafe { ::core::num::NonZeroU32::new_unchecked(n ^ u32::MAX) })
    }

    #[inline(always)]
    pub const fn get(self) -> u32 {
        !self.0.get()
    }
}

impl PartialOrd for NonMaxU32 {
    #[inline(always)]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for NonMaxU32 {
    #[inline(always)]
    fn cmp(&self, other: &Self) -> Ordering {
        self.get().cmp(&other.get())
    }
}

impl fmt::Debug for NonMaxU32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.get(), f)
    }
}

/// The id slot of one static key, assigned when its kind's keys are sorted.
#[derive(Debug)]
#[repr(transparent)]
pub struct KeySlot(AtomicU32);

impl KeySlot {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self(AtomicU32::new(u32::MAX))
    }

    #[inline(always)]
    pub(crate) fn load(&self) -> u32 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[inline(always)]
    pub(crate) fn store(&self, slot: u32) {
        self.0.store(slot, std::sync::atomic::Ordering::Relaxed);
    }
}

/// A key declared statically: its name, former names, and the slot its id is
/// stored in.
pub(crate) trait StaticKey: Sync + 'static {
    /// What the keys name, for panic messages.
    const KIND: &'static str;

    fn slot(&self) -> &KeySlot;
    fn path(&self) -> &'static str;
    fn aliases(&self) -> &'static [&'static str];
}

/// Static keys sorted by path, with every path and alias mapped to its key's
/// index. A key's id is its index.
pub(crate) struct Statics<K: 'static> {
    pub(crate) keys: Box<[&'static K]>,
    names: AHashMap<&'static str, u32>,
}

impl<K: StaticKey> Statics<K> {
    /// Sorts `keys` by path and stores each key's index in its slot.
    ///
    /// # Panics
    /// Panics if there are `u32::MAX` keys or more, if a key appears more
    /// than once, or if a name or alias is claimed twice.
    pub(crate) fn new(keys: &[&'static K]) -> Self {
        let kind = K::KIND;
        assert!(keys.len() < (u32::MAX as usize), "too many {kind} keys");

        let mut keys: Box<[&'static K]> = keys.into();
        keys.sort_unstable_by_key(|k| k.path());

        keys.iter()
            .enumerate()
            .for_each(|(i, k)| k.slot().store(i as u32));
        keys.iter().enumerate().for_each(|(i, k)| {
            assert!(
                k.slot().load() == (i as u32),
                "{kind} key `{}` shares its slot with another key",
                k.path()
            );
        });

        let mut names = AHashMap::with_capacity(keys.len());
        for (i, k) in keys.iter().enumerate() {
            for name in std::iter::once(k.path()).chain(k.aliases().iter().copied()) {
                if let Some(prev) = names.insert(name, i as u32) {
                    let other = keys[prev as usize].path();
                    if other == k.path() {
                        panic!("duplicate {kind} name `{name}`");
                    }
                    panic!(
                        "{kind} name `{name}` is claimed by both `{other}` and `{}`",
                        k.path()
                    );
                }
            }
        }

        Self { keys, names }
    }

    /// The index of the key named or aliased `name`.
    #[inline]
    pub(crate) fn find(&self, name: &str) -> Option<u32> {
        self.names.get(name).copied()
    }
}

/// Whether `a` and `b` hold the same bytes.
pub(crate) const fn str_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());

    if a.len() != b.len() {
        return false;
    }

    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }

    true
}

/// Whether `name` is one or more identifiers joined by `::`, the form
/// `schema!` gives static component names.
pub(crate) fn is_valid_name(name: &str) -> bool {
    name.split("::").all(|segment| {
        let mut chars = segment.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || (c == '_'))
            && chars.all(|c| c.is_ascii_alphanumeric() || (c == '_'))
    })
}
