use std::error::Error;

use xecs::{
    Catalog, Component, DataType, Database, Def, Native, Tag, bind, insert, schema, shape::Kind,
};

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
    let mut db = Database::new();

    let a = insert!(db, {
        Health: 10.0,
        Velocity: glam::Vec3::new(1.0, 2.0, 3.0),
        Player,
    })?;

    assert_eq!(*db.get::<&Velocity>(a)?, glam::Vec3::new(1.0, 2.0, 3.0));

    db.get_mut::<&mut Velocity>(a)?.y += 1.0;
    assert_eq!(db.get::<&Velocity>(a)?.y, 3.0);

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
    let catalog = Catalog::get();
    let ward = Def::Component(renamed::Ward::KEY.id());

    assert_eq!(catalog.find("test::schema::Ward"), Some(ward));
    assert_eq!(catalog.find("test::schema::Shield"), Some(ward));
    assert_eq!(catalog.find("test::old::Guard"), Some(ward));
    assert_eq!(
        catalog.find("test::schema::Health"),
        Some(Def::Component(Health::KEY.id()))
    );
    assert_eq!(catalog.find("test::schema::Missing"), None);
}

schema! {
    namespace test::schema;

    table Ledger { #[alias(sum)] #[alias(total)] amount: u32, holder: xecs::Id }
}

#[test]
fn table_field_aliases_are_recorded() {
    let Kind::Struct(fields) = <Ledger as Native>::SHAPE.kind() else {
        panic!("expected a struct shape");
    };
    assert_eq!(fields[0].name, "amount");
    assert_eq!(fields[0].aliases, ["sum", "total"]);
    assert_eq!(fields[1].name, "holder");
    assert!(fields[1].aliases.is_empty());
}

#[test]
fn other_attributes_pass_through() {
    assert!(renamed::Ward <= renamed::Ward);
}
