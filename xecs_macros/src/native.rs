use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote};
use syn::{
    Data, DataEnum, DataStruct, DeriveInput, Error, Expr, Ident, Index, Meta, Result, Token, Type, WhereClause,
    punctuated::Punctuated, spanned::Spanned,
};

/// Expands `#[derive(Native)]` for a struct, or for an enum with a primitive
/// representation.
pub fn derive(input: &DeriveInput) -> Result<TokenStream> {
    match &input.data {
        Data::Struct(data) => derive_struct(input, data),
        Data::Enum(data) => derive_enum(input, data),
        Data::Union(_) => Err(Error::new(input.span(), "xecs: `Native` cannot be derived for unions")),
    }
}

/// One shape field per Rust field, at the offset `offset_of!` reports.
fn derive_struct(input: &DeriveInput, data: &DataStruct) -> Result<TokenStream> {
    if repr(input)?.packed {
        return Err(Error::new(
            input.span(),
            "xecs: `Native` cannot be derived for packed structs",
        ));
    }

    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let mut where_clause = where_clause.cloned().unwrap_or_else(|| syn::parse_quote!(where));

    let fields = data
        .fields
        .iter()
        .enumerate()
        .map(|(i, field)| {
            let label = field_label(field, i);
            let member = field_member(field, i);
            let shape = field_shape(field, &mut where_clause)?;
            Ok(quote! {
                ::xecs::shape::Field::new(#label, ::core::mem::offset_of!(Self, #member), #shape)
            })
        })
        .collect::<Result<Vec<_>>>()?;

    Ok(quote! {
        // SAFETY: every field is listed at the offset `offset_of!` reports,
        // with its own shape, so uncovered bytes are padding. The struct's
        // validity is its fields' validity.
        unsafe impl #impl_generics ::xecs::Native for #name #ty_generics #where_clause {
            const SHAPE: &'static ::xecs::Shape = &::xecs::Shape::structure(
                ::core::mem::size_of::<Self>(),
                ::core::mem::align_of::<Self>(),
                &[#(#fields),*],
            );
        }
    })
}

