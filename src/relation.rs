use std::{alloc::Layout, borrow::Cow, marker::PhantomData, mem, ptr::NonNull, sync::LazyLock};

use ahash::{AHashMap, AHashSet};

use crate::{
    Component, ComponentDesc, ComponentKey, DataType, HasMeta, InvalidValue, Native, Shape,
    archetypes,
    component::{ComponentId, registry::RegisterError},
    ecs::Ecs,
    id::{
        Id, IdMap,
        allocator::{EntryFlags, NotAlive},
    },
    macros::declare_id,
    memory::TableData,
    memory::{RawBlock, RowLayout},
    row::RowSource,
    set::SetId,
    shape::Kind,
    utils::{KeySlot, StaticKey, Statics, is_valid_name},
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

/// The properties of a relation.
#[derive(Debug, Clone, Copy)]
pub struct RelationDesc {
    /// Edges per source.
    pub targets: Arity,
    /// Edges per target.
    pub sources: Arity,
    pub cycles: Cycles,
    pub on_target_delete: OnDelete,
    /// The value each edge carries.
    pub payload: &'static Shape,
}

/// The value stored in a source's component for a relation with one target
/// per source: the target, then the payload.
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

// SAFETY: `Edge` is `repr(C)`: the target at offset 0 and the payload at
// its real offset, found by `offset_of!`, described by `P::SHAPE`.
unsafe impl<P: DataType> DataType for EdgeOf<P> {
    type Data = Edge<P::Data>;
    const SHAPE: &'static Shape = &Shape::structure(
        size_of::<Edge<P::Data>>(),
        align_of::<Edge<P::Data>>(),
        &[
            crate::shape::Field::new("target", 0, <Id as Native>::SHAPE),
            crate::shape::Field::new("payload", mem::offset_of!(Edge<P::Data>, payload), P::SHAPE),
        ],
    );
}

/// The shape of `Edge` with a payload of `payload`, laid out as `Edge` is.
fn edge_shape(payload: &'static Shape) -> Shape {
    let (layout, offset) = Layout::new::<Id>()
        .extend(payload.layout())
        .expect("edge layout overflows");
    let fields = Box::leak(Box::new([
        crate::shape::Field::new("target", 0, <Id as Native>::SHAPE),
        crate::shape::Field::new("payload", offset, payload),
    ]));
    let layout = layout.pad_to_align();
    Shape::structure(layout.size(), layout.align(), fields)
}

/// The offset of the payload in an edge of shape `edge`.
fn payload_offset(edge: &Shape) -> usize {
    match edge.kind() {
        Kind::Struct(fields) => fields[1].offset,
        _ => unreachable!("an edge is a structure"),
    }
}

/// A static relation declared with `schema!`.
#[derive(Debug)]
pub struct RelationKey {
    slot: &'static KeySlot,
    path: &'static str,
    aliases: &'static [&'static str],
    desc: RelationDesc,
    edge: &'static Shape,
    component: &'static ComponentKey,
}

impl RelationKey {
    #[doc(hidden)]
    pub const fn new(
        slot: &'static KeySlot,
        path: &'static str,
        aliases: &'static [&'static str],
        desc: RelationDesc,
        edge: &'static Shape,
        component: &'static ComponentKey,
    ) -> Self {
        Self {
            slot,
            path,
            aliases,
            desc,
            edge,
            component,
        }
    }

    /// The relation's id, identical in every `Ecs`.
    ///
    /// # Panics
    /// Panics if this key is not in `RELATION_KEYS`.
    #[inline(always)]
    pub fn id(&self) -> RelationId {
        match RelationId::from_raw(self.slot.load()) {
            Some(r) => r,
            None => self.init_id(),
        }
    }

    #[cold]
    #[inline(never)]
    fn init_id(&self) -> RelationId {
        statics();
        match RelationId::from_raw(self.slot.load()) {
            Some(r) => r,
            None => panic!("key `{}` is not in RELATION_KEYS", self.path),
        }
    }

    #[inline]
    pub const fn path(&self) -> &'static str {
        self.path
    }

    #[inline]
    pub const fn desc(&self) -> &RelationDesc {
        &self.desc
    }

    /// The shape of one edge: the target, then the payload.
    #[inline]
    pub const fn edge(&self) -> &'static Shape {
        self.edge
    }

    /// The component holding each source's edge, or marking that it has
    /// edges.
    #[inline]
    pub const fn component(&self) -> &'static ComponentKey {
        self.component
    }
}

