use std::{mem::MaybeUninit, num::NonZeroU32};

use xecs::{
    Component, Id, Opt,
    repr::{Conversion, ConvertError, Converted, Identity},
    schema,
};

schema! {
    namespace test::conversion;

    component Facing: glam::Vec3A => [f32; 3];
    component Target: Option<Id> => Opt<Id>;
    component Count: NonZeroU32 => u32;
    component Health: f32;
}

fn id(index: u32) -> Id {
    Id::new(index, NonZeroU32::new(1).unwrap())
}

/// Converts `values` to reprs through `c`.
fn to_reprs<V: Copy, R: Copy>(c: Conversion, values: &[V]) -> Vec<R> {
    let mut out = Vec::<R>::with_capacity(values.len());
    unsafe {
        c.to_repr(
            values.as_ptr().cast(),
            out.as_mut_ptr().cast(),
            values.len(),
        );
        out.set_len(values.len());
    }
    out
}

/// Converts `reprs` to values through `c`.
fn from_reprs<R: Copy, V: Copy>(c: Conversion, reprs: &[R]) -> Result<Vec<V>, ConvertError> {
    let mut out = Vec::<MaybeUninit<V>>::with_capacity(reprs.len());
    unsafe {
        c.from_repr(reprs.as_ptr().cast(), out.as_mut_ptr().cast(), reprs.len())?;
        out.set_len(reprs.len());
        Ok(out.into_iter().map(|v| v.assume_init()).collect())
    }
}

#[test]
fn identity_components_have_no_conversion() {
    assert!(Health::KEY.conversion().is_none());
    assert!(Health::KEY.is_identity());
    assert!(Conversion::of::<Identity<u32>>().is_none());
}

#[test]
fn converted_components_have_a_conversion() {
    assert!(Facing::KEY.conversion().is_some());
    assert!(!Facing::KEY.is_identity());
    assert!(Conversion::of::<Converted<NonZeroU32, u32>>().is_some());
}

#[test]
fn runs_round_trip_through_the_repr() {
    let c = Facing::KEY.conversion().unwrap();
    let values = [
        glam::Vec3A::X,
        glam::Vec3A::new(1.0, 2.0, 3.0),
        glam::Vec3A::ZERO,
    ];

    let reprs: Vec<[f32; 3]> = to_reprs(c, &values);
    assert_eq!(reprs, [[1.0, 0.0, 0.0], [1.0, 2.0, 3.0], [0.0, 0.0, 0.0]]);

    let back: Vec<glam::Vec3A> = from_reprs(c, &reprs).unwrap();
    assert_eq!(back, values);
}

#[test]
fn options_convert_to_opt() {
    let c = Target::KEY.conversion().unwrap();
    let values = [Some(id(1)), None, Some(id(7))];

    let reprs: Vec<Opt<Id>> = to_reprs(c, &values);
    assert_eq!(reprs, [Opt::Some(id(1)), Opt::None, Opt::Some(id(7))]);

    let back: Vec<Option<Id>> = from_reprs(c, &reprs).unwrap();
    assert_eq!(back, values);
}

#[test]
fn failed_conversion_reports_its_row() {
    let c = Count::KEY.conversion().unwrap();
    let reprs = [3u32, 9, 0, 4];
    assert_eq!(
        from_reprs::<u32, NonZeroU32>(c, &reprs),
        Err(ConvertError { row: 2 })
    );
    assert_eq!(
        from_reprs::<u32, NonZeroU32>(c, &[1, 2]).unwrap(),
        [NonZeroU32::new(1).unwrap(), NonZeroU32::new(2).unwrap()]
    );
}

#[test]
fn empty_runs_convert() {
    let c = Facing::KEY.conversion().unwrap();
    assert!(to_reprs::<glam::Vec3A, [f32; 3]>(c, &[]).is_empty());
    assert!(
        from_reprs::<[f32; 3], glam::Vec3A>(c, &[])
            .unwrap()
            .is_empty()
    );
}
