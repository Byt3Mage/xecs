use std::{
    alloc::Layout,
    marker::PhantomData,
    mem,
    ptr::NonNull,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{
    id::{
        Id, IdMap,
        allocator::{EntryFlags, NotAlive},
    },
    macros::declare_id,
    memory::{RawBlock, RowLayout, TableData},
    schema::{DataType, DefaultFn, Native, Shape},
    storage::{
        Storage,
        component::{Component, ComponentDef, ComponentId, ComponentKey, unassigned},
        set::RowSource,
    },
    utils::KeySlot,
};

declare_id!(RelationId, "R");

/// How many edges one side of a relation may have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Arity {
    One,
    Many,
}

/// Whether following a relation's edges may lead back to where it started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cycles {
    Allowed,
    /// Relating fails when the new edge would close a cycle.
    Forbidden,
}

/// What happens to the sources of a deleted target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OnDelete {
    /// Each source loses its edge to the target.
    Remove,
    /// Each source is deleted too.
    Delete,
}

/// The constraints of a relation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RelationDesc {
    /// Edges per source.
    pub targets: Arity,
    /// Edges per target.
    pub sources: Arity,
    pub cycles: Cycles,
    pub on_target_delete: OnDelete,
}

/// What storage needs to store a relation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelationDef {
    pub desc: RelationDesc,
    /// The layout of the value each edge carries.
    pub payload: Layout,
}

impl RelationDef {
    /// Whether an edge of this relation has a layout.
    pub const fn is_valid(&self) -> bool {
        Layout::new::<Id>().extend(self.payload).is_ok()
    }

    /// Where the parts of one edge lie.
    ///
    /// # Panics
    /// Panics if the definition is not valid.
    #[inline(always)]
    pub const fn edge(&self) -> EdgeShape {
        EdgeShape::of(self.payload)
    }

    /// The relation's component on each source with edges: the edge itself
    /// with one target per source, a tag with many.
    #[inline]
    pub const fn component(&self) -> ComponentDef {
        match self.desc.targets {
            Arity::One => ComponentDef::managed(self.edge().layout),
            Arity::Many => ComponentDef::managed(Layout::new::<()>()),
        }
    }
}

/// Where the parts of one edge lie: the target at offset 0, then the
/// payload, laid out as `repr(C)` lays them out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeShape {
    pub layout: Layout,
    pub payload_offset: usize,
    pub payload_size: usize,
}

impl EdgeShape {
    /// The shape of an edge carrying a payload laid out as `payload`.
    ///
    /// # Panics
    /// Panics if the edge's size overflows.
    #[inline(always)]
    pub const fn of(payload: Layout) -> Self {
        match Layout::new::<Id>().extend(payload) {
            Ok((layout, payload_offset)) => Self {
                layout: layout.pad_to_align(),
                payload_offset,
                payload_size: payload.size(),
            },
            Err(_) => panic!("an edge's size overflows"),
        }
    }

    /// Writes an edge to `target`, carrying the payload at `payload`, to
    /// `dst`.
    ///
    /// # Safety
    /// `dst` is writable and aligned for one edge, and `payload` points to
    /// one valid payload value.
    #[inline(always)]
    unsafe fn write(self, dst: NonNull<u8>, target: Id, payload: *const u8) {
        // SAFETY: the target lies at offset 0 and the payload at its offset,
        // both within the edge.
        unsafe {
            dst.cast::<Id>().write(target);
            payload
                .copy_to_nonoverlapping(dst.add(self.payload_offset).as_ptr(), self.payload_size);
        }
    }

    /// Replaces the payload of the edge at `edge` with the one at `payload`.
    ///
    /// # Safety
    /// `edge` is a written edge, and `payload` points to one valid payload
    /// value.
    #[inline(always)]
    unsafe fn write_payload(self, edge: NonNull<u8>, payload: *const u8) {
        // SAFETY: the payload lies at its offset within the edge.
        unsafe {
            payload
                .copy_to_nonoverlapping(edge.add(self.payload_offset).as_ptr(), self.payload_size)
        };
    }
}

