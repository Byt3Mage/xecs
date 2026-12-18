extern crate self as xecs;

mod blueprint;
mod commands;
mod db;
mod id;
mod macros;
mod memory;
mod query;
mod schema;
mod utils;

#[doc(hidden)]
pub use linkme as __linkme;

pub use blueprint::BlueprintError;
#[doc(hidden)]
pub use blueprint::{__repeated, __select_keys, Bare, Item, Removable, RowWriter};
pub use commands::{CommandBuffer, Commands};
#[doc(hidden)]
pub use db::ListStore;
pub use db::{
    Ancestors, Arity, COMPONENT_KEYS, ColMut, ColRef, Component, ComponentDef, ComponentId,
    ComponentKey, ComponentTuple, Cycles, DataOf, Database, Descendants, Edge, EdgeOf, EdgeShape,
    EdgesMut, FieldDef, OnDelete, RELATION_KEYS, RelMut, RelRef, RelateError, Relation,
    RelationDef, RelationDesc, RelationId, RelationKey, Reserved, RowIndex, RowStorage, RowStore,
    SET_KEYS, SetDef, SetId, SetKey, Signature, TABLE_KEYS, TableDef, TableId, TableKey, TableRow,
    TableTicks, Tag, Tick, ValuesOf,
};
pub use id::{
    Id,
    allocator::{IdsExhausted, NotAlive},
};
#[doc(hidden)]
pub use memory::TableData;
pub use query::{
    DatabaseMismatch, GetError, Query, QueryGetError,
    access::{Access, Match, Target},
    combine::{Combined, QueryHandle, QueryParam, QuerySet, TableQueryHandle, combine, release},
    data::{QueryData, ReadOnlyData, Rel, Row, RowAccess, SliceData, Table, Up},
    filter::{Cascade, QueryFilter, With, Without},
    table::TableQuery,
};
pub use schema::{
    Catalog, DataType, Def, Fingerprint, Generic, Leaf, Native, Opt, Shape, Str, StrError,
    TYPE_KEYS, TypeKey, shape,
};
#[doc(hidden)]
pub use schema::{DefaultFn, default_of};
pub use utils::KeySlot;
pub use xecs_macros::{Native, blueprint, schema};
