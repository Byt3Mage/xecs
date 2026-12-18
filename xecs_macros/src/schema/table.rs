use proc_macro2::{Literal, TokenStream};
use quote::quote;
use syn::{Ident, Type};

use super::{
    Header, Layout, Table, TableBody, TableField, alias_list, default_value, item_impl,
    removable_impl,
};

/// A table's row struct, its views, and its `TableRow` impl.
pub fn expand(table: &Table, path: &TokenStream) -> TokenStream {
    let Header {
        attrs, vis, name, ..
    } = &table.header;
    let fields = match &table.body {
        TableBody::Unit => &[][..],
        TableBody::Fields(fields) => &fields[..],
    };

    let row = match &table.body {
        TableBody::Unit => quote! {
            #(#attrs)*
            #[derive(Clone, Copy, ::xecs::Native)]
            #vis struct #name;
        },
        TableBody::Fields(fields) => {
            let fields = fields.iter().map(|field| {
                let TableField {
                    docs,
                    aliases,
                    name,
                    ty,
                } = field;
                quote! {
                    #(#docs)*
                    #(#[native(alias = #aliases)])*
                    #[native(with = #ty)]
                    pub #name: <#ty as ::xecs::DataType>::Data,
                }
            });
            quote! {
                #(#attrs)*
                #[derive(Clone, Copy, ::xecs::Native)]
                #vis struct #name {
                    #(#fields)*
                }
            }
        }
    };

    let key = key(table, path, fields);
    let views = match table.layout {
        Layout::Columns => columns(name, fields, &key),
        Layout::Rows => rows(name, &key),
    };
    let bare = match &table.body {
        TableBody::Unit => Some(quote!(#name)),
        TableBody::Fields(_) if table.header.default => {
            Some(quote!(<Self as ::core::default::Default>::default()))
        }
        TableBody::Fields(_) => None,
    };
    let item = item_impl(name, quote!(Self), false, bare);
    let removable = removable_impl(
        name,
        quote! {
            db.evict::<Self>(id);
        },
    );
    quote!(#row #views #item #removable)
}

/// The fields' names and data types, in declaration order.
fn parts(fields: &[TableField]) -> (Vec<&Ident>, Vec<TokenStream>) {
    let names = fields.iter().map(|f| &f.name).collect();
    let data = fields.iter().map(|f| data_of(&f.ty)).collect();
    (names, data)
}

/// The `Data` of the data type `ty`.
fn data_of(ty: &Type) -> TokenStream {
    quote!(<#ty as ::xecs::DataType>::Data)
}

/// The table's `TableKey`, registered in `TABLE_KEYS`.
fn key(table: &Table, path: &TokenStream, fields: &[TableField]) -> TokenStream {
    let name = &table.header.name;
    let (names, data) = parts(fields);
    let storage = match table.layout {
        Layout::Columns => quote!(Columns),
        Layout::Rows => quote!(Rows),
    };
    let aliases = alias_list(&table.header);
    let default = default_value(&table.header, quote!(#name));
    quote! {{
        static SLOT: ::xecs::KeySlot = ::xecs::KeySlot::new();
        static KEY: ::xecs::TableKey = ::xecs::TableKey::new(
            &SLOT,
            #path,
            #aliases,
            ::xecs::TableDef {
                row: ::core::alloc::Layout::new::<#name>(),
                fields: &[#(::xecs::FieldDef::new(
                    ::core::mem::offset_of!(#name, #names),
                    ::core::alloc::Layout::new::<#data>(),
                )),*],
                storage: ::xecs::RowStorage::#storage,
            },
            <#name as ::xecs::Native>::SHAPE,
            #default,
        );
        #[::xecs::__linkme::distributed_slice(::xecs::TABLE_KEYS)]
        #[linkme(crate = ::xecs::__linkme)]
        static ENTRY: &'static ::xecs::TableKey = &KEY;
        &KEY
    }}
}

/// The methods every view has: `len`, `is_empty`, `ids`, and `find`.
fn index_methods() -> TokenStream {
    quote! {
        /// The number of rows.
        #[inline(always)]
        pub fn len(&self) -> u32 {
            self.__xecs_index.ids().len() as u32
        }

        #[inline(always)]
        pub fn is_empty(&self) -> bool {
            self.__xecs_index.ids().is_empty()
        }

        /// The id of each row.
        #[inline(always)]
        pub fn ids(&self) -> &[::xecs::Id] {
            self.__xecs_index.ids()
        }

        /// The row of `id`, if the table holds one.
        #[inline(always)]
        pub fn find(&self, id: ::xecs::Id) -> ::core::option::Option<u32> {
            self.__xecs_index.find(id)
        }
    }
}

/// Views of a table storing each field in its own column: field `i` in
/// column `i`.
fn columns(name: &Ident, fields: &[TableField], key: &TokenStream) -> TokenStream {
    let (names, data) = parts(fields);
    let cols: Vec<Literal> = (0..fields.len()).map(Literal::usize_unsuffixed).collect();
    let index = index_methods();
    let getters = fields.iter().zip(&data).map(|(field, data)| {
        let field = &field.name;
        let doc = format!("`{field}` of `id`'s row, copied out.");
        quote! {
            #[doc = #doc]
            #[inline]
            pub fn #field(&self, id: ::xecs::Id) -> ::core::option::Option<#data> {
                let r = self.find(id)? as usize;
                // SAFETY: `r` is a row of the table.
                ::core::option::Option::Some(unsafe { *self.#field.get_unchecked(r) })
            }
        }
    });
    let methods = quote! {
        #index

        /// `id`'s row, copied out.
        #[inline]
        #[allow(unused_variables, unused_unsafe)]
        pub fn row(&self, id: ::xecs::Id) -> ::core::option::Option<#name> {
            let r = self.find(id)? as usize;
            // SAFETY: `r` is a row of the table.
            ::core::option::Option::Some(unsafe { #name { #(#names: *self.#names.get_unchecked(r),)* } })
        }

        /// Every row with its id, copied out.
        #[inline]
        #[allow(unused_variables, unused_unsafe)]
        pub fn iter(&self) -> impl ::core::iter::Iterator<Item = (::xecs::Id, #name)> + '_ {
            self.__xecs_index.ids().iter().enumerate().map(move |(r, &id)| {
                // SAFETY: `r` is a row of the table.
                (id, unsafe { #name { #(#names: *self.#names.get_unchecked(r),)* } })
            })
        }

        #(#getters)*
    };

    quote! {
        const _: () = {
            /// The table, read-only: a field per column, indexed by row.
            #[derive(Clone, Copy)]
            pub struct Ref<'a> {
                #(pub #names: ::xecs::ColRef<'a, #data>,)*
                __xecs_index: ::xecs::RowIndex<'a>,
            }

            /// The table: a writable field per column, indexed by row.
            pub struct Mut<'a> {
                #(pub #names: ::xecs::ColMut<'a, #data>,)*
                __xecs_index: ::xecs::RowIndex<'a>,
            }

            /// One row, read-only: a reference per field.
            #[derive(Clone, Copy)]
            pub struct RowRef<'a> {
                #(pub #names: &'a #data,)*
                __xecs_row: ::core::marker::PhantomData<&'a ()>,
            }

            /// One row: a writable reference per field.
            pub struct RowMut<'a> {
                #(pub #names: &'a mut #data,)*
                __xecs_row: ::core::marker::PhantomData<&'a mut ()>,
            }

            impl Ref<'_> {
                #methods
            }

            impl Mut<'_> {
                #methods
            }

            // SAFETY: `KEY`'s definition lists every field in declaration
            // order at its offset with its layout, and every view takes
            // column `i` as field `i`.
            unsafe impl ::xecs::TableRow for #name {
                type Ref<'a> = Ref<'a>;
                type Mut<'a> = Mut<'a>;
                type RowRef<'a> = RowRef<'a>;
                type RowMut<'a> = RowMut<'a>;

                #[doc(hidden)]
                const KEY: &'static ::xecs::TableKey = #key;

                #[allow(unused_variables)]
                unsafe fn view<'a>(data: &'a ::xecs::TableData, index: ::xecs::RowIndex<'a>) -> Ref<'a> {
                    Ref {
                        // SAFETY: column `i` stores field `i`.
                        #(#names: ::xecs::ColRef(unsafe { data.slice(#cols) }),)*
                        __xecs_index: index,
                    }
                }

                #[allow(unused_variables)]
                unsafe fn view_mut<'a>(data: &'a ::xecs::TableData, index: ::xecs::RowIndex<'a>) -> Mut<'a> {
                    Mut {
                        // SAFETY: column `i` stores field `i`, each column is
                        // viewed once, and the caller guarantees nothing else
                        // accesses them.
                        #(#names: ::xecs::ColMut(unsafe { data.slice_mut(#cols) }),)*
                        __xecs_index: index,
                    }
                }

                #[allow(unused_variables)]
                unsafe fn row<'a>(data: &'a ::xecs::TableData, row: u32) -> RowRef<'a> {
                    RowRef {
                        // SAFETY: column `i` stores field `i`, and `row` is a
                        // row of the table.
                        #(#names: unsafe { data.at(#cols, row) },)*
                        __xecs_row: ::core::marker::PhantomData,
                    }
                }

                #[allow(unused_variables)]
                unsafe fn row_mut<'a>(data: &'a ::xecs::TableData, row: u32) -> RowMut<'a> {
                    RowMut {
                        // SAFETY: column `i` stores field `i`, each field is
                        // reached once, and the caller guarantees nothing else
                        // accesses the row.
                        #(#names: unsafe { data.at_mut(#cols, row) },)*
                        __xecs_row: ::core::marker::PhantomData,
                    }
                }
            }
        };
    }
}