/// One edge of a relation with one target per source, stored as the
/// source's component.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Edge<P> {
    target: Id,
    pub payload: P,
}

impl<P> Edge<P> {
    /// The id the edge points to.
    #[inline(always)]
    pub fn target(&self) -> Id {
        self.target
    }
}

/// The data type of an [`Edge`] whose payload is the data type `P`.
pub struct EdgeOf<P>(PhantomData<fn() -> P>);

// SAFETY: `Edge` is `repr(C)`: the target at offset 0 and the payload at the
// offset `offset_of!` reports, described by `P::SHAPE`.
unsafe impl<P: DataType> DataType for EdgeOf<P> {
    type Data = Edge<P::Data>;
    const SHAPE: &'static Shape = &Shape::structure(
        size_of::<Edge<P::Data>>(),
        align_of::<Edge<P::Data>>(),
        &[
            crate::schema::shape::Field::new("target", 0, <Id as Native>::SHAPE),
            crate::schema::shape::Field::new(
                "payload",
                mem::offset_of!(Edge<P::Data>, payload),
                P::SHAPE,
            ),
        ],
    );
}

/// A static relation: the slot holding its id, its path, which is its
/// identity, what storage registers, and what the schema registers.
#[derive(Debug)]
pub struct RelationKey {
    slot: &'static KeySlot,
    path: &'static str,
    def: RelationDef,
    component: &'static ComponentKey,
    aliases: &'static [&'static str],
    payload: &'static Shape,
    default: Option<DefaultFn>,
}

impl RelationKey {
    #[doc(hidden)]
    pub const fn new(
        slot: &'static KeySlot,
        path: &'static str,
        aliases: &'static [&'static str],
        def: RelationDef,
        payload: &'static Shape,
        default: Option<DefaultFn>,
        component: &'static ComponentKey,
    ) -> Self {
        assert!(def.is_valid(), "an edge's size overflows");
        Self {
            slot,
            path,
            def,
            component,
            aliases,
            payload,
            default,
        }
    }

    /// The relation's id, the same in every storage of the process.
    ///
    /// # Panics
    /// Panics if no storage has been created yet, or the key is not in
    /// `RELATION_KEYS`.
    #[inline(always)]
    pub fn id(&self) -> RelationId {
        match RelationId::from_raw(self.slot.load()) {
            Some(id) => id,
            None => unassigned("relation", self.path),
        }
    }

    #[inline(always)]
    pub(crate) fn slot(&self) -> &'static KeySlot {
        self.slot
    }

    #[inline(always)]
    pub const fn path(&self) -> &'static str {
        self.path
    }

    #[inline(always)]
    pub const fn def(&self) -> RelationDef {
        self.def
    }

    /// The relation's component on each source with edges.
    #[inline(always)]
    pub const fn component(&self) -> &'static ComponentKey {
        self.component
    }

    /// Former paths that still name this relation.
    #[inline(always)]
    pub const fn aliases(&self) -> &'static [&'static str] {
        self.aliases
    }

    /// The shape of the value each edge carries.
    #[inline(always)]
    pub const fn payload(&self) -> &'static Shape {
        self.payload
    }

    /// What hands out the default payload, if the relation has one.
    #[inline(always)]
    pub const fn default(&self) -> Option<DefaultFn> {
        self.default
    }
}

