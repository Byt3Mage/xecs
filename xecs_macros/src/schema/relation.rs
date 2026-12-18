use proc_macro2::TokenStream;
use quote::quote;

use super::{
    Arity, Cycles, Header, OnDelete, Relation, alias_list, default_value, removable_impl,
    unit_native,
};

/// A relation's struct, its `Native`, `Component`, and `Relation` impls, and
/// its `RowStore` impl when it has many targets per source.
pub fn expand(relation: &Relation, path: &TokenStream) -> TokenStream {
    let Header {
        attrs, vis, name, ..
    } = &relation.header;
    let native = unit_native(name);
    let payload = match &relation.payload {
        Some(ty) => quote!(#ty),
        None => quote!(#name),
    };
    let edge = match relation.targets {
        Arity::One => quote!(::xecs::EdgeOf<#payload>),
        Arity::Many => quote!(#name),
    };
    let targets = arity(relation.targets);
    let sources = arity(relation.sources);
    let cycles = match relation.cycles {
        Cycles::Allowed => quote!(Allowed),
        Cycles::Forbidden => quote!(Forbidden),
    };
    let on_target_delete = match relation.on_target_delete {
        OnDelete::Remove => quote!(Remove),
        OnDelete::Delete => quote!(Delete),
    };
    let symmetric = relation.symmetric;
    let hierarchy = relation.hierarchy;
    let aliases = alias_list(&relation.header);
    let default = default_value(
        &relation.header,
        quote!(<#name as ::xecs::Relation>::Payload),
    );
    let rows = match relation.targets {
        Arity::One => quote!(),
        Arity::Many => row_store(relation),
    };
    let removable = removable_impl(
        name,
        quote! {
            db.unrelate_all::<Self>(id)
                .expect("a blueprint's record is live when it is written");
        },
    );

    quote! {
        #(#attrs)*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        #vis struct #name;

        #native

        // SAFETY: `KEY` is built by `ComponentKey::edges::<D>` for the data
        // type `D` whose `Data` is `Self::Data`.
        unsafe impl ::xecs::Component for #name {
            type Data = <#edge as ::xecs::DataType>::Data;
            #[doc(hidden)]
            const KEY: &'static ::xecs::ComponentKey = {
                static SLOT: ::xecs::KeySlot = ::xecs::KeySlot::new();
                static KEY: ::xecs::ComponentKey = ::xecs::ComponentKey::edges::<#edge>(
                    &SLOT,
                    #path,
                    #aliases,
                    <#name as ::xecs::Relation>::DEF,
                );
                #[::xecs::__linkme::distributed_slice(::xecs::COMPONENT_KEYS)]
                #[linkme(crate = ::xecs::__linkme)]
                static ENTRY: &'static ::xecs::ComponentKey = &KEY;
                &KEY
            };
        }

        // SAFETY: `DEF` has the layout of `Payload` as its payload's, and
        // `RELATION` is in `RELATION_KEYS`, with `DEF` as its definition and
        // `Self::KEY` as its component. `Data` follows the number of targets
        // per source.
        unsafe impl ::xecs::Relation for #name {
            type Payload = <#payload as ::xecs::DataType>::Data;

            const DEF: ::xecs::RelationDef = ::xecs::RelationDef {
                desc: ::xecs::RelationDesc {
                    targets: ::xecs::Arity::#targets,
                    sources: ::xecs::Arity::#sources,
                    cycles: ::xecs::Cycles::#cycles,
                    on_target_delete: ::xecs::OnDelete::#on_target_delete,
                    symmetric: #symmetric,
                    hierarchy: #hierarchy,
                },
                payload: ::core::alloc::Layout::new::<<#name as ::xecs::Relation>::Payload>(),
            };

            #[doc(hidden)]
            const RELATION: &'static ::xecs::RelationKey = {
                static SLOT: ::xecs::KeySlot = ::xecs::KeySlot::new();
                static KEY: ::xecs::RelationKey = ::xecs::RelationKey::new(
                    &SLOT,
                    #path,
                    #aliases,
                    <#name as ::xecs::Relation>::DEF,
                    <#payload as ::xecs::DataType>::SHAPE,
                    #default,
                    <#name as ::xecs::Component>::KEY,
                );
                #[::xecs::__linkme::distributed_slice(::xecs::RELATION_KEYS)]
                #[linkme(crate = ::xecs::__linkme)]
                static ENTRY: &'static ::xecs::RelationKey = &KEY;
                &KEY
            };
        }

        #rows
        #removable
    }
}

fn arity(arity: Arity) -> TokenStream {
    match arity {
        Arity::One => quote!(One),
        Arity::Many => quote!(Many),
    }
}

/// The `RowStore` impl of a relation with many targets per source, whose
/// rows are its forward lists. A symmetric relation's rows are read-only.
fn row_store(relation: &Relation) -> TokenStream {
    let name = &relation.header.name;
    let read_only = relation.symmetric;
    quote! {
        // SAFETY: each row of the relation's forward lists is a source with
        // edges, which holds the relation's tag, and its records are
        // `Edge<Payload>`s. `get` and `get_mut` reach only that source's
        // edges, which the relation's target covers.
        unsafe impl ::xecs::RowStore for #name {
            type Row<'a> = &'a [::xecs::Edge<<#name as ::xecs::Relation>::Payload>];
            type RowMut<'a> = ::xecs::EdgesMut<'a, <#name as ::xecs::Relation>::Payload>;
            #[doc(hidden)]
            type Store = ::xecs::ListStore;
            #[doc(hidden)]
            type Slot = u32;
            #[doc(hidden)]
            type Filter = ::xecs::With<#name>;

            #[doc(hidden)]
            const TARGET: ::xecs::Target =
                ::xecs::Target::RelationRows(<#name as ::xecs::Relation>::RELATION);

            #[doc(hidden)]
            const READ_ONLY: bool = #read_only;

            #[inline(always)]
            fn store(db: &::xecs::Database) -> ::xecs::ListStore {
                ::xecs::ListStore::of::<#name>(db)
            }

            #[inline(always)]
            fn written(db: &::xecs::Database) -> u64 {
                ::xecs::ListStore::written::<#name>(db)
            }

            #[inline(always)]
            fn stamp(db: &::xecs::Database) {
                ::xecs::ListStore::stamp::<#name>(db)
            }

            #[inline(always)]
            unsafe fn find(store: ::xecs::ListStore, id: ::xecs::Id) -> ::core::option::Option<u32> {
                // SAFETY: forwarded from the caller.
                unsafe { store.find(id) }
            }

            #[inline(always)]
            unsafe fn get<'a>(store: ::xecs::ListStore, slot: u32) -> Self::Row<'a> {
                // SAFETY: forwarded from the caller; the records are this
                // relation's edges.
                unsafe { store.edges(slot) }
            }

            #[inline(always)]
            unsafe fn get_mut<'a>(store: ::xecs::ListStore, slot: u32) -> Self::RowMut<'a> {
                // SAFETY: forwarded from the caller; the records are this
                // relation's edges.
                unsafe { store.edges_mut(slot) }
            }

            #[inline(always)]
            unsafe fn for_each(store: ::xecs::ListStore, f: impl FnMut(::xecs::Id, u32)) {
                // SAFETY: forwarded from the caller.
                unsafe { store.for_each(f) }
            }
        }
    }
}