/// Views of a table storing whole rows in column 0.
fn rows(name: &Ident, key: &TokenStream) -> TokenStream {
    let index = index_methods();
    let methods = quote! {
        #index

        /// `id`'s row.
        #[inline]
        pub fn row(&self, id: ::xecs::Id) -> ::core::option::Option<&#name> {
            let r = self.find(id)? as usize;
            // SAFETY: `r` is a row of the table.
            ::core::option::Option::Some(unsafe { self.rows.get_unchecked(r) })
        }

        /// Every row with its id.
        #[inline]
        pub fn iter(&self) -> impl ::core::iter::Iterator<Item = (::xecs::Id, &#name)> + '_ {
            self.__xecs_index.ids().iter().copied().zip(self.rows.iter())
        }
    };

    quote! {
        const _: () = {
            /// The table, read-only: a slice of rows.
            #[derive(Clone, Copy)]
            pub struct Ref<'a> {
                pub rows: ::xecs::ColRef<'a, #name>,
                __xecs_index: ::xecs::RowIndex<'a>,
            }

            /// The table: a writable slice of rows.
            pub struct Mut<'a> {
                pub rows: ::xecs::ColMut<'a, #name>,
                __xecs_index: ::xecs::RowIndex<'a>,
            }

            impl Ref<'_> {
                #methods
            }

            impl Mut<'_> {
                #methods

                /// `id`'s row, writable.
                #[inline]
                pub fn row_mut(&mut self, id: ::xecs::Id) -> ::core::option::Option<&mut #name> {
                    let r = self.find(id)? as usize;
                    // SAFETY: `r` is a row of the table.
                    ::core::option::Option::Some(unsafe { self.rows.get_unchecked_mut(r) })
                }

                /// Every row with its id, writable.
                #[inline]
                pub fn iter_mut(&mut self) -> impl ::core::iter::Iterator<Item = (::xecs::Id, &mut #name)> + '_ {
                    self.__xecs_index.ids().iter().copied().zip(self.rows.iter_mut())
                }
            }

            // SAFETY: `KEY`'s definition lists every field in declaration
            // order at its offset with its layout, and every view takes
            // column 0 as whole rows.
            unsafe impl ::xecs::TableRow for #name {
                type Ref<'a> = Ref<'a>;
                type Mut<'a> = Mut<'a>;
                type RowRef<'a> = &'a #name;
                type RowMut<'a> = &'a mut #name;

                #[doc(hidden)]
                const KEY: &'static ::xecs::TableKey = #key;

                unsafe fn row<'a>(data: &'a ::xecs::TableData, row: u32) -> &'a #name {
                    // SAFETY: column 0 stores whole rows, and `row` is a row
                    // of the table.
                    unsafe { data.at(0, row) }
                }

                unsafe fn row_mut<'a>(data: &'a ::xecs::TableData, row: u32) -> &'a mut #name {
                    // SAFETY: column 0 stores whole rows, and the caller
                    // guarantees nothing else accesses the row.
                    unsafe { data.at_mut(0, row) }
                }

                unsafe fn view<'a>(data: &'a ::xecs::TableData, index: ::xecs::RowIndex<'a>) -> Ref<'a> {
                    Ref {
                        // SAFETY: column 0 stores whole rows.
                        rows: ::xecs::ColRef(unsafe { data.slice(0) }),
                        __xecs_index: index,
                    }
                }

                unsafe fn view_mut<'a>(data: &'a ::xecs::TableData, index: ::xecs::RowIndex<'a>) -> Mut<'a> {
                    Mut {
                        // SAFETY: column 0 stores whole rows, and the caller
                        // guarantees nothing else accesses it.
                        rows: ::xecs::ColMut(unsafe { data.slice_mut(0) }),
                        __xecs_index: index,
                    }
                }
            }
        };
    }
}
