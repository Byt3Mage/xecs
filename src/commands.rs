use std::mem::{self, size_of};

use crate::{
    db::{Database, Relation, SetDef, TableRow, ValuesOf},
    id::{Id, allocator::IdsExhausted},
};

/// Applies one command to a database: the id it acts on and its payload, read
/// unaligned. Returns whether the command did anything.
type ApplyFn = unsafe fn(&mut Database, Id, *const u8) -> bool;

/// One recorded command, followed in the buffer by `len` payload bytes.
#[derive(Clone, Copy)]
struct Header {
    apply: ApplyFn,
    id: Id,
    len: u32,
}

/// Writes recorded for later and applied in order by [`apply`](Self::apply).
/// Record into it through [`record`](Self::record).
#[derive(Default)]
pub struct CommandBuffer {
    /// Each command's header, followed by its payload, both unaligned.
    bytes: Vec<u8>,
}

impl CommandBuffer {
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the buffer holds no commands.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Records into this buffer, reserving the ids it creates from `db`.
    #[inline]
    pub fn record<'a>(&'a mut self, db: &'a Database) -> Commands<'a> {
        Commands { db, buf: self }
    }

    /// Applies every command to `db`, in the order recorded, and empties
    /// the buffer. A command whose ids are not alive when it is applied, or
    /// whose relating fails, does nothing. Returns how many commands did
    /// nothing.
    pub fn apply(&mut self, db: &mut Database) -> usize {
        db.settle();

        let bytes = mem::take(&mut self.bytes);
        let mut skipped = 0;
        let mut at = 0;

        while at < bytes.len() {
            // SAFETY: `at` starts a command: a header followed by the
            // payload its apply function reads.
            unsafe {
                let start = bytes.as_ptr().add(at);
                let header = start.cast::<Header>().read_unaligned();
                let payload = start.add(size_of::<Header>());
                skipped += !(header.apply)(db, header.id, payload) as usize;
                at += size_of::<Header>() + (header.len as usize);
            }
        }

        self.bytes = bytes;
        self.bytes.clear();
        skipped
    }

    /// Appends a command applied by `apply` to `id` with `payload`.
    ///
    /// # Safety
    /// `apply` reads its payload as a `V`.
    unsafe fn push<V: Copy>(&mut self, apply: ApplyFn, id: Id, payload: V) {
        let header = Header {
            apply,
            id,
            len: size_of::<V>() as u32,
        };
        let len = size_of::<Header>() + size_of::<V>();
        self.bytes.reserve(len);

        // SAFETY: `len` bytes past the end are reserved, and are written
        // before the length covers them.
        unsafe {
            let end = self.bytes.as_mut_ptr().add(self.bytes.len());
            end.cast::<Header>().write_unaligned(header);
            end.add(size_of::<Header>())
                .cast::<V>()
                .write_unaligned(payload);
            self.bytes.set_len(self.bytes.len() + len);
        }
    }
}

/// Records commands into a [`CommandBuffer`]. An id it creates is reserved
/// from the `Database`, and becomes live, with no components, when ids are next
/// created or deleted there: when the buffer is applied, at the latest.
pub struct Commands<'a> {
    db: &'a Database,
    buf: &'a mut CommandBuffer,
}

