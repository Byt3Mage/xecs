use std::{error::Error, num::NonZeroU32};

use xecs::{
    Database, DeclareError, DynamicError, Id, InvalidValue, NameError, Native, RegisterError,
    RowStorage, Shape, Storage, TableDefError, TableRow, insert, schema, shape::Field,
};

schema! {
    namespace test::tables;

    pub component Amount: f32;
    pub component Player;

    #[derive(Debug, PartialEq)]
    pub table Threat { level: u32, target: Id }

    #[derive(Debug, PartialEq)]
    #[alias(test::tables::Timer)]
    pub table Cooldown { ticks: u32 }

    pub table Stunned;

    #[derive(Debug, PartialEq)]
    #[rows]
    pub table Placed { x: f32, y: f32, shelf: u16 }
}

fn ids<const N: usize>(ecs: &mut Storage) -> [Id; N] {
    ecs.insert_n::<N, Player>(|_, _| Player).unwrap()
}

fn row_bytes(level: u32, target: Id) -> Vec<u8> {
    let mut bytes = vec![0; Threat::SHAPE.size()];
    let (level_at, target_at) = (
        std::mem::offset_of!(Threat, level),
        std::mem::offset_of!(Threat, target),
    );
    bytes[level_at..][..4].copy_from_slice(&level.to_ne_bytes());
    bytes[target_at..][..4].copy_from_slice(&target.index.to_ne_bytes());
    bytes[(target_at + 4)..][..4].copy_from_slice(&target.version.get().to_ne_bytes());
    bytes
}

#[test]
fn put_row_and_evict() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let a = insert!(ecs, { Amount: 9.0 })?;
    let b = ecs.insert_empty()?;

    ecs.put(
        a,
        Threat {
            level: 3,
            target: b,
        },
    )?;

    assert_eq!(
        ecs.row::<Threat>(a),
        Some(Threat {
            level: 3,
            target: b
        })
    );
    assert_eq!(ecs.row::<Threat>(b), None);

    ecs.put(
        a,
        Threat {
            level: 5,
            target: a,
        },
    )?;
    assert_eq!(
        ecs.row::<Threat>(a),
        Some(Threat {
            level: 5,
            target: a
        })
    );
    assert_eq!(*ecs.get::<&Amount>(a)?, 9.0);

    assert!(ecs.evict::<Threat>(a));
    assert!(!ecs.evict::<Threat>(a));
    assert_eq!(ecs.row::<Threat>(a), None);

    Ok(())
}

#[test]
fn columns_are_named_by_field_and_indexed_by_row() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let ids = ids::<3>(&mut ecs);

    for (i, &id) in ids.iter().enumerate() {
        ecs.put(
            id,
            Threat {
                level: i as u32,
                target: ids[0],
            },
        )?;
    }

    let mut t = ecs.table_mut::<Threat>();
    for (level, target) in t.level.iter_mut().zip(t.target.iter_mut()) {
        *level += 10;
        *target = ids[2];
    }
    let r = t.find(ids[1]).unwrap();
    t.level[r] = 99;

    let t = ecs.table::<Threat>();
    assert_eq!(t.len(), 3);
    assert_eq!(t.ids(), &ids[..]);
    assert_eq!(&*t.level, &[10, 99, 12]);
    assert!(t.target.iter().all(|&id| id == ids[2]));
    assert_eq!(t.find(ids[0]), Some(0));
    assert_eq!(t.level(ids[1]), Some(99));
    assert_eq!(
        t.row(ids[2]),
        Some(Threat {
            level: 12,
            target: ids[2]
        })
    );
    assert_eq!(
        t.iter()
            .map(|(id, row)| (id, row.level))
            .collect::<Vec<_>>(),
        [(ids[0], 10), (ids[1], 99), (ids[2], 12)]
    );

    let b = ecs.insert_empty()?;
    let t = ecs.table::<Threat>();
    assert_eq!(t.find(b), None);
    assert_eq!(t.level(b), None);
    assert_eq!(t.row(b), None);

    Ok(())
}

#[test]
fn row_tables_view_whole_rows() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let ids = ids::<3>(&mut ecs);

    for (i, &id) in ids.iter().enumerate() {
        let f = i as f32;
        ecs.put(
            id,
            Placed {
                x: f,
                y: -f,
                shelf: i as u16,
            },
        )?;
    }

    let mut t = ecs.table_mut::<Placed>();
    for (_, row) in t.iter_mut() {
        row.x += 10.0;
    }
    let row = t.row_mut(ids[1]).unwrap();
    row.shelf = 7;
    row.y *= 2.0;
    let r = t.find(ids[2]).unwrap();
    t.rows[r].shelf = 9;

    assert!(ecs.evict::<Placed>(ids[0]));

    let t = ecs.table::<Placed>();
    assert_eq!(t.len(), 2);
    assert_eq!(t.ids(), &[ids[2], ids[1]]);
    assert_eq!(
        &*t.rows,
        &[
            Placed {
                x: 12.0,
                y: -2.0,
                shelf: 9
            },
            Placed {
                x: 11.0,
                y: -2.0,
                shelf: 7
            }
        ]
    );
    assert_eq!(t.row(ids[0]), None);
    assert_eq!(t.row(ids[1]).map(|p| p.shelf), Some(7));
    assert_eq!(
        t.iter().map(|(id, p)| (id, p.shelf)).collect::<Vec<_>>(),
        [(ids[2], 9), (ids[1], 7)]
    );
    assert_eq!(ecs.row::<Placed>(ids[2]).as_ref(), t.row(ids[2]));

    Ok(())
}

