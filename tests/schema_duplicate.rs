use xecs::{Component, schema};

mod a {
    xecs::schema! {
        namespace test::duplicate;

        pub component Health: f32;
    }
}

schema! {
    namespace test::duplicate;

    component Health: u32;
}

#[test]
#[should_panic(expected = "duplicate component name `test::duplicate::Health`")]
fn duplicate_names_are_rejected_at_boot() {
    let _ = Health::KEY.id();
    let _ = a::Health::KEY.id();
}
