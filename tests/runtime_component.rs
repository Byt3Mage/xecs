use xecs::{Component, ComponentDesc, Ecs, Native, RegisterError, schema};

schema! {
    namespace test::runtime;

    #[alias(test::runtime::Hp)]
    component Health: f32;
}

#[test]
fn runtime_components_are_found_by_name_and_alias() {
    let mut ecs = Ecs::new();
    let id = ecs
        .new_component(ComponentDesc::new("mod::Mana", u32::SHAPE).alias("mod::Mp"))
        .unwrap();

    assert_eq!(ecs.find_component("mod::Mana"), Some(id));
    assert_eq!(ecs.find_component("mod::Mp"), Some(id));
    assert_eq!(ecs.component_name(id), Some("mod::Mana"));
}

#[test]
fn static_names_are_reported() {
    let ecs = Ecs::new();
    assert_eq!(
        ecs.component_name(Health::KEY.id()),
        Some("test::runtime::Health")
    );
}

#[test]
fn names_are_scoped_to_their_ecs() {
    let mut a = Ecs::new();
    let b = Ecs::new();
    a.new_component(ComponentDesc::new("mod::Mana", u32::SHAPE))
        .unwrap();
    assert_eq!(b.find_component("mod::Mana"), None);
}

#[test]
fn static_names_and_aliases_are_taken() {
    let mut ecs = Ecs::new();
    let health = Health::KEY.id();

    let err = ecs.new_component(ComponentDesc::new("test::runtime::Health", f32::SHAPE));
    assert_eq!(
        err,
        Err(RegisterError::NameTaken {
            name: "test::runtime::Health".into(),
            by: health
        })
    );

    let err =
        ecs.new_component(ComponentDesc::new("mod::Life", f32::SHAPE).alias("test::runtime::Hp"));
    assert_eq!(
        err,
        Err(RegisterError::NameTaken {
            name: "test::runtime::Hp".into(),
            by: health
        })
    );
}

#[test]
fn runtime_names_and_aliases_are_taken() {
    let mut ecs = Ecs::new();
    let mana = ecs
        .new_component(ComponentDesc::new("mod::Mana", u32::SHAPE).alias("mod::Mp"))
        .unwrap();

    let err = ecs.new_component(ComponentDesc::new("mod::Mp", u32::SHAPE));
    assert_eq!(
        err,
        Err(RegisterError::NameTaken {
            name: "mod::Mp".into(),
            by: mana
        })
    );
}

#[test]
fn repeated_names_in_one_desc_are_rejected() {
    let mut ecs = Ecs::new();
    let err = ecs.new_component(ComponentDesc::new("mod::Mana", u32::SHAPE).alias("mod::Mana"));
    assert_eq!(err, Err(RegisterError::RepeatedName("mod::Mana".into())));
}

#[test]
fn invalid_names_are_rejected() {
    let mut ecs = Ecs::new();
    for name in [
        "",
        "mod::",
        "::Mana",
        "mod.Mana",
        "mod::9Mana",
        "mod:Mana",
        "mod::Ma na",
    ] {
        let err = ecs.new_component(ComponentDesc::new(name, u32::SHAPE));
        assert_eq!(
            err,
            Err(RegisterError::InvalidName(name.into())),
            "{name:?}"
        );
    }
    assert!(
        ecs.new_component(ComponentDesc::new("_mod::Mana_2", u32::SHAPE))
            .is_ok()
    );
}

#[test]
fn failed_registration_registers_nothing() {
    let mut ecs = Ecs::new();
    let err =
        ecs.new_component(ComponentDesc::new("mod::Mana", u32::SHAPE).alias("test::runtime::Hp"));
    assert!(err.is_err());
    assert_eq!(ecs.find_component("mod::Mana"), None);

    let id = ecs
        .new_component(ComponentDesc::new("mod::Mana", u32::SHAPE))
        .unwrap();
    assert_eq!(ecs.find_component("mod::Mana"), Some(id));
}
