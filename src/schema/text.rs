use std::{fmt, ops::Deref};

use crate::schema::{Native, Shape};

/// Text could not become a `Str`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StrError {
    #[error("the text is {len} bytes, more than the {cap} a `Str<{cap}>` holds")]
    TooLong { len: usize, cap: usize },
    #[error("the text holds a NUL")]
    Nul,
}

/// UTF-8 text of at most `N` bytes, stored inline: the text, then zeros to
/// the end. The text doesn't hold NUL.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct Str<const N: usize>([u8; N]);

impl<const N: usize> Str<N> {
    /// The empty text.
    pub const EMPTY: Self = Self([0; N]);

    /// The text's length in bytes.
    #[inline]
    pub const fn len(&self) -> usize {
        let mut i = 0;
        while i < N && self.0[i] != 0 {
            i += 1;
        }
        i
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        N == 0 || self.0[0] == 0
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        // SAFETY: the bytes before the first zero are UTF-8: every `Str` is
        // built by `try_from`, which copies a `&str`, or is read from bytes
        // that passed its shape's validation.
        unsafe { std::str::from_utf8_unchecked(&self.0[..self.len()]) }
    }
}

impl<const N: usize> Default for Str<N> {
    #[inline]
    fn default() -> Self {
        Self::EMPTY
    }
}

impl<const N: usize> TryFrom<&str> for Str<N> {
    type Error = StrError;

    fn try_from(text: &str) -> Result<Self, StrError> {
        if text.len() > N {
            return Err(StrError::TooLong {
                len: text.len(),
                cap: N,
            });
        }
        if text.as_bytes().contains(&0) {
            return Err(StrError::Nul);
        }
        let mut bytes = [0; N];
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        Ok(Self(bytes))
    }
}

impl<const N: usize> Deref for Str<N> {
    type Target = str;

    #[inline]
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl<const N: usize> fmt::Debug for Str<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl<const N: usize> fmt::Display for Str<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// SAFETY: `N` bytes, aligned to 1, described by a `Str` leaf of `N` bytes,
// whose validation accepts exactly UTF-8 followed only by zeros.
unsafe impl<const N: usize> Native for Str<N> {
    const SHAPE: &'static Shape = &Shape::str(N);
}
