use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote};
use syn::{
    Data, DataEnum, DataStruct, DeriveInput, Error, Expr, Ident, Index, Meta, Result, Token, Type,
    WhereClause, punctuated::Punctuated, spanned::Spanned,
};

/// Expands `#[derive(Native)]` for a struct, or for an enum with a primitive
/// representation, registering the type under `#[native(path = a::b::C)]`
/// when given.
pub fn derive(input: &DeriveInput) -> Result<TokenStream> {
    let native = match &input.data {
        Data::Struct(data) => derive_struct(input, data)?,
        Data::Enum(data) => derive_enum(input, data)?,
        Data::Union(_) => {
            return Err(Error::new(
                input.span(),
                "xecs: `Native` cannot be derived for unions",
            ));
        }
    };
    let key = match type_path(input)? {
        Some(path) => register(input, &path)?,
        None => quote!(),
    };
    Ok(quote!(#native #key))
}

/// The path named by `#[native(path = a::b::C)]` on the type, if any.
fn type_path(input: &DeriveInput) -> Result<Option<syn::Path>> {
    let mut path = None;
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("native")) {
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident("path") {
                return Err(meta.error("xecs: expected `path = name::space::Name`"));
            }
            if path.is_some() {
                return Err(meta.error("xecs: `path` is given more than once"));
            }
            path = Some(meta.value()?.parse()?);
            Ok(())
        })?;
    }
    Ok(path)
}

