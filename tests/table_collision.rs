use xecs::{TableDef, schema};

schema! {
    namespace test::table_collision;

    table Cooldown { ticks: u32 }

    #[alias(test::table_collision::Cooldown)]
    table Timer { ticks: u32 }
}

#[test]
#[should_panic(
    expected = "table name `test::table_collision::Cooldown` is claimed by both `test::table_collision::Cooldown` and `test::table_collision::Timer`"
)]
fn alias_matching_a_table_name_is_rejected_at_boot() {
    let _ = Cooldown::KEY.id();
}
