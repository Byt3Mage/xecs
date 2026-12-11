use std::num::NonZeroU32;

use xecs::{
    Id, Native, describe,
    repr::{Converted, Described, Identity, Repr},
    shape::Describes,
};

describe! { Vec3Shape for glam::Vec3 { x: f32, y: f32, z: f32 } }

#[test]
fn identity_moves_native_types_unchanged() {
    type R = Identity<(u32, Id)>;
    const _: () = assert!(R::IDENTITY);
    assert!(std::ptr::eq(R::SHAPE, <(u32, Id)>::SHAPE));

    let id = Id::new(3, NonZeroU32::new(1).unwrap());
    assert_eq!(R::into_repr((7, id)), (7, id));
    assert_eq!(R::from_repr((7, id)), Ok((7, id)));
}

#[test]
fn described_moves_foreign_types_unchanged() {
    type R = Described<Vec3Shape>;
    const _: () = assert!(R::IDENTITY);
    assert!(std::ptr::eq(R::SHAPE, Vec3Shape::SHAPE));

    let v = glam::Vec3::new(1.0, 2.0, 3.0);
    assert_eq!(R::into_repr(v), v);
    assert_eq!(R::from_repr(v), Ok(v));
}

#[test]
fn converted_round_trips_through_repr() {
    type R = Converted<glam::Vec3A, [f32; 3]>;
    const _: () = assert!(!R::IDENTITY);
    assert!(std::ptr::eq(R::SHAPE, <[f32; 3]>::SHAPE));
    assert!(R::SHAPE.is_dense());

    let v = glam::Vec3A::new(1.0, 2.0, 3.0);
    assert_eq!(R::into_repr(v), [1.0, 2.0, 3.0]);
    assert_eq!(R::from_repr([1.0, 2.0, 3.0]), Ok(v));
}

#[test]
fn converted_rejects_invalid_repr() {
    type R = Converted<NonZeroU32, u32>;
    assert_eq!(R::into_repr(NonZeroU32::new(5).unwrap()), 5);
    assert_eq!(R::from_repr(5), Ok(NonZeroU32::new(5).unwrap()));
    assert!(R::from_repr(0).is_err());
}
