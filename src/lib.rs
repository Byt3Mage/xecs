extern crate self as xecs;

mod archetype;
mod archetypes;
mod commands;
mod component;
mod ecs;
mod id;
mod macros;
mod memory;
mod opt;
mod query;
pub mod repr;
mod row;
mod set;
pub mod shape;
mod table;
mod type_meta;
mod utils;

#[doc(hidden)]
pub use linkme as __linkme;

#[doc(hidden)]
pub use archetype::TableData;
pub use commands::{CommandBuffer, Commands};
pub use component::{
    COMPONENT_KEYS, Component, ComponentDesc, ComponentId, ComponentInfo, ComponentKey, DataOf,
    registry::RegisterError, signature::Signature, static_components,
};
pub use ecs::Ecs;
pub use id::{
    Id,
    allocator::{IdsExhausted, NotAlive},
};
pub use opt::Opt;
pub use query::{
    EcsMismatch, GetError, Query, QueryGetError,
    access::{Access, Target},
    data::{Foreign, QueryData, ReadOnlyData, SliceData},
    filter::{QueryFilter, With, Without},
};
pub use row::{RowBuf, RowError};
#[doc(hidden)]
pub use set::SET_KEYS;
pub use set::{ComponentTuple, SetDef, SetId, SetKey, Tag, ValuesOf};
pub use shape::{Fingerprint, InvalidValue, Native, Shape};
pub use table::{
    ColMut, ColRef, NewTableError, Rows, RowsMut, TableDef, TableError, TableId, TableKey,
    static_tables,
};
#[doc(hidden)]
pub use table::{TABLE_KEYS, assert_columns};
pub use type_meta::{HasMeta, TypeMeta};
pub use utils::KeySlot;
pub use xecs_macros::Native;
