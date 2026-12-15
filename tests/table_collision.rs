use xecs::{Database, schema};

schema! {
    namespace test::table_collision;

    table Cooldown { ticks: u32 }

    #[alias(test::table_collision::Cooldown)]
    table Timer { ticks: u32 }
}

#[test]
#[should_panic(
    expected = "static table `test::table_collision::Timer`: `test::table_collision::Cooldown` is already table"
)]
fn alias_matching_a_table_name_is_rejected_at_boot() {
    let _ = Database::new();
}
