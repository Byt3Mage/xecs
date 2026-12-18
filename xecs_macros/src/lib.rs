use proc_macro::TokenStream;
use syn::{DeriveInput, parse_macro_input};

mod blueprint;
mod native;
mod schema;

/// Implements `xecs::Native` for a struct, or for an enum with
/// `#[repr(uN)]` or `#[repr(C, uN)]`. Every field must be `Native`, or name
/// the data type standing for its type with `#[native(with = DataType)]`,
/// such as a handle bound by a `type` item in `schema!`.
///
/// `#[native(register)]` on the type registers it under its Rust path, the
/// module it is declared in followed by its name, so other items can refer
/// to it by name. A registered type cannot be generic.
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

/// Declares components, tables, relations, and bindings of foreign types:
///
/// ```
/// use xecs::{Id, schema};
///
/// schema! {
///     pub type Vec3 = glam::Vec3 { x: f32, y: f32, z: f32 };
///
///     pub component Discontinued;
///     pub component Price: f32;
///     pub component Extent: Vec3;
///     pub component Label { code: u32, #[alias(shade)] tint: u8 }
///
///     pub table Reservation { quantity: u32, holder: Id }
///     #[rows]
///     pub table Placement { at: Vec3, shelf: u16 }
///     pub table Audited;
///
///     pub relation ReportsTo { targets: one, cycles: forbidden }
///     pub relation Supplies { payload: f32 }
///     pub relation PartOf { targets: one, on_target_delete: delete }
///     pub relation Friends { symmetric: many, payload: f32 }
///     pub relation StoredIn { hierarchy }
/// }
///
/// fn main() {
///     let _ = xecs::Database::new();
/// }
/// ```
///
/// A block holds items of any kind in any order. An item's name is its
/// Rust path: the module the block is declared in, followed by its
/// identifier, such as `my_game::stock::Price`. Code and blueprints name it
/// through Rust's paths and `use` declarations, and the catalog finds it at
/// run time by the same path. Moving an item to another module renames it;
/// `#[alias(my_game::old::Price)]` keeps its former name.
/// Components, tables, relations, and types share one name tree: no two of
/// them have the same name, and no name is both an item and a namespace.
///
/// Attributes on an item other than those described here, such as doc
/// comments and derives, apply to the struct it declares.
///
/// # Components
///
/// A component is declared in one of three forms:
///
/// - `component Name;`, a tag: a unit struct that is its own value.
/// - `component Name: DataType;`, a unit struct whose data is a value of the
///   data type.
/// - `component Name { field: DataType, ... }`, a struct with these fields
///   that is its own data, so `insert!(db, { Name { field: value } })` needs
///   no separate data type. It derives `Clone`, `Copy`, and `Native` and is
///   not registered under a path of its own, and like any `Native` type it
///   can be another item's data type. It has at least one field.
///   `#[alias(old_name)]` on a field keeps a former field name matching it
///   when data saved under an older shape is loaded, and doc comments on a
///   field document it.
///
/// Tags and components with a data type also derive `Debug`, `Default`,
/// `PartialEq`, `Eq`, and `Hash`.
///
/// # Bindings
///
///
/// A `type` item binds a Rust type that cannot implement `Native`, such as a
/// type from another crate, to a data type. It declares a local handle, such
/// as `Vec3` above, that stands for the Rust type wherever a data type is
/// named. The handle is its own unit struct, not an alias:
/// `<Vec3 as DataType>::Data` is `glam::Vec3`.
///
/// Every field must be listed with the data type standing for its Rust type,
/// and together the fields must cover every byte of the type. Tuple fields
/// are listed by index, as in `type Pair = foreign::Pair { 0: u32, 1: u32 };`.
/// `#[alias(old_name)]` on a field keeps a former field name matching it
/// when data saved under an older shape is loaded.
///
/// # Data types
///
/// Wherever an item names a type, it names a data type: a `Native` type, or
/// a handle bound by a `type` item.
///
/// # Tables
///
/// A table declares its row type: a structure with one field per declared
/// field, none zero-sized. A table without fields records only which ids it
/// holds. `#[alias(old_name)]` on a field keeps a former field name matching
/// it when data saved under an older row is loaded, and doc comments on a
/// field document the row's field.
///
/// The table's view, `TableRow::Ref` or `TableRow::Mut`, has `len`,
/// `is_empty`, `ids`, the id of each row, and `find(id)`, the row of `id`.
/// The rest depends on the layout:
///
/// - By default, each field is stored in its own column. The view has a
///   field per column, indexed by row, a method per field, such as
///   `quantity(id)`, and `row(id)` and `iter()`, which copy rows out. A field
///   cannot share a name with a method of the view.
/// - With `#[rows]`, whole rows are stored in one column. The view's `rows`
///   field holds them, indexed by row, and `row(id)` and `iter()` reference
///   them. `Mut` adds `row_mut(id)` and `iter_mut()`. `#[rows]` applies only
///   to tables with fields.
///
/// One row's view, `TableRow::RowRef` or `TableRow::RowMut`, is what
/// `Row<&T>` and `Row<&mut T>` give in a query. By default it has a
/// reference per field; with `#[rows]` it is a reference to the whole row.
///
/// No field's name starts with `__xecs_`.
///
/// # Relations
///
/// A relation declares edges from sources to targets, with these
/// properties, each optional, given at most once, and in any order:
///
/// - `targets: one | many`, edges per source. Defaults to `many`.
/// - `sources: one | many`, edges per target. Defaults to `many`.
/// - `symmetric: one | many`, edges per record, for a relation whose edges
///   run both ways: relating `a` to `b` also relates `b` to `a`, both ends
///   hold the edge with the same payload, and a record's sources are its
///   edges' targets. It sets both `targets` and `sources`, which are then
///   not given, and cycles must be allowed. Payloads are written by relating
///   and by `set_payload`, which write both ends, so `Rel<&mut R>`,
///   `relation_mut`, `Row<&mut R>`, and `sources` fail to compile for it.
///   `on_target_delete` applies from either end.
/// - `hierarchy`, a flag taking no value: each record's depth, the number of
///   edges from it to its root, is part of its archetype, so `Cascade<R>`
///   runs parents first. It sets `targets: one` and `cycles: forbidden`,
///   which are then not given, and excludes `symmetric`. See Hierarchies.
/// - `cycles: allowed | forbidden`. Defaults to `allowed`.
/// - `on_target_delete: remove | delete`, whether deleting a target removes
///   its sources' edges or deletes the sources. Defaults to `remove`.
/// - `payload: DataType`, the data type each edge carries. Defaults to the
///   relation's own type, which has no size.
///
/// The relation's type is also a component. With one target per source, it
/// holds the source's `Edge`; with many, it is a tag marking that the source
/// has edges. Only relating writes it.
///
/// With many targets per source, the relation is also a `RowStore`:
/// `Row<&R>` gives a source's edges in archetype queries, `Row<&mut R>`
/// gives them with writable payloads, and `TableQuery<&R>` walks every
/// source with edges.
///
/// # Hierarchies
///
/// A record's depth in a hierarchy is 0 for a root, which has no edge, and
/// its parent's depth plus one otherwise. Archetypes split by depth, as well
/// as by components, so every archetype holds records of one depth.
/// Relating, unrelating, and deleting keep depths current: a record that
/// changes depth moves to the archetype of its new depth, and so does each
/// of its descendants. Reparenting at the same depth moves nothing.
///
/// A propagation pass runs parents first with `Cascade<R>` and reads each
/// parent through `Up<R, D>`:
///
/// ```ignore
/// Query::<(&Local, &mut World, Option<Up<ChildOf, &World>>), Cascade<ChildOf>>::new(&db)
///     .each(&mut db, |(local, world, parent)| {
///         *world = parent.map_or(*local, |p| *p * *local);
///     })?;
/// ```
///
/// A record may be in several hierarchies; its archetypes then split by its
/// depth in each.
///
/// # Aliases and defaults
///
/// `#[alias(old::Name)]` on a component, table, or relation keeps a former
/// name resolving to it. A name or alias claimed twice panics when a
/// database is created.
///
/// `#[default]` on a component, table, or relation gives it a default value:
/// the `Default` of the component's data, of the table's row, or of the
/// relation's payload, which must implement it. The default fills fields
/// added to the shape when data saved under an older shape is loaded. A
/// declaration without `#[default]` has no default value.
#[proc_macro]
pub fn schema(input: TokenStream) -> TokenStream {
    schema::expand(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Declares records and templates as typed Rust, in a module of their own:
///
/// ```
/// use xecs::{Database, Id, Str, blueprint, schema};
///
/// schema! {
///     pub component Name: Str<16>;
///     pub component Health: u32;
///     pub component Hostile;
///     pub component Pos { x: f32, y: f32 }
///     pub relation ChildOf { hierarchy }
///     pub relation Guards { payload: f32 }
/// }
///
/// blueprint! {
///     /// Monsters the other blueprints spread.
///     pub mod monsters;
///     use super::{ChildOf, Health, Hostile, Name};
///
///     /// A goblin with a club.
///     template goblin($n: u32, $hp: u32 = 30) {
///         Name: "goblin_{$n}",
///         Health: $hp,
///         Hostile,
///         club { ChildOf(super), Name: "club" }
///     }
/// }
///
/// blueprint! {
///     /// The town and its raider.
///     pub mod town;
///     use super::monsters::goblin;
///     use super::*;
///
///     keep {
///         Name: "keep",
///         Pos: { x: 0.0, y: 0.0 },
///         ChildOf <- {
///             for i in 0..3 {
///                 tower[i] { Name: "tower_{i}", Pos: { x: 10.0 * i as f32, y: 5.0 } }
///             }
///         }
///     }
///
///     raider { ..goblin(1), Health: 45, Guards(keep): 0.5 }
/// }
///
/// fn main() -> Result<(), xecs::BlueprintError> {
///     let mut db = Database::new();
///     let records = town::insert(&mut db)?;
///     assert_eq!(db.relation::<ChildOf>().parent(records.tower[2]), Some(records.keep));
///     assert_eq!(db.get::<&Health>(records.raider).ok().copied(), Some(45));
///
///     let goblin: Id = monsters::goblin(&mut db, 2, 40)?;
///     assert_eq!(db.get::<&Health>(goblin).ok().copied(), Some(40));
///     Ok(())
/// }
/// ```
///
/// A blueprint holds `use` declarations, templates, and records, naming
/// components, tables, and relations declared with `schema!`. The text
/// follows the blueprint grammar; this describes what the macro emits from
/// it.
///
/// # The module
///
/// A blueprint starts with its module, `mod name;` with a visibility before
/// it as Rust allows, and doc comments before that documenting it. The
/// macro emits that module, holding the blueprint's `use` declarations and
/// everything it emits. Every path is a Rust path, resolved in the module,
/// so the components, relations, and templates of other blueprints the
/// blueprint names are brought in with `use`, or named by their paths.
/// `use` declarations take the forms Rust's do: groups, globs, `as`,
/// visibilities, and a leading `::`.
///
/// # Records
///
/// When a blueprint has top-level records, it emits:
///
/// - `pub struct Records`, a field per name: an `Id` for a plain name, and
///   `[Id; N]` for a name indexed exactly 0 to N - 1. Names declared inside
///   templates are not fields.
/// - `pub fn insert(db: &mut Database) -> Result<Records, BlueprintError>`,
///   creating every top-level record, their nested records, and the records
///   of the templates they spread.
///
/// # Templates
///
/// Each template becomes `pub fn name(db: &mut Database, params..) ->
/// Result<Id, BlueprintError>`, which creates a record from the template and
/// returns its id. Parameters are taken in order, with the types written;
/// defaults apply to spreads only. Doc comments on a template document its
/// function, and doc comments on a named top-level record document its field
/// of `Records`.
///
/// A spread of a template of the same blueprint, named by its name alone,
/// is written into the spreading record when compiled: its arguments may be
/// named, and its removals act on what was written before it. Any other
/// spread names a template of another blueprint by its Rust path, brought
/// in with `use` or written out, and applies it to the record when the
/// record is created, in the order written: what is written after the
/// spread overrides what the template wrote, and `!X` after it removes X if
/// the record holds it. Its arguments are given in order, and trailing
/// parameters with defaults may be left out. At a template's root, `!X`
/// removes X from the record the template is applied to. A template also
/// emits a hidden type of its name through which spreads from other
/// blueprints apply it.
///
/// # Values
///
/// A value is typed as its component's data, its table's row, or its
/// relation's payload. At the top of a value, a struct without a path is
/// that type, and a single-segment name, call, or struct is a variant of it:
/// `Mode: Walk { speed: 2.5 }` builds `Mode`'s data's `Walk` variant. Inside
/// a value, paths are written as Rust resolves them, and a struct needs its
/// type's path.
///
/// Text builds a `Str`, checked to fit when compiled. Holes in text, such as
/// `"tower_{i:02}"`, show literals, loop variables, arithmetic on them, and
/// whole template parameters, with Rust's format specs; `{{` and `}}` are
/// braces. Holes showing constants are filled in when compiled. In a
/// template's function, holes showing parameters are filled in when it runs,
/// before anything is created.
///
/// A component or table named without a value holds the tag, the field-less
/// table's row, or the declared default; anything else fails to compile.
///
/// # Creating records
///
/// Every id is reserved first. Records with the same components and tables
/// are placed together as one set, then table rows are put, then edges are
/// related in record order, so nested records join their parents' hierarchy
/// parents first. Then, in record order, each spread of another blueprint's
/// template is applied, followed by what its record writes after it.
/// Relating an edge that would close a cycle where the relation forbids one
/// returns `BlueprintError::FormsCycle`, and what was created before it
/// remains. Every other error of the blueprint's own happens before anything
/// is created; an error from applying a template of another blueprint
/// leaves what was created before it.
#[proc_macro]
pub fn blueprint(input: TokenStream) -> TokenStream {
    blueprint::expand(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
