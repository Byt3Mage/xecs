use std::error::Error;

use xecs::{Ecs, bundle, schema};

schema! {
    namespace test::bundle;

    pub component Player;
    pub component Mana: u32;
    pub component Hp: f32;
    pub component Level:u8;
}

#[test]
fn single_component_without_value_is_default() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let a = ecs.create(bundle!(Mana))?;
    let b = ecs.create(bundle!(Mana,))?;

    assert_eq!(*ecs.get::<Mana>(a)?, 0);
    assert_eq!(*ecs.get::<Mana>(b)?, 0);

    Ok(())
}

#[test]
fn single_component_with_value() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let a = ecs.create(bundle!(Mana: 4 + 1))?;
    let b = ecs.create(bundle!(Mana: 9,))?;

    assert_eq!(*ecs.get::<Mana>(a)?, 5);
    assert_eq!(*ecs.get::<Mana>(b)?, 9);

    Ok(())
}

#[test]
fn single_tag() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let a = ecs.create(bundle!(Player))?;

    assert!(ecs.has::<Player>(a)?);
    assert!(!ecs.has::<Mana>(a)?);

    Ok(())
}

#[test]
fn mixed_values_defaults_and_tags() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let a = ecs.create(bundle!(Player, Mana, Hp: 3.0, Level: 4))?;

    assert!(ecs.has::<Player>(a)?);
    assert_eq!(*ecs.get::<Mana>(a)?, 0);
    assert_eq!(*ecs.get::<Hp>(a)?, 3.0);
    assert_eq!(*ecs.get::<Level>(a)?, 4);

    Ok(())
}

#[test]
fn all_defaults() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let a = ecs.create(bundle!(Level, Mana, Hp, Player,))?;

    assert!(ecs.has::<Player>(a)?);
    assert_eq!(*ecs.get::<Mana>(a)?, 0);
    assert_eq!(*ecs.get::<Hp>(a)?, 0.0);
    assert_eq!(*ecs.get::<Level>(a)?, 0);

    Ok(())
}

#[test]
fn field_order_does_not_matter() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let a = ecs.create(bundle!(Hp: 1.5, Mana: 2))?;
    let b = ecs.create(bundle!(Mana: 3, Hp: 4.5))?;

    assert_eq!(*ecs.get::<Hp>(a)?, 1.5);
    assert_eq!(*ecs.get::<Mana>(a)?, 2);
    assert_eq!(*ecs.get::<Hp>(b)?, 4.5);
    assert_eq!(*ecs.get::<Mana>(b)?, 3);

    Ok(())
}

#[test]
fn defaults_overwrite_on_insert() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let a = ecs.create(bundle!(Mana: 7, Hp: 2.0))?;
    ecs.insert_bundle(a, bundle!(Mana, Player))?;

    assert_eq!(*ecs.get::<Mana>(a)?, 0);
    assert_eq!(*ecs.get::<Hp>(a)?, 2.0);
    assert!(ecs.has::<Player>(a)?);

    Ok(())
}

#[test]
fn values_from_locals_and_blocks() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();
    let base = 10;

    let a = ecs.create(bundle!(Mana: base * 2, Hp: {
        let half = 0.5;
        1.0 + half
    }, Player))?;

    assert_eq!(*ecs.get::<Mana>(a)?, 20);
    assert_eq!(*ecs.get::<Hp>(a)?, 1.5);
    assert!(ecs.has::<Player>(a)?);

    Ok(())
}
