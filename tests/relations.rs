use std::error::Error;

use xecs::{
    Arity, CommandBuffer, Cycles, Database, DynamicError, Id, OnDelete, Query, Rel, RelateError,
    Relation, RelationDesc, RowBuf, Storage, With, schema,
};

schema! {
    namespace test::relations;

    pub component Pos: f32;

    pub relation ReportsTo { targets: one, cycles: forbidden }
    pub relation Supplies { payload: f32 }
    pub relation PartOf { targets: one, on_target_delete: delete }
    pub relation Owns { sources: one }
    pub relation Links { cycles: forbidden }
    #[alias(test::relations::Likes)]
    pub relation Rates { targets: one, payload: u32 }
}

fn ids<const N: usize>(ecs: &mut Storage) -> [Id; N] {
    ecs.insert_n::<N, Pos>(|i, _| i as f32).unwrap()
}

fn targets_of<R: Relation>(ecs: &Storage, id: Id) -> Vec<Id> {
    ecs.relation::<R>()
        .edges(id)
        .iter()
        .map(|e| e.target())
        .collect()
}

#[test]
fn one_target_edges_are_components() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let [a, b, c] = ids::<3>(&mut ecs);

    ecs.relate::<ReportsTo>(a, b)?;
    assert_eq!(ecs.get::<&ReportsTo>(a)?.target(), b);
    assert_eq!(targets_of::<ReportsTo>(&ecs, a), [b]);
    assert_eq!(ecs.relation::<ReportsTo>().sources(b), &[a]);

    ecs.relate::<ReportsTo>(a, c)?;
    assert_eq!(ecs.get::<&ReportsTo>(a)?.target(), c);
    assert!(ecs.relation::<ReportsTo>().sources(b).is_empty());
    assert_eq!(ecs.relation::<ReportsTo>().sources(c), &[a]);

    assert!(ecs.unrelate::<ReportsTo>(a, c)?);
    assert!(!ecs.unrelate::<ReportsTo>(a, c)?);
    assert!(!ecs.has::<ReportsTo>(a)?);
    assert!(ecs.relation::<ReportsTo>().sources(c).is_empty());
    assert_eq!(*ecs.get::<&Pos>(a)?, 0.0);

    Ok(())
}

#[test]
fn forbidden_cycles_are_rejected() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let [a, b, c] = ids::<3>(&mut ecs);

    assert!(matches!(
        ecs.relate::<ReportsTo>(a, a),
        Err(RelateError::Cycle)
    ));
    ecs.relate::<ReportsTo>(a, b)?;
    ecs.relate::<ReportsTo>(b, c)?;
    assert!(matches!(
        ecs.relate::<ReportsTo>(c, a),
        Err(RelateError::Cycle)
    ));
    assert!(!ecs.has::<ReportsTo>(c)?);

    ecs.relate::<Links>(a, b)?;
    ecs.relate::<Links>(a, c)?;
    ecs.relate::<Links>(c, b)?;
    assert!(matches!(ecs.relate::<Links>(b, a), Err(RelateError::Cycle)));
    ecs.relate::<Links>(b, b).unwrap_err();
    assert!(targets_of::<Links>(&ecs, b).is_empty());

    Ok(())
}

#[test]
fn many_target_lists_keep_order_and_payloads() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let [s, t0, t1, t2, t3] = ids::<5>(&mut ecs);

    for (i, &t) in [t0, t1, t2, t3].iter().enumerate() {
        ecs.relate_with::<Supplies>(s, t, i as f32)?;
    }
    assert!(ecs.has::<Supplies>(s)?);

    assert_eq!(targets_of::<Supplies>(&ecs, s), [t0, t1, t2, t3]);
    let r = ecs.relation::<Supplies>();
    assert_eq!(r.payload(s, t2), Some(&2.0));
    assert_eq!(r.payload(t2, s), None);
    assert_eq!(r.sources(t1), &[s]);

    ecs.relate_with::<Supplies>(s, t1, 9.0)?;
    assert!(ecs.unrelate::<Supplies>(s, t0)?);
    *ecs.relation_mut::<Supplies>().payload_mut(s, t3).unwrap() += 1.0;

    assert_eq!(targets_of::<Supplies>(&ecs, s), [t1, t2, t3]);
    assert_eq!(
        ecs.relation::<Supplies>()
            .edges(s)
            .iter()
            .map(|e| e.payload)
            .collect::<Vec<_>>(),
        [9.0, 2.0, 4.0]
    );

    for t in [t1, t2, t3] {
        ecs.unrelate::<Supplies>(s, t)?;
    }
    assert!(!ecs.has::<Supplies>(s)?);
    assert!(targets_of::<Supplies>(&ecs, s).is_empty());

    Ok(())
}

