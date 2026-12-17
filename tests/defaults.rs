use xecs::{Component, DefaultFn, Native, Relation, TableRow, schema};

#[derive(Clone, Copy, Debug, PartialEq, Native)]
#[repr(C)]
pub struct Stamp {
    kind: u8,
    count: u32,
}

impl Default for Stamp {
    fn default() -> Self {
        Self { kind: 7, count: 9 }
    }
}

schema! {
    namespace test::defaults;

    #[default]
    component Health: f32;

    #[default]
    component Marked: Stamp;

    component Owner: xecs::Id;

    #[default]
    #[derive(Default)]
    table Ledger { amount: u32, rate: f32 }

    #[default]
    table Shelf { slot: u16 }

    table Plain { slot: u16 }

    #[default]
    relation Supplies { targets: one, payload: Stamp }

    relation Likes {}
}

impl Default for Shelf {
    fn default() -> Self {
        Self { slot: 3 }
    }
}

/// The value `default` hands out, read as a `T`.
fn value_of<T: Copy>(default: Option<DefaultFn>) -> Option<T> {
    let default = default?;
    let mut value = None;
    // SAFETY: each key's default hands out a valid value of its data type,
    // which every caller names as `T`.
    default(&mut |ptr| value = Some(unsafe { ptr.cast::<T>().read() }));
    value
}

#[test]
fn static_defaults_come_from_default() {
    assert_eq!(value_of::<f32>(Health::KEY.default()), Some(0.0));
    assert_eq!(
        value_of::<Stamp>(Marked::KEY.default()),
        Some(Stamp { kind: 7, count: 9 })
    );
    assert!(Owner::KEY.default().is_none());

    let ledger = value_of::<Ledger>(Ledger::KEY.default()).unwrap();
    assert_eq!((ledger.amount, ledger.rate), (0, 0.0));
    assert_eq!(value_of::<Shelf>(Shelf::KEY.default()).unwrap().slot, 3);
    assert!(Plain::KEY.default().is_none());

    assert_eq!(
        value_of::<Stamp>(Supplies::RELATION.default()),
        Some(Stamp { kind: 7, count: 9 })
    );
    assert!(Likes::RELATION.default().is_none());
    assert!(Supplies::KEY.default().is_none());
}
