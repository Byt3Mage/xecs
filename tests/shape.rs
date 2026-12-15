use xecs::{
    Id, Leaf, Native, Shape,
    shape::{Field, Kind, Tag, Variant},
};

#[test]
fn leaves_match_rust_layout() {
    assert_eq!(u8::SHAPE.size(), 1);
    assert_eq!(u64::SHAPE.align(), align_of::<u64>());
    assert_eq!(f32::SHAPE.size(), 4);
    assert_eq!(Id::SHAPE.size(), 8);
    assert_eq!(Id::SHAPE.align(), 8);
    assert!(matches!(i16::SHAPE.kind(), Kind::Leaf(Leaf::I16)));
}

#[test]
fn leaf_flags() {
    assert!(u32::SHAPE.is_dense() && !u32::SHAPE.needs_validation() && !u32::SHAPE.has_ids());
    assert!(bool::SHAPE.needs_validation() && !bool::SHAPE.has_ids());
    assert!(Id::SHAPE.needs_validation() && Id::SHAPE.has_ids());
}

#[test]
fn unit_is_an_empty_dense_struct() {
    let s = <()>::SHAPE;
    assert_eq!(s.size(), 0);
    assert!(s.is_dense());
    assert!(matches!(s.kind(), Kind::Struct (fields ) if fields.is_empty()));
}

#[test]
fn tuple_fields_use_real_offsets() {
    type T = (u8, u32, u16);
    let Kind::Struct(fields) = T::SHAPE.kind() else {
        panic!("tuple is a struct")
    };

    assert_eq!(fields.len(), 3);
    assert_eq!(T::SHAPE.size(), size_of::<T>());
    for (i, f) in fields.iter().enumerate() {
        assert_eq!(f.name, ["0", "1", "2"][i]);
    }
    assert_eq!(fields[0].offset, std::mem::offset_of!(T, 0));
    assert_eq!(fields[1].offset, std::mem::offset_of!(T, 1));
    assert_eq!(fields[2].offset, std::mem::offset_of!(T, 2));
}

#[test]
fn tuple_density() {
    assert!(<(u32, u32)>::SHAPE.is_dense());
    assert!(!<(u8, u32)>::SHAPE.is_dense());
    assert!(<(f32, f32, f32)>::SHAPE.is_dense());
}

#[test]
fn tuple_flags_propagate() {
    assert!(<(u32, Id)>::SHAPE.has_ids());
    assert!(<(u32, bool)>::SHAPE.needs_validation());
    assert!(!<(u32, f32)>::SHAPE.needs_validation());
}

#[test]
fn arrays() {
    let s = <[u16; 5]>::SHAPE;
    assert_eq!(s.size(), 10);
    assert_eq!(s.align(), 2);
    assert!(s.is_dense());
    assert!(matches!(s.kind(), Kind::Array(_, 5)));

    assert!(!<[(u8, u32); 2]>::SHAPE.is_dense());
    assert!(<[Id; 3]>::SHAPE.has_ids());
    assert_eq!(<[u8; 0]>::SHAPE.size(), 0);
}

#[test]
fn nested_flags_propagate() {
    type T = ([(u32, Id); 2], f32);
    assert!(T::SHAPE.has_ids());
    assert!(T::SHAPE.needs_validation());
    assert!(!T::SHAPE.is_dense());
}

#[test]
fn shapes_are_usable_in_const() {
    const DENSE: bool = <(u32, u32)>::SHAPE.is_dense();
    const _: () = assert!(DENSE);
    const _: () = assert!(<(u32, Id)>::SHAPE.has_ids());
}

#[test]
fn struct_with_padding_is_not_dense() {
    static FIELDS: [Field; 1] = [Field::new("a", 0, u32::SHAPE)];
    let s = Shape::structure(8, 4, &FIELDS);
    assert!(!s.is_dense());
}

#[test]
fn union_flags() {
    #[allow(dead_code)]
    #[repr(C, u8)]
    #[derive(Clone, Copy)]
    enum State {
        Idle,
        Chasing(Id),
        Waiting(u32),
    }

    #[allow(dead_code)]
    #[repr(C)]
    struct Mirror {
        tag: u8,
        payload: Payload,
    }

    #[allow(dead_code)]
    #[repr(C)]
    union Payload {
        chasing: Id,
        waiting: u32,
    }

    const _: () = assert!(size_of::<State>() == size_of::<Mirror>());
    const PAYLOAD: usize = std::mem::offset_of!(Mirror, payload);

    static CHASING: [Field; 1] = [Field::new("0", PAYLOAD, Id::SHAPE)];
    static WAITING: [Field; 1] = [Field::new("0", PAYLOAD, u32::SHAPE)];
    static VARIANTS: [Variant; 3] = [
        Variant::new("Idle", 0, &[]),
        Variant::new("Chasing", 1, &CHASING),
        Variant::new("Waiting", 2, &WAITING),
    ];

    let s = Shape::union(size_of::<State>(), align_of::<State>(), Tag::U8, &VARIANTS);
    assert!(s.needs_validation());
    assert!(s.has_ids());
    assert!(!s.is_dense());
}