#[test]
fn lists_survive_growth_and_reuse() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let sources = ids::<8>(&mut ecs);
    let targets = ids::<40>(&mut ecs);
    let mut model: Vec<Vec<(Id, f32)>> = vec![Vec::new(); sources.len()];

    for round in 0..3 {
        for (i, &s) in sources.iter().enumerate() {
            for (j, &t) in targets
                .iter()
                .enumerate()
                .filter(|(j, _)| (j + i + round) % 3 != 0)
            {
                let p = ((i * 100) + j) as f32;
                ecs.relate_with::<Supplies>(s, t, p)?;
                match model[i].iter_mut().find(|e| e.0 == t) {
                    Some(e) => e.1 = p,
                    None => model[i].push((t, p)),
                }
            }
            for (_, &t) in targets
                .iter()
                .enumerate()
                .filter(|(j, _)| (j + round) % 4 == 0)
            {
                let had = model[i].iter().any(|e| e.0 == t);
                assert_eq!(ecs.unrelate::<Supplies>(s, t)?, had);
                model[i].retain(|e| e.0 != t);
            }
        }
    }

    let r = ecs.relation::<Supplies>();
    for (i, &s) in sources.iter().enumerate() {
        let expected: Vec<Id> = model[i].iter().map(|e| e.0).collect();
        assert_eq!(targets_of::<Supplies>(&ecs, s), expected);
        for &(t, p) in &model[i] {
            assert_eq!(r.payload(s, t), Some(&p));
        }
    }
    for &t in &targets {
        let expected: Vec<Id> = sources
            .iter()
            .enumerate()
            .filter(|(i, _)| model[*i].iter().any(|e| e.0 == t))
            .map(|(_, &s)| s)
            .collect();
        let mut got = r.sources(t).to_vec();
        got.sort();
        assert_eq!(got, expected);
    }

    Ok(())
}

#[test]
fn one_source_per_target_replaces_the_source() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let [a, b, item] = ids::<3>(&mut ecs);

    ecs.relate::<Owns>(a, item)?;
    ecs.relate::<Owns>(b, item)?;
    let r = ecs.relation::<Owns>();
    assert_eq!(r.sources(item), &[b]);
    assert!(r.edges(a).is_empty());
    assert!(!ecs.has::<Owns>(a)?);
    assert!(ecs.has::<Owns>(b)?);

    Ok(())
}

#[test]
fn payloads_default_to_the_relation() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let [a, b] = ids::<2>(&mut ecs);

    ecs.relate::<ReportsTo>(a, b)?;
    assert_eq!(ecs.relation::<ReportsTo>().payload(a, b), Some(&ReportsTo));
    assert_eq!(size_of::<xecs::DataOf<ReportsTo>>(), size_of::<Id>());

    ecs.relate::<Rates>(a, b)?;
    assert_eq!(ecs.get::<&Rates>(a)?.payload, 0);
    ecs.relate_with::<Rates>(a, b, 5)?;
    assert_eq!(ecs.relation::<Rates>().payload(a, b), Some(&5));
    *ecs.relation_mut::<Rates>().payload_mut(a, b).unwrap() += 1;
    assert_eq!(ecs.relation::<Rates>().payload(a, b), Some(&6));

    let db = Database::new();
    assert_eq!(
        db.schema().find_relation("test::relations::Likes"),
        db.schema().find_relation("test::relations::Rates")
    );

    Ok(())
}

