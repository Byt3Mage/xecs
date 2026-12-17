use std::error::Error;

use xecs::{
    Database, GetError, Id, Query, QueryGetError, Row, TableQuery, Tick, With, Without, combine,
    schema, set,
};

schema! {
    namespace test::table_queries;

    pub component Pos: f32;
    pub component Vel: f32;
    pub component Enemy;

    #[derive(Debug, PartialEq)]
    pub table Threat { level: u32, target: Id }

    #[derive(Debug, PartialEq)]
    #[rows]
    pub table Placed { x: f32, y: f32 }

    pub table Stunned;
}

set!(pub Moving = (Pos, Vel));
set!(pub Foe = (Pos, Enemy));

fn threat(level: u32, target: Id) -> Threat {
    Threat { level, target }
}

#[test]
fn rows_join_by_id_and_skip_ids_without_one() -> Result<(), Box<dyn Error>> {
    let mut s = Database::new();
    let a = s.insert::<Pos>(1.0)?;
    let b = s.insert::<Pos>(2.0)?;
    let c = s.insert::<Moving>((3.0, 0.0))?;
    s.put(a, threat(1, b))?;
    s.put(c, threat(3, a))?;

    let mut seen = vec![];
    Query::<(Id, &Pos, Row<&Threat>)>::new(&s).read(&s, |(id, pos, t)| {
        seen.push((id, *pos, *t.level, *t.target));
    })?;
    seen.sort_by(|x, y| x.1.total_cmp(&y.1));
    assert_eq!(seen, [(a, 1.0, 1, b), (c, 3.0, 3, a)]);
    Ok(())
}

#[test]
fn optional_rows_keep_ids_without_one() -> Result<(), Box<dyn Error>> {
    let mut s = Database::new();
    let a = s.insert::<Pos>(1.0)?;
    let b = s.insert::<Pos>(2.0)?;
    s.put(a, threat(7, b))?;

    let mut seen = vec![];
    Query::<(Id, Option<Row<&Threat>>)>::new(&s).read(&s, |(id, t)| {
        seen.push((id, t.map(|t| *t.level)));
    })?;
    seen.sort_by_key(|(id, _)| id.index);
    assert_eq!(seen, [(a, Some(7)), (b, None)]);
    Ok(())
}

#[test]
fn whole_row_and_field_less_tables_join() -> Result<(), Box<dyn Error>> {
    let mut s = Database::new();
    let a = s.insert::<Pos>(1.0)?;
    let b = s.insert::<Pos>(2.0)?;
    s.put(a, Placed { x: 4.0, y: 5.0 })?;
    s.put(b, Stunned)?;

    let mut placed = vec![];
    Query::<(Id, Row<&Placed>)>::new(&s).read(&s, |(id, p)| placed.push((id, *p)))?;
    assert_eq!(placed, [(a, Placed { x: 4.0, y: 5.0 })]);

    let mut stunned = vec![];
    Query::<(Id, Row<&Stunned>)>::new(&s).read(&s, |(id, _)| stunned.push(id))?;
    assert_eq!(stunned, [b]);
    Ok(())
}

#[test]
fn writable_rows_write_and_stamp_the_table() -> Result<(), Box<dyn Error>> {
    let mut s = Database::new();
    let a = s.insert::<Pos>(2.0)?;
    let b = s.insert::<Pos>(3.0)?;
    s.put(a, threat(1, b))?;
    s.put(b, Placed { x: 0.0, y: 0.0 })?;

    let since = s.advance_tick();
    Query::<(&Pos, Row<&mut Threat>)>::new(&s).each(&mut s, |(pos, t)| {
        *t.level += (*pos) as u32;
    })?;
    Query::<(&Pos, Row<&mut Placed>)>::new(&s).each(&mut s, |(pos, p)| p.x = *pos)?;

    assert_eq!(s.row::<Threat>(a), Some(threat(3, b)));
    assert_eq!(s.row::<Placed>(b), Some(Placed { x: 3.0, y: 0.0 }));
    assert_eq!(s.table_ticks::<Threat>().latest(), since);
    assert_eq!(s.table_ticks::<Placed>().latest(), since);
    Ok(())
}

#[test]
fn reading_rows_does_not_stamp_the_table() -> Result<(), Box<dyn Error>> {
    let mut s = Database::new();
    let a = s.insert::<Pos>(2.0)?;
    s.put(a, threat(1, a))?;
    let put = s.table_ticks::<Threat>().latest();

    let _ = s.advance_tick();
    Query::<Row<&Threat>>::new(&s).read(&s, |_| {})?;
    let _ = s.get::<Row<&Threat>>(a)?;
    TableQuery::<&Threat>::new(&s).read(&s, |_| {})?;
    assert_eq!(s.table_ticks::<Threat>().latest(), put);
    Ok(())
}

