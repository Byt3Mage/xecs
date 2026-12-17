use std::error::Error;

use xecs::{
    Database, Query, ReadOnlyData, Relation, SliceData, Storage, Table, TableRow, Tick, schema, set,
};

schema! {
    namespace test::ticks;

    pub component Pos: f32;
    pub component Vel: f32;
    pub component Frozen;

    pub table Score { points: u32 }

    pub relation Likes { payload: f32 }
    pub relation Holds { targets: one, payload: u32 }
}

set!(pub Body = (Pos, Vel));
set!(pub Still = (Pos, Frozen));

/// How many archetypes `query` visits for changes at or after `since`.
fn changed<D: SliceData + ReadOnlyData>(
    query: &mut Query<D>,
    storage: &Storage,
    since: Tick,
) -> usize {
    let mut n = 0;
    query
        .read_archetype_since(storage, since, |_| n += 1)
        .unwrap();
    n
}

#[test]
fn the_tick_starts_at_zero_and_advances() {
    let mut s = Storage::new();
    assert_eq!(s.tick(), Tick::ZERO);
    assert_eq!(Tick::default(), Tick::ZERO);
    let first = s.advance_tick();
    let second = s.advance_tick();
    assert!(Tick::ZERO < first);
    assert!(first < second);
    assert_eq!(s.tick(), second);
}

#[test]
fn writes_stamp_only_the_columns_written() -> Result<(), Box<dyn Error>> {
    let mut s = Storage::new();
    let a = s.insert::<Body>((1.0, 2.0))?;
    let mut pos = Query::<&Pos>::new(&s);
    let mut vel = Query::<&Vel>::new(&s);

    assert_eq!(changed(&mut pos, &s, Tick::ZERO), 1);
    let since = s.advance_tick();
    assert_eq!(changed(&mut pos, &s, since), 0);
    assert_eq!(changed(&mut vel, &s, since), 0);

    s.write::<Pos>(a, 5.0)?;
    assert_eq!(changed(&mut pos, &s, since), 1);
    assert_eq!(changed(&mut vel, &s, since), 0);
    Ok(())
}

#[test]
fn adding_and_removing_rows_stamps_the_archetypes() -> Result<(), Box<dyn Error>> {
    let mut s = Storage::new();
    let a = s.insert::<Body>((1.0, 2.0))?;
    let b = s.insert::<Body>((3.0, 4.0))?;
    let _ = s.insert::<Pos>(0.0)?;
    let mut pos = Query::<&Pos>::new(&s);
    let mut vel = Query::<&Vel>::new(&s);

    let since = s.advance_tick();
    let _ = s.insert::<Body>((5.0, 6.0))?;
    assert_eq!(changed(&mut pos, &s, since), 1);
    assert_eq!(changed(&mut vel, &s, since), 1);

    // `b` moves from the `Body` archetype to the `Pos` archetype.
    let since = s.advance_tick();
    s.remove::<Vel>(b)?;
    assert_eq!(changed(&mut pos, &s, since), 2);
    assert_eq!(changed(&mut vel, &s, since), 1);

    let since = s.advance_tick();
    s.delete(a)?;
    assert_eq!(changed(&mut pos, &s, since), 1);
    assert_eq!(changed(&mut vel, &s, since), 1);
    Ok(())
}

#[test]
fn mutable_access_stamps_and_reading_does_not() -> Result<(), Box<dyn Error>> {
    let mut s = Storage::new();
    let a = s.insert::<Body>((1.0, 2.0))?;
    let mut pos = Query::<&Pos>::new(&s);
    let mut vel = Query::<&Vel>::new(&s);

    let since = s.advance_tick();
    Query::<&mut Pos>::new(&s).each(&mut s, |p| *p += 1.0)?;
    assert_eq!(changed(&mut pos, &s, since), 1);
    assert_eq!(changed(&mut vel, &s, since), 0);

    let since = s.advance_tick();
    pos.read(&s, |_| {})?;
    let _ = s.get::<(&Pos, &Vel)>(a)?;
    assert_eq!(changed(&mut pos, &s, since), 0);
    assert_eq!(changed(&mut vel, &s, since), 0);

    *s.get_mut::<&mut Vel>(a)? = 3.0;
    assert_eq!(changed(&mut pos, &s, since), 0);
    assert_eq!(changed(&mut vel, &s, since), 1);
    Ok(())
}