impl Commands<'_> {
    /// Reserves an [Id] with no components.
    #[inline]
    pub fn insert_empty(&mut self) -> Result<Id, IdsExhausted> {
        self.db.ids.reserve()
    }

    /// Reserves an [Id] and records writing `values`, one per component of
    /// `S`, to it.
    #[inline]
    pub fn insert<S: SetDef>(&mut self, values: ValuesOf<S>) -> Result<Id, IdsExhausted> {
        let id = self.db.ids.reserve()?;
        self.write::<S>(id, values);
        Ok(id)
    }

    /// Records writing `values` to `id`'s components of `S`, adding those
    /// `id` lacks.
    #[inline]
    pub fn write<S: SetDef>(&mut self, id: Id, values: ValuesOf<S>) {
        // SAFETY: `write::<S>` reads its payload as `ValuesOf<S>`.
        unsafe { self.buf.push(apply::write::<S>, id, values) };
    }

    /// Records removing `id`'s components of `S`, ignoring any it lacks.
    #[inline]
    pub fn remove<S: SetDef>(&mut self, id: Id) {
        // SAFETY: `remove::<S>` reads no payload.
        unsafe { self.buf.push(apply::remove::<S>, id, ()) };
    }

    /// Records destroying `id`, its row, and its row in every table.
    #[inline]
    pub fn delete(&mut self, id: Id) {
        // SAFETY: `delete` reads no payload.
        unsafe { self.buf.push(apply::delete, id, ()) };
    }

    /// Records putting `row` into `id`'s row of its table, replacing any
    /// row `id` has there.
    #[inline]
    pub fn put<T: TableRow>(&mut self, id: Id, row: T) {
        // SAFETY: `put::<T>` reads its payload as a `T`.
        unsafe { self.buf.push(apply::put::<T>, id, row) };
    }

    /// Records removing `id`'s row of table `T`.
    #[inline]
    pub fn evict<T: TableRow>(&mut self, id: Id) {
        // SAFETY: `evict::<T>` reads no payload.
        unsafe { self.buf.push(apply::evict::<T>, id, ()) };
    }

    /// Records relating `src` to `tgt` in `R`, with the default payload.
    #[inline]
    pub fn relate<R: Relation>(&mut self, src: Id, tgt: Id)
    where
        R::Payload: Default,
    {
        self.relate_with::<R>(src, tgt, R::Payload::default());
    }

    /// Records relating `src` to `tgt` in `R`, with `payload`.
    #[inline]
    pub fn relate_with<R: Relation>(&mut self, src: Id, tgt: Id, payload: R::Payload) {
        // SAFETY: `relate::<R>` reads its payload as `(Id, R::Payload)`.
        unsafe { self.buf.push(apply::relate::<R>, src, (tgt, payload)) };
    }

    /// Records removing the edge from `src` to `tgt` in `R`.
    #[inline]
    pub fn unrelate<R: Relation>(&mut self, src: Id, tgt: Id) {
        // SAFETY: `unrelate::<R>` reads its payload as an `Id`.
        unsafe { self.buf.push(apply::unrelate::<R>, src, tgt) };
    }

    /// Records replacing the payload of the edge from `src` to `tgt` in `R`.
    #[inline]
    pub fn set_payload<R: Relation>(&mut self, src: Id, tgt: Id, payload: R::Payload) {
        // SAFETY: `set_payload::<R>` reads its payload as `(Id, R::Payload)`.
        unsafe { self.buf.push(apply::set_payload::<R>, src, (tgt, payload)) };
    }
}

/// The apply function of each command. Each reads its payload unaligned.
mod apply {
    use super::*;

    /// # Safety
    /// `payload` points to a `ValuesOf<S>`.
    pub(super) unsafe fn write<S: SetDef>(db: &mut Database, id: Id, payload: *const u8) -> bool {
        // SAFETY: forwarded from the caller.
        db.write::<S>(id, unsafe {
            payload.cast::<ValuesOf<S>>().read_unaligned()
        })
        .is_ok()
    }

    pub(super) unsafe fn remove<S: SetDef>(db: &mut Database, id: Id, _: *const u8) -> bool {
        db.remove::<S>(id).is_ok()
    }

    pub(super) unsafe fn delete(db: &mut Database, id: Id, _: *const u8) -> bool {
        db.delete(id).is_ok()
    }

    /// # Safety
    /// `payload` points to a `T`.
    pub(super) unsafe fn put<T: TableRow>(db: &mut Database, id: Id, payload: *const u8) -> bool {
        // SAFETY: forwarded from the caller.
        db.put(id, unsafe { payload.cast::<T>().read_unaligned() })
            .is_ok()
    }

    pub(super) unsafe fn evict<T: TableRow>(db: &mut Database, id: Id, _: *const u8) -> bool {
        db.is_alive(id) && {
            db.evict::<T>(id);
            true
        }
    }

    /// # Safety
    /// `payload` points to an `(Id, R::Payload)`.
    pub(super) unsafe fn relate<R: Relation>(
        db: &mut Database,
        src: Id,
        payload: *const u8,
    ) -> bool {
        // SAFETY: forwarded from the caller.
        let (tgt, payload) = unsafe { payload.cast::<(Id, R::Payload)>().read_unaligned() };
        db.relate_with::<R>(src, tgt, payload).is_ok()
    }

    /// # Safety
    /// `payload` points to an `Id`.
    pub(super) unsafe fn unrelate<R: Relation>(
        db: &mut Database,
        src: Id,
        payload: *const u8,
    ) -> bool {
        // SAFETY: forwarded from the caller.
        let tgt = unsafe { payload.cast::<Id>().read_unaligned() };
        db.unrelate::<R>(src, tgt).is_ok()
    }

    /// # Safety
    /// `payload` points to an `(Id, R::Payload)`.
    pub(super) unsafe fn set_payload<R: Relation>(
        db: &mut Database,
        src: Id,
        payload: *const u8,
    ) -> bool {
        // SAFETY: forwarded from the caller.
        let (tgt, payload) = unsafe { payload.cast::<(Id, R::Payload)>().read_unaligned() };
        db.set_payload::<R>(src, tgt, payload).is_ok()
    }
}
