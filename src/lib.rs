extern crate self as xecs;

mod commands;
mod database;
mod id;
mod load;
mod macros;
mod memory;
mod query;
mod schema;
mod storage;
mod utils;

#[doc(hidden)]
pub use linkme as __linkme;

pub use commands::{CommandBuffer, Commands};
pub use database::{Database, DeclareError, DynamicError, RowBuf};
pub use id::{
    Id,
    allocator::{IdsExhausted, NotAlive},
};
pub use load::{
    Broken, BrokenEdge, CaptureError, Dangling, DefKind, Inserted, InstantiateError, LoadError,
    Loaded, Plan, PlanError, SaveError, TemplateId, TextError, Unbound, UnboundReason,
};
#[doc(hidden)]
pub use memory::TableData;
pub use query::{
    GetError, Query, QueryGetError, StorageMismatch,
    access::{Access, Match, Target},
    combine::{Combined, QueryHandle, QueryParam, QuerySet, TableQueryHandle, combine, release},
    data::{QueryData, ReadOnlyData, Rel, Row, RowAccess, SliceData, Table},
    filter::{QueryFilter, With, Without},
    table::TableQuery,
};
pub use schema::{
    DataType, Def, FieldDecl, FieldRef, Fields, Fingerprint, Generic, InvalidValue, Leaf,
    NameError, Native, Opt, Schema, Shape, ShapeError, ShapeId, ShapeKind, ShapeRef, Str, StrError,
    TYPE_KEYS, TypeKey, VariantDecl, VariantRef, Variants, shape,
};
#[doc(hidden)]
pub use schema::{DefaultFn, default_of};
pub use storage::{
    Arity, COMPONENT_KEYS, ColMut, ColRef, Component, ComponentDef, ComponentId, ComponentKey,
    ComponentTuple, Cycles, DataOf, Edge, EdgeOf, EdgeShape, FieldDef, OnDelete, RELATION_KEYS,
    RegisterError, RelMut, RelRef, RelateError, Relation, RelationDef, RelationDesc, RelationId,
    RelationKey, RowError, RowIndex, RowStorage, RowStore, SET_KEYS, SetDef, SetError, SetId,
    SetKey, Signature, Storage, TABLE_KEYS, TableDef, TableDefError, TableError, TableId, TableKey,
    TableRow, TableTicks, Tag, Tick, ValuesOf,
};
pub use utils::KeySlot;
pub use xecs_macros::Native;