#[test]
fn since_runs_skip_unchanged_archetypes() -> Result<(), Box<dyn Error>> {
    let mut s = Storage::new();
    let a = s.insert::<Body>((1.0, 2.0))?;
    let _ = s.insert::<Still>((7.0, Frozen))?;
    let mut pos = Query::<&Pos>::new(&s);
    let mut moved = Query::<&mut Pos>::new(&s);

    let since = s.advance_tick();
    s.write::<Vel>(a, 9.0)?;

    // Only the `Body` archetype changed, through `Vel`, which the query does
    // not touch.
    let mut seen = 0;
    moved.each_archetype_since(&mut s, since, |p| seen += p.len())?;
    assert_eq!(seen, 0);

    s.write::<Pos>(a, 9.0)?;
    let mut seen = vec![];
    moved.each_archetype_since(&mut s, since, |p| seen.extend_from_slice(p))?;
    assert_eq!(seen, [9.0]);

    // The skipped archetype was not stamped by the run.
    let before = s.tick();
    let since = s.advance_tick();
    moved.each_archetype_since(&mut s, before, |_| {})?;
    assert_eq!(changed(&mut pos, &s, since), 1);
    Ok(())
}

#[test]
fn two_readers_each_see_what_they_have_not_read() -> Result<(), Box<dyn Error>> {
    let mut s = Storage::new();
    let a = s.insert::<Body>((1.0, 2.0))?;
    let mut pos = Query::<&Pos>::new(&s);

    let mut first = Tick::ZERO;
    let mut second = Tick::ZERO;

    assert_eq!(changed(&mut pos, &s, first), 1);
    first = s.advance_tick();

    s.write::<Pos>(a, 2.0)?;
    assert_eq!(changed(&mut pos, &s, second), 1);
    second = s.advance_tick();

    s.write::<Pos>(a, 3.0)?;
    assert_eq!(changed(&mut pos, &s, first), 1);
    first = s.advance_tick();
    assert_eq!(changed(&mut pos, &s, second), 1);
    second = s.advance_tick();

    assert_eq!(changed(&mut pos, &s, first), 0);
    assert_eq!(changed(&mut pos, &s, second), 0);
    Ok(())
}

#[test]
fn table_writes_stamp_the_table() -> Result<(), Box<dyn Error>> {
    let mut s = Storage::new();
    let a = s.insert::<Pos>(0.0)?;
    let b = s.insert::<Pos>(0.0)?;
    let ticks = s.table_ticks::<Score>();
    assert_eq!((ticks.rows(), ticks.latest()), (Tick::ZERO, Tick::ZERO));
    assert_eq!(ticks.column(1), None);

    let added = s.advance_tick();
    s.put(a, Score { points: 1 })?;
    let ticks = s.table_ticks::<Score>();
    assert_eq!((ticks.rows(), ticks.column(0)), (added, Some(added)));

    let replaced = s.advance_tick();
    s.put(a, Score { points: 2 })?;
    let ticks = s.table_ticks::<Score>();
    assert_eq!((ticks.rows(), ticks.column(0)), (added, Some(replaced)));

    let viewed = s.advance_tick();
    let _ = s.table::<Score>();
    let _ = s.row::<Score>(a);
    assert_eq!(s.table_ticks::<Score>().latest(), replaced);
    let _ = s.table_mut::<Score>();
    assert_eq!(s.table_ticks::<Score>().latest(), viewed);

    let queried = s.advance_tick();
    Query::<Table<&mut Score>>::new(&s).each(&mut s, |_| {})?;
    assert_eq!(s.table_ticks::<Score>().column(0), Some(queried));

    let evicted = s.advance_tick();
    assert!(!s.evict::<Score>(b));
    assert_eq!(s.table_ticks::<Score>().rows(), added);
    assert!(s.evict::<Score>(a));
    assert_eq!(s.table_ticks::<Score>().rows(), evicted);

    s.put(b, Score { points: 3 })?;
    let deleted = s.advance_tick();
    s.delete(b)?;
    assert_eq!(s.table_ticks::<Score>().rows(), deleted);
    Ok(())
}