impl StaticKey for RelationKey {
    const KIND: &'static str = "relation";

    #[inline]
    fn slot(&self) -> &KeySlot {
        self.slot
    }

    #[inline]
    fn path(&self) -> &'static str {
        self.path
    }

    #[inline]
    fn aliases(&self) -> &'static [&'static str] {
        self.aliases
    }
}

/// Every static relation declared with `schema!`.
#[linkme::distributed_slice]
pub static RELATION_KEYS: [&'static RelationKey];

fn statics() -> &'static Statics<RelationKey> {
    static STATICS: LazyLock<Statics<RelationKey>> = LazyLock::new(|| Statics::new(&RELATION_KEYS));
    &STATICS
}

/// Every static relation, sorted by name. A relation's id is its index.
pub fn static_relations() -> &'static [&'static RelationKey] {
    &statics().keys
}

/// A relation declared with `schema!`, named by its own type. With one
/// target per source, the type is a component holding the source's
/// [`Edge`]; with many, it is a tag marking that the source has edges.
///
/// # Safety
/// - `RELATION` is in `RELATION_KEYS`, and its component is `Self::KEY`.
/// - For the data type `P` declared as the payload, `Payload` is `P::Data`,
///   the relation's payload shape is `P::SHAPE`, and its edge shape is
///   `EdgeOf<P>::SHAPE`.
/// - `Self::Data` is `Edge<Self::Payload>` with one target per source, and
///   `Self` with many.
pub unsafe trait Relation: Component {
    /// The value each edge carries: the declared payload, or `Self`.
    type Payload: HasMeta;
    #[doc(hidden)]
    const RELATION: &'static RelationKey;
}

