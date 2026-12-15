use ahash::AHashMap;

use crate::{
    ComponentId, RelationId, TableId,
    component::static_components,
    load::TemplateId,
    relation::static_relations,
    table::static_tables,
    types::{BUILTINS, ShapeId, Types, static_types},
    utils::StaticKey,
};

/// What a name defines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Def {
    /// A namespace: a name with names under it, and nothing else.
    Namespace,
    Component(ComponentId),
    /// A relation, and with it its component.
    Relation(RelationId),
    Table(TableId),
    Type(ShapeId),
    /// A built-in type that takes arguments.
    Generic(Generic),
    Template(TemplateId),
}

/// The built-in types that take arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Generic {
    /// `Str<N>`: UTF-8 text of at most `N` bytes.
    Str,
    /// `Opt<T>`: a `T`, or nothing.
    Opt,
}

impl std::fmt::Display for Def {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Def::Namespace => write!(f, "a namespace"),
            Def::Component(c) => write!(f, "component {c}"),
            Def::Relation(r) => write!(f, "relation {r}"),
            Def::Table(t) => write!(f, "table {t}"),
            Def::Type(s) => write!(f, "type {s}"),
            Def::Generic(_) => write!(f, "a built-in type"),
            Def::Template(t) => write!(f, "template {t}"),
        }
    }
}

/// A name could not be claimed. Nothing was claimed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("`{0}` is not a name: expected identifiers joined by `::`")]
    Invalid(Box<str>),
    #[error("`{name}` is already {by}")]
    Taken { name: Box<str>, by: Def },
    #[error("`{0}` is given more than once")]
    Repeated(Box<str>),
}

impl NameError {
    /// The name, or the part of it, that could not be claimed.
    pub fn name(&self) -> &str {
        match self {
            NameError::Invalid(name) | NameError::Repeated(name) => name,
            NameError::Taken { name, .. } => name,
        }
    }
}

struct Node {
    def: Def,
    children: AHashMap<Box<str>, u32>,
}

/// Every name of one `Ecs`, as a tree of `::`-separated segments. Each name
/// defines one thing: a namespace, or an item. An item has no names under
/// it, and an alias is a second name for the same item.
pub struct Names {
    /// The root namespace is node 0.
    nodes: Vec<Node>,
}

impl Names {
    /// The built-in types and every static item.
    ///
    /// # Panics
    /// Panics if two of them claim one name.
    pub(crate) fn new(types: &mut Types) -> Self {
        let mut names = Self {
            nodes: vec![Node {
                def: Def::Namespace,
                children: AHashMap::new(),
            }],
        };
        /// Claims `path` and `aliases` for `def`, a static item of `kind`.
        fn claim(names: &mut Names, kind: &str, path: &str, aliases: &[&str], def: Def) {
            let claims: Vec<&str> = std::iter::once(path)
                .chain(aliases.iter().copied())
                .collect();
            if let Err(e) = names.check(&claims) {
                panic!("static {kind} `{path}`: {e}");
            }
            names.insert(&claims, def);
        }

        for (name, shape) in BUILTINS {
            names.insert(&[name], Def::Type(types.intern(shape)));
        }
        names.insert(&["Str"], Def::Generic(Generic::Str));
        names.insert(&["Opt"], Def::Generic(Generic::Opt));
        for k in static_types() {
            let def = Def::Type(types.intern(k.shape()));
            claim(&mut names, "type", k.path(), &[], def);
        }
        for k in static_components().iter().filter(|k| !k.is_managed()) {
            let def = Def::Component(k.id());
            claim(&mut names, "component", k.path(), k.aliases(), def);
        }
        for k in static_relations() {
            let def = Def::Relation(k.id());
            claim(&mut names, "relation", k.path(), k.aliases(), def);
        }
        for k in static_tables() {
            let def = Def::Table(k.id());
            claim(&mut names, "table", k.path(), k.aliases(), def);
        }
        names
    }

    /// What `name` defines.
    pub fn find(&self, name: &str) -> Option<Def> {
        let mut node = 0;
        for segment in name.split("::") {
            node = *self.nodes[node as usize].children.get(segment)?;
        }
        Some(self.nodes[node as usize].def)
    }

    /// The names directly under the namespace `name`, the root for `""`,
    /// each with what it defines, in no particular order.
    pub fn children(&self, name: &str) -> Option<impl Iterator<Item = (&str, Def)>> {
        let mut node = 0;
        if !name.is_empty() {
            for segment in name.split("::") {
                node = *self.nodes[node as usize].children.get(segment)?;
            }
        }
        let node = &self.nodes[node as usize];
        (node.def == Def::Namespace).then(|| {
            node.children
                .iter()
                .map(|(n, &i)| (&**n, self.nodes[i as usize].def))
        })
    }

    /// Checks that `claims` are valid, distinct names that `insert` can
    /// claim: none is taken, none lies under an item, and none would make
    /// another a namespace.
    pub(crate) fn check(&self, claims: &[&str]) -> Result<(), NameError> {
        for (i, &name) in claims.iter().enumerate() {
            if !is_valid_name(name) {
                return Err(NameError::Invalid(name.into()));
            }

            if claims[..i].contains(&name) {
                return Err(NameError::Repeated(name.into()));
            }

            let mut node = 0;
            let mut end = 0;
            for segment in name.split("::") {
                end += segment.len();
                let Some(&next) = self.nodes[node as usize].children.get(segment) else {
                    break;
                };
                node = next;
                let def = self.nodes[node as usize].def;
                let whole = end == name.len();
                if whole || (def != Def::Namespace) {
                    return Err(NameError::Taken {
                        name: name[..end].into(),
                        by: def,
                    });
                }
                end += 2;
            }

            let under = claims.iter().find(|other| {
                other.len() > name.len()
                    && other.starts_with(name)
                    && other[name.len()..].starts_with("::")
            });
            if under.is_some() {
                return Err(NameError::Taken {
                    name: name.into(),
                    by: Def::Namespace,
                });
            }
        }
        Ok(())
    }

    /// Claims `claims` for `def`, adding the namespaces above them.
    /// `check` accepted `claims`.
    pub(crate) fn insert(&mut self, claims: &[&str], def: Def) {
        for name in claims {
            let mut node = 0;
            for segment in name.split("::") {
                node = match self.nodes[node as usize].children.get(segment) {
                    Some(&next) => next,
                    None => {
                        let next = self.nodes.len() as u32;
                        self.nodes.push(Node {
                            def: Def::Namespace,
                            children: AHashMap::new(),
                        });
                        self.nodes[node as usize]
                            .children
                            .insert(segment.into(), next);
                        next
                    }
                };
            }
            self.nodes[node as usize].def = def;
        }
    }
}

/// Whether `name` is one or more identifiers joined by `::`.
pub(crate) fn is_valid_name(name: &str) -> bool {
    name.split("::").all(|segment| {
        let mut chars = segment.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || (c == '_'))
            && chars.all(|c| c.is_ascii_alphanumeric() || (c == '_'))
    })
}
