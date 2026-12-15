use xecs::{
    ComponentDesc, Def, Ecs, NameError, NewTableError, NewTypeError, RegisterError, TableLayout,
    schema,
};

schema! {
    namespace test::names;

    component Health: f32;
    table Ledger { amount: u32 }
}

#[test]
fn every_kind_shares_one_tree() {
    let mut ecs = Ecs::new();
    let u32_shape = ecs.shape_of::<u32>();
    let row = ecs.shape_of::<Ledger>();

    assert!(matches!(
        ecs.find_def("test::names::Health"),
        Some(Def::Component(_))
    ));
    assert!(matches!(
        ecs.find_def("test::names::Ledger"),
        Some(Def::Table(_))
    ));
    assert_eq!(ecs.find_def("test::names"), Some(Def::Namespace));
    assert_eq!(ecs.find_def("test"), Some(Def::Namespace));

    assert!(matches!(
        ecs.new_table("test::names::Health", row, TableLayout::Columns),
        Err(NewTableError::Name(NameError::Taken {
            by: Def::Component(_),
            ..
        }))
    ));
    assert!(matches!(
        ecs.new_type("test::names::Ledger", u32_shape),
        Err(NewTypeError::Name(NameError::Taken {
            by: Def::Table(_),
            ..
        }))
    ));
    assert!(matches!(
        ecs.new_type("u32", u32_shape),
        Err(NewTypeError::Name(NameError::Taken {
            by: Def::Type(_),
            ..
        }))
    ));
}

#[test]
fn items_and_namespaces_do_not_overlap() {
    let mut ecs = Ecs::new();
    let u32_shape = ecs.shape_of::<u32>();

    let err = ecs.new_component(ComponentDesc::new("test::names::Health::Max", u32_shape));
    assert!(matches!(
        err,
        Err(RegisterError::Name(NameError::Taken { name, by: Def::Component(_) }))
            if &*name == "test::names::Health"
    ));

    let err = ecs.new_component(ComponentDesc::new("test::names", u32_shape));
    assert!(matches!(
        err,
        Err(RegisterError::Name(NameError::Taken {
            by: Def::Namespace,
            ..
        }))
    ));

    let err = ecs.new_component(ComponentDesc::new("mod::A", u32_shape).alias("mod::A::B"));
    assert!(matches!(
        err,
        Err(RegisterError::Name(NameError::Taken {
            by: Def::Namespace,
            ..
        }))
    ));
    assert_eq!(ecs.find_def("mod"), None);
}

#[test]
fn namespaces_list_their_children() {
    let ecs = Ecs::new();
    let mut children: Vec<_> = ecs
        .names()
        .children("test::names")
        .unwrap()
        .map(|(name, _)| name)
        .collect();
    children.sort_unstable();
    assert_eq!(children, ["Health", "Ledger"]);
    assert!(ecs.names().children("test::names::Health").is_none());
}
