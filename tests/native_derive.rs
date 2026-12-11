use std::mem::offset_of;

use xecs::{
    Id, Native,
    shape::{Field, Kind},
};

#[derive(Clone, Copy, Native)]
struct Vec2 {
    x: f32,
    y: f32,
}

#[derive(Clone, Copy, Native)]
struct Padded {
    a: u8,
    b: u32,
    c: u16,
}

#[derive(Clone, Copy, Native)]
struct Pair(u16, Id);

#[derive(Clone, Copy, Native)]
struct Marker;

#[derive(Clone, Copy, Native)]
struct Nested {
    pos: Vec2,
    owner: Id,
    flags: [bool; 2],
}

#[derive(Clone, Copy, Native)]
struct Generic<T> {
    value: T,
    count: u32,
}

#[derive(Clone, Copy, Native)]
#[repr(C, align(16))]
struct Aligned {
    v: [f32; 3],
}

fn fields(s: &xecs::Shape) -> &'static [Field] {
    match s.kind() {
        Kind::Struct(fields) => fields,
        _ => panic!("expected a struct shape"),
    }
}

#[test]
fn named_fields_use_real_offsets() {
    let f = fields(Padded::SHAPE);
    assert_eq!(Padded::SHAPE.size(), size_of::<Padded>());
    assert_eq!(Padded::SHAPE.align(), align_of::<Padded>());
    assert_eq!((f[0].name, f[0].offset), ("a", offset_of!(Padded, a)));
    assert_eq!((f[1].name, f[1].offset), ("b", offset_of!(Padded, b)));
    assert_eq!((f[2].name, f[2].offset), ("c", offset_of!(Padded, c)));
    assert!(!Padded::SHAPE.is_dense());
}

#[test]
fn dense_struct() {
    assert!(Vec2::SHAPE.is_dense());
    assert!(!Vec2::SHAPE.needs_validation());
    assert!(!Vec2::SHAPE.has_ids());
}

#[test]
fn tuple_struct() {
    let f = fields(Pair::SHAPE);
    assert_eq!((f[0].name, f[0].offset), ("0", offset_of!(Pair, 0)));
    assert_eq!((f[1].name, f[1].offset), ("1", offset_of!(Pair, 1)));
    assert!(Pair::SHAPE.has_ids());
}

#[test]
fn unit_struct() {
    assert_eq!(Marker::SHAPE.size(), 0);
    assert!(fields(Marker::SHAPE).is_empty());
    assert!(Marker::SHAPE.is_dense());
}

#[test]
fn nested_struct() {
    let f = fields(Nested::SHAPE);
    assert_eq!((f[0].name, f[0].offset), ("pos", offset_of!(Nested, pos)));
    assert_eq!(fields(f[0].shape).len(), 2);
    assert!(matches!(f[2].shape.kind(), Kind::Array(_, 2)));
    assert!(Nested::SHAPE.has_ids());
    assert!(Nested::SHAPE.needs_validation());
}

#[test]
fn generic_struct() {
    assert_eq!(Generic::<u64>::SHAPE.size(), size_of::<Generic<u64>>());
    assert!(Generic::<Id>::SHAPE.has_ids());
    assert!(!Generic::<f32>::SHAPE.has_ids());
}

#[test]
fn explicit_alignment_leaves_trailing_padding() {
    assert_eq!(Aligned::SHAPE.size(), 16);
    assert_eq!(Aligned::SHAPE.align(), 16);
    assert!(!Aligned::SHAPE.is_dense());
}
