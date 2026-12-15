use xecs::{Database, schema};

mod tables {
    xecs::schema! {
        namespace test::kinds;

        table Health { hp: f32 }
    }
}

schema! {
    namespace test::kinds;

    component Health: f32;
}

#[test]
#[should_panic(
    expected = "static table `test::kinds::Health`: `test::kinds::Health` is already component"
)]
fn a_table_and_a_component_share_no_name() {
    let _ = Database::new();
}
