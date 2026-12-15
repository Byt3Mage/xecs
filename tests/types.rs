use xecs::{Ecs, Id, Native, Opt, ShapeKind, shape::Tag};

#[derive(Clone, Copy, Native)]
#[repr(C)]
struct Pair {
    a: u8,
    b: u32,
}

#[derive(Clone, Copy, Native)]
#[repr(C, u8)]
#[allow(dead_code)]
enum Step {
    Idle,
    Move { dx: i16, dy: i16 },
}

#[test]
fn runtime_shapes_intern_to_their_rust_twins() {
    let mut ecs = Ecs::new();
    let (u8_shape, u32_shape, i16_shape, id) = (
        ecs.shape_of::<u8>(),
        ecs.shape_of::<u32>(),
        ecs.shape_of::<i16>(),
        ecs.shape_of::<Id>(),
    );
    let (pair, step, opt) = (
        ecs.shape_of::<Pair>(),
        ecs.shape_of::<Step>(),
        ecs.shape_of::<Opt<Id>>(),
    );

    let types = ecs.types_mut();
    assert_eq!(
        types.structure(&[("a", u8_shape), ("b", u32_shape)]),
        Ok(pair)
    );
    assert_eq!(
        types.union(
            None,
            &[
                ("Idle", &[]),
                ("Move", &[("dx", i16_shape), ("dy", i16_shape)])
            ]
        ),
        Ok(step)
    );
    assert_eq!(types.opt(id), Ok(opt));
    assert_ne!(
        types.structure(&[("b", u8_shape), ("a", u32_shape)]),
        Ok(pair)
    );
}

#[test]
fn equal_shapes_are_one_shape() {
    let mut ecs = Ecs::new();
    let f32_shape = ecs.shape_of::<f32>();
    let types = ecs.types_mut();

    let a = types.array(f32_shape, 3).unwrap();
    let b = types.array(f32_shape, 3).unwrap();
    assert_eq!(a, b);
    assert_ne!(a, types.array(f32_shape, 4).unwrap());

    let shape = types.get(a).unwrap();
    assert_eq!(shape.size(), 12);
    assert_eq!(shape.kind(), &ShapeKind::Array(f32_shape, 3));
    assert!(shape.is_dense());
}

#[test]
fn unions_check_their_tag() {
    let mut ecs = Ecs::new();
    let types = ecs.types_mut();
    let names: Vec<String> = (0..257).map(|i| format!("V{i}")).collect();
    let variants: Vec<(&str, &[(&str, _)])> = names.iter().map(|n| (n.as_str(), &[][..])).collect();

    assert!(types.union(Some(Tag::U8), &variants).is_err());
    let wide = types.union(None, &variants).unwrap();
    assert!(matches!(
        types.get(wide).unwrap().kind(),
        ShapeKind::Union(Tag::U16, _)
    ));
}