/// Every static relation. A relation's id is its position.
#[linkme::distributed_slice]
pub static RELATION_KEYS: [&'static RelationKey];

/// A relation declared with `schema!`, named by its own type. With one
/// target per source, the type is a component holding the source's
/// [`Edge`]; with many, it is a tag marking that the source has edges.
///
/// # Safety
/// - `DEF`'s payload layout is that of `Payload`.
/// - `RELATION` is in `RELATION_KEYS`, with `DEF` as its definition and
///   `Self::KEY` as its component.
/// - `Self::Data` is `Edge<Self::Payload>` with one target per source, and
///   `Self` with many.
pub unsafe trait Relation: Component {
    /// The value each edge carries.
    type Payload: Copy + Send + Sync + 'static;

    /// The relation's definition.
    const DEF: RelationDef;

    #[doc(hidden)]
    const RELATION: &'static RelationKey;
}

/// A relating operation failed. Nothing was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RelateError {
    #[error(transparent)]
    NotAlive(#[from] NotAlive),
    #[error("{0} is not a relation of this storage")]
    Unknown(RelationId),
    #[error("the edge would close a cycle")]
    Cycle,
}

/// The span of one id's list, in records.
#[derive(Debug, Clone, Copy, Default)]
struct Span {
    start: u32,
    len: u32,
    /// A power of two.
    cap: u32,
}

/// One list of records per id, each contiguous, in one block. A record
/// starts with an `Id`. A list's capacity is a power of two; freed spans are
/// reused by lists of the same capacity.
pub(crate) struct Lists {
    spans: IdMap<Span>,
    record: RowLayout,
    block: RawBlock,
    /// Records `block` has capacity for.
    cap: u32,
    /// Records handed out to spans, freed or not.
    end: u32,
    /// Starts of freed spans, by log2 of their capacity.
    free: Vec<Vec<u32>>,
}

// SAFETY: `Lists` uniquely owns `block`, which holds plain `Copy` values.
unsafe impl Send for Lists {}
// SAFETY: as above; shared access only reads.
unsafe impl Sync for Lists {}

impl Drop for Lists {
    fn drop(&mut self) {
        // SAFETY: `cap` is the block's capacity under `record`.
        unsafe { self.block.dealloc(self.record, self.cap) };
    }
}

impl Lists {
    /// Lists of records laid out as `record`, which starts with an `Id`.
    fn new(record: Layout) -> Self {
        let record = RowLayout::new(record).expect("a record holds an id");
        Self {
            spans: IdMap::default(),
            record,
            block: record.new_block(),
            cap: 0,
            end: 0,
            free: Vec::new(),
        }
    }

    /// The record at `slot`.
    ///
    /// # Safety
    /// `slot` is within capacity.
    #[inline(always)]
    unsafe fn at(&self, slot: u32) -> NonNull<u8> {
        // SAFETY: forwarded from the caller.
        unsafe { self.block.row(self.record.size(), slot) }
    }

    /// `id`'s records: the first, and how many. Dangling when there are none.
    #[inline]
    fn get(&self, id: Id) -> (NonNull<u8>, usize) {
        match self.spans.get(id) {
            // SAFETY: the span is within capacity.
            Some(s) => (unsafe { self.at(s.start) }, s.len as usize),
            None => (self.record.dangling_ptr(), 0),
        }
    }

    /// How many records `id` has.
    #[inline]
    fn len(&self, id: Id) -> usize {
        self.spans.get(id).map_or(0, |s| s.len as usize)
    }

    /// The ids starting `id`'s records.
    fn ids(&self, id: Id) -> impl Iterator<Item = Id> + '_ {
        let (first, len) = self.get(id);
        let size = self.record.size();
        // SAFETY: each of the `len` records starts with an `Id`.
        (0..len).map(move |i| unsafe { first.add(i * size).cast::<Id>().read() })
    }

    /// `id`'s record starting with `item`.
    fn find(&self, id: Id, item: Id) -> Option<NonNull<u8>> {
        let i = self.ids(id).position(|x| x == item)?;
        // SAFETY: record `i` is one of `id`'s records.
        Some(unsafe { self.get(id).0.add(i * self.record.size()) })
    }

    /// The start of a free span of capacity `1 << class`.
    fn alloc(&mut self, class: usize) -> u32 {
        if let Some(start) = self.free.get_mut(class).and_then(Vec::pop) {
            return start;
        }

        let start = self.end;
        self.end = start
            .checked_add(1 << class)
            .expect("relation lists overflow");
        if self.cap < self.end {
            let cap = self.end.max(self.cap.saturating_mul(2));
            // SAFETY: `cap` exceeds the block's capacity.
            unsafe { self.block.grow(self.record, self.cap, cap) };
            self.cap = cap;
        }
        start
    }

    /// Frees the span at `start` of capacity `cap`.
    fn release(&mut self, start: u32, cap: u32) {
        let class = cap.trailing_zeros() as usize;
        if self.free.len() <= class {
            self.free.resize_with(class + 1, Vec::new);
        }
        self.free[class].push(start);
    }

    /// Appends a record to `id`'s list. Returns it, uninitialized.
    fn push(&mut self, id: Id) -> NonNull<u8> {
        let mut span = match self.spans.get(id) {
            Some(s) => s,
            None => Span {
                start: self.alloc(0),
                len: 0,
                cap: 1,
            },
        };

        if span.len == span.cap {
            let start = self.alloc((span.cap.trailing_zeros() + 1) as usize);
            // SAFETY: both spans are within capacity.
            unsafe {
                self.block
                    .shift(self.record.size(), span.start, start, span.len)
            };
            self.release(span.start, span.cap);
            span = Span {
                start,
                len: span.len,
                cap: span.cap * 2,
            };
        }

        let slot = span.start + span.len;
        span.len += 1;
        self.spans.insert(id, span);
        // SAFETY: `slot` is within capacity.
        unsafe { self.at(slot) }
    }

    /// Removes `id`'s record starting with `item`, keeping the others in
    /// order. Returns whether there was one.
    fn remove(&mut self, id: Id, item: Id) -> bool {
        let Some(mut span) = self.spans.get(id) else {
            return false;
        };
        let Some(i) = self.ids(id).position(|x| x == item) else {
            return false;
        };

        let slot = span.start + (i as u32);
        let end = span.start + span.len;
        // SAFETY: the records moved are within the span.
        unsafe {
            self.block
                .shift(self.record.size(), slot + 1, slot, end - slot - 1)
        };

        span.len -= 1;
        match span.len {
            0 => {
                self.release(span.start, span.cap);
                self.spans.remove(id.index);
            }
            _ => self.spans.insert(id, span),
        }
        true
    }

    /// Removes `id`'s list.
    fn clear(&mut self, id: Id) {
        if let Some(span) = self.spans.get(id) {
            self.release(span.start, span.cap);
            self.spans.remove(id.index);
        }
    }
}

