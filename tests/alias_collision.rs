use xecs::{Database, schema};

schema! {
    namespace test::collision;

    component Health: f32;

    #[alias(test::collision::Health)]
    component Vitality: f32;
}

#[test]
#[should_panic(
    expected = "static component `test::collision::Vitality`: `test::collision::Health` is already component"
)]
fn alias_matching_a_name_is_rejected_at_boot() {
    let _ = Database::new();
}