/// Registers the type in `TYPE_KEYS` under `path`.
fn register(input: &DeriveInput, path: &syn::Path) -> Result<TokenStream> {
    if !input.generics.params.is_empty() {
        return Err(Error::new(
            input.generics.span(),
            "xecs: a type registered under a path cannot be generic",
        ));
    }
    if path.leading_colon.is_some() || path.segments.iter().any(|s| !s.arguments.is_none()) {
        return Err(Error::new(
            path.span(),
            "xecs: expected a path such as `name::space::Name`",
        ));
    }

    let name = &input.ident;
    let path = path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::");
    Ok(quote! {
        const _: () = {
            static KEY: ::xecs::TypeKey =
                ::xecs::TypeKey::new(#path, <#name as ::xecs::Native>::SHAPE);
            #[::xecs::__linkme::distributed_slice(::xecs::TYPE_KEYS)]
            #[linkme(crate = ::xecs::__linkme)]
            static ENTRY: &'static ::xecs::TypeKey = &KEY;
        };
    })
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
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let mut bounds = Bounds::new(&input.generics);

    let fields = data
        .fields
        .iter()
        .enumerate()
        .map(|(i, field)| {
            let label = field_label(field, i);
            let member = field_member(field, i);
            let attrs = field_attrs(field)?;
            let shape = bounds.field_shape(field, attrs.with.as_ref());
            Ok(shape_field(
                &label,
                quote!(::core::mem::offset_of!(Self, #member)),
                shape,
                &attrs.aliases,
            ))
        })
        .collect::<Result<Vec<_>>>()?;

    let Bounds {
        where_clause,
        checks,
        ..
    } = bounds;
    Ok(quote! {
        #(#checks)*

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
    let mut bounds = Bounds::new(generics);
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
                let attrs = field_attrs(field)?;
                let shape = bounds.field_shape(field, attrs.with.as_ref());
                let offset = if repr.c {
                    quote! {
                        ::core::mem::offset_of!(__XecsMirror #ty_generics, payload)
                            + ::core::mem::offset_of!(#mirror #ty_generics, #index)
                    }
                } else {
                    quote!(::core::mem::offset_of!(#mirror #ty_generics, #index))
                };
                Ok(shape_field(
                    &label,
                    quote!((#offset)),
                    shape,
                    &attrs.aliases,
                ))
            })
            .collect::<Result<Vec<_>>>()?;

        let label = variant.ident.to_string();
        let shape_variant = quote!(::xecs::shape::Variant::new(#label, #value, &[#(#fields),*]));
        variants.push(with_aliases(shape_variant, &variant_aliases(variant)?));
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

    let Bounds {
        where_clause: impl_where,
        checks,
        ..
    } = bounds;
    Ok(quote! {
        #(#checks)*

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

/// Where a derive's fields get their shapes from, and what proves them.
struct Bounds {
    /// Whether the type is generic. A generic type's fields are proved by
    /// bounds on the impl; a concrete type's by checks beside it, since a
    /// bound on a concrete impl that names a projection of itself, as a field
    /// of type `<D as DataType>::Data` does, cannot be evaluated.
    generic: bool,
    where_clause: WhereClause,
    checks: Vec<TokenStream>,
}

impl Bounds {
    fn new(generics: &syn::Generics) -> Self {
        Self {
            generic: !generics.params.is_empty(),
            where_clause: generics
                .where_clause
                .clone()
                .unwrap_or_else(|| syn::parse_quote!(where)),
            checks: Vec::new(),
        }
    }

    /// The shape of `field`'s type: from the data type `with` named by
    /// `#[native(with = D)]` when given, otherwise from the type's own
    /// `Native` impl.
    fn field_shape(&mut self, field: &syn::Field, with: Option<&Type>) -> TokenStream {
        let ty = &field.ty;
        match with {
            Some(with) => {
                if self.generic {
                    self.where_clause
                        .predicates
                        .push(syn::parse_quote!(#with: ::xecs::DataType<Data = #ty>));
                } else {
                    self.checks.push(quote! {
                        const _: fn() = || {
                            fn same<D: ::xecs::DataType<Data = T>, T>() {}
                            same::<#with, #ty>();
                        };
                    });
                }
                quote!(<#with as ::xecs::DataType>::SHAPE)
            }
            None => {
                if self.generic {
                    self.where_clause
                        .predicates
                        .push(syn::parse_quote!(#ty: ::xecs::Native));
                }
                quote!(<#ty as ::xecs::Native>::SHAPE)
            }
        }
    }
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

/// What `#[native(...)]` says of a field.
struct FieldAttrs {
    /// The data type named by `with = D`, if any.
    with: Option<Type>,
    /// The former names given by `alias = name`, in order.
    aliases: Vec<String>,
}

fn field_attrs(field: &syn::Field) -> Result<FieldAttrs> {
    let mut attrs = FieldAttrs {
        with: None,
        aliases: Vec::new(),
    };
    for attr in field.attrs.iter().filter(|a| a.path().is_ident("native")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("with") {
                if attrs.with.is_some() {
                    return Err(meta.error("xecs: `with` is given more than once"));
                }
                attrs.with = Some(meta.value()?.parse()?);
                Ok(())
            } else if meta.path.is_ident("alias") {
                let alias: Ident = meta.value()?.parse()?;
                attrs.aliases.push(alias.to_string());
                Ok(())
            } else {
                Err(meta.error("xecs: expected `with = DataType` or `alias = name`"))
            }
        })?;
    }
    Ok(attrs)
}

/// The former names given by `#[native(alias = name)]` on `variant`, in
/// order.
fn variant_aliases(variant: &syn::Variant) -> Result<Vec<String>> {
    let mut aliases = Vec::new();
    for attr in variant.attrs.iter().filter(|a| a.path().is_ident("native")) {
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident("alias") {
                return Err(meta.error("xecs: expected `alias = name`"));
            }
            let alias: Ident = meta.value()?.parse()?;
            aliases.push(alias.to_string());
            Ok(())
        })?;
    }
    Ok(aliases)
}

/// A `shape::Field` named `label` at `offset`, with `shape` and `aliases`.
fn shape_field(
    label: &str,
    offset: TokenStream,
    shape: TokenStream,
    aliases: &[String],
) -> TokenStream {
    with_aliases(
        quote!(::xecs::shape::Field::new(#label, #offset, #shape)),
        aliases,
    )
}

/// `item`, a `shape::Field` or `shape::Variant`, also answering to
/// `aliases`.
fn with_aliases(item: TokenStream, aliases: &[String]) -> TokenStream {
    if aliases.is_empty() {
        item
    } else {
        quote!(#item.with_aliases(&[#(#aliases),*]))
    }
}

/// The parts of a type's `#[repr(...)]` attributes that decide its layout.
struct Repr {
    c: bool,
    packed: bool,
    /// The unsigned integer type named, if any.
    int: Option<String>,
}

fn repr(input: &DeriveInput) -> Result<Repr> {
    let mut repr = Repr {
        c: false,
        packed: false,
        int: None,
    };
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("repr")) {
        let items = attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?;
        for item in &items {
            let path = item.path();
            if path.is_ident("C") {
                repr.c = true;
            } else if path.is_ident("packed") {
                repr.packed = true;
            } else if let Some(int) = ["u8", "u16", "u32", "u64"]
                .into_iter()
                .find(|t| path.is_ident(t))
            {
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
