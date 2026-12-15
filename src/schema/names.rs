use std::fmt;

use hashbrown::HashTable;

use crate::{
    load::TemplateId,
    schema::{
        shapes::ShapeId,
        strings::{Strings, Sym},
    },
    storage::{ComponentId, RelationId, TableId},
};

/// What a name defines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Def {
    /// A namespace: a name with names under it, and nothing else.
    Namespace,
    Type(ShapeId),
    /// A built-in type that takes arguments.
    Generic(Generic),
    Component(ComponentId),
    /// A relation, and with it its component.
    Relation(RelationId),
    Table(TableId),
    /// Records to create together, from text.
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

impl fmt::Display for Def {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Def::Namespace => write!(f, "a namespace"),
            Def::Type(s) => write!(f, "type {s}"),
            Def::Generic(_) => write!(f, "a built-in type"),
            Def::Component(c) => write!(f, "component {c}"),
            Def::Relation(r) => write!(f, "relation {r}"),
            Def::Table(t) => write!(f, "table {t}"),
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

struct Entry {
    name: Sym,
    def: Def,
    /// The name the item was declared under: the entry's own name, or, for
    /// an alias, the name it was declared with.
    primary: Sym,
}

/// Every name of one schema, each a sequence of identifiers joined by `::`.
/// Each name defines one thing: a namespace, or an item. An item has no
/// names under it, and an alias is a second name for the same item. Every
/// namespace above a name is a name too.
#[derive(Default)]
pub(crate) struct Names {
    entries: Vec<Entry>,
    /// The index of every entry, hashed by its name.
    index: HashTable<u32>,
}

impl Names {
    #[inline]
    fn entry(&self, strings: &Strings, name: &str) -> Option<&Entry> {
        let entries = &self.entries;
        self.index
            .find(strings.hash(name), |&i| {
                strings.get(entries[i as usize].name) == name
            })
            .map(|&i| &entries[i as usize])
    }

    /// What `name` defines.
    #[inline]
    pub(crate) fn find(&self, strings: &Strings, name: &str) -> Option<Def> {
        self.entry(strings, name).map(|e| e.def)
    }

    /// The item declared under `name`, with the aliases declared with it in
    /// the order they were claimed, if `name` is the name an item was
    /// declared under.
    pub(crate) fn declared<'a>(
        &'a self,
        strings: &'a Strings,
        name: &str,
    ) -> Option<(Def, impl Iterator<Item = &'a str> + use<'a>)> {
        let entry = self.entry(strings, name)?;
        if (entry.def == Def::Namespace) || (entry.primary != entry.name) {
            return None;
        }
        let primary = entry.primary;
        let aliases = self
            .entries
            .iter()
            .filter(move |e| (e.primary == primary) && (e.name != primary))
            .map(|e| strings.get(e.name));
        Some((entry.def, aliases))
    }

    /// The names directly under the namespace `name`, the root for `""`,
    /// each with what it defines, in the order they were claimed.
    pub(crate) fn children<'a>(
        &'a self,
        strings: &'a Strings,
        name: &'a str,
    ) -> Option<impl Iterator<Item = (&'a str, Def)>> {
        if !name.is_empty() && (self.find(strings, name)? != Def::Namespace) {
            return None;
        }

        Some(self.entries.iter().filter_map(move |e| {
            let full = strings.get(e.name);
            let rest = if name.is_empty() {
                full
            } else {
                full.strip_prefix(name)?.strip_prefix("::")?
            };
            (!rest.contains("::")).then_some((rest, e.def))
        }))
    }

    /// Checks that `claims` are valid, distinct names that `insert` can
    /// claim: none is taken, none lies under an item, and none lies under
    /// another.
    pub(crate) fn check(&self, strings: &Strings, claims: &[&str]) -> Result<(), NameError> {
        for (i, &name) in claims.iter().enumerate() {
            if !is_valid_name(name) {
                return Err(NameError::Invalid(name.into()));
            }
            if claims[..i].contains(&name) {
                return Err(NameError::Repeated(name.into()));
            }

            for space in namespaces(name) {
                match self.find(strings, space) {
                    Some(Def::Namespace) | None => {}
                    Some(by) => {
                        return Err(NameError::Taken {
                            name: space.into(),
                            by,
                        });
                    }
                }
            }
            if let Some(by) = self.find(strings, name) {
                return Err(NameError::Taken {
                    name: name.into(),
                    by,
                });
            }

            if claims
                .iter()
                .any(|&other| namespaces(other).any(|s| s == name))
            {
                return Err(NameError::Taken {
                    name: name.into(),
                    by: Def::Namespace,
                });
            }
        }
        Ok(())
    }

    /// Claims `claims` for `def`, adding the namespaces above them. The
    /// first claim is the name `def` is declared under, and the rest are its
    /// aliases. `check` accepted `claims`.
    pub(crate) fn insert(&mut self, strings: &mut Strings, claims: &[&str], def: Def) {
        let Some(&first) = claims.first() else {
            return;
        };
        let primary = strings.intern(first);
        for &name in claims {
            for space in namespaces(name) {
                if self.find(strings, space).is_none() {
                    let space = strings.intern(space);
                    self.push(strings, space, Def::Namespace, space);
                }
            }
            let name = strings.intern(name);
            self.push(strings, name, def, primary);
        }
    }

    /// Adds `name`, which is not yet a name, for `def`.
    fn push(&mut self, strings: &Strings, name: Sym, def: Def, primary: Sym) {
        let hash = strings.hash(strings.get(name));
        let i = u32::try_from(self.entries.len()).expect("a schema holds at most u32::MAX names");
        self.entries.push(Entry { name, def, primary });

        let entries = &self.entries;
        self.index.insert_unique(hash, i, |&i| {
            strings.hash(strings.get(entries[i as usize].name))
        });
    }
}

/// The namespaces above `name`, outermost first: `a` and `a::b` for
/// `a::b::C`.
fn namespaces(name: &str) -> impl Iterator<Item = &str> {
    name.match_indices("::").map(|(i, _)| &name[..i])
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