/// One registered relation.
pub(crate) struct RelationRecord {
    pub(crate) def: RelationDef,
    /// The relation's component on each source with edges.
    pub(crate) component: ComponentId,
    /// The edges of each source, with many targets per source.
    forward: Lists,
    /// The sources of each target.
    reverse: Lists,
    /// The tick of the last edge added or removed, or payload written.
    written: AtomicU64,
}

impl RelationRecord {
    /// The record of a relation defined by `def`, which is valid, whose
    /// component is `component`.
    pub(crate) fn new(def: RelationDef, component: ComponentId) -> Self {
        Self {
            def,
            component,
            forward: Lists::new(def.edge().layout),
            reverse: Lists::new(Layout::new::<Id>()),
            written: AtomicU64::new(0),
        }
    }

    /// Records a write to the relation at `tick`.
    #[inline(always)]
    pub(crate) fn stamp(&self, tick: u64) {
        self.written.store(tick, Ordering::Relaxed);
    }

    /// The tick of the last write to the relation.
    #[inline(always)]
    pub(crate) fn written(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
    }
}

/// The edge component of a source, written whole.
struct EdgeValue {
    edge: EdgeShape,
    target: Id,
    payload: *const u8,
}

// SAFETY: a relation with one target per source has one component in its
// set, the edge, which has a column, and is written whole.
unsafe impl RowSource for EdgeValue {
    #[inline(always)]
    unsafe fn write(self, data: &mut TableData, writes: &[u32], row: u32) {
        // SAFETY: the column stores edges, `row` is within capacity, and
        // `payload` points to one valid payload value.
        unsafe {
            let dst = data.column(writes[0]).row(row);
            self.edge.write(dst, self.target, self.payload);
        }
    }
}

