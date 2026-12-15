use std::hash::{BuildHasher, BuildHasherDefault};

use ahash::AHasher;
use hashbrown::HashTable;

/// An interned string: its place in the arena. Two symbols of one arena are
/// equal exactly when their strings are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Sym {
    start: u32,
    len: u32,
}

/// Every string of one schema, stored once, end to end.
#[derive(Default)]
pub(crate) struct Strings {
    buf: String,
    /// Every symbol, hashed by its string.
    index: HashTable<Sym>,
    hasher: BuildHasherDefault<AHasher>,
}

impl Strings {
    /// The hash of `s`, as the arena hashes it.
    #[inline]
    pub(crate) fn hash(&self, s: &str) -> u64 {
        self.hasher.hash_one(s)
    }

    /// The string of `sym`.
    #[inline]
    pub(crate) fn get(&self, sym: Sym) -> &str {
        slice(&self.buf, sym)
    }

    /// The symbol of `s`, interning it if needed.
    ///
    /// # Panics
    /// Panics if the arena would grow past `u32::MAX` bytes.
    pub(crate) fn intern(&mut self, s: &str) -> Sym {
        let hash = self.hash(s);
        let buf = &self.buf;
        if let Some(&sym) = self.index.find(hash, |&sym| slice(buf, sym) == s) {
            return sym;
        }

        let end = self.buf.len() + s.len();
        assert!(
            u32::try_from(end).is_ok(),
            "a schema's strings exceed u32::MAX bytes"
        );
        let sym = Sym {
            start: self.buf.len() as u32,
            len: s.len() as u32,
        };
        self.buf.push_str(s);

        let (buf, hasher) = (&self.buf, &self.hasher);
        self.index
            .insert_unique(hash, sym, |&sym| hasher.hash_one(slice(buf, sym)));
        sym
    }
}

/// The string of `sym` in `buf`.
#[inline(always)]
fn slice(buf: &str, sym: Sym) -> &str {
    let start = sym.start as usize;
    &buf[start..(start + (sym.len as usize))]
}
