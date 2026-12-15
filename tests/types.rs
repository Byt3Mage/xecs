use xecs::{
    Database, FieldDecl, Id, Leaf, Native, Opt, ShapeError, ShapeKind, VariantDecl, shape::Tag,
};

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

#[derive(Clone, Copy, Native)]
#[repr(C)]
struct Renamed {
    #[native(alias = first)]
    a: u8,
    b: u32,
}

#[test]
fn runtime_shapes_intern_to_their_rust_twins() {
    let mut db = Database::new();
    let schema = db.schema_mut();
    let (u8_shape, u32_shape, i16_shape, id) = (
        schema.shape_of::<u8>(),
        schema.shape_of::<u32>(),
        schema.shape_of::<i16>(),
        schema.shape_of::<Id>(),
    );
    let (pair, step, opt) = (
        schema.shape_of::<Pair>(),
        schema.shape_of::<Step>(),
        schema.shape_of::<Opt<Id>>(),
    );

    assert_eq!(
        schema.structure(&[
            FieldDecl::new("a", u8_shape),
            FieldDecl::new("b", u32_shape)
        ]),
        Ok(pair)
    );
    let movement = [
        FieldDecl::new("dx", i16_shape),
        FieldDecl::new("dy", i16_shape),
    ];
    assert_eq!(
        schema.union(
            None,
            &[
                VariantDecl::new("Idle", &[]),
                VariantDecl::new("Move", &movement)
            ]
        ),
        Ok(step)
    );
    assert_eq!(schema.opt(id), Ok(opt));
    assert_ne!(
        schema.structure(&[
            FieldDecl::new("b", u8_shape),
            FieldDecl::new("a", u32_shape)
        ]),
        Ok(pair)
    );
}

#[test]
fn aliases_are_part_of_a_shape() {
    let mut db = Database::new();
    let schema = db.schema_mut();
    let (u8_shape, u32_shape) = (schema.shape_of::<u8>(), schema.shape_of::<u32>());
    let (pair, renamed) = (schema.shape_of::<Pair>(), schema.shape_of::<Renamed>());
    assert_ne!(pair, renamed);

    let built = schema.structure(&[
        FieldDecl::new("a", u8_shape).with_aliases(&["first"]),
        FieldDecl::new("b", u32_shape),
    ]);
    assert_eq!(built, Ok(renamed));

    let fingerprint = |s| db.schema().shape(s).unwrap().fingerprint();
    assert_eq!(fingerprint(pair), fingerprint(renamed));
}

#[test]
fn names_and_aliases_are_distinct() {
    let mut db = Database::new();
    let schema = db.schema_mut();
    let u8_shape = schema.shape_of::<u8>();

    let err = schema.structure(&[
        FieldDecl::new("a", u8_shape).with_aliases(&["b"]),
        FieldDecl::new("b", u8_shape),
    ]);
    assert_eq!(err, Err(ShapeError::RepeatedName("b".into())));

    let err = schema.structure(&[FieldDecl::new("a", u8_shape).with_aliases(&["a"])]);
    assert_eq!(err, Err(ShapeError::RepeatedName("a".into())));
}

#[test]
fn equal_shapes_are_one_shape() {
    let mut db = Database::new();
    let schema = db.schema_mut();
    let f32_shape = schema.shape_of::<f32>();

    let a = schema.array(f32_shape, 3).unwrap();
    let b = schema.array(f32_shape, 3).unwrap();
    assert_eq!(a, b);
    assert_ne!(a, schema.array(f32_shape, 4).unwrap());

    let shape = schema.shape(a).unwrap();
    assert_eq!(shape.size(), 12);
    let ShapeKind::Array(elem, 3) = shape.kind() else {
        panic!("expected an array of 3");
    };
    assert_eq!(elem.id(), f32_shape);
    assert!(matches!(elem.kind(), ShapeKind::Leaf(Leaf::F32)));
    assert!(shape.is_dense());
}

#[test]
fn views_follow_fields_and_variants() {
    let mut db = Database::new();
    let step = db.schema_mut().shape_of::<Step>();
    let shape = db.schema().shape(step).unwrap();

    let ShapeKind::Union(Tag::U8, variants) = shape.kind() else {
        panic!("expected a union with a u8 tag");
    };
    assert_eq!(variants.len(), 2);
    let moves = variants.find("Move").unwrap();
    assert_eq!(moves.value(), 1);
    assert_eq!(variants.by_value(0).unwrap().name(), "Idle");

    let dy = moves.fields().find("dy").unwrap();
    assert_eq!(dy.offset(), 4);
    assert!(matches!(dy.shape().kind(), ShapeKind::Leaf(Leaf::I16)));
}

#[test]
fn unions_check_their_tag() {
    let mut db = Database::new();
    let schema = db.schema_mut();
    let names: Vec<String> = (0..257).map(|i| format!("V{i}")).collect();
    let variants: Vec<VariantDecl> = names.iter().map(|n| VariantDecl::new(n, &[])).collect();

    assert_eq!(
        schema.union(Some(Tag::U8), &variants),
        Err(ShapeError::TagTooSmall)
    );
    let wide = schema.union(None, &variants).unwrap();
    assert!(matches!(
        schema.shape(wide).unwrap().kind(),
        ShapeKind::Union(Tag::U16, _)
    ));
}

#[test]
fn values_are_validated_against_their_shape() {
    let mut db = Database::new();
    let opt = db.schema_mut().shape_of::<Opt<bool>>();
    let shape = db.schema().shape(opt).unwrap();

    assert!(shape.validate(&[1, 1]).is_ok());
    assert!(shape.validate(&[0, 0]).is_ok());
    assert!(shape.validate(&[2, 0]).is_err());
    assert!(shape.validate(&[1, 2]).is_err());
    assert!(shape.validate(&[1]).is_err());
}

#[derive(Clone, Copy, Native)]
#[repr(u8)]
#[allow(dead_code)]
enum Phase {
    #[native(alias = Waiting)]
    Idle,
    Busy,
}

#[test]
fn variant_aliases_are_part_of_a_shape() {
    let mut db = Database::new();
    let schema = db.schema_mut();
    let phase = schema.shape_of::<Phase>();

    let built = schema.union(
        Some(Tag::U8),
        &[
            VariantDecl::new("Idle", &[]).with_aliases(&["Waiting"]),
            VariantDecl::new("Busy", &[]),
        ],
    );
    assert_eq!(built, Ok(phase));

    let plain = schema
        .union(
            Some(Tag::U8),
            &[VariantDecl::new("Idle", &[]), VariantDecl::new("Busy", &[])],
        )
        .unwrap();
    assert_ne!(plain, phase);

    let clash = schema.union(
        None,
        &[
            VariantDecl::new("Idle", &[]).with_aliases(&["Busy"]),
            VariantDecl::new("Busy", &[]),
        ],
    );
    assert_eq!(clash, Err(ShapeError::RepeatedName("Busy".into())));

    let shape = schema.shape(phase).unwrap();
    let ShapeKind::Union(_, variants) = shape.kind() else {
        panic!("expected a union shape");
    };
    let idle = variants.find("Waiting").unwrap();
    assert_eq!(idle.name(), "Idle");
    assert_eq!(idle.aliases().collect::<Vec<_>>(), ["Waiting"]);
    assert!(variants.find("Busy").unwrap().answers_to("Busy"));
}