#[test]
fn deleting_a_target_removes_edges() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let [a, b, c] = ids::<3>(&mut ecs);

    ecs.relate::<ReportsTo>(a, c)?;
    ecs.relate::<ReportsTo>(b, c)?;
    ecs.relate_with::<Supplies>(a, c, 1.0)?;
    ecs.relate_with::<Supplies>(a, b, 2.0)?;
    ecs.relate_with::<Supplies>(c, a, 3.0)?;
    ecs.delete(c)?;

    assert!(!ecs.has::<ReportsTo>(a)?);
    assert!(!ecs.has::<ReportsTo>(b)?);
    assert_eq!(targets_of::<Supplies>(&ecs, a), [b]);
    assert!(ecs.relation::<Supplies>().sources(a).is_empty());
    assert!(ecs.has::<Supplies>(a)?);

    ecs.delete(b)?;
    assert!(!ecs.has::<Supplies>(a)?);

    let d = ecs.insert_empty()?;
    assert_eq!(d.index, b.index);
    assert!(ecs.relation::<Supplies>().sources(d).is_empty());
    let e = ecs.insert_empty()?;
    assert_eq!(e.index, c.index);
    assert!(targets_of::<Supplies>(&ecs, e).is_empty());
    assert!(ecs.relation::<ReportsTo>().sources(e).is_empty());

    Ok(())
}

#[test]
fn deleting_a_target_deletes_its_sources() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let [root, mid, leaf, other, stray] = ids::<5>(&mut ecs);

    ecs.relate::<PartOf>(mid, root)?;
    ecs.relate::<PartOf>(leaf, mid)?;
    ecs.relate::<PartOf>(other, root)?;
    ecs.relate::<ReportsTo>(stray, leaf)?;
    ecs.delete(root)?;

    for id in [root, mid, leaf, other] {
        assert!(!ecs.is_alive(id));
    }
    assert!(ecs.is_alive(stray));
    assert!(!ecs.has::<ReportsTo>(stray)?);

    Ok(())
}

#[test]
fn relation_components_are_not_written_directly() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let a = db.insert::<Pos>(1.0)?;
    let rel = db
        .schema()
        .find_relation("test::relations::Supplies")
        .unwrap();
    let c = db.storage().relation_component(rel).unwrap();

    let mut row = RowBuf::new();
    row.put(c, &[])?;
    assert_eq!(db.write_row(a, &row), Err(DynamicError::Managed(c)));
    assert_eq!(db.remove_components(a, &[c]), Err(DynamicError::Managed(c)));

    Ok(())
}

#[test]
fn runtime_relations_take_bytes() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let [a, b, c] = ids::<3>(db.storage_mut());

    let u64_shape = db.schema_mut().shape_of::<u64>();
    let u16_shape = db.schema_mut().shape_of::<u16>();
    let likes = db.declare_relation(
        "test::relations::Rt",
        &[],
        RelationDesc {
            targets: Arity::One,
            sources: Arity::Many,
            cycles: Cycles::Forbidden,
            on_target_delete: OnDelete::Remove,
        },
        u64_shape,
        None,
    )?;
    let near = db.declare_relation(
        "test::relations::Near",
        &[],
        RelationDesc {
            targets: Arity::Many,
            sources: Arity::Many,
            cycles: Cycles::Allowed,
            on_target_delete: OnDelete::Remove,
        },
        u16_shape,
        None,
    )?;
    assert_eq!(
        db.schema().find_relation("test::relations::Rt"),
        Some(likes)
    );

    db.relate_in(likes, a, b, &7u64.to_ne_bytes())?;
    db.relate_in(near, a, b, &1u16.to_ne_bytes())?;
    db.relate_in(near, a, c, &2u16.to_ne_bytes())?;
    assert_eq!(
        db.relate_in(likes, b, a, &0u64.to_ne_bytes()),
        Err(DynamicError::Cycle)
    );
    assert!(matches!(
        db.relate_in(near, a, b, &[0]),
        Err(DynamicError::Invalid(_))
    ));

    let mut bytes = Vec::new();
    let edge = |db: &Database, rel| {
        let shape = db.schema().relation_edge(rel).unwrap();
        db.schema().shape(shape).unwrap().size()
    };
    assert_eq!(edge(&db, likes), 16);
    assert_eq!(db.read_edges(likes, a, &mut bytes)?, 1);
    assert_eq!(&bytes[8..], &7u64.to_ne_bytes());
    assert_eq!(db.sources_in(likes, b)?, &[a]);

    let size = edge(&db, near);
    assert_eq!(db.read_edges(near, a, &mut bytes)?, 2);
    assert_eq!(&bytes[8..10], &1u16.to_ne_bytes());
    assert!(bytes[10..size].iter().all(|&b| b == 0));
    assert_eq!(&bytes[(size + 8)..(size + 10)], &2u16.to_ne_bytes());
    assert_eq!(db.sources_in(near, c)?, &[a]);

    let component = db.storage().relation_component(likes).unwrap();
    assert_eq!(
        db.schema().component_name(component),
        Some("test::relations::Rt")
    );

    db.delete(b)?;
    assert_eq!(db.read_edges(likes, a, &mut bytes)?, 0);
    assert_eq!(db.read_edges(near, a, &mut bytes)?, 1);
    assert!(db.unrelate_in(near, a, c)?);
    assert_eq!(db.read_edges(near, a, &mut bytes)?, 0);
    assert!(bytes.is_empty());

    let unit = db.schema_mut().shape_of::<()>();
    assert!(
        db.declare_relation(
            "test::relations::Pos",
            &[],
            RelationDesc {
                targets: Arity::Many,
                sources: Arity::Many,
                cycles: Cycles::Allowed,
                on_target_delete: OnDelete::Remove,
            },
            unit,
            None,
        )
        .is_err()
    );

    Ok(())
}

