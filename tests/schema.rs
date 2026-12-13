use std::error::Error;

use xecs::{Component, Ecs, Native, Tag, describe, insert, schema, shape::Describes};

describe! { pub Vec3Shape for glam::Vec3 { x: f32, y: f32, z: f32 } }

schema! {
    namespace test::schema;

    pub component Health: f32;
    pub component Velocity: glam::Vec3 as Vec3Shape;
    pub component Facing: glam::Vec3A => [f32; 3];
    pub component Player;
}

#[test]
fn native_data_is_identity() {
    let key = Health::KEY;
    assert!(key.is_identity());
    assert!(std::ptr::eq(key.shape(), f32::SHAPE));
}

#[test]
fn described_data_is_identity() {
    let key = Velocity::KEY;
    assert!(key.is_identity());
    assert!(std::ptr::eq(key.shape(), Vec3Shape::SHAPE));
}

#[test]
fn converted_data_uses_repr_shape() {
    let key = Facing::KEY;
    assert!(!key.is_identity());
    assert!(std::ptr::eq(key.shape(), <[f32; 3]>::SHAPE));
    assert_eq!(key.meta().layout, std::alloc::Layout::new::<glam::Vec3A>());
}

#[test]
fn tags_have_an_empty_shape() {
    let key = Player::KEY;
    assert!(key.is_identity());
    assert_eq!(key.shape().size(), 0);
}

#[test]
fn tags_are_their_own_value() {
    let value: <Player as Component>::Data = <Player as Tag>::VALUE;
    assert_eq!(value, Player);
    assert_eq!(Player::KEY.meta().layout.size(), 0);
}

#[test]
fn foreign_data_is_stored_directly() -> Result<(), Box<dyn Error>> {
    let mut ecs = Ecs::new();

    let a = insert!(ecs, {
        Health: 10.0,
        Velocity: glam::Vec3::new(1.0, 2.0, 3.0),
        Facing: glam::Vec3A::X,
        Player,
    })?;

    assert_eq!(*ecs.get::<&Velocity>(a)?, glam::Vec3::new(1.0, 2.0, 3.0));
    assert_eq!(*ecs.get::<&Facing>(a)?, glam::Vec3A::X);

    ecs.get_mut::<&mut Velocity>(a)?.y += 1.0;
    assert_eq!(ecs.get::<&Velocity>(a)?.y, 3.0);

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
    let ecs = Ecs::new();
    let ward = renamed::Ward::KEY.id();

    assert_eq!(ecs.find_component("test::schema::Ward"), Some(ward));
    assert_eq!(ecs.find_component("test::schema::Shield"), Some(ward));
    assert_eq!(ecs.find_component("test::old::Guard"), Some(ward));
    assert_eq!(
        ecs.find_component("test::schema::Health"),
        Some(Health::KEY.id())
    );
    assert_eq!(ecs.find_component("test::schema::Missing"), None);
}

#[test]
fn other_attributes_pass_through() {
    assert!(renamed::Ward <= renamed::Ward);
}
