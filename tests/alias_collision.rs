use xecs::{Database, schema};

schema! {

    component Health: f32;

    #[alias(alias_collision::Health)]
    component Vitality: f32;
}

#[test]
#[should_panic(
    expected = "static component `alias_collision::Vitality`: `alias_collision::Health` is already component"
)]
fn alias_matching_a_name_is_rejected_at_boot() {
    let _ = Database::new();
}
