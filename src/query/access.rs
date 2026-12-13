use crate::{ComponentKey, TableKey, utils::str_eq};

/// What a query term reads and writes, checked at compile time.
#[derive(Clone, Copy)]
pub enum Access {
    Nothing,
    Read(Target),
    Write(Target),
    All(&'static [Access]),
}

/// Storage a term accesses.
#[derive(Clone, Copy)]
pub enum Target {
    Component(&'static ComponentKey),
    Table(&'static TableKey),
}

impl Target {
    /// The target's name, unique among targets of its kind.
    const fn path(self) -> &'static str {
        match self {
            Self::Component(k) => k.path(),
            Self::Table(k) => k.path(),
        }
    }

    const fn same(self, other: Self) -> bool {
        match (self, other) {
            (Self::Component(a), Self::Component(b)) => str_eq(a.path(), b.path()),
            (Self::Table(a), Self::Table(b)) => str_eq(a.path(), b.path()),
            _ => false,
        }
    }
}

/// The most targets one query may access.
const MAX_TARGETS: usize = 64;

/// Fails compilation of every instantiation where `access` writes a target
/// that it also reads or writes elsewhere, reporting the target's path.
pub(crate) const fn check(access: &Access) {
    let mut leaves = [None; MAX_TARGETS];
    let mut len = 0;
    flatten(access, &mut leaves, &mut len);

    let mut i = 0;
    while i < len {
        let mut j = i + 1;
        while j < len {
            if let (Some((a, a_writes)), Some((b, b_writes))) = (leaves[i], leaves[j])
                && (a_writes || b_writes)
                && a.same(b)
            {
                panic!("{}", a.path());
            }
            j += 1;
        }
        i += 1;
    }
}

/// Appends every target `access` reaches to `leaves`, with whether it is
/// written.
const fn flatten(
    access: &Access,
    leaves: &mut [Option<(Target, bool)>; MAX_TARGETS],
    len: &mut usize,
) {
    let leaf = match *access {
        Access::Nothing => return,
        Access::Read(target) => (target, false),
        Access::Write(target) => (target, true),
        Access::All(all) => {
            let mut i = 0;
            while i < all.len() {
                flatten(&all[i], leaves, len);
                i += 1;
            }
            return;
        }
    };

    assert!(*len < MAX_TARGETS, "a query accesses too many targets");
    leaves[*len] = Some(leaf);
    *len += 1;
}
