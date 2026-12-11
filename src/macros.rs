/// Declares components under a namespace:
///
/// ```ignore
/// schema! {
///     namespace game::combat;
///
///     component Player;
///     component Health: f32;
///     component Velocity: glam::Vec3 as Vec3Shape;
///     component Facing: glam::Vec3A => [f32; 3];
/// }
/// ```
///
/// A component's name is its namespace followed by its identifier, such as
/// `game::combat::Health`. The name identifies the component across builds;
/// it does not depend on the module the block is declared in.
///
/// `#[alias(old::Name)]` on a component keeps a former name resolving to
/// it. A name or alias claimed by two components panics at boot.
#[macro_export]
macro_rules! schema {
    (@repr) => {
        $crate::repr::Identity<()>
    };

    (@repr $data:ty) => {
        $crate::repr::Identity<$data>
    };

    (@repr $data:ty as $with:ty) => {
        $crate::repr::Described<$with>
    };

    (@repr $data:ty => $repr:ty) => {
        $crate::repr::Converted<$data, $repr>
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
        ::core::compile_error!("xecs: `#[alias(...)]` takes one component name, such as `#[alias(game::OldName)]`");
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*]
        #[$meta:meta] $($rest:tt)*
    ) => {
        $crate::schema!(@attrs [$($ns)::+] [$($alias)*] [$($attr)* #[$meta]] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] [$($attr:tt)*]
        $vis:vis component $name:ident $(: $data:ty $(as $with:ty)? $(=> $repr:ty)?)?;
        $($rest:tt)*
    ) => {
        $($attr)*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        $vis struct $name;

        // SAFETY: `KEY` is built by `ComponentKey::new::<Self::Repr>`.
        unsafe impl $crate::Component for $name {
            #[allow(unused_parens)]
            type Data = ($($data)?);
            type Repr = $crate::schema!(@repr $($data $(as $with)? $(=> $repr)?)?);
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

        $crate::schema!(@items [$($ns)::+] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*] $($other:tt)*) => {
        ::core::compile_error!("xecs: expected a `component` declaration; a `schema!` block has one namespace");
    };

    (namespace $($ns:ident)::+; $($items:tt)*) => {
        $crate::schema!(@items [$($ns)::+] $($items)*);
    };

    ($($other:tt)*) => {
        ::core::compile_error!("xecs: a `schema!` block begins with `namespace name::space;`");
    };
}

/// Builds a static bundle: `bundle!(Hp: 100.0, Mana: 40.0, Player)`.
/// A component without a value takes its default.
#[macro_export]
macro_rules! bundle {
    (@value) => {
        ::core::default::Default::default()
    };

    (@value $value:expr) => {
        $value
    };

    ($K:ty $(: $value:expr)? $(,)?) => {
        $crate::Field::<$K>::new($crate::bundle!(@value $($value)?))
    };

    ($($K:ty $(: $value:expr)?),+ $(,)?) => {{
        const _: () = {
            if let ::core::option::Option::Some(path) =
                $crate::ComponentKey::find_repeated(&[$(<$K as $crate::Component>::KEY),+])
            {
                ::core::panic!("{}", path);
            }
        };
        ($($crate::Field::<$K>::new($crate::bundle!(@value $($value)?)),)+)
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

macro_rules! map {
    () => {{ ahash::AHashMap::new() }};
    ($($key: expr => $value: expr),+ $(,)?) => {{
        let mut m = crate::macros::map![];
        $(m.insert($key, $value);)*
        m
    }};
}

pub(crate) use map;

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
