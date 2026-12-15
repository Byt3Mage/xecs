use crate::{
    InvalidValue,
    component::{ComponentId, registry::Components},
    id::allocator::{IdsExhausted, NotAlive},
    memory::TableData,
    types::Types,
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
    #[error("the value of {component} is not a valid: {invalid} ")]
    Invalid {
        component: ComponentId,
        invalid: InvalidValue,
    },
    #[error("{0} belongs to a relation; only relating writes it")]
    Managed(ComponentId),
}

/// The values of a row built at runtime, one per component, each as the
/// bytes of its value.
#[derive(Debug, Clone, Default)]
pub struct RowBuf {
    /// Components given so far, ascending.
    ids: Vec<ComponentId>,
    /// `(offset, len)` of each component's value in `bytes`, parallel to `ids`.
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

    /// Gives `component` the value whose value is `value`. A tag's value is
    /// empty. The value is checked when the row is written.
    pub fn put(&mut self, component: ComponentId, value: &[u8]) -> Result<&mut Self, RowError> {
        let Err(pos) = self.ids.binary_search(&component) else {
            return Err(RowError::Repeated(component));
        };
        let offset = self.bytes.len() as u32;
        self.bytes.extend_from_slice(value);
        self.ids.insert(pos, component);
        self.spans.insert(pos, (offset, value.len() as u32));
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
    /// Checks each value of `row` against its component's shape and converts it
    /// to the column value.
    pub(crate) fn stage(
        &mut self,
        row: &RowBuf,
        components: &Components,
        types: &Types,
    ) -> Result<(), RowError> {
        self.bytes.clear();
        self.lens.clear();

        for (&component, &(offset, len)) in row.ids.iter().zip(&row.spans) {
            let info = components
                .get(component)
                .ok_or(RowError::UnknownComponent(component))?;

            if info.managed {
                return Err(RowError::Managed(component));
            }

            let value = &row.bytes[(offset as usize)..((offset + len) as usize)];

            types
                .validate(info.shape, value)
                .map_err(|invalid| RowError::Invalid { component, invalid })?;

            let Some(layout) = info.row else { continue };
            self.bytes.extend_from_slice(value);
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
