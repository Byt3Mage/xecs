use std::error::Error;

use xecs::{Component, DataType, Database, Native, ShapeKind, Storage, Tag, bind, insert, schema};

bind! {
    namespace test::schema;

    pub Vec3 = glam::Vec3 { x: f32, y: f32, z: f32 };
}

schema! {
    namespace test::schema;

    pub component Health: f32;
    pub component Velocity: Vec3;
    pub component Player;
}

#[test]
fn native_data_uses_its_shape() {
    let key = Health::KEY;
    assert!(std::ptr::eq(key.shape(), <f32 as Native>::SHAPE));
}

#[test]
fn bound_data_uses_the_handle_shape() {
    let key = Velocity::KEY;
    assert!(std::ptr::eq(key.shape(), Vec3::SHAPE));
    assert_eq!(key.def().layout(), std::alloc::Layout::new::<glam::Vec3>());
}

#[test]
fn tags_have_an_empty_shape() {
    assert_eq!(Player::KEY.shape().size(), 0);
}

#[test]
fn tags_are_their_own_value() {
    let value: <Player as Component>::Data = <Player as Tag>::VALUE;
    assert_eq!(value, Player);
    assert_eq!(Player::KEY.def().layout().size(), 0);
}

#[test]
fn foreign_data_is_stored_directly() -> Result<(), Box<dyn Error>> {
    let mut storage = Storage::new();

    let a = insert!(storage, {
        Health: 10.0,
        Velocity: glam::Vec3::new(1.0, 2.0, 3.0),
        Player,
    })?;

    assert_eq!(
        *storage.get::<&Velocity>(a)?,
        glam::Vec3::new(1.0, 2.0, 3.0)
    );

    storage.get_mut::<&mut Velocity>(a)?.y += 1.0;
    assert_eq!(storage.get::<&Velocity>(a)?.y, 3.0);

    Ok(())
}

mod nested {
    pub mod deeper {
        xecs::schema! {
            namespace test::schema;

            pub component Armor: u32;
        }
    }
}

#[test]
fn names_come_from_the_namespace() {
    assert_eq!(Health::KEY.path(), "test::schema::Health");
    assert_eq!(Player::KEY.path(), "test::schema::Player");
}

#[test]
fn names_ignore_the_declaring_module() {
    assert_eq!(nested::deeper::Armor::KEY.path(), "test::schema::Armor");
}

mod renamed {
    xecs::schema! {
        namespace test::schema;

        /// A component that was renamed twice.
        #[alias(test::schema::Shield)]
        #[derive(PartialOrd)]
        #[alias(test::old::Guard)]
        pub component Ward: u32;
    }
}

#[test]
fn aliases_are_recorded() {
    assert_eq!(renamed::Ward::KEY.path(), "test::schema::Ward");
    assert_eq!(
        renamed::Ward::KEY.aliases(),
        ["test::schema::Shield", "test::old::Guard"]
    );
    assert!(Health::KEY.aliases().is_empty());
}

#[test]
fn names_and_aliases_resolve() {
    let db = Database::new();
    let schema = db.schema();
    let ward = renamed::Ward::KEY.id();

    assert_eq!(schema.find_component("test::schema::Ward"), Some(ward));
    assert_eq!(schema.find_component("test::schema::Shield"), Some(ward));
    assert_eq!(schema.find_component("test::old::Guard"), Some(ward));
    assert_eq!(schema.component_name(ward), Some("test::schema::Ward"));
    assert_eq!(
        schema.find_component("test::schema::Health"),
        Some(Health::KEY.id())
    );
    assert_eq!(schema.find_component("test::schema::Missing"), None);
}

schema! {
    namespace test::schema;

    table Ledger { #[alias(sum)] #[alias(total)] amount: u32, holder: xecs::Id }
}

#[test]
fn table_field_aliases_are_recorded() {
    let mut db = Database::new();
    let t = db.schema().find_table("test::schema::Ledger").unwrap();
    let row = db.schema().table_row(t).unwrap();
    assert_eq!(row, db.schema_mut().shape_of::<Ledger>());

    let shape = db.schema().shape(row).unwrap();
    let ShapeKind::Struct(fields) = shape.kind() else {
        panic!("expected a struct shape");
    };
    let amount = fields.find("total").unwrap();
    assert_eq!(amount.name(), "amount");
    assert_eq!(amount.aliases().collect::<Vec<_>>().len(), 2);
    assert!(fields.find("holder").unwrap().aliases().next().is_none());
}

#[test]
fn other_attributes_pass_through() {
    assert!(renamed::Ward <= renamed::Ward);
}
