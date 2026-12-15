/// Declares components, tables, and relations under a namespace:
///
/// ```ignore
/// schema! {
///     namespace store::stock;
///
///     component Discontinued;
///     component Price: f32;
///     component Extent: Vec3;
///
///     table Reservation { quantity: u32, holder: Id }
///     #[rows]
///     table Placement { at: Vec3, shelf: u16 }
///     table Audited;
/// }
/// ```
///
/// A component's or table's name is its namespace followed by its
/// identifier, such as `store::stock::Price`. The name identifies it across
/// ecs instances and builds; it does not depend on the module the block is
/// declared in. Components and tables are named separately.
///
/// Wherever a declaration names a type, it names a data type: a `Native`
/// type, or a handle declared with [`bind!`](crate::bind), such as `Vec3`
/// above.
///
/// A table declares its row type: a structure with one field per declared
/// field, none zero-sized. A table without fields records only which ids it
/// holds.
///
/// The table's view, `TableDef::Ref` or `TableDef::Mut`, has `len`,
/// `is_empty`, `ids`, the id of each row, and `find(id)`, the row of `id`.
/// The rest depends on the layout:
///
/// - By default, each field is stored in its own column. The view has a
///   field per column, indexed by row, a method per field, such as
///   `quantity(id)`, and `row(id)` and `iter()`, which copy rows out. A field
///   cannot share a name with a method of the view.
/// - With `#[rows]`, whole rows are stored in one column. The view's `rows`
///   field holds them, indexed by row, and `row(id)` and `iter()` reference
///   them.
///   `Mut` adds `row_mut(id)` and `iter_mut()`.
///
/// A relation declares edges from sources to targets, with these
/// properties, each optional and in any order:
///
/// ```ignore
/// relation ReportsTo { targets: one, cycles: forbidden }
/// relation Supplies { payload: f32 }
/// relation PartOf { targets: one, on_target_delete: delete }
/// ```
///
/// - `targets: one | many`, edges per source. Defaults to `many`.
/// - `sources: one | many`, edges per target. Defaults to `many`.
/// - `cycles: allowed | forbidden`. Defaults to `allowed`.
/// - `on_target_delete: remove | delete`, whether deleting a target removes
///   its sources' edges or deletes the sources. Defaults to `remove`.
/// - `payload: Ty`, the data type each edge carries. Defaults to the
///   relation's own type, which has no size.
///
/// The relation's type is also a component. With one target per source, it
/// holds the source's `Edge`; with many, it is a tag marking that the source
/// has edges. Only relating writes it.
///
/// `#[alias(old::Name)]` on a component, table, or relation keeps a former
/// name resolving to it. A name or alias claimed by two components, two
/// tables, or two relations panics at boot.
#[macro_export]
macro_rules! schema {
    (@component [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] $name:ident, $data:ty) => {
        // SAFETY: `KEY` is built by `ComponentKey::new::<D>` for the data type
        // `D` whose `Data` is `Self::Data`.
        unsafe impl $crate::Component for $name {
            type Data = <$data as $crate::DataType>::Data;
            #[doc(hidden)]
            const KEY: &'static $crate::ComponentKey = {
                static SLOT: $crate::KeySlot = $crate::KeySlot::new();
                static KEY: $crate::ComponentKey = $crate::ComponentKey::new::<$data>(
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
        $crate::schema!(@attrs [$($ns)::+] [] [] [Columns] $($rest)+);
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*] [$layout:ident]
        #[alias($first:ident $(:: $more:ident)*)] $($rest:tt)*
    ) => {
        $crate::schema!(@attrs [$($ns)::+] [$($alias)* [$first $(:: $more)*]] [$($attr)*] [$layout] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*] [$layout:ident]
        #[alias $($bad:tt)*] $($rest:tt)*
    ) => {
        ::core::compile_error!("xecs: `#[alias(...)]` takes one name, such as `#[alias(old::Name)]`");
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*] [$layout:ident]
        #[rows] $($rest:tt)*
    ) => {
        $crate::schema!(@attrs [$($ns)::+] [$($alias)*] [$($attr)*] [Rows] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*] [$layout:ident]
        #[$meta:meta] $($rest:tt)*
    ) => {
        $crate::schema!(@attrs [$($ns)::+] [$($alias)*] [$($attr)* #[$meta]] [$layout] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*] [Rows]
        $vis:vis component $($rest:tt)*
    ) => {
        ::core::compile_error!("xecs: `#[rows]` applies to tables");
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*] [Rows]
        $vis:vis relation $($rest:tt)*
    ) => {
        ::core::compile_error!("xecs: `#[rows]` applies to tables");
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*] [Columns]
        $vis:vis relation $name:ident { $($props:tt)* }
        $($rest:tt)*
    ) => {
        $crate::schema!(
            @props [$($ns)::+] [$($alias)*] [$($attr)*] [$vis] $name
            [Many] [Many] [Allowed] [Remove] [] $($props)*
        );
        $crate::schema!(@items [$($ns)::+] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] [$($attr:tt)*] [Columns]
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

        $crate::schema!(@component [$($ns)::+] [$([$af $(:: $am)*])*] $name, $name);
        $crate::schema!(@items [$($ns)::+] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] [$($attr:tt)*] [Columns]
        $vis:vis component $name:ident : $data:ty;
        $($rest:tt)*
    ) => {
        $($attr)*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        $vis struct $name;

        $crate::schema!(@component [$($ns)::+] [$([$af $(:: $am)*])*] $name, $data);
        $crate::schema!(@items [$($ns)::+] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] [$($attr:tt)*] [$layout:ident]
        $vis:vis table $name:ident;
        $($rest:tt)*
    ) => {
        $($attr)*
        #[derive(Clone, Copy, $crate::Native)]
        $vis struct $name;

        $crate::schema!(@table [$($ns)::+] [$([$af $(:: $am)*])*] Columns $name {});
        $crate::schema!(@items [$($ns)::+] $($rest)*);
    };

    (@attrs [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] [$($attr:tt)*] [$layout:ident]
        $vis:vis table $name:ident { $($field:ident : $ty:ty),* $(,)? }
        $($rest:tt)*
    ) => {
        $($attr)*
        #[derive(Clone, Copy, $crate::Native)]
        $vis struct $name {
            $(#[native(with = $ty)] pub $field: <$ty as $crate::DataType>::Data,)*
        }

        $crate::schema!(@table [$($ns)::+] [$([$af $(:: $am)*])*] $layout $name { $($field: $ty),* });
        $crate::schema!(@items [$($ns)::+] $($rest)*);
    };

    (@props $ns:tt $al:tt $at:tt $vis:tt $name:ident [$t:ident] [$s:ident] [$c:ident] [$d:ident] [$($p:ty)?]
        targets: one $(, $($rest:tt)*)?
    ) => {
        $crate::schema!(@props $ns $al $at $vis $name [One] [$s] [$c] [$d] [$($p)?] $($($rest)*)?);
    };

    (@props $ns:tt $al:tt $at:tt $vis:tt $name:ident [$t:ident] [$s:ident] [$c:ident] [$d:ident] [$($p:ty)?]
        targets: many $(, $($rest:tt)*)?
    ) => {
        $crate::schema!(@props $ns $al $at $vis $name [Many] [$s] [$c] [$d] [$($p)?] $($($rest)*)?);
    };

    (@props $ns:tt $al:tt $at:tt $vis:tt $name:ident [$t:ident] [$s:ident] [$c:ident] [$d:ident] [$($p:ty)?]
        sources: one $(, $($rest:tt)*)?
    ) => {
        $crate::schema!(@props $ns $al $at $vis $name [$t] [One] [$c] [$d] [$($p)?] $($($rest)*)?);
    };

    (@props $ns:tt $al:tt $at:tt $vis:tt $name:ident [$t:ident] [$s:ident] [$c:ident] [$d:ident] [$($p:ty)?]
        sources: many $(, $($rest:tt)*)?
    ) => {
        $crate::schema!(@props $ns $al $at $vis $name [$t] [Many] [$c] [$d] [$($p)?] $($($rest)*)?);
    };

    (@props $ns:tt $al:tt $at:tt $vis:tt $name:ident [$t:ident] [$s:ident] [$c:ident] [$d:ident] [$($p:ty)?]
        cycles: allowed $(, $($rest:tt)*)?
    ) => {
        $crate::schema!(@props $ns $al $at $vis $name [$t] [$s] [Allowed] [$d] [$($p)?] $($($rest)*)?);
    };

    (@props $ns:tt $al:tt $at:tt $vis:tt $name:ident [$t:ident] [$s:ident] [$c:ident] [$d:ident] [$($p:ty)?]
        cycles: forbidden $(, $($rest:tt)*)?
    ) => {
        $crate::schema!(@props $ns $al $at $vis $name [$t] [$s] [Forbidden] [$d] [$($p)?] $($($rest)*)?);
    };

    (@props $ns:tt $al:tt $at:tt $vis:tt $name:ident [$t:ident] [$s:ident] [$c:ident] [$d:ident] [$($p:ty)?]
        on_target_delete: remove $(, $($rest:tt)*)?
    ) => {
        $crate::schema!(@props $ns $al $at $vis $name [$t] [$s] [$c] [Remove] [$($p)?] $($($rest)*)?);
    };

    (@props $ns:tt $al:tt $at:tt $vis:tt $name:ident [$t:ident] [$s:ident] [$c:ident] [$d:ident] [$($p:ty)?]
        on_target_delete: delete $(, $($rest:tt)*)?
    ) => {
        $crate::schema!(@props $ns $al $at $vis $name [$t] [$s] [$c] [Delete] [$($p)?] $($($rest)*)?);
    };

    (@props $ns:tt $al:tt $at:tt $vis:tt $name:ident [$t:ident] [$s:ident] [$c:ident] [$d:ident] [$($p:ty)?]
        payload: $payload:ty $(, $($rest:tt)*)?
    ) => {
        $crate::schema!(@props $ns $al $at $vis $name [$t] [$s] [$c] [$d] [$payload] $($($rest)*)?);
    };

    (@props $ns:tt $al:tt $at:tt $vis:tt $name:ident [$t:ident] [$s:ident] [$c:ident] [$d:ident] [$($p:ty)?]) => {
        $crate::schema!(@relation $ns $al $at $vis $name [$t] [$s] [$c] [$d] [$($p)?]);
    };

    (@props $ns:tt $al:tt $at:tt $vis:tt $name:ident [$t:ident] [$s:ident] [$c:ident] [$d:ident] [$($p:ty)?] $($bad:tt)*) => {
        ::core::compile_error!(
            "xecs: a relation's properties are `targets: one | many`, `sources: one | many`, `cycles: allowed | forbidden`, `on_target_delete: remove | delete`, and `payload: DataType`"
        );
    };

    (@payload $name:ident) => {
        $name
    };

    (@payload $name:ident $p:ty) => {
        $p
    };

    (@edge One $name:ident [$($p:ty)?]) => {
        $crate::EdgeOf<$crate::schema!(@payload $name $($p)?)>
    };

    (@edge Many $name:ident [$($p:ty)?]) => {
        $name
    };

    (@relation [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] [$($attr:tt)*] [$vis:vis] $name:ident
        [$t:ident] [$s:ident] [$c:ident] [$d:ident] [$($p:ty)?]
    ) => {
        $($attr)*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        $vis struct $name;

        const _: () = ::core::assert!(::core::mem::size_of::<$name>() == 0, "a relation is zero-sized");

        // SAFETY: a unit struct has no bytes, as `()` has none.
        unsafe impl $crate::Native for $name {
            const SHAPE: &'static $crate::Shape = <() as $crate::Native>::SHAPE;
        }

        // SAFETY: `KEY` is built by `ComponentKey::new_managed::<D>` for the
        // data type `D` whose `Data` is `Self::Data`.
        unsafe impl $crate::Component for $name {
            type Data = <$crate::schema!(@edge $t $name [$($p)?]) as $crate::DataType>::Data;
            #[doc(hidden)]
            const KEY: &'static $crate::ComponentKey = {
                static SLOT: $crate::KeySlot = $crate::KeySlot::new();
                static KEY: $crate::ComponentKey = $crate::ComponentKey::new_managed::<$crate::schema!(@edge $t $name [$($p)?])>(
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

        // SAFETY: `RELATION` is in `RELATION_KEYS`, with `Self::KEY` as its
        // component, and the payload data type's `Data`, `SHAPE`, and
        // `EdgeOf` shape as its payload, payload shape, and edge shape.
        // `Data` follows the number of targets per source.
        unsafe impl $crate::Relation for $name {
            type Payload = <$crate::schema!(@payload $name $($p)?) as $crate::DataType>::Data;
            #[doc(hidden)]
            const RELATION: &'static $crate::RelationKey = {
                static SLOT: $crate::KeySlot = $crate::KeySlot::new();
                static KEY: $crate::RelationKey = $crate::RelationKey::new(
                    &SLOT,
                    ::core::concat!($(::core::stringify!($ns), "::",)+ ::core::stringify!($name)),
                    &[$(::core::concat!(::core::stringify!($af) $(, "::", ::core::stringify!($am))*)),*],
                    $crate::RelationDesc {
                        targets: $crate::Arity::$t,
                        sources: $crate::Arity::$s,
                        cycles: $crate::Cycles::$c,
                        on_target_delete: $crate::OnDelete::$d,
                        payload: <$crate::schema!(@payload $name $($p)?) as $crate::DataType>::SHAPE,
                    },
                    <$crate::EdgeOf<$crate::schema!(@payload $name $($p)?)> as $crate::DataType>::SHAPE,
                    <$name as $crate::Component>::KEY,
                );
                #[$crate::__linkme::distributed_slice($crate::RELATION_KEYS)]
                #[linkme(crate = $crate::__linkme)]
                static ENTRY: &'static $crate::RelationKey = &KEY;
                &KEY
            };
        }
    };

    (@key [$($ns:ident)::+] [$([$af:ident $(:: $am:ident)*])*] $layout:ident $name:ident) => {{
        static SLOT: $crate::KeySlot = $crate::KeySlot::new();
        static KEY: $crate::TableKey = $crate::TableKey::new(
            &SLOT,
            ::core::concat!($(::core::stringify!($ns), "::",)+ ::core::stringify!($name)),
            &[$(::core::concat!(::core::stringify!($af) $(, "::", ::core::stringify!($am))*)),*],
            <$name as $crate::Native>::SHAPE,
            $crate::TableLayout::$layout,
        );
        #[$crate::__linkme::distributed_slice($crate::TABLE_KEYS)]
        #[linkme(crate = $crate::__linkme)]
        static ENTRY: &'static $crate::TableKey = &KEY;
        &KEY
    }};

    (@index) => {
        /// The number of rows.
        #[inline(always)]
        pub fn len(&self) -> u32 {
            self.__index.ids().len() as u32
        }

        #[inline(always)]
        pub fn is_empty(&self) -> bool {
            self.__index.ids().is_empty()
        }

        /// The id of each row.
        #[inline(always)]
        pub fn ids(&self) -> &[$crate::Id] {
            self.__index.ids()
        }

        /// The row of `id`, if the table holds one.
        #[inline(always)]
        pub fn find(&self, id: $crate::Id) -> ::core::option::Option<u32> {
            self.__index.find(id)
        }
    };

    (@columns $name:ident { $($field:ident : $ty:ty),* }) => {
        $crate::schema!(@index);

        /// `id`'s row, copied out.
        #[inline]
        #[allow(unused_variables, unused_unsafe)]
        pub fn row(&self, id: $crate::Id) -> ::core::option::Option<$name> {
            let r = self.find(id)? as usize;
            // SAFETY: `r` is a row of the table.
            ::core::option::Option::Some(unsafe { $name { $($field: *self.$field.get_unchecked(r),)* } })
        }

        /// Every row with its id, copied out.
        #[inline]
        #[allow(unused_variables, unused_unsafe)]
        pub fn iter(&self) -> impl ::core::iter::Iterator<Item = ($crate::Id, $name)> + '_ {
            self.__index.ids().iter().enumerate().map(move |(r, &id)| {
                // SAFETY: `r` is a row of the table.
                (id, unsafe { $name { $($field: *self.$field.get_unchecked(r),)* } })
            })
        }

        $(
            #[doc = ::core::concat!("`", ::core::stringify!($field), "` of `id`'s row, copied out.")]
            #[inline]
            pub fn $field(&self, id: $crate::Id) -> ::core::option::Option<<$ty as $crate::DataType>::Data> {
                let r = self.find(id)? as usize;
                // SAFETY: `r` is a row of the table.
                ::core::option::Option::Some(unsafe { *self.$field.get_unchecked(r) })
            }
        )*
    };

    (@rows $name:ident) => {
        $crate::schema!(@index);

        /// `id`'s row.
        #[inline]
        pub fn row(&self, id: $crate::Id) -> ::core::option::Option<&$name> {
            let r = self.find(id)? as usize;
            // SAFETY: `r` is a row of the table.
            ::core::option::Option::Some(unsafe { self.rows.get_unchecked(r) })
        }

        /// Every row with its id.
        #[inline]
        pub fn iter(&self) -> impl ::core::iter::Iterator<Item = ($crate::Id, &$name)> + '_ {
            self.__index.ids().iter().copied().zip(self.rows.iter())
        }
    };

    (@table [$($ns:ident)::+] [$($alias:tt)*] Rows $name:ident {}) => {
        $crate::schema!(@table [$($ns)::+] [$($alias)*] Columns $name {});
    };

    (@table [$($ns:ident)::+] [$($alias:tt)*] Columns $name:ident { $($field:ident : $ty:ty),* }) => {
        const _: () = $crate::assert_columns(<$name as $crate::Native>::SHAPE);

        const _: () = {
            /// The table, read-only: a field per column, indexed by row.
            #[derive(Clone, Copy)]
            pub struct Ref<'a> {
                $(pub $field: $crate::ColRef<'a, <$ty as $crate::DataType>::Data>,)*
                __index: $crate::RowIndex<'a>,
            }

            /// The table: a writable field per column, indexed by row.
            pub struct Mut<'a> {
                $(pub $field: $crate::ColMut<'a, <$ty as $crate::DataType>::Data>,)*
                __index: $crate::RowIndex<'a>,
            }

            impl Ref<'_> {
                $crate::schema!(@columns $name { $($field: $ty),* });
            }

            impl Mut<'_> {
                $crate::schema!(@columns $name { $($field: $ty),* });
            }

            // SAFETY: the derived shape lists every field in declaration
            // order, `assert_columns` checks that none is zero-sized, `KEY`
            // carries that shape and the column layout, and every view takes
            // column `i` as field `i`.
            unsafe impl $crate::TableDef for $name {
                type Ref<'a> = Ref<'a>;
                type Mut<'a> = Mut<'a>;

                #[doc(hidden)]
                const KEY: &'static $crate::TableKey =
                    $crate::schema!(@key [$($ns)::+] [$($alias)*] Columns $name);

                #[allow(unused_mut, unused_variables, unused_assignments)]
                unsafe fn view<'a>(data: &'a $crate::TableData, index: $crate::RowIndex<'a>) -> Ref<'a> {
                    let mut col = 0;
                    // SAFETY: column `i` stores field `i`.
                    unsafe {
                        Ref {
                            $($field: { col += 1; $crate::ColRef(data.slice(col - 1)) },)*
                            __index: index,
                        }
                    }
                }

                #[allow(unused_mut, unused_variables, unused_assignments)]
                unsafe fn view_mut<'a>(data: &'a $crate::TableData, index: $crate::RowIndex<'a>) -> Mut<'a> {
                    let mut col = 0;
                    // SAFETY: column `i` stores field `i`, each column is
                    // viewed once, and the caller guarantees nothing else
                    // accesses them.
                    unsafe {
                        Mut {
                            $($field: { col += 1; $crate::ColMut(data.slice_mut(col - 1)) },)*
                            __index: index,
                        }
                    }
                }
            }
        };
    };

    (@table [$($ns:ident)::+] [$($alias:tt)*] Rows $name:ident { $($field:ident : $ty:ty),+ }) => {
        const _: () = $crate::assert_columns(<$name as $crate::Native>::SHAPE);

        const _: () = {
            /// The table, read-only: a slice of rows.
            #[derive(Clone, Copy)]
            pub struct Ref<'a> {
                pub rows: $crate::ColRef<'a, $name>,
                __index: $crate::RowIndex<'a>,
            }

            /// The table: a writable slice of rows.
            pub struct Mut<'a> {
                pub rows: $crate::ColMut<'a, $name>,
                __index: $crate::RowIndex<'a>,
            }

            impl Ref<'_> {
                $crate::schema!(@rows $name);
            }

            impl Mut<'_> {
                $crate::schema!(@rows $name);

                /// `id`'s row, writable.
                #[inline]
                pub fn row_mut(&mut self, id: $crate::Id) -> ::core::option::Option<&mut $name> {
                    let r = self.find(id)? as usize;
                    // SAFETY: `r` is a row of the table.
                    ::core::option::Option::Some(unsafe { self.rows.get_unchecked_mut(r) })
                }

                /// Every row with its id, writable.
                #[inline]
                pub fn iter_mut(&mut self) -> impl ::core::iter::Iterator<Item = ($crate::Id, &mut $name)> + '_ {
                    self.__index.ids().iter().copied().zip(self.rows.iter_mut())
                }
            }

            // SAFETY: the derived shape lists every field, `assert_columns`
            // checks that none is zero-sized, `KEY` carries that shape and
            // the row layout, and every view takes column 0 as whole rows.
            unsafe impl $crate::TableDef for $name {
                type Ref<'a> = Ref<'a>;
                type Mut<'a> = Mut<'a>;

                #[doc(hidden)]
                const KEY: &'static $crate::TableKey =
                    $crate::schema!(@key [$($ns)::+] [$($alias)*] Rows $name);

                unsafe fn view<'a>(data: &'a $crate::TableData, index: $crate::RowIndex<'a>) -> Ref<'a> {
                    Ref {
                        // SAFETY: column 0 stores whole rows.
                        rows: $crate::ColRef(unsafe { data.slice(0) }),
                        __index: index,
                    }
                }

                unsafe fn view_mut<'a>(data: &'a $crate::TableData, index: $crate::RowIndex<'a>) -> Mut<'a> {
                    Mut {
                        // SAFETY: column 0 stores whole rows, and the caller
                        // guarantees nothing else accesses it.
                        rows: $crate::ColMut(unsafe { data.slice_mut(0) }),
                        __index: index,
                    }
                }
            }
        };
    };

    (@attrs [$($ns:ident)::+] [$($alias:tt)*] [$($attr:tt)*] [$layout:ident] $($other:tt)*) => {
        ::core::compile_error!(
            "xecs: expected a `component`, `table`, or `relation` declaration; a `schema!` block has one namespace"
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

/// Binds Rust types that cannot implement `Native`, such as types from
/// other crates, to data types registered under a namespace:
///
/// ```ignore
/// bind! {
///     namespace game::math;
///
///     pub Vec3 = glam::Vec3 { x: f32, y: f32, z: f32 };
///     pub Transform = foreign::Transform { pos: Vec3, scale: f32 };
/// }
/// ```
///
/// Each binding declares a local handle, such as `Vec3`, that stands for the
/// Rust type wherever a data type is named, as in `component Velocity: Vec3;`.
/// Its path, such as `game::math::Vec3`, names the type in every schema.
///
/// Every field must be listed with the data type standing for its Rust type,
/// and together the fields must cover every byte of the type.
#[macro_export]
macro_rules! bind {
    (@items [$($ns:ident)::+]) => {};

    (@items [$($ns:ident)::+]
        $(#[$meta:meta])* $vis:vis $name:ident = $target:ty { $($field:tt : $fty:ty),* $(,)? };
        $($rest:tt)*
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        $vis struct $name;

        const _: () = {
            #[allow(dead_code)]
            fn fields_have_declared_types(value: &$target) {
                $(let _: &<$fty as $crate::DataType>::Data = &value.$field;)*
            }
        };

        // SAFETY: each field is listed at the offset `offset_of!` reports,
        // with the shape of a data type whose `Data` is the field's type, and
        // the fields cover every byte, so there is no unlisted data.
        unsafe impl $crate::DataType for $name {
            type Data = $target;
            const SHAPE: &'static $crate::Shape = &$crate::Shape::exact_structure(
                ::core::mem::size_of::<$target>(),
                ::core::mem::align_of::<$target>(),
                &[$(
                    $crate::shape::Field::new(
                        ::core::stringify!($field),
                        ::core::mem::offset_of!($target, $field),
                        <$fty as $crate::DataType>::SHAPE,
                    )
                ),*],
            );
        }

        const _: () = {
            static SLOT: $crate::KeySlot = $crate::KeySlot::new();
            static KEY: $crate::TypeKey = $crate::TypeKey::new(
                &SLOT,
                ::core::concat!($(::core::stringify!($ns), "::",)+ ::core::stringify!($name)),
                <$name as $crate::DataType>::SHAPE,
            );
            #[$crate::__linkme::distributed_slice($crate::TYPE_KEYS)]
            #[linkme(crate = $crate::__linkme)]
            static ENTRY: &'static $crate::TypeKey = &KEY;
        };

        $crate::bind!(@items [$($ns)::+] $($rest)*);
    };

    (@items [$($ns:ident)::+] $($other:tt)*) => {
        ::core::compile_error!("xecs: expected a binding, such as `pub Vec3 = glam::Vec3 { x: f32, y: f32, z: f32 };`");
    };

    (namespace $($ns:ident)::+; $($items:tt)*) => {
        $crate::bind!(@items [$($ns)::+] $($items)*);
    };

    ($($other:tt)*) => {
        ::core::compile_error!("xecs: a `bind!` block begins with `namespace name::space;`");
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
