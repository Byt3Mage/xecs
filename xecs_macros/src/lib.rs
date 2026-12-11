use proc_macro::TokenStream;
use syn::{DeriveInput, parse_macro_input};

mod native;

/// Implements `xecs::Native` for a struct, or for an enum with
/// `#[repr(uN)]` or `#[repr(C, uN)]`. Every field must be `Native`, or name
/// a describer of its type with `#[native(with = Describer)]`.
///
/// Deriving asserts that any field values that are individually valid form
/// a valid value: the type has no invariants of its own.
#[proc_macro_derive(Native, attributes(native))]
pub fn derive_native(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    native::derive(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
