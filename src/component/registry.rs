use ahash::AHashMap;

use crate::{
    ComponentId,
    component::{ComponentDesc, ComponentInfo, find_static, static_components},
    utils::is_valid_name,
};

/// A runtime component could not be registered. Nothing was registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegisterError {
    #[error("`{0}` is not a component name: expected identifiers joined by `::`")]
    InvalidName(Box<str>),
    #[error("component name `{name}` is already claimed by {by}")]
    NameTaken { name: Box<str>, by: ComponentId },
    #[error("component name `{0}` is given more than once")]
    RepeatedName(Box<str>),
    #[error("too many components")]
    TooManyComponents,
}

pub struct Components {
    infos: Vec<ComponentInfo>,
    /// Names and aliases of runtime components.
    names: AHashMap<Box<str>, ComponentId>,
}

impl Components {
    pub fn new() -> Self {
        let keys = static_components();
        let infos = keys.iter().map(|k| ComponentInfo::from_key(k)).collect();
        Self {
            infos,
            names: AHashMap::new(),
        }
    }

    /// The component named or aliased `name`.
    #[inline]
    pub fn find(&self, name: &str) -> Option<ComponentId> {
        find_static(name).or_else(|| self.names.get(name).copied())
    }

    /// The component `id`, if it is registered.
    #[inline]
    pub fn get(&self, id: ComponentId) -> Option<&ComponentInfo> {
        self.infos.get(id.index())
    }

    /// Registers a component from `desc`. Its name and aliases must be valid
    /// names, distinct from each other and from every registered name and
    /// alias.
    pub fn new_component(&mut self, desc: ComponentDesc) -> Result<ComponentId, RegisterError> {
        let id = ComponentId::from_raw(self.infos.len() as u32)
            .ok_or(RegisterError::TooManyComponents)?;
        let claims = || std::iter::once(&desc.name).chain(desc.aliases.iter());

        for (i, name) in claims().enumerate() {
            if !is_valid_name(name) {
                return Err(RegisterError::InvalidName(name.clone()));
            }
            if let Some(by) = self.find(name) {
                return Err(RegisterError::NameTaken {
                    name: name.clone(),
                    by,
                });
            }
            if claims().take(i).any(|earlier| earlier == name) {
                return Err(RegisterError::RepeatedName(name.clone()));
            }
        }

        for name in claims() {
            self.names.insert(name.clone(), id);
        }

        self.infos
            .push(ComponentInfo::from_desc(desc.name, desc.shape));
        Ok(id)
    }

    /// Registers a relation's component from `desc`, as `new_component`
    /// does. Only relating writes it.
    pub(crate) fn new_managed(
        &mut self,
        desc: ComponentDesc,
    ) -> Result<ComponentId, RegisterError> {
        let id = self.new_component(desc)?;
        self[id].managed = true;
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
