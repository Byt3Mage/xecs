use std::error::Error;

use xecs::{GetError, Id, QueryGetError, Storage, Table, With, insert, schema};

schema! {
    namespace test::query;

    pub component Pos: f32;
    pub component Vel: f32;
    pub component Mass: u32;
    pub component Player;

    #[derive(Debug, PartialEq)]
    pub table Threat { level: u32, target: Id }

    pub table Marked;
}

#[test]
fn each_reads_and_writes_matching_rows() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let a = insert!(ecs, { Pos: 1.0, Vel: 2.0 })?;
    let b = insert!(ecs, { Pos: 3.0, Vel: 4.0, Mass: 9 })?;
    let c = insert!(ecs, { Pos: 5.0 })?;

    let mut q = ecs.query::<(&mut Pos, &Vel)>();
    q.each(&mut ecs, |(p, v)| *p += *v)?;

    assert_eq!(*ecs.get::<&Pos>(a)?, 3.0);
    assert_eq!(*ecs.get::<&Pos>(b)?, 7.0);
    assert_eq!(*ecs.get::<&Pos>(c)?, 5.0);

    let mut seen = Vec::new();
    let mut q = ecs.query::<(Id, Option<&Mass>)>();
    q.read(&ecs, |(id, m)| seen.push((id, m.copied())))?;
    seen.sort();
    assert_eq!(seen, [(a, None), (b, Some(9)), (c, None)]);

    Ok(())
}

#[test]
fn queries_see_archetypes_created_after_them() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let mut q = ecs.query::<&Pos>();
    let _ = insert!(ecs, { Pos: 1.0 })?;

    let mut sum = 0.0;
    q.read(&ecs, |p| sum += *p)?;
    assert_eq!(sum, 1.0);

    let _ = insert!(ecs, { Pos: 2.0, Player })?;
    let _ = insert!(ecs, { Pos: 4.0, Mass: 1 })?;

    let mut sum = 0.0;
    q.read(&ecs, |p| sum += *p)?;
    assert_eq!(sum, 7.0);

    Ok(())
}

#[test]
fn archetype_slices_cover_every_row() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let _ = ecs.insert_n::<4, Pos>(|i, _| i as f32)?;
    let _ = insert!(ecs, { Pos: 10.0, Player })?;

    let mut q = ecs.query_filtered::<&mut Pos, With<Player>>();
    q.each_archetype(&mut ecs, |p| p.iter_mut().for_each(|p| *p *= 2.0))?;

    let mut lens = Vec::new();
    let mut sum = 0.0;
    let mut q = ecs.query::<(Id, &Pos)>();
    q.read_archetype(&ecs, |(ids, p)| {
        assert_eq!(ids.len(), p.len());
        lens.push(p.len());
        sum += p.iter().sum::<f32>();
    })?;
    lens.sort();
    assert_eq!(lens, [1, 4]);
    assert_eq!(sum, 26.0);

    Ok(())
}

#[test]
fn point_gets_fetch_tuples_or_report_why_not() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let a = insert!(ecs, { Pos: 1.0, Vel: 2.0 })?;
    let b = insert!(ecs, { Pos: 3.0 })?;

    let (p, v) = ecs.get_mut::<(&mut Pos, &Vel)>(a)?;
    *p += *v;
    assert_eq!(ecs.get::<(Id, &Pos)>(a)?, (a, &3.0));
    assert_eq!(ecs.get::<Option<&Vel>>(b)?, None);
    assert!(matches!(ecs.get::<&Vel>(b), Err(GetError::NoMatch)));

    ecs.delete(b)?;
    assert!(matches!(ecs.get::<&Pos>(b), Err(GetError::NotAlive(_))));

    Ok(())
}

#[test]
fn cached_gets_use_the_query() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let a = insert!(ecs, { Pos: 1.0, Player })?;
    let b = insert!(ecs, { Pos: 2.0 })?;

    let mut q = ecs.query_filtered::<&mut Pos, With<Player>>();
    *q.get_mut(&mut ecs, a)? = 5.0;
    assert!(matches!(
        q.get_mut(&mut ecs, b),
        Err(QueryGetError::GetFailed(GetError::NoMatch))
    ));
    assert_eq!(*ecs.get::<&Pos>(a)?, 5.0);

    let mut q = ecs.query::<&Pos>();
    assert_eq!(*q.get(&ecs, b)?, 2.0);

    let other = Storage::new();
    assert!(matches!(
        q.get(&other, a),
        Err(QueryGetError::StorageMismatch(_))
    ));

    Ok(())
}

#[test]
fn table_terms_find_rows_by_id() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let a = insert!(ecs, { Pos: 1.0 })?;
    let b = insert!(ecs, { Pos: 2.0 })?;
    let c = insert!(ecs, { Pos: 3.0, Mass: 1 })?;
    ecs.put(
        a,
        Threat {
            level: 1,
            target: b,
        },
    )?;
    ecs.put(
        c,
        Threat {
            level: 3,
            target: a,
        },
    )?;
    ecs.put(b, Marked)?;

    let mut q = ecs.query::<(Id, &Pos, Table<&mut Threat>)>();
    q.each(&mut ecs, |(id, p, mut t)| {
        if let Some(r) = t.find(id) {
            t.level[r] += *p as u32;
        }
    })?;

    assert_eq!(
        ecs.row::<Threat>(a),
        Some(Threat {
            level: 2,
            target: b
        })
    );
    assert_eq!(
        ecs.row::<Threat>(c),
        Some(Threat {
            level: 6,
            target: a
        })
    );

    let mut q = ecs.query::<(Id, Table<&mut Threat>)>();
    q.each(&mut ecs, |(id, mut t)| {
        if let Some(target) = t.target(id)
            && let Some(r) = t.find(target)
        {
            t.level[r] += 100;
        }
    })?;
    assert_eq!(ecs.table::<Threat>().level(a), Some(102));
    assert_eq!(ecs.table::<Threat>().level(c), Some(6));

    let mut seen = Vec::new();
    let mut q = ecs.query::<(Id, Table<&Threat>, Table<&Marked>)>();
    q.read(&ecs, |(id, t, m)| {
        seen.push((
            id,
            t.row(id).map(|t| (t.level, t.target)),
            m.find(id).is_some(),
        ))
    })?;
    seen.sort();
    assert_eq!(
        seen,
        [
            (a, Some((102, b)), false),
            (b, None, true),
            (c, Some((6, a)), false)
        ]
    );

    let (p, mut t) = ecs.get_mut::<(&mut Pos, Table<&mut Threat>)>(c)?;
    *p = 0.0;
    let r = t.find(c).unwrap();
    t.target[r] = c;
    assert_eq!(ecs.table::<Threat>().target(c), Some(c));
    assert_eq!(ecs.get::<Table<&Threat>>(b)?.level(b), None);

    Ok(())
}