#[test]
fn getting_an_id_without_a_row_does_not_match() -> Result<(), Box<dyn Error>> {
    let mut s = Database::new();
    let a = s.insert::<Pos>(1.0)?;
    let b = s.insert::<Pos>(2.0)?;
    s.put(a, threat(4, b))?;

    assert_eq!(*s.get::<Row<&Threat>>(a)?.level, 4);
    assert!(matches!(
        s.get::<(&Pos, Row<&Threat>)>(b),
        Err(GetError::NoMatch)
    ));
    assert!(s.get::<Option<Row<&Threat>>>(b)?.is_none());

    *s.get_mut::<Row<&mut Threat>>(a)?.level = 9;
    assert_eq!(s.row::<Threat>(a), Some(threat(9, b)));
    Ok(())
}

#[test]
fn table_queries_walk_rows_in_table_order() -> Result<(), Box<dyn Error>> {
    let mut s = Database::new();
    let a = s.insert::<Pos>(1.0)?;
    let b = s.insert_empty()?;
    let c = s.insert::<Moving>((3.0, 0.0))?;
    s.put(c, threat(3, a))?;
    s.put(b, threat(2, a))?;
    s.put(a, threat(1, c))?;

    let mut all = vec![];
    TableQuery::<&Threat>::new(&s).read(&s, |(t, ())| all.push(*t.level))?;
    assert_eq!(all, [3, 2, 1]);

    let mut ids = vec![];
    TableQuery::<&Threat, Id>::new(&s).read(&s, |(_, id)| ids.push(id))?;
    assert_eq!(ids, [c, b, a]);

    let mut with_pos = vec![];
    TableQuery::<&Threat, (Id, &Pos)>::new(&s).read(&s, |(t, (id, pos))| {
        with_pos.push((id, *t.level, *pos));
    })?;
    assert_eq!(with_pos, [(c, 3, 3.0), (a, 1, 1.0)]);
    Ok(())
}

#[test]
fn table_queries_filter_by_archetype() -> Result<(), Box<dyn Error>> {
    let mut s = Database::new();
    let a = s.insert::<Pos>(1.0)?;
    let b = s.insert::<Foe>((2.0, Enemy))?;
    s.put(a, threat(1, b))?;
    s.put(b, threat(2, a))?;

    let mut enemies = vec![];
    TableQuery::<&Threat, Id, With<Enemy>>::new(&s).read(&s, |(_, id)| enemies.push(id))?;
    assert_eq!(enemies, [b]);

    let mut others = vec![];
    TableQuery::<&Threat, Id, Without<Enemy>>::new(&s).read(&s, |(_, id)| others.push(id))?;
    assert_eq!(others, [a]);
    Ok(())
}

#[test]
fn table_queries_write_rows_and_components() -> Result<(), Box<dyn Error>> {
    let mut s = Database::new();
    let a = s.insert::<Moving>((1.0, 0.0))?;
    let b = s.insert::<Moving>((2.0, 0.0))?;
    let c = s.insert::<Pos>(3.0)?;
    s.put(a, threat(10, b))?;
    s.put(c, threat(30, a))?;
    let _ = b;

    let since = s.advance_tick();
    TableQuery::<&mut Threat, &mut Vel>::new(&s).each(&mut s, |(t, v)| {
        *v = (*t.level) as f32;
        *t.level += 1;
    })?;

    assert_eq!(*s.get::<&Vel>(a)?, 10.0);
    assert_eq!(*s.get::<&Vel>(b)?, 0.0);
    assert_eq!(s.row::<Threat>(a), Some(threat(11, b)));
    assert_eq!(s.row::<Threat>(c), Some(threat(30, a)));
    assert_eq!(s.table_ticks::<Threat>().latest(), since);

    // Only the archetype holding a visited row was stamped.
    let mut vel = Query::<&Vel>::new(&s);
    let mut visited = 0;
    vel.read_archetype_since(&s, since, |_| visited += 1)?;
    assert_eq!(visited, 1);
    Ok(())
}

