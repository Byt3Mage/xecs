/// Declares components and tables under a namespace:
///
/// ```ignore
/// schema! {
///     namespace store::stock;
///
///     component Discontinued;
///     component Price: f32;
///     component Extent: glam::Vec3 as Vec3Shape;
///     component Facing: glam::Vec3A => [f32; 3];
///
///     table Reservation { quantity: u32, holder: Id }
///     table Placement { at: glam::Vec3 as Vec3Shape, shelf: u16 }
///     table Audited;
/// }
/// ```
///
/// A component's or table's name is its namespace followed by its
/// identifier, such as `store::stock::Price`. The name identifies it across
/// ecs instances and builds; it does not depend on the module the block is
/// declared in. Components and tables are named separately.
///
/// A table declares its row type: a structure whose fields are stored in one
/// column each. Fields are `Native`, or name a describer with `as`, and are
/// not zero-sized. A table without fields records only which ids it holds.
///
/// `#[alias(old::Name)]` on a component or table keeps a former name
/// resolving to it. A name or alias claimed by two components, or by two
/// tables, panics at boot.
#[macro_export]
macro_rules! schema {
    (@repr $data:ty) => {
        $crate::repr::Identity<$data>
    };

    (@repr $data:ty as $with:ty) => {
        $crate::repr::Described<$with>
    };

    (@repr $data:ty => $repr:ty) => {
        $crate::repr::Converted<$data, $repr>
    };

    (@component [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] $name:ident, $data:ty, $repr:ty) => {
        // SAFETY: `KEY` is built by `ComponentKey::new::<Self::Repr>`.
        unsafe impl $crate::Component for $name {
            type Data = $data;
            type Repr = $repr;
            #[doc(hidden)]
            const KEY: &'static $crate::ComponentKey = {
                static SLOT: $crate::KeySlot = $crate::KeySlot::new();
                static KEY: $crate::ComponentKey = $crate::ComponentKey::new::<<$name as $crate::Component>::Repr>(
                    &SLOT,
                    ::core::concat!($(::core::stringify!($ns), "::",)+ ::core::stringify!($name)),
                    &[$(::core::concat!(::core::stringify!($af) $(, "::", ::core::stringify!($am))*)),*],
                );
                #[$crate::__linkme::distributed_slice($crate::COMPONENT_KEYS)]
                #[linkme(crate = $crate::__linkme)]
                static ENTRY: &'static $crate::ComponentKey = &KEY;
                &KEY
            };
        }
    };

    (@items [$($ns:ident)::+]) => {};

    (@items [$($ns:ident)::+] $($rest:tt)+) => {
        $crate::schema!(@attrs [$($ns)::+] [] [] $($rest)+);
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*]
        #[alias($first:ident $(:: $more:ident)*)] $($rest:tt)*
    ) => {
        $crate::schema!(@attrs [$($ns)::+] [$($alias)* [$first $(:: $more)*]] [$($attr)*] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*]
        #[alias $($bad:tt)*] $($rest:tt)*
    ) => {
        ::core::compile_error!("xecs: `#[alias(...)]` takes one name, such as `#[alias(old::Name)]`");
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*]
        #[$meta:meta] $($rest:tt)*
    ) => {
        $crate::schema!(@attrs [$($ns)::+] [$($alias)*] [$($attr)* #[$meta]] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] [$($attr:tt)*]
        $vis:vis component $name:ident;
        $($rest:tt)*
    ) => {
        $($attr)*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        $vis struct $name;

        const _: () = ::core::assert!(::core::mem::size_of::<$name>() == 0, "a tag is zero-sized");

        // SAFETY: a unit struct has no bytes, as `()` has none.
        unsafe impl $crate::Native for $name {
            const SHAPE: &'static $crate::Shape = <() as $crate::Native>::SHAPE;
        }

        impl $crate::Tag for $name {
            const VALUE: Self = $name;
        }

        $crate::schema!(@component [$($ns)::+] [$([$af $(:: $am)*])*] $name, $name, $crate::repr::Identity<$name>);
        $crate::schema!(@items [$($ns)::+] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] [$($attr:tt)*]
        $vis:vis component $name:ident : $data:ty $(as $with:ty)? $(=> $repr:ty)?;
        $($rest:tt)*
    ) => {
        $($attr)*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        $vis struct $name;

        $crate::schema!(
            @component [$($ns)::+] [$([$af $(:: $am)*])*] $name, $data,
            $crate::schema!(@repr $data $(as $with)? $(=> $repr)?)
        );
        $crate::schema!(@items [$($ns)::+] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] [$($attr:tt)*]
        $vis:vis table $name:ident;
        $($rest:tt)*
    ) => {
        $($attr)*
        #[derive(Clone, Copy, $crate::Native)]
        $vis struct $name;

        $crate::schema!(@table [$($ns)::+] [$([$af $(:: $am)*])*] $name {});
        $crate::schema!(@items [$($ns)::+] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] [$($attr:tt)*]
        $vis:vis table $name:ident { $($field:ident : $ty:ty $(as $with:ty)?),* $(,)? }
        $($rest:tt)*
    ) => {
        $($attr)*
        #[derive(Clone, Copy, $crate::Native)]
        $vis struct $name {
            $($(#[native(with = $with)])? pub $field: $ty,)*
        }

        $crate::schema!(@table [$($ns)::+] [$([$af $(:: $am)*])*] $name { $($field: $ty),* });
        $crate::schema!(@items [$($ns)::+] $($rest)*);
    };

    (@table [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] $name:ident { $($field:ident : $ty:ty),* }) => {
        const _: () = $crate::assert_columns(<$name as $crate::Native>::SHAPE);

        const _: () = {
            /// A shared slice of each column, named by its field.
            pub struct Cols<'a> {
                $(pub $field: $crate::ColRef<'a, $ty>,)*
                _rows: ::core::marker::PhantomData<&'a ()>,
            }

            /// A unique slice of each column, named by its field.
            pub struct ColsMut<'a> {
                $(pub $field: $crate::ColMut<'a, $ty>,)*
                _rows: ::core::marker::PhantomData<&'a ()>,
            }

            /// A shared reference to each field of one row.
            pub struct Ref<'a> {
                $(pub $field: &'a $ty,)*
                _rows: ::core::marker::PhantomData<&'a ()>,
            }

            /// A unique reference to each field of one row.
            pub struct Mut<'a> {
                $(pub $field: &'a mut $ty,)*
                _rows: ::core::marker::PhantomData<&'a ()>,
            }

            // SAFETY: the derived shape lists every field in declaration
            // order, `assert_columns` checks that none is zero-sized, `KEY`
            // carries that shape, and every view takes column `i` as field
            // `i`.
            unsafe impl $crate::TableDef for $name {
                type Cols<'a> = Cols<'a>;
                type ColsMut<'a> = ColsMut<'a>;
                type Ref<'a> = Ref<'a>;
                type Mut<'a> = Mut<'a>;

                #[doc(hidden)]
                const KEY: &'static $crate::TableKey = {
                    static SLOT: $crate::KeySlot = $crate::KeySlot::new();
                    static KEY: $crate::TableKey = $crate::TableKey::new(
                        &SLOT,
                        ::core::concat!($(::core::stringify!($ns), "::",)+ ::core::stringify!($name)),
                        &[$(::core::concat!(::core::stringify!($af) $(, "::", ::core::stringify!($am))*)),*],
                        <$name as $crate::Native>::SHAPE,
                    );
                    #[$crate::__linkme::distributed_slice($crate::TABLE_KEYS)]
                    #[linkme(crate = $crate::__linkme)]
                    static ENTRY: &'static $crate::TableKey = &KEY;
                    &KEY
                };

                #[allow(unused_mut, unused_variables, unused_assignments)]
                unsafe fn cols(data: &$crate::TableData) -> Cols<'_> {
                    let mut col = 0;
                    // SAFETY: column `i` stores field `i`.
                    unsafe {
                        Cols {
                            $($field: { col += 1; $crate::ColRef(data.slice(col - 1)) },)*
                            _rows: ::core::marker::PhantomData,
                        }
                    }
                }

                #[allow(unused_mut, unused_variables, unused_assignments)]
                unsafe fn cols_mut(data: &$crate::TableData) -> ColsMut<'_> {
                    let mut col = 0;
                    // SAFETY: column `i` stores field `i`, each column is
                    // viewed once, and the caller guarantees nothing else
                    // accesses them.
                    unsafe {
                        ColsMut {
                            $($field: { col += 1; $crate::ColMut(data.slice_mut(col - 1)) },)*
                            _rows: ::core::marker::PhantomData,
                        }
                    }
                }

                #[allow(unused_mut, unused_variables, unused_assignments)]
                unsafe fn row_ref(data: &$crate::TableData, row: u32) -> Ref<'_> {
                    let mut col = 0;
                    // SAFETY: column `i` stores field `i`, and `row` is a row
                    // of the table.
                    unsafe {
                        Ref {
                            $($field: { col += 1; data.cell(col - 1, row).as_ref() },)*
                            _rows: ::core::marker::PhantomData,
                        }
                    }
                }

                #[allow(unused_mut, unused_variables, unused_assignments)]
                unsafe fn row_mut(data: &$crate::TableData, row: u32) -> Mut<'_> {
                    let mut col = 0;
                    // SAFETY: column `i` stores field `i`, `row` is a row of
                    // the table, each field is referenced once, and the
                    // caller guarantees nothing else accesses the row.
                    unsafe {
                        Mut {
                            $($field: { col += 1; data.cell(col - 1, row).as_mut() },)*
                            _rows: ::core::marker::PhantomData,
                        }
                    }
                }
            }
        };
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*] $($other:tt)*) => {
        ::core::compile_error!(
            "xecs: expected a `component` or `table` declaration; a `schema!` block has one namespace"
        );
    };

    (namespace $($ns:ident)::+; $($items:tt)*) => {
        $crate::schema!(@items [$($ns)::+] $($items)*);
    };

    ($($other:tt)*) => {
        ::core::compile_error!("xecs: a `schema!` block begins with `namespace name::space;`");
    };
}

