extern crate self as xecs;

mod bundle;
mod component;
mod data_structures;
mod ecs;
mod error;
mod id;
mod macros;
mod memory;
mod opt;
mod query;
mod relation;
pub mod repr;
pub mod shape;
mod table;
mod table_storage;
mod type_meta;
mod utils;

#[doc(hidden)]
pub use linkme as __linkme;

pub use bundle::{Bundle, ComponentSet, DefaultSet, Field};
pub use component::{
    COMPONENT_KEYS, Component, ComponentDesc, ComponentId, ComponentInfo, ComponentKey, DataOf,
    registry::RegisterError, signature::Signature, static_components,
};
pub use ecs::{Ecs, EcsGetError};
pub use error::{EcsResult, Error, NoComponent, NoRelation};
pub use id::{
    Id,
    allocator::{IdsExhausted, NotAlive},
};
pub use opt::Opt;
pub use query::{
    EcsMismatch, Query, QueryGetError,
    access::{AccessError, AccessSet},
    data::{QueryData, ReadOnlyData, SliceData},
    filter::{QueryFilter, With, Without},
};
pub use relation::{EdgeFrom, RelateError, Relation, RelationId, RelationKey, STATIC_RELATIONS};
pub use shape::{Fingerprint, Native, Shape};
pub use type_meta::{HasMeta, TypeMeta};
pub use utils::KeySlot;
pub use xecs_macros::Native;
