//! Values saved under one shape, read under another. Fields and variants
//! match by name, or by a live alias: matching fields are copied, live
//! fields with no saved counterpart are filled from a default, saved fields
//! with no live counterpart are dropped, and live variants with no saved
//! counterpart are simply never used. Leaves convert only to the same leaf.

use crate::schema::{Fields, ShapeKind, ShapeRef, read_uint, write_uint};

/// Whether values of `saved` are, byte for byte, values of `live`: the same
/// size, every field matching a field at the same offset whose shape is
/// the same in turn, and every saved variant matching a live variant with
/// the same tag value and the same fields.
pub(crate) fn same_layout(saved: ShapeRef<'_>, live: ShapeRef<'_>) -> bool {
    if saved.size() != live.size() {
        return false;
    }
    match (saved.kind(), live.kind()) {
        (ShapeKind::Leaf(a), ShapeKind::Leaf(b)) => a == b,
        (ShapeKind::Str(a), ShapeKind::Str(b)) => a == b,
        (ShapeKind::Array(a, n), ShapeKind::Array(b, m)) => (n == m) && same_layout(a, b),
        (ShapeKind::Struct(a), ShapeKind::Struct(b)) => same_fields(a, b),
        (ShapeKind::Union(a_tag, a), ShapeKind::Union(b_tag, b)) => {
            (a_tag == b_tag)
                && a.iter().all(|s| {
                    b.find(s.name()).is_some_and(|l| {
                        (l.value() == s.value()) && same_fields(s.fields(), l.fields())
                    })
                })
        }
        _ => false,
    }
}

/// Whether every field of `saved` matches one of `live` at the same offset
/// with the same layout, and every field of `live` is matched.
fn same_fields(saved: Fields<'_>, live: Fields<'_>) -> bool {
    (saved.len() == live.len())
        && saved.iter().all(|s| {
            live.find(s.name())
                .is_some_and(|l| (l.offset() == s.offset()) && same_layout(s.shape(), l.shape()))
        })
        && live
            .iter()
            .all(|l| saved.iter().any(|s| l.answers_to(s.name())))
}

/// Whether values of `saved` can be converted to values of `live`: their
/// leaves match, and every live field that `saved` lacks can be filled,
/// which takes a default. Whether a value's variant has a live counterpart
/// is up to each value.
pub(crate) fn convertible(saved: ShapeRef<'_>, live: ShapeRef<'_>, default: bool) -> bool {
    match (saved.kind(), live.kind()) {
        (ShapeKind::Leaf(a), ShapeKind::Leaf(b)) => a == b,
        (ShapeKind::Str(a), ShapeKind::Str(b)) => a == b,
        (ShapeKind::Array(a, n), ShapeKind::Array(b, m)) => (n == m) && convertible(a, b, default),
        (ShapeKind::Struct(a), ShapeKind::Struct(b)) => convertible_fields(a, b, default),
        (ShapeKind::Union(_, a), ShapeKind::Union(_, b)) => a.iter().all(|s| {
            b.find(s.name())
                .is_none_or(|l| convertible_fields(s.fields(), l.fields(), default))
        }),
        _ => false,
    }
}

/// Whether every field of `live` is either matched by a field of `saved`
/// whose values convert, or can be filled from a default.
fn convertible_fields(saved: Fields<'_>, live: Fields<'_>, default: bool) -> bool {
    live.iter()
        .all(|l| match saved.iter().find(|s| l.answers_to(s.name())) {
            Some(s) => convertible(s.shape(), l.shape(), default),
            None => default,
        })
}

/// Writes `src`, a value of `saved`, to `dst` as a value of `live`, which
/// `saved` is `convertible` to. Live fields with no saved counterpart are
/// copied from `default`, a value of `live`, when the default has the same
/// variants along the way. Returns whether the value converted; it does not
/// if its variant has no live counterpart, or a field must be filled and
/// cannot be. Bytes of `dst` outside the value's leaves are left as they
/// are.
pub(crate) fn convert(
    saved: ShapeRef<'_>,
    src: &[u8],
    live: ShapeRef<'_>,
    dst: &mut [u8],
    default: Option<&[u8]>,
) -> bool {
    match (saved.kind(), live.kind()) {
        (ShapeKind::Leaf(_), ShapeKind::Leaf(_)) | (ShapeKind::Str(_), ShapeKind::Str(_)) => {
            dst.copy_from_slice(src);
            true
        }
        (ShapeKind::Array(a, n), ShapeKind::Array(b, _)) => (0..n).all(|i| {
            let s = (i * a.size())..((i + 1) * a.size());
            let l = (i * b.size())..((i + 1) * b.size());
            convert(a, &src[s], b, &mut dst[l.clone()], default.map(|d| &d[l]))
        }),
        (ShapeKind::Struct(a), ShapeKind::Struct(b)) => convert_fields(a, src, b, dst, default),
        (ShapeKind::Union(a_tag, a), ShapeKind::Union(b_tag, b)) => {
            let Some(s) = a.by_value(read_uint(src, 0, a_tag.size())) else {
                return false;
            };
            let Some(l) = b.find(s.name()) else {
                return false;
            };
            write_uint(dst, b_tag.size(), l.value());
            let default = default.filter(|d| read_uint(d, 0, b_tag.size()) == l.value());
            convert_fields(s.fields(), src, l.fields(), dst, default)
        }
        _ => unreachable!("only convertible shapes are converted"),
    }
}

