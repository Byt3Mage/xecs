use crate::{
    db::{ComponentKey, RelationKey, TableKey},
    utils::str_eq,
};

/// What a query term reads and writes, checked at compile time.
#[derive(Clone, Copy)]
pub enum Access {
    Nothing,
    Read(Target),
    Write(Target),
    All(&'static [Access]),
    /// What a term reads from a row other than the matched one, never the
    /// matched row itself, such as its parent. It holds only reads.
    Neighbor(&'static Access),
}

/// The data a term accesses.
#[derive(Clone, Copy)]
pub enum Target {
    /// A component of each matched row.
    Component(&'static ComponentKey),
    /// A whole table.
    Table(&'static TableKey),
    /// The rows of a table joined with each matched row by its id: the same
    /// data as the whole table, but reached one id at a time.
    TableRows(&'static TableKey),
    /// A whole relation: its edges, its payloads, and its component on every
    /// id.
    Relation(&'static RelationKey),
    /// The edges of a relation joined with each matched row by its id: the
    /// same data as the whole relation, but reached one id at a time.
    RelationRows(&'static RelationKey),
}

impl Target {
    /// The target's name.
    const fn path(self) -> &'static str {
        match self {
            Self::Component(k) => k.path(),
            Self::Table(k) | Self::TableRows(k) => k.path(),
            Self::Relation(k) | Self::RelationRows(k) => k.path(),
        }
    }

    /// The table the target reaches, if any.
    const fn table(self) -> Option<&'static TableKey> {
        match self {
            Self::Table(k) | Self::TableRows(k) => Some(k),
            Self::Component(_) | Self::Relation(_) | Self::RelationRows(_) => None,
        }
    }

    /// The relation the target reaches, if any.
    const fn relation(self) -> Option<&'static RelationKey> {
        match self {
            Self::Relation(k) | Self::RelationRows(k) => Some(k),
            Self::Component(_) | Self::Table(_) | Self::TableRows(_) => None,
        }
    }

    /// Whether the target is reached one matched row at a time, so two
    /// queries matching no archetype in common reach disjoint parts of it.
    const fn per_row(self) -> bool {
        matches!(
            self,
            Self::Component(_) | Self::TableRows(_) | Self::RelationRows(_)
        )
    }

    /// The component the target reaches, if any.
    const fn component(self) -> Option<&'static ComponentKey> {
        match self {
            Self::Component(k) => Some(k),
            Self::Table(_) | Self::TableRows(_) => None,
            Self::Relation(k) | Self::RelationRows(k) => Some(k.component()),
        }
    }

    const fn same(self, other: Self) -> bool {
        if let (Some(a), Some(b)) = (self.table(), other.table()) {
            return str_eq(a.path(), b.path());
        }
        if let (Some(a), Some(b)) = (self.relation(), other.relation()) {
            return str_eq(a.path(), b.path());
        }
        match (self.component(), other.component()) {
            (Some(a), Some(b)) => str_eq(a.path(), b.path()),
            _ => false,
        }
    }
}

/// Which archetypes a query term matches, as far as the components they
/// must and must not hold.
#[derive(Clone, Copy)]
pub enum Match {
    Any,
    /// Holds every one of these components.
    Has(&'static [&'static ComponentKey]),
    /// Holds none of these components.
    Lacks(&'static [&'static ComponentKey]),
    All(&'static [Match]),
}

/// One query of a combination: what it accesses, and what its data and
/// filter match.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Term {
    pub access: Access,
    pub data: Match,
    pub filter: Match,
}

/// The most targets, or matched components, one query may have.
const MAX: usize = 64;

/// Fails compilation of every instantiation where `access` writes a target
/// that it also reads or writes elsewhere, reporting the target's path. A
/// neighbor's read of a target reached one row at a time may share it with
/// the matched row's write: the two are different rows, and one query yields
/// one item at a time.
pub(crate) const fn check(access: &Access) {
    let (leaves, len) = leaves(access);

    let mut i = 0;
    while i < len {
        let mut j = i + 1;
        while j < len {
            if let (Some(a), Some(b)) = (leaves[i], leaves[j])
                && (a.writes || b.writes)
                && a.target.same(b.target)
                && !((a.neighbor != b.neighbor) && a.target.per_row() && b.target.per_row())
            {
                panic!("{}", a.target.path());
            }
            j += 1;
        }
        i += 1;
    }
}

/// Fails compilation of every instantiation where one of `terms` fails
/// `check`, or where a target written by one term is accessed by another.
/// Two terms whose matches cannot hold for the same archetype may access the
/// same component, or table rows, of their rows.
pub(crate) const fn check_combined(terms: &[Term]) {
    let mut i = 0;
    while i < terms.len() {
        check(&terms[i].access);
        let mut j = i + 1;
        while j < terms.len() {
            check_pair(&terms[i], &terms[j]);
            j += 1;
        }
        i += 1;
    }
}

/// Fails compilation where `a` and `b` access one target and either writes
/// it, unless both reach it one matched row at a time and their matches are
/// disjoint. A neighbor's read reaches rows outside the matches, so
/// disjoint matches never excuse it.
const fn check_pair(a: &Term, b: &Term) {
    let (a_leaves, a_len) = leaves(&a.access);
    let (b_leaves, b_len) = leaves(&b.access);
    let disjoint = disjoint(a, b);

    let mut i = 0;
    while i < a_len {
        let mut j = 0;
        while j < b_len {
            if let (Some(x), Some(y)) = (a_leaves[i], b_leaves[j])
                && (x.writes || y.writes)
                && x.target.same(y.target)
                && !(disjoint
                    && !x.neighbor
                    && !y.neighbor
                    && x.target.per_row()
                    && y.target.per_row())
            {
                panic!("{}", x.target.path());
            }
            j += 1;
        }
        i += 1;
    }
}

/// Whether no archetype matches both `a` and `b`: one holds a component the
/// other lacks.
const fn disjoint(a: &Term, b: &Term) -> bool {
    let a = components(a);
    let b = components(b);
    excludes(&a, &b) || excludes(&b, &a)
}

/// The components a term's matches require and forbid.
struct Components {
    has: [Option<&'static ComponentKey>; MAX],
    has_len: usize,
    lacks: [Option<&'static ComponentKey>; MAX],
    lacks_len: usize,
}

const fn components(term: &Term) -> Components {
    let mut c = Components {
        has: [None; MAX],
        has_len: 0,
        lacks: [None; MAX],
        lacks_len: 0,
    };
    flatten_match(&term.data, &mut c);
    flatten_match(&term.filter, &mut c);
    c
}

/// Whether some component `a` requires is one `b` forbids.
const fn excludes(a: &Components, b: &Components) -> bool {
    let mut i = 0;
    while i < a.has_len {
        let mut j = 0;
        while j < b.lacks_len {
            if let (Some(x), Some(y)) = (a.has[i], b.lacks[j])
                && str_eq(x.path(), y.path())
            {
                return true;
            }
            j += 1;
        }
        i += 1;
    }
    false
}

const fn flatten_match(m: &Match, c: &mut Components) {
    match *m {
        Match::Any => {}
        Match::Has(keys) => {
            let mut i = 0;
            while i < keys.len() {
                assert!(c.has_len < MAX, "a query matches too many components");
                c.has[c.has_len] = Some(keys[i]);
                c.has_len += 1;
                i += 1;
            }
        }
        Match::Lacks(keys) => {
            let mut i = 0;
            while i < keys.len() {
                assert!(c.lacks_len < MAX, "a query matches too many components");
                c.lacks[c.lacks_len] = Some(keys[i]);
                c.lacks_len += 1;
                i += 1;
            }
        }
        Match::All(all) => {
            let mut i = 0;
            while i < all.len() {
                flatten_match(&all[i], c);
                i += 1;
            }
        }
    }
}
/// One target an access reaches.
#[derive(Clone, Copy)]
struct Leaf {
    target: Target,
    writes: bool,
    /// Whether it is reached on a row other than the matched one.
    neighbor: bool,
}

/// Every target `access` reaches, and how many.
const fn leaves(access: &Access) -> ([Option<Leaf>; MAX], usize) {
    let mut leaves = [None; MAX];
    let mut len = 0;
    flatten(access, false, &mut leaves, &mut len);
    (leaves, len)
}

/// Appends every target `access` reaches to `leaves`, marked as a
/// neighbor's when `neighbor` is set or `access` is under a neighbor.
const fn flatten(
    access: &Access,
    neighbor: bool,
    leaves: &mut [Option<Leaf>; MAX],
    len: &mut usize,
) {
    let (target, writes) = match *access {
        Access::Nothing => return,
        Access::Read(target) => (target, false),
        Access::Write(target) => (target, true),
        Access::All(all) => {
            let mut i = 0;
            while i < all.len() {
                flatten(&all[i], neighbor, leaves, len);
                i += 1;
            }
            return;
        }
        Access::Neighbor(inner) => {
            flatten(inner, true, leaves, len);
            return;
        }
    };
    let leaf = Leaf {
        target,
        writes,
        neighbor,
    };

    assert!(*len < MAX, "a query accesses too many targets");
    leaves[*len] = Some(leaf);
    *len += 1;
}
