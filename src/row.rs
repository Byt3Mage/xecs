use crate::{
    InvalidValue,
    archetype::TableData,
    component::{ComponentId, registry::Components},
    id::allocator::{IdsExhausted, NotAlive},
};

/// Values for every sized field of one set, written into one row.
///
/// # Safety
/// `write` writes, for each sized field `i` of the set in field order, a
/// valid value of that field's component to column `writes[i]` at `row`.
pub(crate) unsafe trait RowSource {
    /// # Safety
    /// - `writes` holds one column of `data` per sized field of the set, in
    ///   field order, storing that field's component.
    /// - `row` is within `data`'s capacity.
    unsafe fn write(self, data: &mut TableData, writes: &[u32], row: u32);
}

/// A runtime-built row could not be written. Nothing was written.
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum RowError {
    #[error(transparent)]
    NotAlive(#[from] NotAlive),
    #[error(transparent)]
    IdsExhausted(#[from] IdsExhausted),
    #[error("{0} is not a registered component")]
    UnknownComponent(ComponentId),
    #[error("{0} is given more than once")]
    Repeated(ComponentId),
    #[error("the repr of {component} is {expected} bytes, not {got}")]
    WrongSize {
        component: ComponentId,
        expected: usize,
        got: usize,
    },
    #[error("the repr of {component} is not a valid value: {invalid} ")]
    Invalid {
        component: ComponentId,
        invalid: InvalidValue,
    },
    #[error("the repr of {0} does not convert to a column value")]
    Convert(ComponentId),
}

/// The values of a row built at runtime, one per component, each as the
/// bytes of its repr.
#[derive(Debug, Clone, Default)]
pub struct RowBuf {
    /// Components given so far, ascending.
    ids: Vec<ComponentId>,
    /// `(offset, len)` of each component's repr in `bytes`, parallel to `ids`.
    spans: Vec<(u32, u32)>,
    bytes: Vec<u8>,
}

impl RowBuf {
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Removes every value, keeping the allocations.
    #[inline]
    pub fn clear(&mut self) {
        self.ids.clear();
        self.spans.clear();
        self.bytes.clear();
    }

    /// The components given so far, ascending.
    #[inline]
    pub fn components(&self) -> &[ComponentId] {
        &self.ids
    }

    /// Gives `component` the value whose repr is `repr`. A tag's repr is
    /// empty. The repr is checked when the row is written.
    pub fn put(&mut self, component: ComponentId, repr: &[u8]) -> Result<&mut Self, RowError> {
        let Err(pos) = self.ids.binary_search(&component) else {
            return Err(RowError::Repeated(component));
        };
        let offset = self.bytes.len() as u32;
        self.bytes.extend_from_slice(repr);
        self.ids.insert(pos, component);
        self.spans.insert(pos, (offset, repr.len() as u32));
        Ok(self)
    }
}

/// The column values of a checked row, for each sized field of its set in
/// field order.
#[derive(Default)]
pub(crate) struct Staged {
    bytes: Vec<u8>,
    lens: Vec<u32>,
}

impl Staged {
    /// Checks each repr of `row` against its component's shape, converts it
    /// to the column value, and interns the row's set. On error, nothing is
    /// interned.
    pub(crate) fn stage(&mut self, row: &RowBuf, components: &Components) -> Result<(), RowError> {
        self.bytes.clear();
        self.lens.clear();

        for (&component, &(offset, len)) in row.ids.iter().zip(&row.spans) {
            let info = components
                .get(component)
                .ok_or(RowError::UnknownComponent(component))?;

            let repr = &row.bytes[(offset as usize)..((offset + len) as usize)];

            if repr.len() != info.shape.size() {
                return Err(RowError::WrongSize {
                    component,
                    expected: info.shape.size(),
                    got: repr.len(),
                });
            }

            info.shape
                .validate(repr)
                .map_err(|invalid| RowError::Invalid { component, invalid })?;

            let Some(layout) = info.row else { continue };
            let start = self.bytes.len();

            match info.conversion {
                None => self.bytes.extend_from_slice(repr),
                Some(conv) => {
                    self.bytes.resize(start + layout.size(), 0);
                    // SAFETY:
                    // - `repr` is one value of the conversion's repr: it has the
                    //   repr's size and passed its shape's validation.
                    // - the slot at `start` holds one value of its column type.
                    unsafe { conv.from_repr(repr.as_ptr(), self.bytes.as_mut_ptr().add(start), 1) }
                        .map_err(|_| RowError::Convert(component))?;
                }
            }
            self.lens.push(layout.size() as u32);
        }

        Ok(())
    }
}

// SAFETY: `stage` leaves one valid column value per sized component of the
// row, ascending, each of its column's size. That is the field order of the
// row's set.
unsafe impl RowSource for &Staged {
    unsafe fn write(self, data: &mut TableData, writes: &[u32], row: u32) {
        let mut offset = 0;
        for (&col, &len) in writes.iter().zip(&self.lens) {
            let src = self.bytes[offset..].as_ptr();
            // SAFETY: the column stores this field, its rows are `len` bytes,
            // and `row` is within capacity.
            unsafe {
                data.column(col)
                    .row(row)
                    .as_ptr()
                    .copy_from_nonoverlapping(src, len as usize)
            };
            offset += len as usize;
        }
    }
}
