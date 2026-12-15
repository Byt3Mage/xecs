use std::{error::Error, num::NonZeroU32};

use xecs::{
    Component, Database, DynamicError, Id, InvalidValue, Native, Opt, RowBuf, insert, schema,
    shape::Kind,
};

schema! {
    namespace test::rows;

    pub component Hp: f32;
    pub component Alive: bool;
    pub component Facing: [f32; 3];
    pub component Target: Opt<Id>;
    pub component Stamp: Stamped;
    pub component Player;
}

#[derive(Clone, Copy, Debug, PartialEq, Native)]
#[repr(C)]
pub struct Stamped {
    kind: u8,
    count: u32,
}

fn f32s(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

/// The bytes of `Opt::<Id>::Some` holding an id of `index` and `version`,
/// built from the shape, and the offset of the id within it.
fn some_target(index: u32, version: u32) -> (Vec<u8>, usize) {
    let Kind::Union(_, variants) = Opt::<Id>::SHAPE.kind() else {
        panic!("expected a union shape")
    };
    let some = variants
        .iter()
        .find(|v| v.name == "Some")
        .expect("a `Some` variant");
    let at = some.fields[0].offset;

    let mut bytes = vec![0; Opt::<Id>::SHAPE.size()];
    bytes[0] = some.value as u8;
    bytes[at..(at + 4)].copy_from_slice(&index.to_ne_bytes());
    bytes[(at + 4)..(at + 8)].copy_from_slice(&version.to_ne_bytes());
    (bytes, at)
}

#[test]
fn rows_write_static_components() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();

    let mut row = RowBuf::new();
    row.put(Hp::KEY.id(), &f32s(&[3.5]))?
        .put(Alive::KEY.id(), &[1])?
        .put(Player::KEY.id(), &[])?;
    let a = db.insert_row(&row)?;

    assert_eq!(*db.get::<&Hp>(a)?, 3.5);
    assert!(*db.get::<&Alive>(a)?);
    assert!(db.has::<Player>(a)?);

    row.clear();
    row.put(Hp::KEY.id(), &f32s(&[7.0]))?;
    db.write_row(a, &row)?;
    assert_eq!(*db.get::<&Hp>(a)?, 7.0);
    assert!(*db.get::<&Alive>(a)?);

    Ok(())
}

#[test]
fn rows_and_typed_writes_share_archetypes() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();

    let a = insert!(db, { Hp: 1.0, Alive: true })?;
    let mut row = RowBuf::new();
    row.put(Alive::KEY.id(), &[0])?
        .put(Hp::KEY.id(), &f32s(&[2.0]))?;
    let b = db.insert_row(&row)?;

    let mut n = 0;
    db.query::<&Hp>().each_archetype(&mut db, |_| n += 1)?;
    assert_eq!(n, 1);
    assert_eq!(*db.get::<&Hp>(a)?, 1.0);
    assert!(!*db.get::<&Alive>(b)?);

    Ok(())
}

#[test]
fn array_and_union_components_take_their_bytes() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();

    let mut row = RowBuf::new();
    row.put(Facing::KEY.id(), &f32s(&[1.0, 2.0, 3.0]))?
        .put(Target::KEY.id(), &some_target(9, 1).0)?;
    let a = db.insert_row(&row)?;

    assert_eq!(*db.get::<&Facing>(a)?, [1.0, 2.0, 3.0]);
    assert_eq!(
        db.get::<&Target>(a)?.get(),
        Some(Id::new(9, NonZeroU32::MIN))
    );

    Ok(())
}

#[test]
fn invalid_values_are_rejected_and_nothing_is_written() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let a = insert!(db, { Hp: 1.0 })?;
    let (hp, alive, target) = (Hp::KEY.id(), Alive::KEY.id(), Target::KEY.id());

    let mut row = RowBuf::new();
    row.put(hp, &f32s(&[5.0]))?.put(alive, &[2])?;
    assert_eq!(
        db.write_row(a, &row),
        Err(DynamicError::InvalidComponent {
            component: alive,
            invalid: InvalidValue::InvalidOffset(0),
        })
    );

    let (zero_version, at) = some_target(1, 0);
    row.clear();
    row.put(target, &zero_version)?;
    assert_eq!(
        db.write_row(a, &row),
        Err(DynamicError::InvalidComponent {
            component: target,
            invalid: InvalidValue::InvalidOffset(at + 4),
        })
    );

    let (mut bad_tag, _) = some_target(1, 1);
    bad_tag[0] = 2;
    row.clear();
    row.put(target, &bad_tag)?;
    assert_eq!(
        db.write_row(a, &row),
        Err(DynamicError::InvalidComponent {
            component: target,
            invalid: InvalidValue::InvalidOffset(0),
        })
    );

    row.clear();
    row.put(hp, &[0, 0])?;
    assert_eq!(
        db.write_row(a, &row),
        Err(DynamicError::InvalidComponent {
            component: hp,
            invalid: InvalidValue::SizeMismatch { exp: 4, got: 2 },
        })
    );

    assert_eq!(*db.get::<&Hp>(a)?, 1.0);
    assert!(!db.has::<Alive>(a)?);
    assert!(!db.has::<Target>(a)?);

    Ok(())
}