#[test]
fn c_like_union_with_full_tag_is_dense() {
    static VARIANTS: [Variant; 2] = [Variant::new("A", 0, &[]), Variant::new("B", 1, &[])];
    let s = Shape::union(1, 1, Tag::U8, &VARIANTS);
    assert!(s.is_dense());
    assert!(s.needs_validation());
    assert!(!s.has_ids());
}

#[test]
#[should_panic(expected = "fields overlap")]
fn overlapping_fields_rejected() {
    static FIELDS: [Field; 2] = [
        Field::new("a", 0, u32::SHAPE),
        Field::new("b", 2, u16::SHAPE),
    ];
    Shape::structure(4, 4, &FIELDS);
}

#[test]
#[should_panic(expected = "field lies outside its parent")]
fn out_of_bounds_field_rejected() {
    static FIELDS: [Field; 1] = [Field::new("a", 4, u32::SHAPE)];
    Shape::structure(4, 4, &FIELDS);
}

#[test]
#[should_panic(expected = "field is misaligned")]
fn misaligned_field_rejected() {
    static FIELDS: [Field; 1] = [Field::new("a", 2, u32::SHAPE)];
    Shape::structure(8, 4, &FIELDS);
}

#[test]
#[should_panic(expected = "field is more aligned than its parent")]
fn over_aligned_field_rejected() {
    static FIELDS: [Field; 1] = [Field::new("a", 0, u64::SHAPE)];
    Shape::structure(8, 4, &FIELDS);
}

#[test]
#[should_panic(expected = "shape size is not a multiple of its alignment")]
fn unpadded_size_rejected() {
    Shape::structure(6, 4, &[]);
}

#[test]
#[should_panic(expected = "shape alignment is not a power of two")]
fn bad_alignment_rejected() {
    Shape::structure(6, 3, &[]);
}

#[test]
#[should_panic(expected = "union variants share a tag value")]
fn duplicate_tag_rejected() {
    static VARIANTS: [Variant; 2] = [Variant::new("A", 0, &[]), Variant::new("B", 0, &[])];
    Shape::union(1, 1, Tag::U8, &VARIANTS);
}

#[test]
#[should_panic(expected = "union variant value does not fit in its tag")]
fn oversized_tag_value_rejected() {
    static VARIANTS: [Variant; 1] = [Variant::new("A", 256, &[])];
    Shape::union(1, 1, Tag::U8, &VARIANTS);
}

#[test]
#[should_panic(expected = "field lies outside its parent")]
fn field_over_tag_rejected() {
    static FIELDS: [Field; 1] = [Field::new("0", 0, u8::SHAPE)];
    static VARIANTS: [Variant; 1] = [Variant::new("A", 0, &FIELDS)];
    Shape::union(2, 1, Tag::U8, &VARIANTS);
}

static CLASHING: [Field; 2] = [
    Field::new("a", 0, u32::SHAPE).with_aliases(&["b"]),
    Field::new("b", 4, u32::SHAPE),
];

static SELF_ALIASED: [Field; 1] = [Field::new("a", 0, u32::SHAPE).with_aliases(&["c", "c"])];

#[test]
#[should_panic(expected = "fields share a name")]
fn an_alias_may_not_name_another_field() {
    let _ = Shape::structure(8, 4, &CLASHING);
}

#[test]
#[should_panic(expected = "a field's aliases repeat its names")]
fn a_field_may_not_repeat_an_alias() {
    let _ = Shape::structure(4, 4, &SELF_ALIASED);
}

static CLASHING_VARIANTS: [Variant; 2] = [
    Variant::new("A", 0, &[]).with_aliases(&["B"]),
    Variant::new("B", 1, &[]),
];

#[test]
#[should_panic(expected = "union variants share a name")]
fn a_variant_alias_may_not_name_another_variant() {
    let _ = Shape::union(1, 1, Tag::U8, &CLASHING_VARIANTS);
}
