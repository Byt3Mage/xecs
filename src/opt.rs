use crate::Native;

//// An optional value with a fully defined layout: a `u8` tag, `0` for `None` and
/// `1` for `Some`, followed by the value.
///
/// Stands in for `Option<T>`, which has no defined layout, as in
/// `component Target: Opt<Id>;`. Converts to and from `Option<T>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Native)]
#[repr(C, u8)]
pub enum Opt<T> {
    None,
    Some(T),
}

impl<T> Opt<T> {
    /// The value as an `Option`.
    #[inline]
    pub fn get(self) -> Option<T> {
        self.into()
    }
}

impl<T> Default for Opt<T> {
    #[inline]
    fn default() -> Self {
        Self::None
    }
}

impl<T> From<Option<T>> for Opt<T> {
    #[inline]
    fn from(value: Option<T>) -> Self {
        match value {
            Some(v) => Self::Some(v),
            None => Self::None,
        }
    }
}

impl<T> From<Opt<T>> for Option<T> {
    #[inline]
    fn from(value: Opt<T>) -> Self {
        match value {
            Opt::Some(v) => Some(v),
            Opt::None => None,
        }
    }
}
