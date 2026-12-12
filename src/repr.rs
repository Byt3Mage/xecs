use std::marker::PhantomData;

use crate::{HasMeta, Native, Shape, shape::Describes};

/// The repr at `row` of a converted run does not convert to a valid value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("repr at row {row} does not convert to a valid value")]
pub struct ConvertError {
    pub row: usize,
}

/// How values of `Value` are moved as bytes: as values of `Repr`, whose
/// layout `SHAPE` describes.
///
/// # Safety
/// - `SHAPE` describes `Repr` under the obligations of [`Native::SHAPE`].
/// - When `IDENTITY` is true, `Repr` is `Value`, and `to_repr` and
///   `from_repr` return their argument unchanged.
pub unsafe trait Repr {
    type Value: HasMeta;
    type Repr: Copy + 'static;
    type Error;
    const IDENTITY: bool;
    const SHAPE: &'static Shape;

    fn into_repr(value: Self::Value) -> Self::Repr;
    fn from_repr(repr: Self::Repr) -> Result<Self::Value, Self::Error>;
}

/// A `Native` type moved as its own bytes.
pub struct Identity<T>(PhantomData<fn() -> T>);

// SAFETY: `T::SHAPE` describes `T`, which is its own repr.
unsafe impl<T: Native> Repr for Identity<T> {
    type Value = T;
    type Repr = T;
    type Error = !;
    const IDENTITY: bool = true;
    const SHAPE: &'static Shape = T::SHAPE;

    #[inline(always)]
    fn into_repr(value: T) -> T {
        value
    }

    #[inline(always)]
    fn from_repr(repr: T) -> Result<T, !> {
        Ok(repr)
    }
}

/// A type described by the describer `D`, moved as its own bytes.
pub struct Described<D>(PhantomData<fn() -> D>);

// SAFETY: `D::SHAPE` describes `D::Target`, which is its own repr.
unsafe impl<D: Describes> Repr for Described<D> {
    type Value = D::Target;
    type Repr = D::Target;
    type Error = !;
    const IDENTITY: bool = true;
    const SHAPE: &'static Shape = D::SHAPE;

    #[inline(always)]
    fn into_repr(value: D::Target) -> D::Target {
        value
    }

    #[inline(always)]
    fn from_repr(repr: D::Target) -> Result<D::Target, !> {
        Ok(repr)
    }
}

/// `T` moved as `R`, converting with `From` and `TryFrom`.
pub struct Converted<T, R>(PhantomData<fn() -> (T, R)>);

// SAFETY: `R::SHAPE` describes `R`, and `IDENTITY` is false.
unsafe impl<T, R> Repr for Converted<T, R>
where
    T: HasMeta + TryFrom<R>,
    R: Native + From<T>,
{
    type Value = T;
    type Repr = R;
    type Error = T::Error;
    const SHAPE: &'static Shape = R::SHAPE;
    const IDENTITY: bool = false;

    #[inline(always)]
    fn into_repr(value: T) -> R {
        R::from(value)
    }

    #[inline(always)]
    fn from_repr(repr: R) -> Result<T, T::Error> {
        T::try_from(repr)
    }
}

/// Type-erased conversions between a component's column values and its
/// repr values, for a repr whose `IDENTITY` is false. Built only by
/// [`Conversion::of`], so both functions belong to one `Repr`.
#[derive(Debug, Clone, Copy)]
pub struct Conversion {
    into_repr: unsafe fn(*const u8, *mut u8, usize),
    from_repr: unsafe fn(*const u8, *mut u8, usize) -> Result<(), ConvertError>,
}

impl Conversion {
    /// The conversions of `R`, or `None` when its values are their own repr.
    pub const fn of<R: Repr>() -> Option<Self> {
        match R::IDENTITY {
            true => None,
            false => Some(Self {
                into_repr: to_repr::<R>,
                from_repr: from_repr::<R>,
            }),
        }
    }

    /// Writes the repr of each of `n` values at `src` to `dst`. Neither run
    /// needs to be aligned.
    ///
    /// # Safety
    /// - `src` points to `n` valid values of this conversion's
    ///   `Repr::Value`.
    /// - `dst` points to `n` slots of its `Repr::Repr`, writable and disjoint
    ///   from `src`.
    #[inline]
    pub unsafe fn to_repr(&self, src: *const u8, dst: *mut u8, n: usize) {
        unsafe { (self.into_repr)(src, dst, n) }
    }

    /// Writes the value of each of `n` reprs at `src` to `dst`, stopping at
    /// the first repr that does not convert. On failure, the rows of `dst`
    /// before `row` hold values and the rest hold nothing. Neither run needs
    /// to be aligned.
    ///
    /// # Safety
    /// - `src` points to `n` valid values of this conversion's `Repr::Repr`.
    /// - `dst` points to `n` slots of its `Repr::Value`, writable and disjoint
    ///   from `src`.
    #[inline]
    pub unsafe fn from_repr(
        &self,
        src: *const u8,
        dst: *mut u8,
        n: usize,
    ) -> Result<(), ConvertError> {
        unsafe { (self.from_repr)(src, dst, n) }
    }
}

/// # Safety
/// As [`Conversion::to_repr`], for `R`.
unsafe fn to_repr<R: Repr>(src: *const u8, dst: *mut u8, n: usize) {
    let (src, dst) = (src.cast::<R::Value>(), dst.cast::<R::Repr>());
    for row in 0..n {
        // SAFETY: row `i` is within both runs, per the caller.
        unsafe {
            dst.add(row)
                .write_unaligned(R::into_repr(src.add(row).read_unaligned()))
        };
    }
}

/// # Safety
/// As [`Conversion::from_repr`], for `R`.
unsafe fn from_repr<R: Repr>(src: *const u8, dst: *mut u8, n: usize) -> Result<(), ConvertError> {
    let (src, dst) = (src.cast::<R::Repr>(), dst.cast::<R::Value>());
    for row in 0..n {
        // SAFETY: row `i` is within both runs, per the caller.
        let value = R::from_repr(unsafe { src.add(row).read_unaligned() })
            .map_err(|_| ConvertError { row })?;
        unsafe { dst.add(row).write_unaligned(value) };
    }
    Ok(())
}
