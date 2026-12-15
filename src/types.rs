use std::sync::LazyLock;

use crate::{
    HasMeta, Id, Native, Shape,
    macros::declare_id,
    utils::{KeySlot, StaticKey, Statics},
};

declare_id!(DataTypeId, "T");

/// A Rust type standing for a data type: the values it describes, and their
/// shape. Every `Native` type stands for itself. A type that cannot
/// implement `Native`, such as one from another crate, stands behind a local
/// handle declared with [`bind!`](crate::bind).
///
/// # Safety
/// `SHAPE` describes `Data` under the obligations of [`Native::SHAPE`].
pub unsafe trait DataType: 'static {
    type Data: HasMeta;
    const SHAPE: &'static Shape;
}

// SAFETY: `T::SHAPE` describes `T`.
unsafe impl<T: Native> DataType for T {
    type Data = T;
    const SHAPE: &'static Shape = T::SHAPE;
}

/// A data type registered under a path, declared with `bind!` or
/// `#[native(path = ...)]`.
#[derive(Debug)]
pub struct TypeKey {
    slot: &'static KeySlot,
    path: &'static str,
    shape: &'static Shape,
}

impl TypeKey {
    #[doc(hidden)]
    pub const fn new(slot: &'static KeySlot, path: &'static str, shape: &'static Shape) -> Self {
        Self { slot, path, shape }
    }

    /// The type's id, identical in every build with the same types.
    ///
    /// # Panics
    /// Panics if this key is not in `TYPE_KEYS`.
    #[inline]
    pub fn id(&self) -> DataTypeId {
        statics();
        match DataTypeId::from_raw(self.slot.load()) {
            Some(t) => t,
            None => panic!("key `{}` is not in TYPE_KEYS", self.path),
        }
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

impl StaticKey for TypeKey {
    const KIND: &'static str = "type";

    #[inline]
    fn slot(&self) -> &KeySlot {
        self.slot
    }

    #[inline]
    fn path(&self) -> &'static str {
        self.path
    }

    #[inline]
    fn aliases(&self) -> &'static [&'static str] {
        &[]
    }
}

/// Every data type registered under a path.
#[linkme::distributed_slice]
pub static TYPE_KEYS: [&'static TypeKey];

/// The built-in data types, named without a namespace.
const BUILTINS: [(&str, &Shape); 12] = [
    ("bool", <bool as Native>::SHAPE),
    ("u8", <u8 as Native>::SHAPE),
    ("u16", <u16 as Native>::SHAPE),
    ("u32", <u32 as Native>::SHAPE),
    ("u64", <u64 as Native>::SHAPE),
    ("i8", <i8 as Native>::SHAPE),
    ("i16", <i16 as Native>::SHAPE),
    ("i32", <i32 as Native>::SHAPE),
    ("i64", <i64 as Native>::SHAPE),
    ("f32", <f32 as Native>::SHAPE),
    ("f64", <f64 as Native>::SHAPE),
    ("Id", <Id as Native>::SHAPE),
];

/// The built-in data types that take arguments: `Str<N>` and `Opt<T>`.
pub(crate) const GENERIC_BUILTINS: [&str; 2] = ["Str", "Opt"];

/// The built-in data type named `name`, if it takes no arguments.
pub(crate) fn builtin(name: &str) -> Option<&'static Shape> {
    BUILTINS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|&(_, shape)| shape)
}

fn statics() -> &'static Statics<TypeKey> {
    static STATICS: LazyLock<Statics<TypeKey>> = LazyLock::new(|| {
        let statics = Statics::new(&TYPE_KEYS);
        if let Some(k) = statics
            .keys
            .iter()
            .find(|k| builtin(k.path()).is_some() || GENERIC_BUILTINS.contains(&k.path()))
        {
            panic!("type name `{}` is built in", k.path);
        }
        statics
    });
    &STATICS
}

/// Every registered data type, sorted by path. A type's id is its index.
pub fn static_types() -> &'static [&'static TypeKey] {
    &statics().keys
}

/// The shape of the built-in or registered data type named `name`.
pub fn find_static_type(name: &str) -> Option<&'static Shape> {
    builtin(name).or_else(|| {
        statics()
            .find(name)
            .map(|i| statics().keys[i as usize].shape)
    })
}
