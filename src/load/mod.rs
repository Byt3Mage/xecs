//! Creating records in bulk, and saving them.
//!
//! Every path goes through a [`Plan`]: records laid out by the components
//! they hold, ready to append in one go. Text and templates are compiled to
//! plans, live records are captured as plans, and saved bytes are read back
//! as plans, migrated to the current schema on the way.

mod capture;
mod draft;
mod migrate;
mod plan;
mod restore;
mod save;
mod template;
mod text;

use std::{mem::offset_of, num::NonZeroU32};

pub use capture::CaptureError;
pub use plan::{Plan, PlanError};
pub use restore::{
    Broken, BrokenEdge, Dangling, DefKind, LoadError, Loaded, Unbound, UnboundReason,
};
pub use save::SaveError;
pub use template::InstantiateError;
pub(crate) use template::Template;
pub use xecs_blueprint::Error as TextError;

use crate::{id::Id, macros::declare_id};

declare_id!(TemplateId, "P");

/// The records a text load created, each with the name it was declared
/// under, if any.
#[derive(Debug, Clone, Default)]
pub struct Inserted {
    ids: Vec<Id>,
    /// Each name, with the position of its record in `ids`.
    names: Vec<(Box<str>, u32)>,
}

impl Inserted {
    /// Every record created, in the order declared, records created by
    /// spreads last.
    #[inline]
    pub fn ids(&self) -> &[Id] {
        &self.ids
    }

    /// The record declared as `name`, such as `chief` or `goblin[3]`.
    pub fn get(&self, name: &str) -> Option<Id> {
        self.names
            .iter()
            .find(|(n, _)| **n == *name)
            .map(|&(_, i)| self.ids[i as usize])
    }
}

/// An id standing in for one not yet allocated. Valid, so that no invalid
/// value is ever stored, and overwritten before anything reads it.
const PLACEHOLDER: Id = Id::new(0, NonZeroU32::MIN);

/// The bytes of `id`, laid out as an `Id` is in memory.
#[inline]
pub(crate) fn id_bytes(id: Id) -> [u8; 8] {
    let mut out = [0; 8];
    let index = offset_of!(Id, index);
    let version = offset_of!(Id, version);
    out[index..(index + 4)].copy_from_slice(&id.index.to_ne_bytes());
    out[version..(version + 4)].copy_from_slice(&id.version.get().to_ne_bytes());
    out
}

/// The index and version of the `Id` laid out in `bytes`, eight long. The
/// version is zero if the bytes are no valid id.
#[inline]
pub(crate) fn id_parts(bytes: &[u8]) -> (u32, u32) {
    let index = offset_of!(Id, index);
    let version = offset_of!(Id, version);
    let part = |at: usize| u32::from_ne_bytes(bytes[at..(at + 4)].try_into().expect("four bytes"));
    (part(index), part(version))
}
