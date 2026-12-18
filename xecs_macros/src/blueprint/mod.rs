//! Expanding `blueprint!`. Each error fails compilation at the tokens at
//! fault:
//!
//! A spread names a template of the same blueprint:
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { a { ..nope } }
//! ```
//!
//! `use` has no other sources to bring templates in from:
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { use other::*; a { Hostile } }
//! ```
//!
//! A name in `Records` is indexed 0 to N - 1, without gaps:
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { for i in 1..3 { n[i] { Hostile } } }
//! ```
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { n { Hostile } n[0] { Hostile } }
//! ```
//!
//! A value is written for a component or a table, not a relation:
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { a { Likes: 1 } }
//! ```
//!
//! A component named without a value is a tag or has a default:
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { a { Health } }
//! ```
//!
//! Text fits its `Str`:
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { a { Name: "toolong" } }
//! ```
//!
//! A record holds a component once, however its paths are written:
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { a { Hostile, self::Hostile } }
//! ```
//!
//! The only attributes are doc comments:
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { #[inline] a { Hostile } }
//! ```
//!
//! A struct inside another value is written with its type's path:
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { a { Pos: { x: [{ y: 1 }], y: 2.0 } } }
//! ```
//!
//! A template beside records is not named `insert`:
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { template insert { Hostile } a { Hostile } }
//! ```
//!
//! A hole shows a constant, a loop variable, or a parameter, formatted as its type allows:
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { a { Name: "{b}" } b { Hostile } }
//! ```
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { a { Name: "{1.5:x}" } }
//! ```
//!
//! A value has its component's type:
//!
//! ```compile_fail
//! use xecs::{Str, blueprint, schema};
//! schema! {
//!     namespace doc;
//!     pub component Name: Str<4>;
//!     pub component Health: u32;
//!     pub component Hostile;
//!     pub component Pos { x: f32, y: f32 }
//!     pub relation Likes {}
//! }
//! blueprint! { a { Health: 75.0 } }
//! ```

mod emit;
mod tokens;

use proc_macro2::TokenStream;
use syn::{Error, Result};

use tokens::Text;

/// Expands `blueprint!`: compiles the input's text and emits its items.
pub fn expand(input: TokenStream) -> Result<TokenStream> {
    let text = Text::new(input)?;
    let source = xecs_blueprint::Source {
        name: "blueprint",
        module: "",
        text: &text.text,
    };
    let program = xecs_blueprint::compile(source, &[])
        .map_err(|e| Error::new(text.span_at(e.span.start), e.message))?;
    if let Some(u) = program.uses.first() {
        return Err(Error::new(
            text.span_at(u.span.start),
            "`blueprint!` has no other sources to bring templates in from; `use` belongs in \
             files read by `include_blueprint!`",
        ));
    }
    emit::items(&program, &text)
}