impl Storage {
    /// Relates `src` to `tgt` in `rel`, with the payload at `payload`. With
    /// one target per source, `src`'s edge is replaced; with one source per
    /// target, `tgt`'s edge is replaced. Relating an existing edge replaces
    /// its payload.
    ///
    /// # Safety
    /// `def` is `rel`'s definition, and `payload` points to one valid value
    /// of its payload.
    #[inline(always)]
    pub(crate) unsafe fn relate_def(
        &mut self,
        rel: RelationId,
        def: RelationDef,
        src: Id,
        tgt: Id,
        payload: *const u8,
    ) -> Result<(), RelateError> {
        let edge = def.edge();
        self.ids.row(src)?;
        self.ids.row(tgt)?;

        if (def.desc.cycles == Cycles::Forbidden)
            && ((src == tgt) || self.reaches(rel, def, tgt, src))
        {
            return Err(RelateError::Cycle);
        }

        self.relations[rel].stamp(self.tick);

        if let Some(e) = self.find_edge_mut(rel, def, src, tgt) {
            // SAFETY: `e` is an edge, and `payload` is as the caller states.
            unsafe { edge.write_payload(e, payload) };
            return Ok(());
        }

        if def.desc.targets == Arity::One
            && let Some(old) = self.target_of(rel, src)
        {
            self.relations[rel].reverse.remove(old, src);
        }
        if def.desc.sources == Arity::One
            && let Some(&old) = self.sources(rel, tgt).first()
        {
            self.unrelate_def(rel, def, old, tgt);
        }

        // SAFETY: `src` is live, and `payload` is as the caller states.
        unsafe { self.add_edge(rel, def, src, tgt, payload) };
        // SAFETY: the reverse lists hold ids.
        unsafe {
            self.relations[rel]
                .reverse
                .push(tgt)
                .cast::<Id>()
                .write(src)
        };

        self.ids.mark(src, EntryFlags::IN_RELATIONS)?;
        self.ids.mark(tgt, EntryFlags::IN_RELATIONS)?;
        Ok(())
    }

    /// Removes the edge from `src` to `tgt` in `rel`. Returns whether there
    /// was one.
    ///
    /// `def` is `rel`'s definition.
    #[inline(always)]
    pub(crate) fn unrelate_def(
        &mut self,
        rel: RelationId,
        def: RelationDef,
        src: Id,
        tgt: Id,
    ) -> bool {
        if self.find_edge(rel, def, src, tgt).is_none() {
            return false;
        }
        self.remove_edge(rel, def, src, tgt);
        let record = &mut self.relations[rel];
        record.reverse.remove(tgt, src);
        record.stamp(self.tick);
        true
    }

    /// `id`'s edges in `rel`, in the order they were added: the first, and
    /// how many. Dangling when there are none.
    ///
    /// `def` is `rel`'s definition.
    #[inline(always)]
    pub(crate) fn edges_def(
        &self,
        rel: RelationId,
        def: RelationDef,
        id: Id,
    ) -> (NonNull<u8>, usize) {
        let record = &self.relations[rel];
        match def.desc.targets {
            Arity::One => match self.component_ptr(record.component, id) {
                Some(e) => (e, 1),
                None => (def.edge().layout.dangling_ptr(), 0),
            },
            Arity::Many => record.forward.get(id),
        }
    }

