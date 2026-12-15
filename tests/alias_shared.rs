use xecs::{Database, schema};

schema! {
    namespace test::shared;

    #[alias(test::shared::Old)]
    component Armor: u32;

    #[alias(test::shared::Old)]
    component Plating: u32;
}

#[test]
#[should_panic(
    expected = "static component `test::shared::Plating`: `test::shared::Old` is already component"
)]
fn alias_shared_by_two_components_is_rejected_at_boot() {
    let _ = Database::new();
}
