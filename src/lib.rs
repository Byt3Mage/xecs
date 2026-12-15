extern crate self as xecs;

mod archetype;
mod archetypes;
mod commands;
mod component;
mod ecs;
mod id;
mod load;
mod macros;
mod memory;
mod names;
mod opt;
mod query;
mod relation;
mod row;
mod set;
pub mod shape;
mod string;
mod table;
mod type_meta;
mod types;
mod utils;

#[doc(hidden)]
pub use linkme as __linkme;

pub use commands::{CommandBuffer, Commands};
pub use component::{
    COMPONENT_KEYS, Component, ComponentDesc, ComponentId, ComponentInfo, ComponentKey, DataOf,
    registry::RegisterError, signature::Signature, static_components,
};
pub use ecs::{Ecs, NewTypeError};
pub use id::{
    Id,
    allocator::{IdsExhausted, NotAlive},
};
pub use load::{Loaded, TemplateId};
#[doc(hidden)]
pub use memory::TableData;
pub use names::{Def, Generic, NameError, Names};
pub use opt::Opt;
pub use query::{
    EcsMismatch, GetError, Query, QueryGetError,
    access::{Access, Match, Target},
    combine::{Combined, QueryHandle, QueryParam, QuerySet, combine, release},
    data::{QueryData, ReadOnlyData, Rel, SliceData, Table},
    filter::{QueryFilter, With, Without},
};
#[doc(hidden)]
pub use relation::RELATION_KEYS;
pub use relation::{
    Arity, Cycles, Edge, EdgeOf, NewRelationError, OnDelete, RelMut, RelRef, RelateError, Relation,
    RelationDesc, RelationId, RelationKey, static_relations,
};
pub use row::{RowBuf, RowError};
#[doc(hidden)]
pub use set::SET_KEYS;
pub use set::{ComponentTuple, SetDef, SetId, SetKey, Tag, ValuesOf};
pub use shape::{Fingerprint, InvalidValue, Native, Shape};
pub use string::{Str, StrError};
pub use table::{
    ColMut, ColRef, NewTableError, TableDef, TableError, TableId, TableKey, TableLayout,
    static_tables,
};
#[doc(hidden)]
pub use table::{RowIndex, TABLE_KEYS, assert_columns};
pub use type_meta::{HasMeta, TypeMeta};
#[doc(hidden)]
pub use types::TYPE_KEYS;
pub use types::{
    DataType, ShapeError, ShapeField, ShapeId, ShapeKind, ShapeRef, ShapeVariant, TypeKey, Types,
    static_types,
};
pub use utils::KeySlot;
pub use xecs_blueprint as blueprint;
pub use xecs_macros::Native;
