use xecs::{Component, schema};

schema! {
    namespace test::shared;

    #[alias(test::shared::Old)]
    component Armor: u32;

    #[alias(test::shared::Old)]
    component Plating: u32;
}

#[test]
#[should_panic(
    expected = "component name `test::shared::Old` is claimed by both `test::shared::Armor` and `test::shared::Plating`"
)]
fn alias_shared_by_two_components_is_rejected_at_boot() {
    let _ = Armor::KEY.id();
}
