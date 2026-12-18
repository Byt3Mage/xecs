use proc_macro2::TokenStream;
use quote::quote;

use super::{
    Component, ComponentData, Header, TableField, alias_list, default_value, item_impl,
    removable_impl, unit_native,
};

/// A component's struct, its `Native` and `Tag` impls when it is a tag, and
/// its `Component` impl.
pub fn expand(component: &Component, path: &TokenStream) -> TokenStream {
    let Header {
        attrs, vis, name, ..
    } = &component.header;
    let (item, data) = match &component.data {
        ComponentData::Tag => {
            let native = unit_native(name);
            let item = quote! {
                #(#attrs)*
                #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
                #vis struct #name;

                #native

                impl ::xecs::Tag for #name {
                    const VALUE: Self = #name;
                }
            };
            (item, quote!(#name))
        }
        ComponentData::Type(ty) => {
            let item = quote! {
                #(#attrs)*
                #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
                #vis struct #name;
            };
            (item, quote!(#ty))
        }
        ComponentData::Fields(fields) => {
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
            let item = quote! {
                #(#attrs)*
                #[derive(Clone, Copy, ::xecs::Native)]
                #vis struct #name {
                    #(#fields)*
                }
            };
            (item, quote!(#name))
        }
    };

    let bare = match &component.data {
        ComponentData::Tag => Some(quote!(<Self as ::xecs::Tag>::VALUE)),
        _ if component.header.default => Some(quote!(
            <<Self as ::xecs::Component>::Data as ::core::default::Default>::default()
        )),
        _ => None,
    };
    let as_item = item_impl(name, quote!(<Self as ::xecs::Component>::Data), true, bare);
    let removable = removable_impl(
        name,
        quote! {
            db.remove::<Self>(id)
                .expect("a blueprint's record is live when it is written");
        },
    );
    let aliases = alias_list(&component.header);
    let default = default_value(&component.header, quote!(<#data as ::xecs::DataType>::Data));
    quote! {
        #item

        // SAFETY: `KEY` is built by `ComponentKey::new::<D>` for the data type
        // `D` whose `Data` is `Self::Data`.
        unsafe impl ::xecs::Component for #name {
            type Data = <#data as ::xecs::DataType>::Data;
            #[doc(hidden)]
            const KEY: &'static ::xecs::ComponentKey = {
                static SLOT: ::xecs::KeySlot = ::xecs::KeySlot::new();
                static KEY: ::xecs::ComponentKey = ::xecs::ComponentKey::new::<#data>(
                    &SLOT,
                    #path,
                    #aliases,
                    #default,
                );
                #[::xecs::__linkme::distributed_slice(::xecs::COMPONENT_KEYS)]
                #[linkme(crate = ::xecs::__linkme)]
                static ENTRY: &'static ::xecs::ComponentKey = &KEY;
                &KEY
            };
        }

        #as_item
        #removable
    }
}
