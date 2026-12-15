use xecs::{Database, DeclareError, Def, NameError, RowStorage, schema};

schema! {
    namespace test::names;

    component Health: f32;
    table Ledger { amount: u32 }
}

#[test]
fn every_kind_shares_one_tree() {
    let mut db = Database::new();
    let u32_shape = db.schema_mut().shape_of::<u32>();
    let row = db.schema_mut().shape_of::<Ledger>();

    let schema = db.schema();
    assert!(matches!(
        schema.find("test::names::Health"),
        Some(Def::Component(_))
    ));
    assert!(matches!(
        schema.find("test::names::Ledger"),
        Some(Def::Table(_))
    ));
    assert_eq!(schema.find("test::names"), Some(Def::Namespace));
    assert_eq!(schema.find("test"), Some(Def::Namespace));

    assert!(matches!(
        db.declare_table("test::names::Health", &[], row, RowStorage::Columns, None),
        Err(DeclareError::Name(NameError::Taken {
            by: Def::Component(_),
            ..
        }))
    ));
    assert!(matches!(
        db.declare_type("test::names::Ledger", u32_shape),
        Err(DeclareError::Name(NameError::Taken {
            by: Def::Table(_),
            ..
        }))
    ));
    assert!(matches!(
        db.declare_type("u32", row),
        Err(DeclareError::Name(NameError::Taken {
            by: Def::Type(_),
            ..
        }))
    ));
}

#[test]
fn items_and_namespaces_do_not_overlap() {
    let mut db = Database::new();
    let u32_shape = db.schema_mut().shape_of::<u32>();

    let err = db.declare_component("test::names::Health::Max", &[], u32_shape, None);
    assert!(matches!(
        err,
        Err(DeclareError::Name(NameError::Taken { name, by: Def::Component(_) }))
            if &*name == "test::names::Health"
    ));

    let err = db.declare_component("test::names", &[], u32_shape, None);
    assert!(matches!(
        err,
        Err(DeclareError::Name(NameError::Taken {
            by: Def::Namespace,
            ..
        }))
    ));

    let err = db.declare_component("mod::A", &["mod::A::B"], u32_shape, None);
    assert!(matches!(
        err,
        Err(DeclareError::Name(NameError::Taken {
            by: Def::Namespace,
            ..
        }))
    ));
    assert_eq!(db.schema().find("mod"), None);
}

#[test]
fn namespaces_list_their_children() {
    let db = Database::new();
    let schema = db.schema();

    let mut children: Vec<_> = schema
        .children("test::names")
        .unwrap()
        .map(|(name, _)| name)
        .collect();
    children.sort_unstable();
    assert_eq!(children, ["Health", "Ledger"]);

    assert!(schema.children("test::names::Health").is_none());
    assert!(schema.children("test::missing").is_none());

    let root: Vec<_> = schema.children("").unwrap().map(|(n, _)| n).collect();
    assert!(root.contains(&"test"));
    assert!(root.contains(&"u32"));
    assert!(root.contains(&"Str"));
}

#[test]
fn built_in_names_are_taken() {
    let db = Database::new();
    let schema = db.schema();
    for name in [
        "bool", "u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "f32", "f64", "Id",
    ] {
        assert!(matches!(schema.find(name), Some(Def::Type(_))), "{name}");
    }
    assert!(matches!(schema.find("Str"), Some(Def::Generic(_))));
    assert!(matches!(schema.find("Opt"), Some(Def::Generic(_))));
}
