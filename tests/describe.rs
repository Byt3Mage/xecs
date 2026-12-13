use std::mem::offset_of;

use xecs::{
    Id, Native, describe,
    shape::{Describes, Field, Kind},
};

describe! { pub Vec3Shape for glam::Vec3 { x: f32, y: f32, z: f32 } }
describe! { pub Vec2Shape for glam::Vec2 { x: f32, y: f32 } }

mod foreign {
    #[derive(Clone, Copy)]
    pub struct Transform {
        pub pos: glam::Vec3,
        pub scale: f32,
        pub owner: xecs::Id,
    }

    #[derive(Clone, Copy)]
    pub struct Wrapper(pub u32, pub u32);
}

describe! {
    TransformShape for foreign::Transform {
        pos: glam::Vec3 as Vec3Shape,
        scale: f32,
        owner: Id,
    }
}

describe! { WrapperShape for foreign::Wrapper { 0: u32, 1: u32 } }

#[derive(Clone, Copy, Native)]
struct Body {
    #[native(with = Vec3Shape)]
    velocity: glam::Vec3,
    mass: f32,
}

fn fields(s: &xecs::Shape) -> &'static [Field] {
    match s.kind() {
        Kind::Struct(fields) => fields,
        _ => panic!("expected a struct shape"),
    }
}

#[test]
fn foreign_struct_matches_layout() {
    let s = Vec3Shape::SHAPE;
    assert_eq!(s.size(), size_of::<glam::Vec3>());
    assert_eq!(s.align(), align_of::<glam::Vec3>());
    assert!(s.is_dense());

    let f = fields(s);
    assert_eq!((f[0].name, f[0].offset), ("x", offset_of!(glam::Vec3, x)));
    assert_eq!((f[1].name, f[1].offset), ("y", offset_of!(glam::Vec3, y)));
    assert_eq!((f[2].name, f[2].offset), ("z", offset_of!(glam::Vec3, z)));
}

#[test]
fn describer_targets_its_type() {
    fn target_of<D: Describes<Target = glam::Vec2>>() {}
    target_of::<Vec2Shape>();
}

#[test]
fn nested_describers() {
    let s = TransformShape::SHAPE;
    let f = fields(s);
    assert_eq!(s.size(), size_of::<foreign::Transform>());
    assert_eq!(f[0].offset, offset_of!(foreign::Transform, pos));
    assert_eq!(fields(f[0].shape).len(), 3);
    assert!(s.has_ids());
}

#[test]
fn tuple_struct_fields() {
    let f = fields(WrapperShape::SHAPE);
    assert_eq!(
        (f[0].name, f[0].offset),
        ("0", offset_of!(foreign::Wrapper, 0))
    );
    assert_eq!(
        (f[1].name, f[1].offset),
        ("1", offset_of!(foreign::Wrapper, 1))
    );
}

#[test]
fn derive_uses_describer_for_foreign_field() {
    let f = fields(Body::SHAPE);
    assert_eq!(f[0].offset, offset_of!(Body, velocity));
    assert_eq!(f[0].shape.size(), size_of::<glam::Vec3>());
    assert!(Body::SHAPE.is_dense());
}