    /// The sources of `id`'s incoming edges in `rel`, in the order they
    /// were added.
    #[inline]
    pub(crate) fn sources(&self, rel: RelationId, id: Id) -> &[Id] {
        let (first, len) = self.relations[rel].reverse.get(id);
        // SAFETY: the reverse lists hold `len` ids from `first`, unchanged
        // while `self` is borrowed.
        unsafe { std::slice::from_raw_parts(first.cast().as_ptr(), len) }
    }

    /// The edge from `src` to `tgt` in `rel`.
    ///
    /// `def` is `rel`'s definition.
    #[inline(always)]
    pub(crate) fn find_edge(
        &self,
        rel: RelationId,
        def: RelationDef,
        src: Id,
        tgt: Id,
    ) -> Option<NonNull<u8>> {
        let record = &self.relations[rel];
        match def.desc.targets {
            Arity::One => self
                .component_ptr(record.component, src)
                // SAFETY: an edge starts with its target.
                .filter(|e| unsafe { e.cast::<Id>().read() } == tgt),
            Arity::Many => record.forward.find(src, tgt),
        }
    }

    /// The edge from `src` to `tgt` in `rel`, for writing its payload. With
    /// one target per source, the edge column is stamped.
    ///
    /// `def` is `rel`'s definition.
    #[inline(always)]
    pub(crate) fn find_edge_mut(
        &self,
        rel: RelationId,
        def: RelationDef,
        src: Id,
        tgt: Id,
    ) -> Option<NonNull<u8>> {
        let record = &self.relations[rel];
        match def.desc.targets {
            Arity::One => {
                let r = self.ids.row(src).ok()?;
                let archetype = &self.archetypes[r.archetype];
                let column = archetype.column(archetype.column_index(record.component)?);
                // SAFETY: `r.row` is a live row of the archetype.
                let e = unsafe { column.row(r.row) };
                // SAFETY: an edge starts with its target.
                if unsafe { e.cast::<Id>().read() } != tgt {
                    return None;
                }
                column.stamp(self.tick);
                Some(e)
            }
            Arity::Many => record.forward.find(src, tgt),
        }
    }

    /// The target of `id`'s edge in `rel`, which has one target per source.
    #[inline]
    fn target_of(&self, rel: RelationId, id: Id) -> Option<Id> {
        let e = self.component_ptr(self.relations[rel].component, id)?;
        // SAFETY: an edge starts with its target.
        Some(unsafe { e.cast::<Id>().read() })
    }

    /// Whether following `rel`'s edges from `from` reaches `to`.
    ///
    /// `def` is `rel`'s definition.
    #[inline(always)]
    fn reaches(&mut self, rel: RelationId, def: RelationDef, from: Id, to: Id) -> bool {
        match def.desc.targets {
            Arity::One => self.reaches_one(rel, from, to),
            Arity::Many => self.reaches_many(rel, from, to),
        }
    }

    /// Whether the chain of `rel`'s edges from `from` reaches `to`. `rel` has
    /// one target per source and no cycles.
    fn reaches_one(&self, rel: RelationId, from: Id, to: Id) -> bool {
        let mut at = from;
        while let Some(next) = self.target_of(rel, at) {
            if next == to {
                return true;
            }
            at = next;
        }
        false
    }

    /// Whether following `rel`'s edges from `from` reaches `to`. `rel` has
    /// many targets per source.
    fn reaches_many(&mut self, rel: RelationId, from: Id, to: Id) -> bool {
        let mut stack = mem::take(&mut self.scratch.stack);
        let mut seen = mem::take(&mut self.scratch.seen);
        stack.push(from);

        let forward = &self.relations[rel].forward;
        let mut found = false;
        'search: while let Some(at) = stack.pop() {
            for next in forward.ids(at) {
                if next == to {
                    found = true;
                    break 'search;
                }
                if seen.insert(next) {
                    stack.push(next);
                }
            }
        }

