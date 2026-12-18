use xecs::{Database, schema};

schema! {

    #[alias(alias_shared::Old)]
    component Armor: u32;

    #[alias(alias_shared::Old)]
    component Plating: u32;
}

#[test]
#[should_panic(
    expected = "static component `alias_shared::Plating`: `alias_shared::Old` is already component"
)]
fn alias_shared_by_two_components_is_rejected_at_boot() {
    let _ = Database::new();
}