/// Converts each field of `live`, from its counterpart in `saved` or from
/// `default`.
fn convert_fields(
    saved: Fields<'_>,
    src: &[u8],
    live: Fields<'_>,
    dst: &mut [u8],
    default: Option<&[u8]>,
) -> bool {
    live.iter().all(|l| {
        let at = l.offset()..(l.offset() + l.shape().size());
        let default = default.map(|d| &d[at.clone()]);
        match saved.iter().find(|s| l.answers_to(s.name())) {
            Some(s) => {
                let from = &src[s.offset()..(s.offset() + s.shape().size())];
                convert(s.shape(), from, l.shape(), &mut dst[at], default)
            }
            None => match default {
                Some(d) => {
                    dst[at].copy_from_slice(d);
                    true
                }
                None => false,
            },
        }
    })
}

/// Calls `f` with the offset of each `Id` leaf of `value`, a value of
/// `shape`, from `at`. A union's tag selects the variant visited; a tag
/// selecting none visits nothing.
pub(crate) fn for_each_id(shape: ShapeRef<'_>, value: &[u8], at: usize, f: &mut impl FnMut(usize)) {
    if !shape.has_ids() {
        return;
    }
    match shape.kind() {
        ShapeKind::Leaf(_) => f(at),
        ShapeKind::Str(_) => {}
        ShapeKind::Array(elem, len) => {
            for i in 0..len {
                let start = i * elem.size();
                for_each_id(elem, &value[start..(start + elem.size())], at + start, f);
            }
        }
        ShapeKind::Struct(fields) => {
            for field in fields.iter() {
                let start = field.offset();
                let end = start + field.shape().size();
                for_each_id(field.shape(), &value[start..end], at + start, f);
            }
        }
        ShapeKind::Union(tag, variants) => {
            let Some(variant) = variants.by_value(read_uint(value, 0, tag.size())) else {
                return;
            };
            for field in variant.fields().iter() {
                let start = field.offset();
                let end = start + field.shape().size();
                for_each_id(field.shape(), &value[start..end], at + start, f);
            }
        }
    }
}

/// Reverses the byte order of every leaf of `value`, a value of `shape`,
/// between little-endian and this host's. A union's tag is read in host
/// order: after it is reversed when `to_host`, before otherwise.
#[cfg(target_endian = "big")]
pub(crate) fn swap(shape: ShapeRef<'_>, value: &mut [u8], to_host: bool) {
    use crate::schema::Leaf;

    match shape.kind() {
        ShapeKind::Leaf(Leaf::Id) => {
            value[..4].reverse();
            value[4..8].reverse();
        }
        ShapeKind::Leaf(_) => value.reverse(),
        ShapeKind::Str(_) => {}
        ShapeKind::Array(elem, len) => {
            for i in 0..len {
                let start = i * elem.size();
                swap(elem, &mut value[start..(start + elem.size())], to_host);
            }
        }
        ShapeKind::Struct(fields) => {
            for field in fields.iter() {
                let start = field.offset();
                let end = start + field.shape().size();
                swap(field.shape(), &mut value[start..end], to_host);
            }
        }
        ShapeKind::Union(tag, variants) => {
            let size = tag.size();
            if to_host {
                value[..size].reverse();
            }
            let selected = variants.by_value(read_uint(value, 0, size));
            if !to_host {
                value[..size].reverse();
            }
            for field in selected.iter().flat_map(|v| v.fields().iter()) {
                let start = field.offset();
                let end = start + field.shape().size();
                swap(field.shape(), &mut value[start..end], to_host);
            }
        }
    }
}