        stack.clear();
        seen.clear();
        self.scratch.stack = stack;
        self.scratch.seen = seen;
        found
    }

    /// Adds the edge from `src` to `tgt`, which `src` lacks, carrying the
    /// payload at `payload`. With one target per source, it replaces `src`'s
    /// edge.
    ///
    /// # Safety
    /// `def` is `rel`'s definition, `src` is live, and `payload` points to
    /// one valid payload value.
    #[inline(always)]
    unsafe fn add_edge(
        &mut self,
        rel: RelationId,
        def: RelationDef,
        src: Id,
        tgt: Id,
        payload: *const u8,
    ) {
        let edge = def.edge();
        let record = &mut self.relations[rel];
        let set = self.components[record.component].single;

        if def.desc.targets == Arity::Many {
            let first = record.forward.len(src) == 0;
            // SAFETY: the record is one of `src`'s edges, and `payload` is as
            // the caller states.
            unsafe { edge.write(record.forward.push(src), tgt, payload) };
            if first {
                let r = self.ids.row(src).expect("`src` is live");
                // SAFETY: `r` is live, and the set holds only the relation's
                // tag.
                unsafe { self.write_at(r, set, ()) };
            }
            return;
        }

        let r = self.ids.row(src).expect("`src` is live");
        let value = EdgeValue {
            edge,
            target: tgt,
            payload,
        };
        // SAFETY: `r` is live, and the set holds only the relation's edge.
        unsafe { self.write_at(r, set, value) };
    }

    /// Removes the edge from `src` to `tgt`, which exists, from `src`'s side
    /// only.
    ///
    /// `def` is `rel`'s definition.
    fn remove_edge(&mut self, rel: RelationId, def: RelationDef, src: Id, tgt: Id) {
        let Ok(r) = self.ids.row(src) else { return };
        let record = &mut self.relations[rel];
        let set = self.components[record.component].single;

        let last = match def.desc.targets {
            Arity::One => true,
            Arity::Many => {
                record.forward.remove(src, tgt);
                record.forward.len(src) == 0
            }
        };
        if last {
            self.remove_at(r, set);
        }
    }

    /// Removes every edge from and to `id`, which is live and about to be
    /// deleted. Sources deleted with their target are pushed to `doomed`.
    pub(crate) fn clear_edges(&mut self, id: Id, doomed: &mut Vec<Id>) {
        let mut ids = mem::take(&mut self.scratch.ids);

        for rel in self.relations.ids_from(0) {
            let def = self.relations[rel].def;
            let (first, len) = self.edges_def(rel, def, id);
            let size = def.edge().layout.size();

            ids.clear();
            // SAFETY: each of the `len` edges starts with its target.
            ids.extend((0..len).map(|i| unsafe { first.add(i * size).cast::<Id>().read() }));
            let record = &mut self.relations[rel];
            for &t in &ids {
                record.reverse.remove(t, id);
            }
            record.forward.clear(id);

            ids.clear();
            ids.extend_from_slice(self.sources(rel, id));
            let record = &mut self.relations[rel];
            record.reverse.clear(id);
            if (len > 0) || !ids.is_empty() {
                record.stamp(self.tick);
            }
            match def.desc.on_target_delete {
                OnDelete::Remove => {
                    for &s in &ids {
                        self.remove_edge(rel, def, s, id);
                    }
                }
                OnDelete::Delete => doomed.extend_from_slice(&ids),
            }
        }

        self.scratch.ids = ids;
    }

    /// Relation `R`.
    #[inline]
    pub fn relation<R: Relation>(&self) -> RelRef<'_, R> {
        // SAFETY: `self` is borrowed for as long as the result, so nothing
        // writes `R`.
        unsafe { RelRef::new(self) }
    }

    /// Relation `R`, with writable payloads.
    #[inline]
    pub fn relation_mut<R: Relation>(&mut self) -> RelMut<'_, R> {
        // SAFETY: `self` is borrowed uniquely for as long as the result.
        unsafe { RelMut::new(self) }
    }
}

