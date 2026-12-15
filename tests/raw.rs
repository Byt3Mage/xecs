use std::{alloc::Layout, mem::MaybeUninit, ptr::NonNull};

use xecs::{
    Arity, Component, ComponentDef, ComponentId, Cycles, FieldDef, Id, OnDelete, RegisterError,
    RelateError, RelationDef, RelationDesc, RowStorage, SetError, Storage, TableDef, TableDefError,
    schema,
};

schema! {
    namespace test::raw;

    pub component Hp: f32;
    pub relation ChildOf { targets: one }
}

/// A storage with a runtime `u32` component and a runtime tag.
fn storage() -> (Storage, ComponentId, ComponentId) {
    let mut s = Storage::new();
    let mana = s
        .register_component(ComponentDef::new(Layout::new::<u32>()))
        .unwrap();
    let tag = s
        .register_component(ComponentDef::new(Layout::new::<()>()))
        .unwrap();
    (s, mana, tag)
}

/// The value of the `u32` component `c` of `id`.
fn read_u32(s: &Storage, c: ComponentId, id: Id) -> Option<u32> {
    let value = s.component_ptr(c, id)?;
    // SAFETY: `c` holds `u32`s.
    Some(unsafe { value.cast::<u32>().read() })
}

#[test]
fn sets_are_registered_once_and_checked() {
    let (mut s, mana, tag) = storage();
    let hp = Hp::KEY.id();

    let set = s.register_set(&[mana, tag, hp]).unwrap();
    assert_eq!(s.register_set(&[mana, tag, hp]), Ok(set));
    assert_eq!(s.set_components(set), Some(&[mana, tag, hp][..]));

    assert_eq!(
        s.register_set(&[mana, mana]),
        Err(RegisterError::Set(SetError::Repeated(mana)))
    );
    assert_eq!(
        s.register_set(&[]),
        Err(RegisterError::Set(SetError::Empty))
    );
    let edge = ChildOf::KEY.id();
    assert_eq!(
        s.register_set(&[edge]),
        Err(RegisterError::Set(SetError::Managed(edge)))
    );
}

#[test]
fn raw_values_are_inserted_written_and_removed() {
    let (mut s, mana, tag) = storage();
    let set = s.register_set(&[mana, tag, Hp::KEY.id()]).unwrap();

    let (m, h) = (7u32, 2.5f32);
    let values = [NonNull::from(&m).cast(), NonNull::from(&h).cast()];
    // SAFETY: one value per component of `set` with a column, in field order.
    let id = unsafe { s.insert_raw(set, &values) }.unwrap();
    assert_eq!(*s.get::<&Hp>(id).unwrap(), 2.5);
    assert!(s.has_component(tag, id).unwrap());
    assert_eq!(read_u32(&s, mana, id), Some(7));

    let only = s.register_set(&[mana]).unwrap();
    let nine = 9u32;
    // SAFETY: one value of `mana`, the only component of `only`.
    unsafe { s.write_raw(id, only, &[NonNull::from(&nine).cast()]) }.unwrap();
    assert_eq!(read_u32(&s, mana, id), Some(9));

    s.remove_in(id, only).unwrap();
    assert_eq!(read_u32(&s, mana, id), None);
    assert_eq!(*s.get::<&Hp>(id).unwrap(), 2.5);
}

#[test]
fn raw_columns_are_inserted_in_bulk() {
    let (mut s, mana, tag) = storage();
    let set = s.register_set(&[mana, tag, Hp::KEY.id()]).unwrap();

    let manas = [1u32, 2, 3];
    let hps = [1.0f32, 2.0, 3.0];
    let mut ids = [Id::new(0, std::num::NonZeroU32::MIN); 3];
    let columns = [NonNull::from(&manas).cast(), NonNull::from(&hps).cast()];
    // SAFETY: one column per component of `set` with a column, in field
    // order, each holding three values.
    unsafe { s.insert_many_raw(set, &mut ids, &columns) }.unwrap();

    for (i, &id) in ids.iter().enumerate() {
        assert_eq!(*s.get::<&Hp>(id).unwrap(), hps[i]);
        assert_eq!(read_u32(&s, mana, id), Some(manas[i]));
    }
}

#[test]
fn raw_relations_carry_payloads() {
    let mut s = Storage::new();
    let [a, b, c] = s.insert_n::<3, Hp>(|i, _| i as f32).unwrap();
    let rel = s
        .register_relation(RelationDef {
            desc: RelationDesc {
                targets: Arity::Many,
                sources: Arity::Many,
                cycles: Cycles::Forbidden,
                on_target_delete: OnDelete::Remove,
            },
            payload: Layout::new::<u16>(),
        })
        .unwrap();

    let weight = 5u16;
    let payload = (&raw const weight).cast();
    // SAFETY: `payload` points to a `u16`, the relation's payload.
    unsafe {
        s.relate_raw(rel, a, b, payload).unwrap();
        s.relate_raw(rel, b, c, payload).unwrap();
        assert_eq!(s.relate_raw(rel, c, a, payload), Err(RelateError::Cycle));
    }

    let (edges, len) = s.edges_in(rel, a).unwrap();
    assert_eq!(len, 1);
    let edge = s.relation_def(rel).unwrap().edge();
    // SAFETY: the first edge is a target followed by a `u16` payload.
    unsafe {
        assert_eq!(edges.cast::<Id>().read(), b);
        assert_eq!(edges.add(edge.payload_offset).cast::<u16>().read(), 5);
    }
    assert_eq!(s.sources_in(rel, c).unwrap(), &[b]);

    let marker = s.relation_component(rel).unwrap();
    assert!(s.unrelate_in(rel, a, b).unwrap());
    assert!(!s.has_component(marker, a).unwrap());
    assert!(s.has_component(marker, b).unwrap());
}

#[test]
fn raw_tables_hold_rows_in_either_storage() {
    #[repr(C)]
    #[derive(Clone, Copy, PartialEq, Debug)]
    struct Row {
        a: u8,
        b: u32,
    }

    let mut s = Storage::new();
    let fields = [
        FieldDef::new(0, Layout::new::<u8>()),
        FieldDef::new(4, Layout::new::<u32>()),
    ];
    for storage in [RowStorage::Columns, RowStorage::Rows] {
        let table = s
            .register_table(TableDef {
                row: Layout::new::<Row>(),
                fields: &fields,
                storage,
            })
            .unwrap();
        let id = s.insert_empty().unwrap();

        let row = Row { a: 3, b: 99 };
        let mut out = MaybeUninit::<Row>::uninit();
        // SAFETY: `row` is a row of the table, and `out` holds one.
        unsafe {
            s.put_raw(table, id, (&raw const row).cast()).unwrap();
            assert!(s.read_raw(table, id, out.as_mut_ptr().cast()).unwrap());
            assert_eq!(out.assume_init(), row);
        }

        s.delete(id).unwrap();
        // SAFETY: `out` holds one row.
        assert!(!unsafe { s.read_raw(table, id, out.as_mut_ptr().cast()) }.unwrap());
    }

    let overlapping = [
        FieldDef::new(0, Layout::new::<u32>()),
        FieldDef::new(2, Layout::new::<u16>()),
    ];
    assert_eq!(
        s.register_table(TableDef {
            row: Layout::new::<Row>(),
            fields: &overlapping,
            storage: RowStorage::Columns,
        }),
        Err(RegisterError::Table(TableDefError::Overlap(0, 1)))
    );
}
