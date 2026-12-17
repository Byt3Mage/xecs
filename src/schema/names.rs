use std::{collections::HashMap, fmt, sync::OnceLock};

use crate::{
    db::{
        self, COMPONENT_KEYS, ComponentId, ComponentKey, RELATION_KEYS, RelationId, RelationKey,
        TABLE_KEYS, TableId, TableKey,
    },
    schema::{Leaf, Shape, TYPE_KEYS, TypeKey},
};

/// What a name defines. Types are equal when their shapes are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Def {
    /// A namespace: a name with names under it, and nothing else.
    Namespace,
    Type(&'static Shape),
    /// A built-in type that takes arguments.
    Generic(Generic),
    Component(ComponentId),
    /// A relation, and with it its component.
    Relation(RelationId),
    Table(TableId),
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
            Def::Type(_) => write!(f, "a type"),
            Def::Generic(_) => write!(f, "a built-in type"),
            Def::Component(c) => write!(f, "component {c}"),
            Def::Relation(r) => write!(f, "relation {r}"),
            Def::Table(t) => write!(f, "table {t}"),
        }
    }
}

/// A name could not be claimed.
#[derive(Debug, thiserror::Error)]
enum NameError {
    #[error("`{0}` is not a name: expected identifiers joined by `::`")]
    Invalid(&'static str),
    #[error("`{name}` is already {by}")]
    Taken { name: &'static str, by: Def },
    #[error("`{0}` is given more than once")]
    Repeated(&'static str),
}

#[derive(Clone, Copy)]
struct Entry {
    name: &'static str,
    def: Def,
}

/// Every name of the process, each a sequence of identifiers joined by
/// `::`. Each name defines one thing: a namespace, or an item. An item has
/// no names under it, and an alias is a second name for the same item.
/// Every namespace above a name is a name too.
///
/// Entries are sorted by name, so the names under one namespace are
/// contiguous.
pub struct Catalog {
    entries: Box<[Entry]>,
}

impl Catalog {
    /// The catalog of every built-in type and static declaration, built on
    /// first use, after every static declaration has its id.
    ///
    /// # Panics
    /// Panics if two static declarations claim one name, or a name lies
    /// under an item.
    pub fn get() -> &'static Catalog {
        static CATALOG: OnceLock<Catalog> = OnceLock::new();
        CATALOG.get_or_init(|| {
            db::assign_static_ids();
            Builder::default().build()
        })
    }

    /// What `name` defines.
    #[inline]
    pub fn find(&self, name: &str) -> Option<Def> {
        self.entries
            .binary_search_by(|e| e.name.cmp(name))
            .ok()
            .map(|i| self.entries[i].def)
    }

    /// The names directly under the namespace `name`, the root for `""`,
    /// each with what it defines, in name order. `None` if `name` is not a
    /// namespace.
    pub fn children<'a>(
        &'a self,
        name: &'a str,
    ) -> Option<impl Iterator<Item = (&'static str, Def)> + 'a> {
        let under: &[Entry] = if name.is_empty() {
            &self.entries
        } else {
            if self.find(name)? != Def::Namespace {
                return None;
            }
            let start = self
                .entries
                .partition_point(|e| e.name.bytes().lt(name.bytes().chain(*b"::")));
            let len = self.entries[start..]
                .iter()
                .take_while(|e| strip_namespace(e.name, name).is_some())
                .count();
            &self.entries[start..(start + len)]
        };

        Some(under.iter().filter_map(move |e| {
            let rest = if name.is_empty() {
                e.name
            } else {
                strip_namespace(e.name, name)?
            };
            (!rest.contains("::")).then_some((rest, e.def))
        }))
    }
}

/// `name` without the namespace `space` and the `::` after it, if `name`
/// lies under `space`.
fn strip_namespace<'n>(name: &'n str, space: &str) -> Option<&'n str> {
    name.strip_prefix(space)?.strip_prefix("::")
}

/// Collects claims, checking each against those before it.
#[derive(Default)]
struct Builder {
    defs: HashMap<&'static str, Def>,
}