#[test]
fn reading_a_table_in_a_query_does_not_stamp_it() -> Result<(), Box<dyn Error>> {
    let mut s = Storage::new();
    let a = s.insert::<Pos>(0.0)?;
    s.put(a, Score { points: 4 })?;
    let mut pos = Query::<&Pos>::new(&s);

    let put = s.table_ticks::<Score>().latest();
    let since = s.advance_tick();
    Query::<(&mut Pos, Table<&Score>)>::new(&s).each(&mut s, |(p, scores)| {
        *p = scores.points[0] as f32;
    })?;
    assert_eq!(changed(&mut pos, &s, since), 1);
    assert_eq!(s.table_ticks::<Score>().latest(), put);
    Ok(())
}

#[test]
fn relation_writes_stamp_the_relation() -> Result<(), Box<dyn Error>> {
    let mut s = Storage::new();
    let a = s.insert::<Pos>(0.0)?;
    let b = s.insert::<Pos>(0.0)?;
    let c = s.insert::<Pos>(0.0)?;
    assert_eq!(s.relation_written::<Likes>(), Tick::ZERO);

    let related = s.advance_tick();
    s.relate_with::<Likes>(a, b, 1.0)?;
    assert_eq!(s.relation_written::<Likes>(), related);
    assert_eq!(s.relation_written::<Holds>(), Tick::ZERO);

    let replaced = s.advance_tick();
    s.relate_with::<Likes>(a, b, 2.0)?;
    assert_eq!(s.relation_written::<Likes>(), replaced);

    let written = s.advance_tick();
    let _ = s.relation::<Likes>().payload(a, b);
    assert_eq!(s.relation_written::<Likes>(), replaced);
    *s.relation_mut::<Likes>().payload_mut(a, b).unwrap() = 3.0;
    assert_eq!(s.relation_written::<Likes>(), written);

    let unrelated = s.advance_tick();
    assert!(!s.unrelate::<Likes>(b, a)?);
    assert_eq!(s.relation_written::<Likes>(), written);
    assert!(s.unrelate::<Likes>(a, b)?);
    assert_eq!(s.relation_written::<Likes>(), unrelated);

    let related = s.advance_tick();
    s.relate_with::<Likes>(c, b, 1.0)?;
    let deleted = s.advance_tick();
    s.delete(a)?;
    assert_eq!(s.relation_written::<Likes>(), related);
    s.delete(b)?;
    assert_eq!(s.relation_written::<Likes>(), deleted);
    Ok(())
}

#[test]
fn edge_payload_writes_stamp_the_edge_column() -> Result<(), Box<dyn Error>> {
    let mut s = Storage::new();
    let a = s.insert::<Pos>(0.0)?;
    let b = s.insert::<Pos>(0.0)?;
    s.relate_with::<Holds>(a, b, 1)?;
    let mut held = Query::<&Holds>::new(&s);

    let since = s.advance_tick();
    assert_eq!(changed(&mut held, &s, since), 0);
    *s.relation_mut::<Holds>().payload_mut(a, b).unwrap() = 2;
    assert_eq!(changed(&mut held, &s, since), 1);

    let since = s.advance_tick();
    s.relate_with::<Holds>(a, b, 3)?;
    assert_eq!(changed(&mut held, &s, since), 1);
    assert_eq!(s.relation_written::<Holds>(), since);
    Ok(())
}

#[test]
fn database_forwards_ticks() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let a = db.insert::<Pos>(0.0)?;
    let t = db.advance_tick();
    assert_eq!(db.tick(), t);
    db.put(a, Score { points: 1 })?;
    db.relate_with::<Likes>(a, a, 1.0)?;
    assert_eq!(db.table_ticks::<Score>().rows(), t);
    assert_eq!(db.relation_written::<Likes>(), t);

    assert_eq!(db.table_ticks_in(Score::KEY.id())?.latest(), t);
    assert_eq!(db.relation_written_in(Likes::RELATION.id())?, t);
    Ok(())
}

#[test]
#[should_panic(expected = "past the storage's tick")]
fn a_since_from_another_storage_past_this_ones_tick_panics() {
    let s = Storage::new();
    let mut other = Storage::new();
    let _ = other.advance_tick();
    let since = other.advance_tick();
    let mut pos = Query::<&Pos>::new(&s);
    let _ = changed(&mut pos, &s, since);
}
