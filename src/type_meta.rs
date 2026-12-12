use std::{alloc::Layout, any::TypeId};

use crate::memory::RowLayout;

#[derive(Debug, Clone, Copy)]
pub struct TypeMeta {
    pub layout: Layout,
    pub type_id: TypeId,
    pub type_name: fn() -> &'static str,
}

impl TypeMeta {
    #[inline]
    pub const fn of<T: Copy + 'static>() -> Self {
        Self {
            layout: Layout::new::<T>(),
            type_id: TypeId::of::<T>(),
            type_name: std::any::type_name::<T>,
        }
    }

    /// The row layout of the type, or `None` when it is zero-sized.
    #[inline(always)]
    pub const fn row(&self) -> Option<RowLayout> {
        RowLayout::new(self.layout)
    }

    #[inline(always)]
    pub fn name(&self) -> &'static str {
        (self.type_name)()
    }
}

pub trait HasMeta: Copy + Send + Sync + 'static {
    const META: &'static TypeMeta;
    /// Whether the type is zero-sized and thus skipped
    /// from having a row.
    const IS_ZST: bool;
}

impl<T: Copy + Send + Sync + 'static> HasMeta for T {
    const META: &TypeMeta = &TypeMeta::of::<Self>();
    const IS_ZST: bool = size_of::<Self>() == 0;
}
