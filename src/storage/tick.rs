/// A point in a storage's history of writes. Every write is stamped with the
/// storage's current tick, and a reader keeps the tick it last read at.
///
/// Ticks come only from a storage, so a reader's tick is always one its
/// storage handed out, or [`Tick::ZERO`].
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Tick(pub(crate) u64);

impl Tick {
    /// The first tick of every storage: reading since `ZERO` sees every
    /// write.
    pub const ZERO: Self = Self(0);
}