#[test]
fn table_queries_stamp_only_visited_archetypes() -> Result<(), Box<dyn Error>> {
    let mut s = Database::new();
    let a = s.insert::<Pos>(1.0)?;
    let _ = s.insert::<Moving>((2.0, 0.0))?;
    s.put(a, threat(1, a))?;

    let since = s.advance_tick();
    TableQuery::<&Threat, &mut Pos>::new(&s).each(&mut s, |(_, p)| *p += 1.0)?;

    let mut pos = Query::<&Pos>::new(&s);
    let mut visited = 0;
    pos.read_archetype_since(&s, since, |_| visited += 1)?;
    assert_eq!(visited, 1);
    assert_eq!(*s.get::<&Pos>(a)?, 2.0);
    Ok(())
}

#[test]
fn table_queries_get_by_id() -> Result<(), Box<dyn Error>> {
    let mut s = Database::new();
    let a = s.insert::<Pos>(1.0)?;
    let b = s.insert::<Vel>(2.0)?;
    let c = s.insert::<Pos>(3.0)?;
    s.put(a, threat(1, c))?;
    s.put(b, threat(2, c))?;

    let mut q = TableQuery::<&Threat, &Pos>::new(&s);
    let (t, pos) = q.get(&s, a)?;
    assert_eq!((*t.level, *pos), (1, 1.0));
    assert!(matches!(
        q.get(&s, b),
        Err(QueryGetError::GetFailed(GetError::NoMatch))
    ));
    assert!(matches!(
        q.get(&s, c),
        Err(QueryGetError::GetFailed(GetError::NoMatch))
    ));

    let mut w = TableQuery::<&mut Threat, &mut Pos>::new(&s);
    let (t, pos) = w.get_mut(&mut s, a)?;
    *t.level = 5;
    *pos = 5.0;
    assert_eq!(s.row::<Threat>(a), Some(threat(5, c)));
    assert_eq!(*s.get::<&Pos>(a)?, 5.0);
    Ok(())
}

#[test]
fn table_queries_see_rows_added_later() -> Result<(), Box<dyn Error>> {
    let mut s = Database::new();
    let a = s.insert::<Pos>(1.0)?;
    let mut q = TableQuery::<&Threat, &Vel>::new(&s);
    let mut n = 0;
    q.read(&s, |_| n += 1)?;
    assert_eq!(n, 0);

    let b = s.insert::<Moving>((2.0, 4.0))?;
    s.put(a, threat(1, b))?;
    s.put(b, threat(2, a))?;
    let mut seen = vec![];
    q.read(&s, |(t, v)| seen.push((*t.level, *v)))?;
    assert_eq!(seen, [(2, 4.0)]);
    Ok(())
}

#[test]
fn combined_queries_mix_table_and_archetype_queries() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let a = db.insert::<Foe>((1.0, Enemy))?;
    let b = db.insert::<Pos>(2.0)?;
    db.put(a, threat(1, b))?;
    db.put(b, threat(2, a))?;

    // Both write `Threat` rows, but one matches only enemies and the other
    // only non-enemies, so they reach different rows.
    let mut q = combine((
        TableQuery::<&mut Threat, (), With<Enemy>>::new(&db),
        Query::<(&Pos, Row<&mut Threat>), Without<Enemy>>::new(&db),
    ));
    let (mut enemies, mut others) = q.run(&mut db)?;
    enemies.each(|(t, ())| *t.level = 10);
    others.each(|(pos, t)| *t.level = (*pos) as u32);
    let (t, ()) = enemies.get_mut(a)?;
    *t.level += 1;

    assert_eq!(db.row::<Threat>(a), Some(threat(11, b)));
    assert_eq!(db.row::<Threat>(b), Some(threat(2, a)));
    Ok(())
}

#[test]
fn combined_table_queries_read_together() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let a = db.insert::<Pos>(1.0)?;
    db.put(a, threat(3, a))?;
    db.put(a, Placed { x: 1.0, y: 2.0 })?;

    let mut threats = TableQuery::<&Threat, &Pos>::new(&db);
    let mut placed = TableQuery::<&Placed>::new(&db);
    let mut q = combine((&mut threats, &mut placed));
    let (mut threats, mut placed) = q.run(&mut db)?;

    let mut levels = vec![];
    threats.read(|(t, pos)| levels.push((*t.level, *pos)));
    let mut xs = vec![];
    placed.read(|(p, ())| xs.push(p.x));
    assert_eq!(levels, [(3, 1.0)]);
    assert_eq!(xs, [1.0]);
    assert_eq!(*placed.get(a)?.0, Placed { x: 1.0, y: 2.0 });
    assert_eq!(db.tick(), Tick::ZERO);
    Ok(())
}