/// Relation `R`, read-only.
pub struct RelRef<'a, R> {
    storage: &'a Storage,
    rel: RelationId,
    marker: PhantomData<fn() -> R>,
}

impl<R> Clone for RelRef<'_, R> {
    #[inline(always)]
    fn clone(&self) -> Self {
        *self
    }
}

impl<R> Copy for RelRef<'_, R> {}

impl<'a, R: Relation> RelRef<'a, R> {
    /// # Safety
    /// Nothing writes `R`'s edges while the result lives.
    #[inline(always)]
    pub(crate) unsafe fn new(storage: &'a Storage) -> Self {
        Self {
            storage,
            rel: R::RELATION.id(),
            marker: PhantomData,
        }
    }

    /// `id`'s edges, in the order they were added.
    #[inline]
    pub fn edges(&self, id: Id) -> &'a [Edge<R::Payload>] {
        let def = R::DEF;
        let (first, len) = self.storage.edges_def(self.rel, def, id);
        // SAFETY: the edges are `Edge<R::Payload>`s, laid out as `R`'s edge
        // shape lays them out, and nothing writes them while `'a` lasts.
        unsafe { std::slice::from_raw_parts(first.cast().as_ptr(), len) }
    }

    /// The sources of `id`'s incoming edges, in the order they were added.
    #[inline]
    pub fn sources(&self, id: Id) -> &'a [Id] {
        self.storage.sources(self.rel, id)
    }

    /// The payload of the edge from `src` to `tgt`.
    #[inline]
    pub fn payload(&self, src: Id, tgt: Id) -> Option<&'a R::Payload> {
        let def = R::DEF;
        let e = self.storage.find_edge(self.rel, def, src, tgt)?;
        // SAFETY: the edge is an `Edge<R::Payload>`, and nothing writes it
        // while `'a` lasts.
        Some(unsafe { &e.cast::<Edge<R::Payload>>().as_ref().payload })
    }
}

/// Relation `R`, with writable payloads.
pub struct RelMut<'a, R> {
    inner: RelRef<'a, R>,
}

impl<'a, R: Relation> RelMut<'a, R> {
    /// # Safety
    /// Nothing else accesses `R`'s edges while the result lives.
    #[inline(always)]
    pub(crate) unsafe fn new(storage: &'a Storage) -> Self {
        storage.relations[R::RELATION.id()].stamp(storage.tick);
        Self {
            // SAFETY: forwarded from the caller.
            inner: unsafe { RelRef::new(storage) },
        }
    }

    /// `id`'s edges, in the order they were added.
    #[inline]
    pub fn edges(&self, id: Id) -> &[Edge<R::Payload>] {
        self.inner.edges(id)
    }

    /// The sources of `id`'s incoming edges, in the order they were added.
    #[inline]
    pub fn sources(&self, id: Id) -> &[Id] {
        self.inner.sources(id)
    }

    /// The payload of the edge from `src` to `tgt`.
    #[inline]
    pub fn payload(&self, src: Id, tgt: Id) -> Option<&R::Payload> {
        self.inner.payload(src, tgt)
    }

    /// The payload of the edge from `src` to `tgt`, writable.
    #[inline]
    pub fn payload_mut(&mut self, src: Id, tgt: Id) -> Option<&mut R::Payload> {
        let def = R::DEF;
        let e = self
            .inner
            .storage
            .find_edge_mut(self.inner.rel, def, src, tgt)?;
        // SAFETY: the edge is an `Edge<R::Payload>`, nothing else accesses it,
        // and `self` is borrowed uniquely while the payload lives.
        Some(unsafe { &mut e.cast::<Edge<R::Payload>>().as_mut().payload })
    }
}