#[test]
fn static_relations_read_edges_by_shape() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let [a, b] = ids::<2>(db.storage_mut());
    db.relate_with::<Supplies>(a, b, 2.5)?;

    let rel = Supplies::RELATION.id();
    let mut bytes = Vec::new();
    assert_eq!(db.read_edges(rel, a, &mut bytes)?, 1);
    assert_eq!(&bytes[..4], &b.index.to_ne_bytes());
    assert_eq!(&bytes[4..8], &b.version.get().to_ne_bytes());
    assert_eq!(&bytes[8..12], &2.5f32.to_ne_bytes());
    assert!(bytes[12..].iter().all(|&b| b == 0));

    Ok(())
}

#[test]
fn commands_relate_and_unrelate() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let [a, b] = ids::<2>(&mut ecs);
    let mut buf = CommandBuffer::new();

    let mut cmd = buf.record(&ecs);
    let c = cmd.insert_empty()?;
    cmd.relate::<ReportsTo>(c, a);
    cmd.relate_with::<Supplies>(a, b, 4.0);
    cmd.relate::<ReportsTo>(a, c);
    cmd.unrelate::<Supplies>(b, a);
    assert_eq!(buf.apply(&mut ecs), 1);

    assert_eq!(targets_of::<ReportsTo>(&ecs, c), [a]);
    assert!(targets_of::<ReportsTo>(&ecs, a).is_empty());
    assert_eq!(ecs.relation::<Supplies>().payload(a, b), Some(&4.0));

    Ok(())
}

#[test]
fn relations_in_queries() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let [a, b, c] = ids::<3>(&mut ecs);
    ecs.relate::<ReportsTo>(a, c)?;
    ecs.relate::<ReportsTo>(b, c)?;
    ecs.relate_with::<Supplies>(c, a, 1.0)?;
    ecs.relate_with::<Supplies>(c, b, 2.0)?;

    let mut q = ecs.query::<(Id, &ReportsTo)>();
    let mut seen = Vec::new();
    q.read(&ecs, |(id, edge)| seen.push((id, edge.target())))?;
    seen.sort();
    assert_eq!(seen, [(a, c), (b, c)]);

    let mut q = ecs.query::<(Id, Rel<&mut Supplies>)>();
    q.each(&mut ecs, |(id, mut r)| {
        if let Some(p) = r.payload_mut(c, id) {
            *p *= 10.0;
        }
    })?;
    assert_eq!(ecs.relation::<Supplies>().payload(c, b), Some(&20.0));

    let mut q: Query<Id, With<Supplies>> = ecs.query_filtered();
    let mut suppliers = Vec::new();
    q.read(&ecs, |id| suppliers.push(id))?;
    assert_eq!(suppliers, [c]);

    Ok(())
}