#[test]
fn whole_rows_are_read_without_padding() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let ids = ids::<2>(db.storage_mut());
    db.put(
        ids[1],
        Placed {
            x: 1.5,
            y: -2.0,
            shelf: 7,
        },
    )?;

    let placed = Placed::KEY.id();
    let mut out = vec![0; Placed::SHAPE.size()];
    assert!(db.read_row(placed, ids[1], &mut out)?);
    let shelf_end = std::mem::offset_of!(Placed, shelf) + 2;
    assert!(out[shelf_end..].iter().all(|&b| b == 0));

    db.put_in(placed, ids[0], &out)?;
    assert_eq!(db.row::<Placed>(ids[0]), db.row::<Placed>(ids[1]));

    Ok(())
}

#[test]
fn eviction_keeps_other_rows_intact() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let ids = ids::<4>(&mut ecs);

    for (i, &id) in ids.iter().enumerate() {
        ecs.put(id, Cooldown { ticks: i as u32 })?;
    }

    assert!(ecs.evict::<Cooldown>(ids[1]));
    assert!(ecs.evict::<Cooldown>(ids[3]));

    assert_eq!(ecs.row::<Cooldown>(ids[0]), Some(Cooldown { ticks: 0 }));
    assert_eq!(ecs.row::<Cooldown>(ids[2]), Some(Cooldown { ticks: 2 }));
    assert_eq!(ecs.table::<Cooldown>().len(), 2);

    Ok(())
}

#[test]
fn tables_without_fields_record_membership() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let a = ecs.insert_empty()?;
    let b = ecs.insert_empty()?;

    ecs.put(a, Stunned)?;
    assert!(ecs.row::<Stunned>(a).is_some());
    assert!(ecs.row::<Stunned>(b).is_none());
    assert_eq!(ecs.table::<Stunned>().ids(), &[a]);
    assert!(ecs.evict::<Stunned>(a));

    Ok(())
}

#[test]
fn deleting_an_id_evicts_it_from_every_table() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let a = ecs.insert_empty()?;
    let b = ecs.insert_empty()?;

    ecs.put(
        a,
        Threat {
            level: 1,
            target: b,
        },
    )?;
    ecs.put(a, Cooldown { ticks: 5 })?;
    ecs.put(a, Stunned)?;
    ecs.put(b, Cooldown { ticks: 7 })?;
    ecs.delete(a)?;

    assert!(ecs.row::<Threat>(a).is_none());
    assert!(ecs.row::<Cooldown>(a).is_none());
    assert!(ecs.row::<Stunned>(a).is_none());
    assert_eq!(ecs.row::<Cooldown>(b), Some(Cooldown { ticks: 7 }));

    let c = ecs.insert_empty()?;
    assert_eq!(c.index, a.index);
    assert!(ecs.row::<Cooldown>(c).is_none());

    Ok(())
}

#[test]
fn stale_handles_see_no_rows() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let a = ecs.insert_empty()?;
    ecs.delete(a)?;

    let b = ecs.insert_empty()?;
    assert_eq!(b.index, a.index);
    ecs.put(b, Cooldown { ticks: 2 })?;

    assert!(ecs.row::<Cooldown>(a).is_none());
    assert!(!ecs.evict::<Cooldown>(a));
    assert!(ecs.put(a, Cooldown { ticks: 1 }).is_err());
    assert_eq!(ecs.row::<Cooldown>(b), Some(Cooldown { ticks: 2 }));

    Ok(())
}

#[test]
fn rows_resolve_across_index_pages() -> Result<(), Box<dyn Error>> {
    let mut ecs = Storage::new();
    let ids = ids::<5000>(&mut ecs);

    for (i, &id) in ids.iter().enumerate().filter(|(i, _)| i % 3 == 0) {
        ecs.put(id, Cooldown { ticks: i as u32 })?;
    }
    for (i, &id) in ids.iter().enumerate() {
        let expected = (i % 3 == 0).then_some(Cooldown { ticks: i as u32 });
        assert_eq!(ecs.row::<Cooldown>(id), expected);
    }

    Ok(())
}

