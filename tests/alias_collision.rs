use xecs::{Component, schema};

schema! {
    namespace test::collision;

    component Health: f32;

    #[alias(test::collision::Health)]
    component Vitality: f32;
}

#[test]
#[should_panic(
    expected = "component name `test::collision::Health` is claimed by both `test::collision::Health` and `test::collision::Vitality`"
)]
fn alias_matching_a_name_is_rejected_at_boot() {
    let _ = Health::KEY.id();
}
