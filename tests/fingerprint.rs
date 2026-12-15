use xecs::{Database, Id, Native, Opt, Shape, shape::Field};

#[derive(Clone, Copy, Native)]
#[repr(C)]
struct Ab {
    a: u32,
    b: u16,
}

#[derive(Clone, Copy, Native)]
#[repr(C)]
struct Ba {
    b: u16,
    a: u32,
}

#[derive(Clone, Copy, Native)]
#[repr(C)]
struct Renamed {
    x: u32,
    b: u16,
}

#[derive(Clone, Copy, Native)]
#[repr(C)]
struct Widened {
    a: u64,
    b: u16,
}

#[derive(Clone, Copy, Native)]
#[repr(u8)]
#[allow(dead_code)]
enum Before {
    Idle,
    Busy(u8, u32),
}

#[derive(Clone, Copy, Native)]
#[repr(u8)]
#[allow(dead_code)]
enum Renumbered {
    Idle = 4,
    Busy(u8, u32),
}

#[derive(Clone, Copy, Native)]
#[repr(C, u8)]
#[allow(dead_code)]
enum Relaid {
    Idle,
    Busy(u8, u32),
}

#[derive(Clone, Copy, Native)]
#[repr(u8)]
#[allow(dead_code)]
enum Rearmed {
    Idle,
    Working(u8, u32),
}

/// Whether `a` and `b` intern to the same shape.
fn same(a: &'static Shape, b: &'static Shape) -> bool {
    let mut db = Database::new();
    let schema = db.schema_mut();
    schema.intern(a) == schema.intern(b)
}

#[test]
fn fingerprints_are_pinned() {
    let pinned = [
        (u32::SHAPE, 0xaf63b94c8601b113, 0xaf63b94c8601b113),
        (Id::SHAPE, 0xaf63c14c8601beab, 0xaf63c14c8601beab),
        (<(u32, f32)>::SHAPE, 0x9bc298639f221e03, 0x245f195ed8cb1686),
        (<[u8; 4]>::SHAPE, 0x747b4c75853f104c, 0x747b4c75853f104c),
        (Opt::<u32>::SHAPE, 0xcb48e0440df136a6, 0xddd5b6b0094acb2a),
    ];
    for (shape, logical, physical) in pinned {
        assert_eq!(shape.fingerprint().logical, logical);
        assert_eq!(shape.fingerprint().physical, physical);
    }
}

#[test]
fn field_order_changes_layout_not_schema() {
    let (ab, ba) = (Ab::SHAPE.fingerprint(), Ba::SHAPE.fingerprint());
    assert_eq!(ab.logical, ba.logical);
    assert_ne!(ab.physical, ba.physical);
    assert!(!same(Ab::SHAPE, Ba::SHAPE));
}

#[test]
fn renaming_or_retyping_a_field_changes_both() {
    let ab = Ab::SHAPE.fingerprint();
    for other in [Renamed::SHAPE.fingerprint(), Widened::SHAPE.fingerprint()] {
        assert_ne!(ab.logical, other.logical);
        assert_ne!(ab.physical, other.physical);
    }
}

#[test]
fn leaf_kinds_are_distinct() {
    let leaves = [
        bool::SHAPE,
        u8::SHAPE,
        u16::SHAPE,
        u32::SHAPE,
        u64::SHAPE,
        i8::SHAPE,
        i16::SHAPE,
        i32::SHAPE,
        i64::SHAPE,
        f32::SHAPE,
        f64::SHAPE,
        Id::SHAPE,
    ];
    for (i, a) in leaves.iter().enumerate() {
        for b in &leaves[(i + 1)..] {
            assert_ne!(a.fingerprint(), b.fingerprint());
        }
    }
    assert_ne!(u32::SHAPE.fingerprint(), f32::SHAPE.fingerprint());
}

#[test]
fn array_length_is_part_of_both() {
    let (a, b) = (
        <[u8; 4]>::SHAPE.fingerprint(),
        <[u8; 5]>::SHAPE.fingerprint(),
    );
    assert_ne!(a.logical, b.logical);
    assert_ne!(a.physical, b.physical);
}

#[test]
fn tag_values_and_layout_are_physical() {
    let before = Before::SHAPE.fingerprint();
    for other in [Renumbered::SHAPE, Relaid::SHAPE] {
        assert_eq!(before.logical, other.fingerprint().logical);
        assert_ne!(before.physical, other.fingerprint().physical);
        assert!(!same(Before::SHAPE, other));
    }
}

#[derive(Clone, Copy, Native)]
#[repr(u8)]
#[allow(dead_code)]
enum PrimSingle {
    Idle,
    Busy(u32),
}

#[derive(Clone, Copy, Native)]
#[repr(C, u8)]
#[allow(dead_code)]
enum CSingle {
    Idle,
    Busy(u32),
}

#[test]
fn fingerprints_follow_layout_not_attributes() {
    assert_eq!(
        PrimSingle::SHAPE.fingerprint(),
        CSingle::SHAPE.fingerprint()
    );
    assert!(same(PrimSingle::SHAPE, CSingle::SHAPE));
}

#[test]
fn variant_names_are_logical() {
    assert_ne!(
        Before::SHAPE.fingerprint().logical,
        Rearmed::SHAPE.fingerprint().logical
    );
}

#[test]
fn equal_layouts_intern_to_one_shape() {
    static FIELDS: [Field; 2] = [
        Field::new("b", 4, u16::SHAPE),
        Field::new("a", 0, u32::SHAPE),
    ];
    static REORDERED: Shape = Shape::structure(8, 4, &FIELDS);

    assert_eq!(REORDERED.fingerprint(), Ab::SHAPE.fingerprint());
    assert!(same(&REORDERED, Ab::SHAPE));
    assert!(same(Ab::SHAPE, Ab::SHAPE));
    assert!(same(Opt::<Id>::SHAPE, Opt::<Id>::SHAPE));
    assert!(!same(u32::SHAPE, f32::SHAPE));
}

#[test]
#[should_panic(expected = "fields share a name")]
fn repeated_field_names_are_rejected() {
    static FIELDS: [Field; 2] = [
        Field::new("a", 0, u32::SHAPE),
        Field::new("a", 4, u32::SHAPE),
    ];
    Shape::structure(8, 4, &FIELDS);
}
