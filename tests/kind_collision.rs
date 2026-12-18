use xecs::{Database, schema};

mod tables {
    xecs::schema! {
        #[alias(kind_collision::Health)]
        table Vitals { hp: f32 }
    }
}

schema! {
    component Health: f32;
}

#[test]
#[should_panic(
    expected = "static table `kind_collision::tables::Vitals`: `kind_collision::Health` is already component"
)]
fn a_table_and_a_component_share_no_name() {
    let _ = Database::new();
}
