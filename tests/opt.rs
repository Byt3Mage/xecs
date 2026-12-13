use std::{error::Error, num::NonZeroU32};

use xecs::{
    Component, Ecs, Id, Native, Opt, insert, schema,
    shape::{Kind, Tag},
};

schema! {
    namespace test::opt;

    component Target: Option<Id> => Opt<Id>;
    component Charge: Opt<f32>;
}

fn id(index: u32) -> Id {
    Id::new(index, NonZeroU32::new(1).unwrap())
}

#[test]
fn converts_both_ways() {
    assert_eq!(Opt::from(Some(3u32)), Opt::Some(3));
    assert_eq!(Opt::<u32>::from(None), Opt::None);
    assert_eq!(Option::from(Opt::Some(3u32)), Some(3));
    assert_eq!(Opt::Some(3u32).get(), Some(3));
    assert_eq!(Opt::<u32>::default(), Opt::None);
}

#[test]
fn shape_is_a_u8_tagged_union() {
    let Kind::Union(tag, variants) = Opt::<Id>::SHAPE.kind() else {
        panic!("expected a union shape")
    };
    assert_eq!(*tag, Tag::U8);
    assert_eq!((variants[0].name, variants[0].value), ("None", 0));
    assert_eq!((variants[1].name, variants[1].value), ("Some", 1));
    assert!(variants[0].fields.is_empty());
    assert_eq!(variants[1].fields[0].offset, align_of::<Id>());
    assert!(Opt::<Id>::SHAPE.has_ids());
}

#[test]
fn tag_is_zero_for_none_and_one_for_some() {
    let tag = |v: &Opt<u32>| unsafe { (v as *const Opt<u32>).cast::<u8>().read() };
    assert_eq!(tag(&Opt::None), 0);
    assert_eq!(tag(&Opt::Some(9)), 1);
}

#[test]
fn option_components_use_opt_as_repr() {
    assert!(!Target::KEY.is_identity());
    assert!(std::ptr::eq(Target::KEY.shape(), Opt::<Id>::SHAPE));
    assert!(Charge::KEY.is_identity());
}

#[test]
fn option_components_store_options() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();
    let a = insert!(ecs, {Target: Some(id(4)), Charge: Opt::Some(0.5)})?;
    let b = insert!(ecs, {Target: None, Charge: Opt::None})?;

    assert_eq!(*ecs.get::<&Target>(a)?, Some(id(4)));
    assert_eq!(*ecs.get::<&Charge>(a)?, Opt::Some(0.5));
    assert_eq!(*ecs.get::<&Target>(b)?, None);
    assert_eq!(*ecs.get::<&Charge>(b)?, Opt::None);

    Ok(())
}
