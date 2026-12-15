use xecs::{
    Arity, Component, Cycles, Database, DeclareError, Def, FieldDecl, InvalidValue, NameError,
    Native, OnDelete, Relation, RelationDesc, RowStorage, TableRow, schema,
};

#[derive(Clone, Copy, Native)]
#[repr(C)]
pub struct Stamp {
    kind: u8,
    count: u32,
}

impl Default for Stamp {
    fn default() -> Self {
        Self { kind: 7, count: 9 }
    }
}

schema! {
    namespace test::defaults;

    #[default]
    component Health: f32;

    #[default]
    component Marked: Stamp;

    component Owner: xecs::Id;

    #[default]
    #[derive(Default)]
    table Ledger { amount: u32, rate: f32 }

    #[default]
    table Shelf { slot: u16 }

    table Plain { slot: u16 }

    #[default]
    relation Supplies { targets: one, payload: Stamp }

    relation Likes {}
}

impl Default for Shelf {
    fn default() -> Self {
        Self { slot: 3 }
    }
}

/// The bytes of a `Stamp` holding `kind` and `count`, with its padding
/// zeroed.
fn stamp_bytes(kind: u8, count: u32) -> Vec<u8> {
    let mut bytes = vec![0; 8];
    bytes[0] = kind;
    bytes[4..].copy_from_slice(&count.to_ne_bytes());
    bytes
}

const ONE: RelationDesc = RelationDesc {
    targets: Arity::One,
    sources: Arity::Many,
    cycles: Cycles::Allowed,
    on_target_delete: OnDelete::Remove,
};

#[test]
fn static_defaults_come_from_default() {
    let db = Database::new();
    let schema = db.schema();

    assert_eq!(
        schema.component_default(Health::KEY.id()),
        Some(&0.0f32.to_ne_bytes()[..])
    );
    assert_eq!(
        schema.component_default(Marked::KEY.id()),
        Some(&stamp_bytes(7, 9)[..])
    );
    assert_eq!(schema.component_default(Owner::KEY.id()), None);

    let mut ledger = [0u8; 8];
    ledger[4..].copy_from_slice(&0.0f32.to_ne_bytes());
    assert_eq!(schema.table_default(Ledger::KEY.id()), Some(&ledger[..]));
    assert_eq!(
        schema.table_default(Shelf::KEY.id()),
        Some(&3u16.to_ne_bytes()[..])
    );
    assert_eq!(schema.table_default(Plain::KEY.id()), None);

    assert_eq!(
        schema.relation_default(Supplies::RELATION.id()),
        Some(&stamp_bytes(7, 9)[..])
    );
    assert_eq!(schema.relation_default(Likes::RELATION.id()), None);
    assert_eq!(schema.component_default(Supplies::KEY.id()), None);
}

#[test]
fn runtime_defaults_are_stored_without_padding() {
    let mut db = Database::new();
    let stamp = db.schema_mut().shape_of::<Stamp>();

    let mut given = stamp_bytes(2, 40);
    given[1..4].copy_from_slice(&[0xAA, 0xBB, 0xCC]);
    let c = db
        .declare_component("mod::Stamped", &[], stamp, Some(&given))
        .unwrap();
    assert_eq!(
        db.schema().component_default(c),
        Some(&stamp_bytes(2, 40)[..])
    );

    assert_eq!(
        db.declare_component("mod::Stamped", &[], stamp, Some(&stamp_bytes(2, 40))),
        Ok(c)
    );
}

#[test]
fn defaults_are_part_of_a_declaration() {
    let mut db = Database::new();
    let u32_shape = db.schema_mut().shape_of::<u32>();
    let f32_shape = db.schema_mut().shape_of::<f32>();
    let one = 1u32.to_ne_bytes();
    let two = 2u32.to_ne_bytes();

    let c = db
        .declare_component("mod::Count", &[], u32_shape, Some(&one))
        .unwrap();
    let taken = Err(DeclareError::Name(NameError::Taken {
        name: "mod::Count".into(),
        by: Def::Component(c),
    }));
    assert_eq!(
        db.declare_component("mod::Count", &[], u32_shape, Some(&one)),
        Ok(c)
    );
    assert_eq!(
        db.declare_component("mod::Count", &[], u32_shape, Some(&two)),
        taken
    );
    assert_eq!(
        db.declare_component("mod::Count", &[], u32_shape, None),
        taken
    );

    let health = Health::KEY.id();
    let zero = 0.0f32.to_ne_bytes();
    assert_eq!(
        db.declare_component("test::defaults::Health", &[], f32_shape, Some(&zero)),
        Ok(health)
    );
    assert!(
        db.declare_component("test::defaults::Health", &[], f32_shape, None)
            .is_err()
    );
}

#[test]
fn invalid_defaults_are_rejected() {
    let mut db = Database::new();
    let bool_shape = db.schema_mut().shape_of::<bool>();
    let u16_shape = db.schema_mut().shape_of::<u16>();

    assert_eq!(
        db.declare_component("mod::Flag", &[], bool_shape, Some(&[2])),
        Err(DeclareError::InvalidDefault(InvalidValue::InvalidOffset(0)))
    );
    assert_eq!(
        db.declare_component("mod::Flag", &[], bool_shape, Some(&[0, 0])),
        Err(DeclareError::InvalidDefault(InvalidValue::SizeMismatch {
            exp: 1,
            got: 2
        }))
    );
    assert_eq!(db.schema().find("mod::Flag"), None);

    let row = db
        .schema_mut()
        .structure(&[FieldDecl::new("slot", u16_shape)])
        .unwrap();
    let t = db
        .declare_table(
            "mod::Bin",
            &[],
            row,
            RowStorage::Columns,
            Some(&5u16.to_ne_bytes()),
        )
        .unwrap();
    assert_eq!(db.schema().table_default(t), Some(&5u16.to_ne_bytes()[..]));
}

#[test]
fn relations_take_a_default_payload() {
    let mut db = Database::new();
    let stamp = db.schema_mut().shape_of::<Stamp>();

    let r = db
        .declare_relation("mod::Ships", &[], ONE, stamp, Some(&stamp_bytes(1, 1)))
        .unwrap();
    assert_eq!(
        db.schema().relation_default(r),
        Some(&stamp_bytes(1, 1)[..])
    );
    let edge = db.storage().relation_component(r).unwrap();
    assert_eq!(db.schema().component_default(edge), None);

    let supplies = Supplies::RELATION.id();
    assert_eq!(
        db.declare_relation(
            "test::defaults::Supplies",
            &[],
            ONE,
            stamp,
            Some(&stamp_bytes(7, 9))
        ),
        Ok(supplies)
    );
}