#[test]
fn static_tables_are_found_by_name_and_alias() {
    let mut db = Database::new();
    let id = Cooldown::KEY.id();
    let cooldown = db.schema_mut().shape_of::<Cooldown>();
    let schema = db.schema();

    assert_eq!(schema.find_table("test::tables::Cooldown"), Some(id));
    assert_eq!(schema.find_table("test::tables::Timer"), Some(id));
    assert_eq!(schema.table_name(id), Some("test::tables::Cooldown"));
    assert_eq!(schema.table_row(id), Some(cooldown));
    assert_eq!(schema.find_table("test::tables::Amount"), None);
}

#[test]
fn bytes_put_and_read_static_tables() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let a = db.insert_empty()?;
    let b = db.insert_empty()?;
    let threat = Threat::KEY.id();

    db.put_in(threat, a, &row_bytes(4, b))?;
    assert_eq!(
        db.row::<Threat>(a),
        Some(Threat {
            level: 4,
            target: b
        })
    );

    let mut out = vec![0; Threat::SHAPE.size()];
    assert!(db.read_row(threat, a, &mut out)?);
    assert_eq!(out, row_bytes(4, b));
    assert!(!db.read_row(threat, b, &mut out)?);
    assert_eq!(
        db.read_row(threat, a, &mut [0; 3]),
        Err(DynamicError::BufferSize {
            exp: Threat::SHAPE.size(),
            got: 3
        })
    );

    let mut zero_version = row_bytes(4, b);
    let version_at = std::mem::offset_of!(Threat, target) + 4;
    zero_version[version_at..][..4].fill(0);
    assert!(matches!(
        db.put_in(threat, b, &zero_version),
        Err(DynamicError::Invalid(_))
    ));
    assert!(matches!(
        db.put_in(threat, b, &[0; 3]),
        Err(DynamicError::Invalid(InvalidValue::SizeMismatch {
            got: 3,
            ..
        }))
    ));
    assert!(db.row::<Threat>(b).is_none());

    assert!(db.evict_in(threat, a)?);
    assert!(!db.evict_in(threat, a)?);

    Ok(())
}

#[derive(Clone, Copy, Native)]
struct Pool {
    mana: u32,
    alive: bool,
}

#[test]
fn runtime_tables_hold_rows() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    for (name, storage) in [
        ("test::tables::Pool", RowStorage::Columns),
        ("test::tables::PoolRows", RowStorage::Rows),
    ] {
        let shape = db.schema_mut().shape_of::<Pool>();
        let pool = db.declare_table(name, &[], shape, storage, None)?;
        assert_eq!(db.schema().find_table(name), Some(pool));

        let a = db.insert_empty()?;
        let mut row = vec![0; Pool::SHAPE.size()];
        row[std::mem::offset_of!(Pool, mana)..][..4].copy_from_slice(&7u32.to_ne_bytes());
        row[std::mem::offset_of!(Pool, alive)] = 1;
        db.put_in(pool, a, &row)?;

        let mut out = vec![0; Pool::SHAPE.size()];
        assert!(db.read_row(pool, a, &mut out)?);
        assert_eq!(out, row);

        row[std::mem::offset_of!(Pool, alive)] = 2;
        assert!(matches!(
            db.put_in(pool, a, &row),
            Err(DynamicError::Invalid(_))
        ));

        db.delete(a)?;
        assert!(!db.read_row(pool, a, &mut out)?);
    }

    Ok(())
}

static UNIT: Shape = Shape::structure(0, 1, &[]);
static ZERO_FIELD: Shape = Shape::structure(
    4,
    4,
    &[Field::new("unit", 0, &UNIT), Field::new("n", 0, u32::SHAPE)],
);

#[test]
fn runtime_tables_are_checked() {
    let mut db = Database::new();
    let pool = db.schema_mut().shape_of::<Pool>();
    let num = db.schema_mut().shape_of::<u32>();
    let zero_field = db.schema_mut().intern(&ZERO_FIELD);

    assert!(matches!(
        db.declare_table("test::tables::Threat", &[], pool, RowStorage::Columns, None),
        Err(DeclareError::Name(NameError::Taken { .. }))
    ));
    assert!(matches!(
        db.declare_table("not a name", &[], pool, RowStorage::Columns, None),
        Err(DeclareError::Name(NameError::Invalid(_)))
    ));
    assert_eq!(
        db.declare_table("test::tables::Num", &[], num, RowStorage::Columns, None),
        Err(DeclareError::RowNotStruct(num))
    );
    assert!(matches!(
        db.declare_table(
            "test::tables::Zero",
            &[],
            zero_field,
            RowStorage::Rows,
            None
        ),
        Err(DeclareError::Register(RegisterError::Table(
            TableDefError::ZeroSized(_)
        )))
    ));

    let only_here = db
        .declare_table("test::tables::Here", &[], pool, RowStorage::Columns, None)
        .unwrap();
    let other = Database::new();
    let mut out = vec![0; Pool::SHAPE.size()];
    assert_eq!(
        other.read_row(only_here, Id::new(0, NonZeroU32::MIN), &mut out),
        Err(DynamicError::UnknownTable(only_here))
    );
}
