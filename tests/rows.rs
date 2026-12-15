use std::{error::Error, num::NonZeroU32};

use xecs::{
    Component, ComponentDesc, Ecs, Id, InvalidValue, Native, Opt, RowBuf, RowError, insert, schema,
    shape::Kind,
};

schema! {
    namespace test::rows;

    pub component Hp: f32;
    pub component Alive: bool;
    pub component Facing: [f32; 3];
    pub component Target: Opt<Id>;
    pub component Player;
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
    let mut ecs = Ecs::new();

    let mut row = RowBuf::new();
    row.put(Hp::KEY.id(), &f32s(&[3.5]))?
        .put(Alive::KEY.id(), &[1])?
        .put(Player::KEY.id(), &[])?;
    let a = ecs.insert_row(&row)?;

    assert_eq!(*ecs.get::<&Hp>(a)?, 3.5);
    assert!(*ecs.get::<&Alive>(a)?);
    assert!(ecs.has::<Player>(a)?);

    row.clear();
    row.put(Hp::KEY.id(), &f32s(&[7.0]))?;
    ecs.write_row(a, &row)?;
    assert_eq!(*ecs.get::<&Hp>(a)?, 7.0);
    assert!(*ecs.get::<&Alive>(a)?);

    Ok(())
}

#[test]
fn rows_and_typed_writes_share_archetypes() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let a = insert!(ecs, { Hp: 1.0, Alive: true })?;
    let mut row = RowBuf::new();
    row.put(Alive::KEY.id(), &[0])?
        .put(Hp::KEY.id(), &f32s(&[2.0]))?;
    let b = ecs.insert_row(&row)?;

    let mut n = 0;
    ecs.query::<&Hp>().each_archetype(&mut ecs, |_| n += 1)?;
    assert_eq!(n, 1);
    assert_eq!(*ecs.get::<&Hp>(a)?, 1.0);
    assert!(!*ecs.get::<&Alive>(b)?);

    Ok(())
}

#[test]
fn array_and_union_components_take_their_bytes() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let mut row = RowBuf::new();
    row.put(Facing::KEY.id(), &f32s(&[1.0, 2.0, 3.0]))?
        .put(Target::KEY.id(), &some_target(9, 1).0)?;
    let a = ecs.insert_row(&row)?;

    assert_eq!(*ecs.get::<&Facing>(a)?, [1.0, 2.0, 3.0]);
    assert_eq!(
        ecs.get::<&Target>(a)?.get(),
        Some(Id::new(9, NonZeroU32::MIN))
    );

    Ok(())
}

#[test]
fn invalid_values_are_rejected_and_nothing_is_written() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();
    let a = insert!(ecs, {Hp: 1.0})?;

    let mut row = RowBuf::new();
    row.put(Hp::KEY.id(), &f32s(&[5.0]))?
        .put(Alive::KEY.id(), &[2])?;

    assert!(matches!(
        ecs.write_row(a, &row),
        Err(RowError::Invalid {
            invalid: InvalidValue::InvalidOffset(0),
            ..
        })
    ));

    let (zero_version, at) = some_target(1, 0);
    row.clear();
    row.put(Target::KEY.id(), &zero_version)?;
    assert!(
        matches!(ecs.write_row(a, &row), Err(RowError::Invalid {  invalid: InvalidValue::InvalidOffset(offset), .. }) if offset == at + 4)
    );

    let (mut bad_tag, _) = some_target(1, 1);
    bad_tag[0] = 2;
    row.clear();
    row.put(Target::KEY.id(), &bad_tag)?;
    assert!(matches!(
        ecs.write_row(a, &row),
        Err(RowError::Invalid {
            invalid: InvalidValue::InvalidOffset(0),
            ..
        })
    ));

    row.clear();
    row.put(Hp::KEY.id(), &[0, 0])?;
    assert!(matches!(
        ecs.write_row(a, &row),
        Err(RowError::WrongSize {
            expected: 4,
            got: 2,
            ..
        })
    ));

    assert_eq!(*ecs.get::<&Hp>(a)?, 1.0);
    assert!(!ecs.has::<Alive>(a)?);
    assert!(!ecs.has::<Target>(a)?);

    Ok(())
}

#[test]
fn repeated_and_unknown_components_are_rejected() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let mut row = RowBuf::new();
    row.put(Hp::KEY.id(), &f32s(&[1.0]))?;
    assert!(matches!(
        row.put(Hp::KEY.id(), &f32s(&[2.0])),
        Err(RowError::Repeated(_))
    ));

    let mut other = Ecs::new();
    let u32_shape = other.shape_of::<u32>();
    let unknown = other.new_component(ComponentDesc::new("test::rows::Elsewhere", u32_shape))?;
    row.clear();
    row.put(unknown, &7u32.to_ne_bytes())?;
    assert!(matches!(ecs.insert_row(&row), Err(RowError::UnknownComponent(c)) if c == unknown));
    assert_eq!(ecs.live_count(), 0);

    Ok(())
}

#[test]
fn runtime_components_are_writable_and_removable() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();
    let u32_shape = ecs.shape_of::<u32>();
    let mana = ecs.new_component(ComponentDesc::new("test::rows::Mana", u32_shape))?;

    let mut row = RowBuf::new();
    row.put(mana, &7u32.to_ne_bytes())?
        .put(Hp::KEY.id(), &f32s(&[2.0]))?;
    let a = ecs.insert_row(&row)?;
    let b = ecs.insert_row(&row)?;

    assert_eq!(*ecs.get::<&Hp>(a)?, 2.0);
    assert_eq!(*ecs.get::<&Hp>(b)?, 2.0);

    ecs.remove_ids(a, &[mana, Player::KEY.id()])?;
    assert_eq!(*ecs.get::<&Hp>(a)?, 2.0);

    let mut n = 0;
    ecs.query::<&Hp>().each_archetype(&mut ecs, |_| n += 1)?;
    assert_eq!(n, 2);

    ecs.remove_ids(b, &[mana])?;
    let mut counts = Vec::new();
    ecs.query::<&Hp>()
        .each_archetype(&mut ecs, |hp| counts.push(hp.len()))?;
    assert_eq!(counts, [2]);

    Ok(())
}

#[test]
fn empty_rows_create_empty_ids() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let a = ecs.insert_row(&RowBuf::new())?;
    assert!(ecs.is_alive(a));

    let mut ids = Vec::new();
    ecs.query::<Id>().each(&mut ecs, |id| ids.push(id))?;
    assert_eq!(ids, [a]);

    Ok(())
}
