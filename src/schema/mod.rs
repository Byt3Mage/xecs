mod names;
mod opt;
pub mod shape;
mod text;

pub use names::{Catalog, Def, Generic};
pub use opt::Opt;
pub use shape::{Fingerprint, Leaf, Native, Shape};
pub use text::{Str, StrError};

/// A Rust type standing for a data type: the values it describes, and their
/// shape. Every `Native` type stands for itself. A type that cannot
/// implement `Native`, such as one from another crate, stands behind a local
/// handle bound by a `type` item in [`schema!`](crate::schema).
///
/// # Safety
/// `SHAPE` describes `Data` under the obligations of [`Native::SHAPE`].
pub unsafe trait DataType: 'static {
    type Data: Copy + Send + Sync + 'static;
    const SHAPE: &'static Shape;
}

// SAFETY: `T::SHAPE` describes `T`.
unsafe impl<T: Native> DataType for T {
    type Data = T;
    const SHAPE: &'static Shape = T::SHAPE;
}

/// A data type registered under a path, bound by a `type` item in
/// [`schema!`](crate::schema) or declared with `#[native(path = ...)]`.
#[derive(Debug)]
pub struct TypeKey {
    path: &'static str,
    shape: &'static Shape,
}

impl TypeKey {
    #[doc(hidden)]
    pub const fn new(path: &'static str, shape: &'static Shape) -> Self {
        Self { path, shape }
    }

    #[inline]
    pub const fn path(&self) -> &'static str {
        self.path
    }

    #[inline]
    pub const fn shape(&self) -> &'static Shape {
        self.shape
    }
}

/// Every data type registered under a path.
#[linkme::distributed_slice]
pub static TYPE_KEYS: [&'static TypeKey];

/// Hands the default value of a static definition to its argument, as a
/// pointer to the value, aligned and valid for the duration of the call.
/// Declared with `#[default]` in `schema!`.
#[doc(hidden)]
pub type DefaultFn = fn(&mut dyn FnMut(*const u8));

/// The `DefaultFn` of a definition whose values are `T`s, handing out
/// `T::default()`.
#[doc(hidden)]
pub fn default_of<T: Default>(with: &mut dyn FnMut(*const u8)) {
    let value = T::default();
    with((&raw const value).cast());
}