/// A relating operation failed. Nothing was changed.
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum RelateError {
    #[error(transparent)]
    NotAlive(#[from] NotAlive),
    #[error("{0} is not a relation of this ecs")]
    UnknownRelation(RelationId),
    #[error("the edge would close a cycle")]
    Cycle,
    #[error(transparent)]
    Invalid(#[from] InvalidValue),
}

/// A runtime relation could not be registered. Nothing was registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NewRelationError {
    #[error("`{0}` is not a relation name: expected identifiers joined by `::`")]
    InvalidName(Box<str>),
    #[error("relation name `{0}` is already claimed by {1}")]
    NameTaken(Box<str>, RelationId),
    #[error(transparent)]
    Component(#[from] RegisterError),
    #[error("too many relations")]
    TooManyRelations,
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

// SAFETY: `Lists` uniquely owns `block`, which holds plain values laid out by
// a `Shape`.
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

    /// The ids starting `id`'s records.
    fn ids(&self, id: Id) -> impl Iterator<Item = Id> + '_ {
        let (first, len) = self.get(id);
        // SAFETY: each of the `len` records starts with an `Id`.
        (0..len).map(move |i| unsafe { first.add(i * self.record.size()).cast::<Id>().read() })
    }

    /// The slot of `id`'s record starting with `item`.
    fn find(&self, id: Id, item: Id) -> Option<u32> {
        let span = self.spans.get(id)?;
        self.ids(id)
            .position(|i| i == item)
            .map(|i| span.start + (i as u32))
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
            // SAFETY: `cap` is the block's capacity, and the new one exceeds it.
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
        let (Some(mut span), Some(slot)) = (self.spans.get(id), self.find(id, item)) else {
            return false;
        };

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

/// One relation's edges.
pub(crate) struct RelStore {
    pub(crate) name: Cow<'static, str>,
    pub(crate) desc: RelationDesc,
    /// The shape of one edge.
    pub(crate) edge: &'static Shape,
    /// The component on each source with edges.
    pub(crate) component: ComponentId,
    /// The set holding only `component`.
    set: SetId,
    writer: EdgeWriter,
    /// Edges of each source, with many targets per source.
    forward: Lists,
    /// Sources of each target, as ids.
    reverse: Lists,
}

impl RelStore {
    fn new(
        name: Cow<'static, str>,
        desc: RelationDesc,
        edge: &'static Shape,
        component: ComponentId,
        set: SetId,
    ) -> Self {
        Self {
            name,
            desc,
            edge,
            component,
            set,
            writer: EdgeWriter {
                size: edge.size(),
                offset: payload_offset(edge),
                payload: desc.payload,
            },
            forward: Lists::new(edge.layout()),
            reverse: Lists::new(Layout::new::<Id>()),
        }
    }
}

/// The relations of one `Ecs`: every static relation, by its id, followed by
/// the runtime relations.
pub(crate) struct Relations {
    pub(crate) list: Vec<RelStore>,
    /// Names of runtime relations.
    names: AHashMap<Box<str>, RelationId>,
    /// Ids collected while deleting, kept between deletes.
    scratch: Vec<Id>,
}

impl Relations {
    pub(crate) fn new() -> Self {
        let list = static_relations()
            .iter()
            .map(|k| {
                RelStore::new(
                    Cow::Borrowed(k.path),
                    k.desc,
                    k.edge,
                    k.component.id(),
                    SetId::single(k.component),
                )
            })
            .collect();
        Self {
            list,
            names: AHashMap::new(),
            scratch: Vec::new(),
        }
    }

    /// The relation named or aliased `name`.
    #[inline]
    pub(crate) fn find(&self, name: &str) -> Option<RelationId> {
        match statics().find(name) {
            Some(i) => RelationId::from_raw(i),
            None => self.names.get(name).copied(),
        }
    }

    /// The relation `id`, if it is one of this `Ecs`'s.
    #[inline]
    pub(crate) fn get(&self, id: RelationId) -> Option<&RelStore> {
        self.list.get(id.index())
    }
}

/// Registers a runtime relation named `name`, and its component of the same
/// name.
pub(crate) fn new_relation(
    ecs: &mut Ecs,
    name: &str,
    desc: RelationDesc,
) -> Result<RelationId, NewRelationError> {
    if !is_valid_name(name) {
        return Err(NewRelationError::InvalidName(name.into()));
    }
    if let Some(by) = ecs.relations.find(name) {
        return Err(NewRelationError::NameTaken(name.into(), by));
    }
    let id = RelationId::from_raw(ecs.relations.list.len() as u32)
        .ok_or(NewRelationError::TooManyRelations)?;

    let edge: &'static Shape = Box::leak(Box::new(edge_shape(desc.payload)));
    let shape = match desc.targets {
        Arity::One => edge,
        Arity::Many => <() as Native>::SHAPE,
    };

    let component = ecs
        .components
        .new_managed(ComponentDesc::new(name, shape))?;
    let set = ecs.sets.intern(&[component], &ecs.components);

    ecs.relations.names.insert(name.into(), id);
    ecs.relations.list.push(RelStore::new(
        Cow::Owned(name.into()),
        desc,
        edge,
        component,
        set,
    ));
    Ok(id)
}

/// How a relation's edges are written.
#[derive(Clone, Copy)]
struct EdgeWriter {
    /// The size of one edge.
    size: usize,
    /// The payload's offset in an edge.
    offset: usize,
    /// The payload's shape.
    payload: &'static Shape,
}

impl EdgeWriter {
    /// Writes an edge to `target`, with the payload at `payload`, to `dst`,
    /// zeroing its padding.
    ///
    /// # Safety
    /// `dst` is writable for one edge, and `payload` points to one valid
    /// payload value.
    #[inline(always)]
    unsafe fn write(self, dst: *mut u8, target: Id, payload: *const u8) {
        // SAFETY: forwarded from the caller.
        unsafe {
            dst.write_bytes(0, self.size);
            dst.cast::<Id>().write_unaligned(target);
            self.payload.copy_value(payload, dst.add(self.offset));
        }
    }

    /// Replaces the payload of the edge at `dst` with the one at `payload`.
    ///
    /// # Safety
    /// `dst` is an edge written by `write`, and `payload` points to one valid
    /// payload value.
    #[inline(always)]
    unsafe fn replace(self, dst: *mut u8, payload: *const u8) {
        // SAFETY: forwarded from the caller.
        unsafe { self.payload.copy_value(payload, dst.add(self.offset)) };
    }
}

/// A relation's component written to a source: its edge, or nothing for a
/// tag.
struct EdgeRow {
    writer: EdgeWriter,
    target: Id,
    payload: *const u8,
}

// SAFETY: a relation's set holds one component: a tag, which has no column,
// or an edge, written whole.
unsafe impl RowSource for EdgeRow {
    #[inline]
    unsafe fn write(self, data: &mut TableData, writes: &[u32], row: u32) {
        if let Some(&col) = writes.first() {
            // SAFETY: the column stores edges, `row` is within capacity, and
            // `payload` points to one valid payload value.
            unsafe {
                let dst = data.column(col).row(row).as_ptr();
                self.writer.write(dst, self.target, self.payload);
            }
        }
    }
}

/// `id`'s edges in relation `rel`: the first, and how many. Dangling when
/// there are none.
pub(crate) fn edges(ecs: &Ecs, rel: usize, id: Id) -> (NonNull<u8>, usize) {
    let store = &ecs.relations.list[rel];
    match store.desc.targets {
        Arity::One => {
            let column = ecs.ids.row(id).ok().and_then(|r| {
                let archetype = &ecs.archetypes.list[r.archetype];
                let col = archetype.column_index(store.component)?;
                // SAFETY: `r.row` is a live row of the archetype.
                Some((unsafe { archetype.column(col).row(r.row) }, 1))
            });
            column.unwrap_or_else(|| (store.forward.record.dangling_ptr(), 0))
        }
        Arity::Many => store.forward.get(id),
    }
}

/// The sources of `id`'s incoming edges in relation `rel`.
#[inline]
pub(crate) fn sources(ecs: &Ecs, rel: usize, id: Id) -> &[Id] {
    let (first, len) = ecs.relations.list[rel].reverse.get(id);
    // SAFETY: the reverse lists hold `Id`s, which live as long as `ecs` is
    // unchanged.
    unsafe { std::slice::from_raw_parts(first.cast().as_ptr(), len) }
}

/// The targets of `id`'s edges in relation `rel`.
fn targets(ecs: &Ecs, rel: usize, id: Id) -> impl Iterator<Item = Id> + '_ {
    let stride = ecs.relations.list[rel].edge.size();
    let (first, len) = edges(ecs, rel, id);
    // SAFETY: each of the `len` edges starts with its target.
    (0..len).map(move |i| unsafe { first.add(i * stride).cast::<Id>().read() })
}

/// The edge from `src` to `tgt` in relation `rel`.
pub(crate) fn find_edge(ecs: &Ecs, rel: usize, src: Id, tgt: Id) -> Option<NonNull<u8>> {
    let i = targets(ecs, rel, src).position(|t| t == tgt)?;
    let stride = ecs.relations.list[rel].edge.size();
    // SAFETY: edge `i` is one of `src`'s edges.
    Some(unsafe { edges(ecs, rel, src).0.add(i * stride) })
}

/// The target of `id`'s only edge in relation `rel`, which has one target
/// per source.
#[inline]
fn target_of(ecs: &Ecs, rel: usize, id: Id) -> Option<Id> {
    match edges(ecs, rel, id) {
        // SAFETY: an edge starts with its target.
        (e, 1) => Some(unsafe { e.cast::<Id>().read() }),
        _ => None,
    }
}

/// Whether following relation `rel`'s edges from `from` reaches `to`.
fn reaches(ecs: &Ecs, rel: usize, from: Id, to: Id) -> bool {
    match ecs.relations.list[rel].desc.targets {
        Arity::One => {
            let mut at = from;
            while let Some(next) = target_of(ecs, rel, at) {
                if next == to {
                    return true;
                }
                at = next;
            }
            false
        }
        Arity::Many => {
            let mut seen = AHashSet::new();
            let mut stack = vec![from];
            while let Some(at) = stack.pop() {
                for next in targets(ecs, rel, at) {
                    if next == to {
                        return true;
                    }
                    if seen.insert(next) {
                        stack.push(next);
                    }
                }
            }
            false
        }
    }
}

/// Adds the edge from `src` to `tgt`, which `src` lacks, with the payload at
/// `payload`. With one target per source, it replaces `src`'s edge.
///
/// # Safety
/// `src` is live, and `payload` points to one valid payload value.
unsafe fn set_edge(ecs: &mut Ecs, rel: usize, src: Id, tgt: Id, payload: *const u8) {
    let store = &mut ecs.relations.list[rel];
    let (set, writer) = (store.set, store.writer);

    if store.desc.targets == Arity::Many {
        let first = store.forward.get(src).1 == 0;
        // SAFETY: the record is `src`'s, and forwarded from the caller.
        unsafe { writer.write(store.forward.push(src).as_ptr(), tgt, payload) };
        if !first {
            return;
        }
    }

    let r = ecs.ids.row(src).expect("`src` is live");
    let row = EdgeRow {
        writer,
        target: tgt,
        payload,
    };
    // SAFETY: `r` is live, and `row` writes the one component of `set`.
    unsafe { archetypes::write(ecs, r, set, row) };
}

/// Removes the edge from `src` to `tgt`, which exists, from `src`'s side
/// only.
fn remove_edge(ecs: &mut Ecs, rel: usize, src: Id, tgt: Id) {
    let Ok(r) = ecs.ids.row(src) else { return };
    let store = &mut ecs.relations.list[rel];
    let set = store.set;

    let last = match store.desc.targets {
        Arity::One => true,
        Arity::Many => {
            store.forward.remove(src, tgt);
            store.forward.get(src).1 == 0
        }
    };
    if last {
        archetypes::remove(ecs, r, set);
    }
}

/// Adds `src` to `tgt`'s sources.
#[inline]
fn add_source(store: &mut RelStore, tgt: Id, src: Id) {
    // SAFETY: the reverse lists hold `Id`s.
    unsafe { store.reverse.push(tgt).cast::<Id>().write(src) };
}

/// Removes `src` from `tgt`'s sources.
#[inline]
fn remove_source(store: &mut RelStore, tgt: Id, src: Id) {
    store.reverse.remove(tgt, src);
}

/// Relates `src` to `tgt` in relation `rel`, with the payload at `payload`.
///
/// # Safety
/// `rel` is a relation of `ecs`, and `payload` points to one valid value of
/// its payload shape.
pub(crate) unsafe fn relate(
    ecs: &mut Ecs,
    rel: usize,
    src: Id,
    tgt: Id,
    payload: *const u8,
) -> Result<(), RelateError> {
    ecs.ids.row(src)?;
    ecs.ids.row(tgt)?;

    let desc = ecs.relations.list[rel].desc;
    if (desc.cycles == Cycles::Forbidden) && ((src == tgt) || reaches(ecs, rel, tgt, src)) {
        return Err(RelateError::Cycle);
    }

    if let Some(e) = find_edge(ecs, rel, src, tgt) {
        let writer = ecs.relations.list[rel].writer;
        // SAFETY: `e` is an edge, and forwarded from the caller.
        unsafe { writer.replace(e.as_ptr(), payload) };
        return Ok(());
    }

    if desc.targets == Arity::One
        && let Some(old) = target_of(ecs, rel, src)
    {
        remove_source(&mut ecs.relations.list[rel], old, src);
    }
    if desc.sources == Arity::One
        && let Some(&old) = sources(ecs, rel, tgt).first()
    {
        unrelate(ecs, rel, old, tgt);
    }

    // SAFETY: `src` is live, and forwarded from the caller.
    unsafe { set_edge(ecs, rel, src, tgt, payload) };
    add_source(&mut ecs.relations.list[rel], tgt, src);

    ecs.ids.mark(src, EntryFlags::IN_RELATIONS)?;
    ecs.ids.mark(tgt, EntryFlags::IN_RELATIONS)?;
    Ok(())
}

/// Removes the edge from `src` to `tgt` in relation `rel`. Returns whether
/// there was one.
pub(crate) fn unrelate(ecs: &mut Ecs, rel: usize, src: Id, tgt: Id) -> bool {
    if find_edge(ecs, rel, src, tgt).is_none() {
        return false;
    }
    remove_edge(ecs, rel, src, tgt);
    remove_source(&mut ecs.relations.list[rel], tgt, src);
    true
}

/// Removes every edge from and to `id`, which is live and about to be
/// deleted. Sources deleted with their target are pushed to `doomed`.
pub(crate) fn clear(ecs: &mut Ecs, id: Id, doomed: &mut Vec<Id>) {
    let mut ids = mem::take(&mut ecs.relations.scratch);

    for rel in 0..ecs.relations.list.len() {
        let desc = ecs.relations.list[rel].desc;

        ids.clear();
        ids.extend(targets(ecs, rel, id));
        let store = &mut ecs.relations.list[rel];
        for &t in &ids {
            remove_source(store, t, id);
        }
        store.forward.clear(id);

        ids.clear();
        ids.extend_from_slice(sources(ecs, rel, id));
        ecs.relations.list[rel].reverse.clear(id);
        match desc.on_target_delete {
            OnDelete::Remove => {
                for &s in &ids {
                    remove_edge(ecs, rel, s, id);
                }
            }
            OnDelete::Delete => doomed.extend_from_slice(&ids),
        }
    }

    ecs.relations.scratch = ids;
}

/// Relation `R`, read-only.
pub struct RelRef<'a, R> {
    ecs: &'a Ecs,
    rel: usize,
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
    pub(crate) unsafe fn new(ecs: &'a Ecs) -> Self {
        Self {
            ecs,
            rel: R::RELATION.id().index(),
            marker: PhantomData,
        }
    }

    /// `id`'s edges, in the order they were added.
    #[inline]
    pub fn edges(&self, id: Id) -> &'a [Edge<R::Payload>] {
        let (first, len) = edges(self.ecs, self.rel, id);
        // SAFETY: the edges are `Edge<R::Payload>`s, as `R`'s edge shape lays
        // them out, and nothing writes them while `'a` lasts.
        unsafe { std::slice::from_raw_parts(first.cast().as_ptr(), len) }
    }

    /// The sources of `id`'s incoming edges, in the order they were added.
    #[inline]
    pub fn sources(&self, id: Id) -> &'a [Id] {
        sources(self.ecs, self.rel, id)
    }

    /// The payload of the edge from `src` to `tgt`.
    #[inline]
    pub fn payload(&self, src: Id, tgt: Id) -> Option<&'a R::Payload> {
        self.edges(src)
            .iter()
            .find(|e| e.target == tgt)
            .map(|e| &e.payload)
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
    pub(crate) unsafe fn new(ecs: &'a Ecs) -> Self {
        Self {
            // SAFETY: forwarded from the caller.
            inner: unsafe { RelRef::new(ecs) },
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
        let e = find_edge(self.inner.ecs, self.inner.rel, src, tgt)?;
        // SAFETY: the edge is an `Edge<R::Payload>`, nothing else accesses it,
        // and `self` is borrowed uniquely while the payload lives.
        Some(unsafe { &mut e.cast::<Edge<R::Payload>>().as_mut().payload })
    }
}
