use xecs::{Database, schema};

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
#[should_panic(
    expected = "static component `test::duplicate::Health`: `test::duplicate::Health` is already component"
)]
fn duplicate_names_are_rejected_at_boot() {
    let _ = Database::new();
}
