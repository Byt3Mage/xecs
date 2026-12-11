use std::error::Error;

use xecs::{Ecs, With, Without, bundle, schema};

schema! {
    namespace test::tags;

    pub component Health: f32;
    pub component Position: (u32, u32);
    pub component Player;
    pub component Frozen;
}

#[test]
fn tags_have_no_column() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let a = ecs.create(bundle!(Player, Health: 10.0, Frozen, Position: (1, 2)))?;
    let b = ecs.create(bundle!(Health: 20.0, Position: (3, 4)))?;
    let c = ecs.create(bundle!(Player))?;

    assert!(ecs.has::<Player>(a)? && ecs.has::<Frozen>(a)?);
    assert!(!ecs.has::<Player>(b)?);
    assert!(ecs.has::<Player>(c)?);
    assert_eq!(*ecs.get::<Health>(a)?, 10.0);
    assert_eq!(*ecs.get::<Position>(a)?, (1, 2));

    ecs.insert::<Player>(b, ())?;
    ecs.insert::<Health>(c, 5.0)?;
    assert!(ecs.has::<Player>(b)?);
    assert_eq!(*ecs.get::<Health>(b)?, 20.0);
    assert_eq!(*ecs.get::<Position>(b)?, (3, 4));
    assert_eq!(*ecs.get::<Health>(c)?, 5.0);

    ecs.remove::<(Frozen, Health)>(a);
    assert!(!ecs.has::<Frozen>(a)? && !ecs.has::<Health>(a)?);
    assert!(ecs.has::<Player>(a)?);
    assert_eq!(*ecs.get::<Position>(a)?, (1, 2));

    ecs.remove::<Player>(b);
    assert!(!ecs.has::<Player>(b)?);
    assert_eq!(*ecs.get::<Health>(b)?, 20.0);

    let mut sum = 0.0;
    let mut q = ecs.query_filtered::<&Health, With<Player>>()?;
    q.each(&mut ecs, |h| sum += *h)?;
    assert_eq!(sum, 5.0);

    let mut n = 0;
    let mut q = ecs.query_filtered::<&Position, Without<Player>>()?;
    q.each(&mut ecs, |_| n += 1)?;
    assert_eq!(n, 1);

    Ok(())
}

schema! {
    namespace test::tags;

    pub component Mana: u32;
    pub component Level: u8;
}

#[test]
fn add_inserts_defaults() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let a = ecs.create(bundle!(Health: 10.0, Position: (1, 2)))?;

    ecs.add::<(Mana, Player, Health)>(a)?;
    assert_eq!(*ecs.get::<Health>(a)?, 0.0);
    assert_eq!(*ecs.get::<Position>(a)?, (1, 2));
    assert_eq!(*ecs.get::<Mana>(a)?, 0);
    assert!(ecs.has::<Player>(a)?);

    *ecs.get_mut::<Mana>(a)? = 7;
    ecs.add::<(Player, Mana)>(a)?;
    assert_eq!(*ecs.get::<Mana>(a)?, 0);

    let c = ecs.empty()?;
    ecs.add::<(Level, Mana)>(c)?;
    assert_eq!(*ecs.get::<Level>(c)?, 0);
    assert_eq!(*ecs.get::<Mana>(c)?, 0);

    Ok(())
}
