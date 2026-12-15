use std::mem::offset_of;

use xecs::{
    DataType, Def, Ecs, Id, Native, bind,
    shape::{Field, Kind},
    static_types,
};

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

bind! {
    namespace test::bind;

    pub Vec3 = glam::Vec3 { x: f32, y: f32, z: f32 };
    pub Vec2 = glam::Vec2 { x: f32, y: f32 };
    Transform = foreign::Transform { pos: Vec3, scale: f32, owner: Id };
    Wrapper = foreign::Wrapper { 0: u32, 1: u32 };
}

#[derive(Clone, Copy, Native)]
#[native(path = test::bind::Body)]
struct Body {
    #[native(with = Vec3)]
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
    let s = Vec3::SHAPE;
    assert_eq!(s.size(), size_of::<glam::Vec3>());
    assert_eq!(s.align(), align_of::<glam::Vec3>());
    assert!(s.is_dense());

    let f = fields(s);
    assert_eq!((f[0].name, f[0].offset), ("x", offset_of!(glam::Vec3, x)));
    assert_eq!((f[1].name, f[1].offset), ("y", offset_of!(glam::Vec3, y)));
    assert_eq!((f[2].name, f[2].offset), ("z", offset_of!(glam::Vec3, z)));
}

#[test]
fn handles_stand_for_their_type() {
    fn data_of<D: DataType<Data = glam::Vec2>>() {}
    data_of::<Vec2>();
}

#[test]
fn nested_handles() {
    let s = Transform::SHAPE;
    let f = fields(s);
    assert_eq!(s.size(), size_of::<foreign::Transform>());
    assert_eq!(f[0].offset, offset_of!(foreign::Transform, pos));
    assert_eq!(fields(f[0].shape).len(), 3);
    assert!(s.has_ids());
}

#[test]
fn tuple_struct_fields() {
    let f = fields(Wrapper::SHAPE);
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
fn derive_uses_handle_for_foreign_field() {
    let f = fields(<Body as Native>::SHAPE);
    assert_eq!(f[0].offset, offset_of!(Body, velocity));
    assert_eq!(f[0].shape.size(), size_of::<glam::Vec3>());
    assert!(<Body as Native>::SHAPE.is_dense());
}

#[test]
fn types_are_registered_by_path() {
    let paths: Vec<_> = static_types().iter().map(|k| k.path()).collect();
    assert_eq!(
        paths,
        [
            "test::bind::Body",
            "test::bind::Transform",
            "test::bind::Vec2",
            "test::bind::Vec3",
            "test::bind::Wrapper",
        ]
    );

    let mut ecs = Ecs::new();
    let vec3 = ecs.shape_of::<Vec3>();
    let body = ecs.shape_of::<Body>();
    let u32_shape = ecs.shape_of::<u32>();
    let id = ecs.shape_of::<Id>();
    assert_eq!(ecs.find_def("test::bind::Vec3"), Some(Def::Type(vec3)));
    assert_eq!(ecs.find_def("test::bind::Body"), Some(Def::Type(body)));
    assert_eq!(ecs.find_def("u32"), Some(Def::Type(u32_shape)));
    assert_eq!(ecs.find_def("Id"), Some(Def::Type(id)));
    assert_eq!(ecs.find_def("test::bind"), Some(Def::Namespace));
    assert_eq!(ecs.find_def("glam::Vec3"), None);
}