/// Declares a static set of two or more components, written together:
///
/// ```ignore
/// set!(pub Listing = (Price, Extent));
/// ecs.write::<Listing>(id, (price, extent))?;
/// ```
///
/// A set naming a component more than once fails to compile.
#[macro_export]
macro_rules! set {
    ($(#[$meta:meta])* $vis:vis $name:ident = ($K0:ty, $($K:ty),+ $(,)?)) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        $vis struct $name;

        const _: () = {
            if let ::core::option::Option::Some(path) =
                $crate::ComponentKey::find_repeated(<($K0, $($K,)+) as $crate::ComponentTuple>::KEYS)
            {
                ::core::panic!("{}", path);
            }
        };

        // SAFETY: the id is that of `KEY`, whose components are
        // `Components::KEYS`.
        unsafe impl $crate::SetDef for $name {
            type Components = ($K0, $($K,)+);

            #[inline(always)]
            fn id() -> $crate::SetId {
                static KEY: $crate::SetKey =
                    $crate::SetKey::new(<($K0, $($K,)+) as $crate::ComponentTuple>::KEYS);
                #[$crate::__linkme::distributed_slice($crate::SET_KEYS)]
                #[linkme(crate = $crate::__linkme)]
                static ENTRY: &'static $crate::SetKey = &KEY;
                $crate::SetId::of_static(&KEY)
            }
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __value {
    ($K:ty) => {
        <$K as $crate::Tag>::VALUE
    };

    ($K:ty, $value:expr) => {
        $value
    };
}

/// Creates an id holding the listed values, or writes them to an existing
/// id, adding the components it lacks:
///
/// - `insert!(ecs, { Price: 9.5, Discontinued })` creates an id.
/// - `insert!(ecs, id, { Price: 9.5, Discontinued })` writes to `id`.
///
/// A tag takes no value. Two or more components are written as one set,
/// declared at the call site.
#[macro_export]
macro_rules! insert {
    ($ecs:expr, { $K:ty $(: $value:expr)? $(,)? }) => {
        $ecs.insert::<$K>($crate::__value!($K $(, $value)?))
    };

    ($ecs:expr, { $($K:ty $(: $value:expr)?),+ $(,)? }) => {{
        $crate::set!(__XecsSet = ($($K),+));
        $ecs.insert::<__XecsSet>(($($crate::__value!($K $(, $value)?),)+))
    }};

    ($ecs:expr, $id:expr, { $K:ty $(: $value:expr)? $(,)? }) => {
        $ecs.write::<$K>($id, $crate::__value!($K $(, $value)?))
    };

    ($ecs:expr, $id:expr, { $($K:ty $(: $value:expr)?),+ $(,)? }) => {{
        $crate::set!(__XecsSet = ($($K),+));
        $ecs.write::<__XecsSet>($id, ($($crate::__value!($K $(, $value)?),)+))
    }};
}

/// Removes the listed components from an id, ignoring any it lacks:
/// `remove!(ecs, id, { Price, Discontinued })`. Two or more components are
/// removed as one set, declared at the call site.
#[macro_export]
macro_rules! remove {
    ($ecs:expr, $id:expr, { $K:ty $(,)? }) => {
        $ecs.remove::<$K>($id)
    };

    ($ecs:expr, $id:expr, { $($K:ty),+ $(,)? }) => {{
        $crate::set!(__XecsSet = ($($K),+));
        $ecs.remove::<__XecsSet>($id)
    }};
}

/// Declares a local describer for a type with public fields:
///
/// ```ignore
/// describe! { pub Vec3Shape for glam::Vec3 { x: f32, y: f32, z: f32 } }
/// ```
///
/// Every field must be listed, with its exact type, and together the fields
/// must cover every byte of the type. A field whose type is not `Native`
/// names its describer: `pos: glam::Vec3 as Vec3Shape`.
#[macro_export]
macro_rules! describe {
    (@shape $ty:ty) => {
        <$ty as $crate::Native>::SHAPE
    };

    (@shape $ty:ty, $with:ty) => {
        <$with as $crate::shape::Describes>::SHAPE
    };

    (@check $ty:ty, $with:ty) => {
        const _: fn() = || {
            fn same<D: $crate::shape::Describes<Target = $ty>>() {}
            same::<$with>();
        };
    };

    ($(#[$meta:meta])* $vis:vis $name:ident for $target:ty {
        $($field:tt: $fty:ty $(as $with:ty)?),* $(,)?
    }) => {
        $(#[$meta])*
        $vis struct $name;

        const _: () = {
            #[allow(dead_code)]
            fn fields_have_declared_types(value: &$target) {
                $(let _: &$fty = &value.$field;)*
            }
        };

        $($($crate::describe!(@check $fty, $with);)?)*

        // SAFETY: each field is listed at the offset `offset_of!` reports,
        // its type is checked against the target's, and the fields cover
        // every byte, so there is no unlisted data.
        unsafe impl $crate::shape::Describes for $name {
            type Target = $target;
            const SHAPE: &'static $crate::Shape = &$crate::Shape::exact_structure(
                ::core::mem::size_of::<$target>(),
                ::core::mem::align_of::<$target>(),
                &[$(
                    $crate::shape::Field::new(
                        ::core::stringify!($field),
                        ::core::mem::offset_of!($target, $field),
                        $crate::describe!(@shape $fty $(, $with)?),
                    )
                ),*],
            );
        }
    };
}

macro_rules! declare_id {
    ($name: ident, $prefix: expr) => {
        /// A non-max 32-bit id for use in registries
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(transparent)]
        pub struct $name(#[doc(hidden)] $crate::utils::NonMaxU32);

        impl $name {
            #[allow(dead_code)]
            #[inline(always)]
            pub(crate) const fn new(n: $crate::utils::NonMaxU32) -> Self {
                Self(n)
            }

            #[allow(dead_code)]
            #[inline(always)]
            pub(crate) const fn from_raw(raw: u32) -> Option<Self> {
                match $crate::utils::NonMaxU32::new(raw) {
                    Some(val) => Some(Self(val)),
                    None => None,
                }
            }

            /// # Safety
            /// Caller must ensure that `raw` is not equal to u32::MAX
            #[inline(always)]
            #[allow(dead_code)]
            pub(crate) const unsafe fn new_unchecked(raw: u32) -> Self {
                Self(unsafe { $crate::utils::NonMaxU32::new_unchecked(raw) })
            }

            #[inline(always)]
            pub const fn raw(self) -> u32 {
                self.0.get()
            }

            #[allow(dead_code)]
            #[inline(always)]
            pub(crate) const fn nonmax(self) -> $crate::utils::NonMaxU32 {
                self.0
            }

            #[inline(always)]
            pub const fn index(self) -> usize {
                self.raw() as usize
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                write!(f, "{}#{}", $prefix, self.raw())
            }
        }

        impl ::core::fmt::Debug for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                ::core::fmt::Display::fmt(self, f)
            }
        }
    };
}

pub(crate) use declare_id;
