use proc_macro2::TokenStream;
use quote::quote;
use syn::Member;

use super::{Binding, Header};

/// A binding's handle, the checks that each field has its declared data
/// type's `Data`, the handle's `DataType` impl, and its registration in
/// `TYPE_KEYS`.
pub fn expand(binding: &Binding, path: &TokenStream) -> TokenStream {
    let Header {
        attrs, vis, name, ..
    } = &binding.header;
    let target = &binding.target;
    let members: Vec<&Member> = binding.fields.iter().map(|f| &f.member).collect();
    let types: Vec<_> = binding.fields.iter().map(|f| &f.ty).collect();
    let fields = binding.fields.iter().map(|field| {
        let member = &field.member;
        let ty = &field.ty;
        let label = match member {
            Member::Named(ident) => ident.to_string(),
            Member::Unnamed(index) => index.index.to_string(),
        };
        let aliases = field.aliases.iter().map(|a| a.to_string());
        quote! {
            ::xecs::shape::Field::new(
                #label,
                ::core::mem::offset_of!(#target, #member),
                <#ty as ::xecs::DataType>::SHAPE,
            )
            .with_aliases(&[#(#aliases),*])
        }
    });

    quote! {
        #(#attrs)*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        #vis struct #name;

        const _: () = {
            #[allow(dead_code, unused_variables)]
            fn fields_have_declared_types(value: &#target) {
                #(let _: &<#types as ::xecs::DataType>::Data = &value.#members;)*
            }
        };

        // SAFETY: each field is listed at the offset `offset_of!` reports,
        // with the shape of a data type whose `Data` is the field's type, and
        // `exact_structure` checks that the fields cover every byte, so there
        // is no unlisted data.
        unsafe impl ::xecs::DataType for #name {
            type Data = #target;
            const SHAPE: &'static ::xecs::Shape = &::xecs::Shape::exact_structure(
                ::core::mem::size_of::<#target>(),
                ::core::mem::align_of::<#target>(),
                &[#(#fields),*],
            );
        }

        const _: () = {
            static KEY: ::xecs::TypeKey =
                ::xecs::TypeKey::new(#path, <#name as ::xecs::DataType>::SHAPE);
            #[::xecs::__linkme::distributed_slice(::xecs::TYPE_KEYS)]
            #[linkme(crate = ::xecs::__linkme)]
            static ENTRY: &'static ::xecs::TypeKey = &KEY;
        };
    }
}
