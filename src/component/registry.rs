use crate::{
    ComponentId,
    component::{ComponentInfo, static_components},
    names::NameError,
    types::{ShapeId, Types},
};

/// A runtime component could not be registered. Nothing was registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegisterError {
    #[error(transparent)]
    Name(#[from] NameError),
    #[error("{0} is not a shape of this ecs")]
    UnknownShape(ShapeId),
    #[error("too many components")]
    TooManyComponents,
}

pub struct Components {
    infos: Vec<ComponentInfo>,
}

impl Components {
    /// Every static component, by its id.
    pub(crate) fn new(types: &mut Types) -> Self {
        let infos = static_components()
            .iter()
            .map(|k| ComponentInfo::from_key(k, types.intern(k.shape())))
            .collect();
        Self { infos }
    }

    /// The component `id`, if it is registered.
    #[inline]
    pub fn get(&self, id: ComponentId) -> Option<&ComponentInfo> {
        self.infos.get(id.index())
    }

    /// Adds `info` as the next component.
    pub(crate) fn push(&mut self, info: ComponentInfo) -> Result<ComponentId, RegisterError> {
        let id = ComponentId::from_raw(self.infos.len() as u32)
            .ok_or(RegisterError::TooManyComponents)?;
        self.infos.push(info);
        Ok(id)
    }
}

impl std::ops::IndexMut<ComponentId> for Components {
    #[inline]
    fn index_mut(&mut self, index: ComponentId) -> &mut Self::Output {
        &mut self.infos[index.index()]
    }
}

impl std::ops::Index<ComponentId> for Components {
    type Output = ComponentInfo;

    #[inline]
    fn index(&self, index: ComponentId) -> &Self::Output {
        &self.infos[index.index()]
    }
}
