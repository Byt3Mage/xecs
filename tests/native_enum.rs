use std::num::NonZeroU32;

use xecs::{
    Id, Native, Shape,
    shape::{Field, Kind, Tag, Variant},
};

#[derive(Clone, Copy, Native)]
#[repr(C, u8)]
#[allow(dead_code)]
enum StateC {
    Idle,
    Chasing(Id),
    Waiting { ticks: u32, from: Id },
}

#[derive(Clone, Copy, Native)]
#[repr(u8)]
#[allow(dead_code)]
enum StatePrim {
    Idle,
    Chasing(Id),
    Waiting { ticks: u32, from: Id },
}

#[derive(Clone, Copy, Native)]
#[repr(u16)]
#[allow(dead_code)]
enum Discriminants {
    A,
    B = 10,
    C,
    D(u8) = 40,
    E,
}

#[derive(Clone, Copy, Native)]
#[repr(u8)]
#[allow(dead_code)]
enum Plain {
    North,
    East,
    South,
    West,
}

#[derive(Clone, Copy, Native)]
#[repr(C, u8)]
#[allow(dead_code)]
enum Maybe<T> {
    Nothing,
    Just(T),
}

fn variants(s: &Shape) -> (Tag, &'static [Variant]) {
    match s.kind() {
        Kind::Union(tag, variants) => (*tag, variants),
        _ => panic!("expected a union shape"),
    }
}

/// Reads the `T` at `field`'s offset within `value`.
fn read<E, T: Copy>(value: &E, field: &Field) -> T {
    assert_eq!(field.shape.size(), size_of::<T>());
    unsafe {
        (value as *const E)
            .cast::<u8>()
            .add(field.offset)
            .cast::<T>()
            .read_unaligned()
    }
}

/// Reads the tag at offset 0 of `value`.
fn tag<E>(value: &E) -> u8 {
    unsafe { (value as *const E).cast::<u8>().read() }
}

fn id(index: u32) -> Id {
    Id::new(index, NonZeroU32::new(1).unwrap())
}

#[test]
fn layouts_match_the_enum() {
    assert_eq!(StateC::SHAPE.size(), size_of::<StateC>());
    assert_eq!(StateC::SHAPE.align(), align_of::<StateC>());
    assert_eq!(StatePrim::SHAPE.size(), size_of::<StatePrim>());
    assert_eq!(Maybe::<u64>::SHAPE.size(), size_of::<Maybe<u64>>());
}

#[test]
fn c_repr_offsets_point_at_the_fields() {
    let (t, vs) = variants(StateC::SHAPE);
    assert_eq!(t, Tag::U8);
    assert_eq!(
        vs.iter().map(|v| v.name).collect::<Vec<_>>(),
        ["Idle", "Chasing", "Waiting"]
    );
    assert_eq!(vs.iter().map(|v| v.value).collect::<Vec<_>>(), [0, 1, 2]);

    let value = StateC::Chasing(id(5));
    assert_eq!(tag(&value), 1);
    assert_eq!(read::<_, Id>(&value, &vs[1].fields[0]), id(5));

    let value = StateC::Waiting {
        ticks: 7,
        from: id(9),
    };
    assert_eq!(tag(&value), 2);
    let f = vs[2].fields;
    assert_eq!((f[0].name, f[1].name), ("ticks", "from"));
    assert_eq!(read::<_, u32>(&value, &f[0]), 7);
    assert_eq!(read::<_, Id>(&value, &f[1]), id(9));
}

#[test]
fn primitive_repr_offsets_point_at_the_fields() {
    let (_, vs) = variants(StatePrim::SHAPE);

    let value = StatePrim::Chasing(id(5));
    assert_eq!(read::<_, Id>(&value, &vs[1].fields[0]), id(5));

    let value = StatePrim::Waiting {
        ticks: 7,
        from: id(9),
    };
    assert_eq!(read::<_, u32>(&value, &vs[2].fields[0]), 7);
    assert_eq!(read::<_, Id>(&value, &vs[2].fields[1]), id(9));
}

#[test]
fn primitive_repr_packs_fields_after_the_tag() {
    let (_, prim) = variants(StatePrim::SHAPE);
    let (_, c) = variants(StateC::SHAPE);
    assert!(prim[2].fields[0].offset < c[2].fields[0].offset);
}

#[test]
fn discriminants_follow_rust_rules() {
    let (t, vs) = variants(Discriminants::SHAPE);
    assert_eq!(t, Tag::U16);
    assert_eq!(
        vs.iter().map(|v| v.value).collect::<Vec<_>>(),
        [0, 10, 11, 40, 41]
    );
}

#[test]
fn fieldless_enum_is_a_dense_tag() {
    let (_, vs) = variants(Plain::SHAPE);
    assert_eq!(vs.len(), 4);
    assert!(vs.iter().all(|v| v.fields.is_empty()));
    assert_eq!(Plain::SHAPE.size(), 1);
    assert!(Plain::SHAPE.is_dense());
    assert!(Plain::SHAPE.needs_validation());
}

#[test]
fn flags() {
    assert!(StateC::SHAPE.has_ids());
    assert!(StateC::SHAPE.needs_validation());
    assert!(!StateC::SHAPE.is_dense());
    assert!(!Maybe::<u32>::SHAPE.has_ids());
    assert!(Maybe::<Id>::SHAPE.has_ids());
}

#[test]
fn generic_enum_offsets_point_at_the_fields() {
    let (_, vs) = variants(Maybe::<u64>::SHAPE);
    let value = Maybe::Just(0xDEAD_BEEF_u64);
    assert_eq!(tag(&value), 1);
    assert_eq!(read::<_, u64>(&value, &vs[1].fields[0]), 0xDEAD_BEEF);
}

xecs::schema! {
    namespace test::native_enum;
    type Vec3 = glam::Vec3 { x: f32, y: f32, z: f32 };
}

#[derive(Clone, Copy, Native)]
#[repr(C, u8)]
#[allow(dead_code)]
enum Motion {
    Still,
    Moving(#[native(with = Vec3)] glam::Vec3),
}

#[test]
fn variant_fields_accept_handles() {
    let (_, vs) = variants(Motion::SHAPE);
    let value = Motion::Moving(glam::Vec3::new(1.0, 2.0, 3.0));
    assert_eq!(
        read::<_, glam::Vec3>(&value, &vs[1].fields[0]),
        glam::Vec3::new(1.0, 2.0, 3.0)
    );
}

#[derive(Clone, Copy, Native)]
#[repr(C, u8)]
#[allow(dead_code)]
enum Renamed {
    #[native(alias = Waiting, alias = Paused)]
    Idle,
    Moving {
        #[native(alias = x)]
        dx: i16,
    },
}

#[test]
fn variant_aliases_are_recorded() {
    let xecs::shape::Kind::Union(_, variants) = Renamed::SHAPE.kind() else {
        panic!("expected a union shape");
    };
    assert_eq!(variants[0].aliases, ["Waiting", "Paused"]);
    assert!(variants[1].aliases.is_empty());
    assert_eq!(variants[1].fields[0].aliases, ["x"]);
}