impl Builder {
    fn build(mut self) -> Catalog {
        for leaf in Leaf::ALL {
            self.claim_static("type", leaf.name(), &[], Def::Type(leaf.shape()));
        }
        self.claim_static("type", "Str", &[], Def::Generic(Generic::Str));
        self.claim_static("type", "Opt", &[], Def::Generic(Generic::Opt));

        for key in by_path(&TYPE_KEYS, TypeKey::path) {
            self.claim_static("type", key.path(), &[], Def::Type(key.shape()));
        }

        for key in by_path(&COMPONENT_KEYS, ComponentKey::path) {
            if !key.def().is_managed() {
                let def = Def::Component(key.id());
                self.claim_static("component", key.path(), key.aliases(), def);
            }
        }

        for key in by_path(&RELATION_KEYS, RelationKey::path) {
            let def = Def::Relation(key.id());
            self.claim_static("relation", key.path(), key.aliases(), def);
        }

        for key in by_path(&TABLE_KEYS, TableKey::path) {
            let def = Def::Table(key.id());
            self.claim_static("table", key.path(), key.aliases(), def);
        }

        let mut entries: Box<[Entry]> = self
            .defs
            .into_iter()
            .map(|(name, def)| Entry { name, def })
            .collect();
        entries.sort_unstable_by_key(|e| e.name);
        Catalog { entries }
    }

    /// Claims `name` and `aliases` for the static `def`, a `kind`.
    ///
    /// # Panics
    /// Panics if any of them cannot be claimed.
    fn claim_static(&mut self, kind: &str, name: &'static str, aliases: &[&'static str], def: Def) {
        if let Err(e) = self.claim(name, aliases, def) {
            panic!("static {kind} `{name}`: {e}");
        }
    }

    /// Claims `name` and `aliases` for `def`, adding the namespaces above
    /// them. Nothing is claimed unless every name can be: each is valid,
    /// given once, not taken, not under an item, and not above another.
    fn claim(
        &mut self,
        name: &'static str,
        aliases: &[&'static str],
        def: Def,
    ) -> Result<(), NameError> {
        let claims = || std::iter::once(name).chain(aliases.iter().copied());

        for (i, claim) in claims().enumerate() {
            if !is_valid_name(claim) {
                return Err(NameError::Invalid(claim));
            }
            if claims().take(i).any(|c| c == claim) {
                return Err(NameError::Repeated(claim));
            }
            for space in namespaces(claim) {
                match self.defs.get(space) {
                    Some(Def::Namespace) | None => {}
                    Some(&by) => return Err(NameError::Taken { name: space, by }),
                }
            }
            if let Some(&by) = self.defs.get(claim) {
                return Err(NameError::Taken { name: claim, by });
            }
            if claims().any(|other| namespaces(other).any(|s| s == claim)) {
                return Err(NameError::Taken {
                    name: claim,
                    by: Def::Namespace,
                });
            }
        }

        for claim in claims() {
            for space in namespaces(claim) {
                self.defs.entry(space).or_insert(Def::Namespace);
            }
            self.defs.insert(claim, def);
        }
        Ok(())
    }
}

/// `keys` ordered by path, so that a conflict between two static
/// declarations is reported the same way in every build. Ids do not depend
/// on this order.
fn by_path<K>(keys: &[&'static K], path: fn(&K) -> &'static str) -> Vec<&'static K> {
    let mut keys = keys.to_vec();
    keys.sort_unstable_by_key(|k| path(k));
    keys
}

/// The namespaces above `name`, outermost first: `a` and `a::b` for
/// `a::b::C`.
fn namespaces(name: &'static str) -> impl Iterator<Item = &'static str> {
    name.match_indices("::").map(|(i, _)| &name[..i])
}

/// Whether `name` is one or more identifiers joined by `::`.
fn is_valid_name(name: &str) -> bool {
    name.split("::").all(|segment| {
        let mut chars = segment.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || (c == '_'))
            && chars.all(|c| c.is_ascii_alphanumeric() || (c == '_'))
    })
}
