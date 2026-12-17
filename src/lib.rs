extern crate self as xecs;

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

pub use commands::{CommandBuffer, Commands};
pub use id::{
    Id,
    allocator::{IdsExhausted, NotAlive},
};

pub use db::{
    Arity, COMPONENT_KEYS, ColMut, ColRef, Component, ComponentDef, ComponentId, ComponentKey,
    ComponentTuple, Cycles, DataOf, Database, Edge, EdgeOf, EdgeShape, FieldDef, OnDelete,
    RELATION_KEYS, RelMut, RelRef, RelateError, Relation, RelationDef, RelationDesc, RelationId,
    RelationKey, RowIndex, RowStorage, RowStore, SET_KEYS, SetDef, SetId, SetKey, Signature,
    TABLE_KEYS, TableDef, TableId, TableKey, TableRow, TableTicks, Tag, Tick, ValuesOf,
};
#[doc(hidden)]
pub use memory::TableData;
pub use query::{
    DatabaseMismatch, GetError, Query, QueryGetError,
    access::{Access, Match, Target},
    combine::{Combined, QueryHandle, QueryParam, QuerySet, TableQueryHandle, combine, release},
    data::{QueryData, ReadOnlyData, Rel, Row, RowAccess, SliceData, Table},
    filter::{QueryFilter, With, Without},
    table::TableQuery,
};
pub use schema::{
    Catalog, DataType, Def, Fingerprint, Generic, Leaf, Native, Opt, Shape, Str, StrError,
    TYPE_KEYS, TypeKey, shape,
};
#[doc(hidden)]
pub use schema::{DefaultFn, default_of};
pub use utils::KeySlot;
pub use xecs_macros::Native;