/// A union shape whose field offsets are read from `repr(C)` mirror types
/// laid out as Rust defines the enum's representation:
///
/// - `repr(C, uN)`: a struct of the tag followed by a union of one struct
///   of fields per variant.
/// - `repr(uN)`: a union of one struct per variant, each starting with the
///   tag.
fn derive_enum(input: &DeriveInput, data: &DataEnum) -> Result<TokenStream> {
    let repr = repr(input)?;
    let Some(int) = repr.int else {
        return Err(Error::new(
            input.span(),
            "xecs: `Native` enums need `#[repr(u8)]`, `#[repr(u16)]`, `#[repr(u32)]` or `#[repr(u64)]`, optionally with `C`",
        ));
    };
    if data.variants.is_empty() {
        return Err(Error::new(
            input.span(),
            "xecs: `Native` cannot be derived for enums without variants",
        ));
    }

    let name = &input.ident;
    let generics = &input.generics;
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let mut impl_where = where_clause.cloned().unwrap_or_else(|| syn::parse_quote!(where));
    let phantom = quote!(::core::marker::PhantomData<fn() -> #name #ty_generics>);
    let tag = format_ident!("{}", int.to_uppercase());
    let int = Ident::new(&int, Span::call_site());

    // With `repr(uN)` alone, each variant's struct starts with the tag.
    let lead = if repr.c { quote!() } else { quote!(#int,) };
    let first = if repr.c { 0 } else { 1 };

    let mut mirrors = Vec::with_capacity(data.variants.len());
    let mut arms = Vec::with_capacity(data.variants.len());
    let mut variants = Vec::with_capacity(data.variants.len());
    let mut base: Option<&Expr> = None;
    let mut step = 0u64;

    for (v, variant) in data.variants.iter().enumerate() {
        if let Some((_, expr)) = &variant.discriminant {
            base = Some(expr);
            step = 0;
        }
        let value = match base {
            Some(expr) => quote!((((#expr) as u64) + #step)),
            None => quote!(#step),
        };
        step += 1;

        let mirror = format_ident!("__XecsVariant{}", v);
        let arm = format_ident!("v{}", v);
        let types = variant.fields.iter().map(|f| &f.ty);
        mirrors.push(quote! {
            #[repr(C)]
            #[allow(non_camel_case_types, dead_code)]
            struct #mirror #generics (#lead #(#types,)* #phantom) #where_clause;
        });
        arms.push(quote!(#arm: ::core::mem::ManuallyDrop<#mirror #ty_generics>));

        let fields = variant
            .fields
            .iter()
            .enumerate()
            .map(|(i, field)| {
                let label = field_label(field, i);
                let index = Index::from(first + i);
                let shape = field_shape(field, &mut impl_where)?;
                let offset = if repr.c {
                    quote! {
                        ::core::mem::offset_of!(__XecsMirror #ty_generics, payload)
                            + ::core::mem::offset_of!(#mirror #ty_generics, #index)
                    }
                } else {
                    quote!(::core::mem::offset_of!(#mirror #ty_generics, #index))
                };
                Ok(quote!(::xecs::shape::Field::new(#label, (#offset), #shape)))
            })
            .collect::<Result<Vec<_>>>()?;

        let label = variant.ident.to_string();
        variants.push(quote!(::xecs::shape::Variant::new(#label, #value, &[#(#fields),*])));
    }

    let layout = if repr.c {
        quote! {
            #[repr(C)]
            #[allow(dead_code)]
            union __XecsPayload #generics #where_clause { #(#arms),* }

            #[repr(C)]
            #[allow(dead_code)]
            struct __XecsMirror #generics #where_clause {
                tag: #int,
                payload: __XecsPayload #ty_generics,
            }
        }
    } else {
        quote! {
            #[repr(C)]
            #[allow(dead_code)]
            union __XecsMirror #generics #where_clause { #(#arms),* }
        }
    };

    Ok(quote! {
        const _: () = {
            #(#mirrors)*
            #layout

            // SAFETY: field offsets come from mirror types with the layout
            // Rust defines for this representation, and `expect_layout`
            // checks that the enum matches its mirror. The enum's validity is a
            // declared tag plus that variant's fields' validity.
            unsafe impl #impl_generics ::xecs::Native for #name #ty_generics #impl_where {
                const SHAPE: &'static ::xecs::Shape = &::xecs::Shape::union(
                    ::core::mem::size_of::<Self>(),
                    ::core::mem::align_of::<Self>(),
                    ::xecs::shape::Tag::#tag,
                    &[#(#variants),*],
                )
                .expect_layout(::core::alloc::Layout::new::<__XecsMirror #ty_generics>());
            }
        };
    })
}

/// The shape of `field`'s type: from `#[native(with = D)]` when given,
/// otherwise from the type's own `Native` impl. Adds the bound that makes
/// it available to `where_clause`.
fn field_shape(field: &syn::Field, where_clause: &mut WhereClause) -> Result<TokenStream> {
    let ty = &field.ty;
    Ok(match describer(field)? {
        Some(with) => {
            where_clause
                .predicates
                .push(syn::parse_quote!(#with: ::xecs::shape::Describes<Target = #ty>));
            quote!(<#with as ::xecs::shape::Describes>::SHAPE)
        }
        None => {
            where_clause.predicates.push(syn::parse_quote!(#ty: ::xecs::Native));
            quote!(<#ty as ::xecs::Native>::SHAPE)
        }
    })
}

/// The field's name, or its index for tuple fields.
fn field_label(field: &syn::Field, index: usize) -> String {
    match &field.ident {
        Some(ident) => ident.to_string(),
        None => index.to_string(),
    }
}

/// The field as a member expression for `offset_of!`.
fn field_member(field: &syn::Field, index: usize) -> TokenStream {
    match &field.ident {
        Some(ident) => quote!(#ident),
        None => {
            let index = Index::from(index);
            quote!(#index)
        }
    }
}

/// The describer named by `#[native(with = D)]` on `field`, if any.
fn describer(field: &syn::Field) -> Result<Option<Type>> {
    let mut with = None;
    for attr in field.attrs.iter().filter(|a| a.path().is_ident("native")) {
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident("with") {
                return Err(meta.error("xecs: expected `with = Describer`"));
            }
            if with.is_some() {
                return Err(meta.error("xecs: `with` is given more than once"));
            }
            with = Some(meta.value()?.parse()?);
            Ok(())
        })?;
    }
    Ok(with)
}

/// The parts of a type's `#[repr(...)]` attributes that decide its layout.
struct Repr {
    c: bool,
    packed: bool,
    /// The unsigned integer type named, if any.
    int: Option<String>,
}

fn repr(input: &DeriveInput) -> Result<Repr> {
    let mut repr = Repr { c: false, packed: false, int: None };
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("repr")) {
        let items = attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?;
        for item in &items {
            let path = item.path();
            if path.is_ident("C") {
                repr.c = true;
            } else if path.is_ident("packed") {
                repr.packed = true;
            } else if let Some(int) = ["u8", "u16", "u32", "u64"].into_iter().find(|t| path.is_ident(t)) {
                repr.int = Some(int.to_string());
            } else if ["i8", "i16", "i32", "i64", "i128", "u128", "isize", "usize"]
                .into_iter()
                .any(|t| path.is_ident(t))
            {
                return Err(Error::new(
                    item.span(),
                    "xecs: `Native` enums need an unsigned tag of 8 to 64 bits",
                ));
            }
        }
    }
    Ok(repr)
}