#[test]
fn repeated_and_unknown_components_are_rejected() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();

    let mut row = RowBuf::new();
    row.put(Hp::KEY.id(), &f32s(&[1.0]))?;
    assert_eq!(
        row.put(Hp::KEY.id(), &f32s(&[2.0])).err(),
        Some(DynamicError::Repeated(Hp::KEY.id()))
    );

    let mut other = Database::new();
    let u32_shape = other.schema_mut().shape_of::<u32>();
    let unknown = other.declare_component("test::rows::Elsewhere", &[], u32_shape, None)?;
    row.clear();
    row.put(unknown, &7u32.to_ne_bytes())?;
    assert_eq!(
        db.insert_row(&row),
        Err(DynamicError::UnknownComponent(unknown))
    );
    assert_eq!(db.live_count(), 0);

    Ok(())
}

#[test]
fn components_without_a_shape_are_rejected() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let bare = db
        .storage_mut()
        .register_component(xecs::ComponentDef::new(std::alloc::Layout::new::<u32>()))?;

    let mut row = RowBuf::new();
    row.put(bare, &7u32.to_ne_bytes())?;
    assert_eq!(
        db.insert_row(&row),
        Err(DynamicError::UnknownComponent(bare))
    );

    Ok(())
}

#[test]
fn runtime_components_are_writable_and_removable() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let u32_shape = db.schema_mut().shape_of::<u32>();
    let mana = db.declare_component("test::rows::Mana", &[], u32_shape, None)?;

    let mut row = RowBuf::new();
    row.put(mana, &7u32.to_ne_bytes())?
        .put(Hp::KEY.id(), &f32s(&[2.0]))?;
    let a = db.insert_row(&row)?;
    let b = db.insert_row(&row)?;

    assert_eq!(*db.get::<&Hp>(a)?, 2.0);
    assert_eq!(*db.get::<&Hp>(b)?, 2.0);

    db.remove_components(a, &[Player::KEY.id(), mana])?;
    assert_eq!(*db.get::<&Hp>(a)?, 2.0);
    assert!(!db.has_component(mana, a)?);

    let mut n = 0;
    db.query::<&Hp>().each_archetype(&mut db, |_| n += 1)?;
    assert_eq!(n, 2);

    db.remove_components(b, &[mana])?;
    let mut counts = Vec::new();
    db.query::<&Hp>()
        .each_archetype(&mut db, |hp| counts.push(hp.len()))?;
    assert_eq!(counts, [2]);

    assert_eq!(
        db.remove_components(b, &[mana, mana]),
        Err(DynamicError::Repeated(mana))
    );

    Ok(())
}

#[test]
fn components_are_read_without_padding() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let a = insert!(db, { Stamp: Stamped { kind: 3, count: 40 }, Player })?;
    let (stamp, hp, player) = (Stamp::KEY.id(), Hp::KEY.id(), Player::KEY.id());

    let mut out = [0u8; 8];
    assert!(db.read_component(a, stamp, &mut out)?);
    assert_eq!(out[0], 3);
    assert_eq!(&out[1..4], &[0, 0, 0]);
    assert_eq!(&out[4..], &40u32.to_ne_bytes());

    assert!(!db.read_component(a, hp, &mut [0; 4])?);
    assert!(db.read_component(a, player, &mut [])?);
    assert_eq!(
        db.read_component(a, stamp, &mut [0; 4]),
        Err(DynamicError::BufferSize { exp: 8, got: 4 })
    );

    db.delete(a)?;
    assert!(matches!(
        db.read_component(a, stamp, &mut out),
        Err(DynamicError::NotAlive(_))
    ));

    Ok(())
}

#[test]
fn empty_rows_create_empty_ids() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();

    let a = db.insert_row(&RowBuf::new())?;
    assert!(db.is_alive(a));

    let mut ids = Vec::new();
    db.query::<Id>().each(&mut db, |id| ids.push(id))?;
    assert_eq!(ids, [a]);

    Ok(())
}
