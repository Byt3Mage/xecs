use std::error::Error;

use xecs::{CommandBuffer, Id, Database, insert, remove, schema};

schema! {
    namespace test::commands;

    pub component Mana: u32;
    pub component Hp: f32;
    pub component Player;

    #[derive(Debug, PartialEq)]
    pub table Link { to: Id }
}

#[test]
fn commands_apply_in_order() -> Result<(), Box<dyn Error>> {
    let mut ecs = Database::new();
    let a = insert!(ecs, { Mana: 1 })?;
    let mut buf = CommandBuffer::new();

    let mut cmds = buf.record(&ecs);
    insert!(cmds, a, { Mana: 2, Player });
    insert!(cmds, a, { Mana: 3 });
    remove!(cmds, a, { Player });
    let b = insert!(cmds, { Hp: 1.5 })?;
    cmds.put(b, Link { to: a });

    assert!(!buf.is_empty());
    assert_eq!(buf.apply(&mut ecs), 0);
    assert!(buf.is_empty());

    assert_eq!(*ecs.get::<&Mana>(a)?, 3);
    assert!(!ecs.has::<Player>(a)?);
    assert_eq!(*ecs.get::<&Hp>(b)?, 1.5);
    assert_eq!(ecs.row::<Link>(b), Some(Link { to: a }));

    Ok(())
}

#[test]
fn reserved_ids_are_live_only_after_apply() -> Result<(), Box<dyn Error>> {
    let mut ecs = Database::new();
    let mut buf = CommandBuffer::new();

    let mut cmds = buf.record(&ecs);
    let a = cmds.insert_empty()?;
    let b = cmds.insert::<Mana>(7)?;
    assert_ne!(a, b);
    assert!(!ecs.is_alive(a) && !ecs.is_alive(b));

    buf.apply(&mut ecs);
    assert!(ecs.is_alive(a) && ecs.is_alive(b));
    assert!(!ecs.has::<Mana>(a)?);
    assert_eq!(*ecs.get::<&Mana>(b)?, 7);
    assert_eq!(ecs.live_count(), 2);

    Ok(())
}

#[test]
fn reserved_ids_reuse_freed_indices() -> Result<(), Box<dyn Error>> {
    let mut ecs = Database::new();
    let a = ecs.insert_empty()?;
    ecs.delete(a)?;

    let mut buf = CommandBuffer::new();
    let b = buf.record(&ecs).insert::<Mana>(1)?;
    assert_eq!(b.index, a.index);
    assert_ne!(b, a);

    buf.apply(&mut ecs);
    assert!(ecs.is_alive(b) && !ecs.is_alive(a));
    assert_eq!(*ecs.get::<&Mana>(b)?, 1);

    Ok(())
}

#[test]
fn direct_creation_settles_reserved_ids() -> Result<(), Box<dyn Error>> {
    let mut ecs = Database::new();
    let a = ecs.insert_empty()?;
    ecs.delete(a)?;

    let mut buf = CommandBuffer::new();
    let mut cmds = buf.record(&ecs);
    let r0 = cmds.insert::<Mana>(5)?;
    let r1 = cmds.insert_empty()?;

    let direct = insert!(ecs, { Hp: 2.0 })?;
    assert!(ecs.is_alive(r0) && ecs.is_alive(r1));
    assert!(![r0, r1].contains(&direct));
    assert!(!ecs.has::<Mana>(r0)?);

    buf.apply(&mut ecs);
    assert_eq!(*ecs.get::<&Mana>(r0)?, 5);
    assert_eq!(*ecs.get::<&Hp>(direct)?, 2.0);
    assert_eq!(ecs.live_count(), 3);

    Ok(())
}

#[test]
fn commands_on_dead_ids_do_nothing_and_are_counted() -> Result<(), Box<dyn Error>> {
    let mut ecs = Database::new();
    let a = insert!(ecs, { Mana: 1 })?;
    let b = insert!(ecs, { Mana: 2 })?;
    let mut buf = CommandBuffer::new();

    let mut cmds = buf.record(&ecs);
    cmds.delete(a);
    insert!(cmds, a, { Mana: 9 });
    cmds.put(a, Link { to: b });
    cmds.evict::<Link>(a);
    cmds.delete(a);
    insert!(cmds, b, { Mana: 3 });

    assert_eq!(buf.apply(&mut ecs), 4);
    assert!(!ecs.is_alive(a));
    assert_eq!(*ecs.get::<&Mana>(b)?, 3);

    Ok(())
}

#[test]
fn deleted_and_evicted_through_commands() -> Result<(), Box<dyn Error>> {
    let mut ecs = Database::new();
    let a = insert!(ecs, { Mana: 1 })?;
    let b = insert!(ecs, { Mana: 2 })?;
    ecs.put(a, Link { to: b })?;
    ecs.put(b, Link { to: a })?;

    let mut buf = CommandBuffer::new();
    let mut cmds = buf.record(&ecs);
    cmds.evict::<Link>(a);
    cmds.delete(b);

    assert_eq!(buf.apply(&mut ecs), 0);
    assert_eq!(ecs.row::<Link>(a), None);
    assert!(!ecs.is_alive(b));
    assert_eq!(ecs.table::<Link>().len(), 0);

    Ok(())
}

#[test]
fn threads_record_into_their_own_buffers() -> Result<(), Box<dyn Error>> {
    let mut ecs = Database::new();
    let mut freed = [Id::new(0, std::num::NonZeroU32::MIN); 50];
    ecs.insert_many::<Player>(&mut freed, |_, _| Player)?;
    for id in freed {
        ecs.delete(id)?;
    }

    let mut bufs: Vec<CommandBuffer> = (0..4).map(|_| CommandBuffer::new()).collect();
    let ids: Vec<Vec<Id>> = std::thread::scope(|s| {
        let ecs = &ecs;
        let handles: Vec<_> = bufs
            .iter_mut()
            .enumerate()
            .map(|(t, buf)| {
                s.spawn(move || {
                    let mut cmds = buf.record(ecs);
                    (0..100)
                        .map(|i| cmds.insert::<Mana>(((t * 1000) + i) as u32).unwrap())
                        .collect()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    for buf in &mut bufs {
        assert_eq!(buf.apply(&mut ecs), 0);
    }

    let mut all: Vec<Id> = ids.iter().flatten().copied().collect();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 400);
    assert_eq!(ecs.live_count(), 400);

    for (t, ids) in ids.iter().enumerate() {
        for (i, &id) in ids.iter().enumerate() {
            assert_eq!(*ecs.get::<&Mana>(id)?, ((t * 1000) + i) as u32);
        }
    }

    Ok(())
}
