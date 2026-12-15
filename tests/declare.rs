use xecs::{
    Arity, Component, Cycles, Database, DeclareError, Def, EdgeOf, FieldDecl, NameError, OnDelete,
    Relation, RelationDesc, RowStorage, TableDefError, TableRow, schema,
};

schema! {
    namespace test::declare;

    #[alias(test::declare::Hp)]
    component Health: f32;

    relation Owns { targets: one, payload: u32 }

    table Ledger { amount: u32 }
}

const MANY: RelationDesc = RelationDesc {
    targets: Arity::Many,
    sources: Arity::Many,
    cycles: Cycles::Allowed,
    on_target_delete: OnDelete::Remove,
};

const ONE: RelationDesc = RelationDesc {
    targets: Arity::One,
    ..MANY
};

#[test]
fn components_are_found_by_name_and_alias() {
    let mut db = Database::new();
    let u32_shape = db.schema_mut().shape_of::<u32>();
    let mana = db
        .declare_component("mod::Mana", &["mod::Mp"], u32_shape, None)
        .unwrap();

    let schema = db.schema();
    assert_eq!(schema.find_component("mod::Mana"), Some(mana));
    assert_eq!(schema.find_component("mod::Mp"), Some(mana));
    assert_eq!(schema.component_name(mana), Some("mod::Mana"));
    assert_eq!(schema.component_shape(mana), Some(u32_shape));
    assert_eq!(
        db.storage().component_def(mana).unwrap().layout(),
        std::alloc::Layout::new::<u32>()
    );
}

#[test]
fn declaring_again_returns_the_same_id() {
    let mut db = Database::new();
    let u32_shape = db.schema_mut().shape_of::<u32>();
    let f32_shape = db.schema_mut().shape_of::<f32>();

    let mana = db
        .declare_component("mod::Mana", &["mod::Mp"], u32_shape, None)
        .unwrap();
    assert_eq!(
        db.declare_component("mod::Mana", &["mod::Mp"], u32_shape, None),
        Ok(mana)
    );

    let health = Health::KEY.id();
    assert_eq!(
        db.declare_component(
            "test::declare::Health",
            &["test::declare::Hp"],
            f32_shape,
            None
        ),
        Ok(health)
    );

    db.declare_type("mod::Count", u32_shape).unwrap();
    assert_eq!(db.declare_type("mod::Count", u32_shape), Ok(()));
    assert_eq!(db.declare_type("u32", u32_shape), Ok(()));
}

#[test]
fn declaring_differently_is_rejected() {
    let mut db = Database::new();
    let u32_shape = db.schema_mut().shape_of::<u32>();
    let f32_shape = db.schema_mut().shape_of::<f32>();
    let mana = db
        .declare_component("mod::Mana", &["mod::Mp"], u32_shape, None)
        .unwrap();
    let taken = |name: &str| {
        Err(DeclareError::Name(NameError::Taken {
            name: name.into(),
            by: Def::Component(mana),
        }))
    };

    assert_eq!(
        db.declare_component("mod::Mana", &["mod::Mp"], f32_shape, None),
        taken("mod::Mana")
    );
    assert_eq!(
        db.declare_component("mod::Mana", &[], u32_shape, None),
        taken("mod::Mana")
    );
    assert_eq!(
        db.declare_component("mod::Mana", &["mod::Mp", "mod::Magic"], u32_shape, None),
        taken("mod::Mana")
    );
    assert_eq!(
        db.declare_component("mod::Mp", &[], u32_shape, None),
        taken("mod::Mp")
    );

    let health = Health::KEY.id();
    assert_eq!(
        db.declare_component("test::declare::Health", &[], f32_shape, None),
        Err(DeclareError::Name(NameError::Taken {
            name: "test::declare::Health".into(),
            by: Def::Component(health),
        }))
    );
    assert_eq!(
        db.declare_component("mod::Life", &["test::declare::Hp"], f32_shape, None),
        Err(DeclareError::Name(NameError::Taken {
            name: "test::declare::Hp".into(),
            by: Def::Component(health),
        }))
    );
}

#[test]
fn names_are_scoped_to_their_database() {
    let mut a = Database::new();
    let b = Database::new();
    let u32_shape = a.schema_mut().shape_of::<u32>();
    a.declare_component("mod::Mana", &[], u32_shape, None)
        .unwrap();
    assert_eq!(b.schema().find_component("mod::Mana"), None);
}

#[test]
fn repeated_names_are_rejected() {
    let mut db = Database::new();
    let u32_shape = db.schema_mut().shape_of::<u32>();
    assert_eq!(
        db.declare_component("mod::Mana", &["mod::Mana"], u32_shape, None),
        Err(DeclareError::Name(NameError::Repeated("mod::Mana".into())))
    );
}

#[test]
fn invalid_names_are_rejected() {
    let mut db = Database::new();
    let u32_shape = db.schema_mut().shape_of::<u32>();
    for name in [
        "",
        "mod::",
        "::Mana",
        "mod.Mana",
        "mod::9Mana",
        "mod:Mana",
        "mod::Ma na",
    ] {
        assert_eq!(
            db.declare_component(name, &[], u32_shape, None),
            Err(DeclareError::Name(NameError::Invalid(name.into()))),
            "{name:?}"
        );
    }
    assert!(
        db.declare_component("_mod::Mana_2", &[], u32_shape, None)
            .is_ok()
    );
}

#[test]
fn failed_declarations_declare_nothing() {
    let mut db = Database::new();
    let u32_shape = db.schema_mut().shape_of::<u32>();
    let components = |db: &Database| db.storage().component_def(Health::KEY.id()).is_some();
    assert!(components(&db));

    let err = db.declare_component("mod::Mana", &["test::declare::Hp"], u32_shape, None);
    assert!(err.is_err());
    assert_eq!(db.schema().find("mod::Mana"), None);
    assert_eq!(db.schema().find("mod"), None);

    let mana = db
        .declare_component("mod::Mana", &[], u32_shape, None)
        .unwrap();
    assert_eq!(db.schema().find_component("mod::Mana"), Some(mana));
}

#[test]
fn relations_name_their_component() {
    let mut db = Database::new();
    let u32_shape = db.schema_mut().shape_of::<u32>();
    let unit = db.schema_mut().shape_of::<()>();
    let static_edge = db.schema_mut().shape_of::<EdgeOf<u32>>();

    let follows = db
        .declare_relation("mod::Follows", &[], ONE, u32_shape, None)
        .unwrap();
    let likes = db
        .declare_relation("mod::Likes", &["mod::Fancies"], MANY, unit, None)
        .unwrap();

    let schema = db.schema();
    assert_eq!(schema.find_relation("mod::Follows"), Some(follows));
    assert_eq!(schema.find_relation("mod::Fancies"), Some(likes));
    assert_eq!(schema.relation_name(likes), Some("mod::Likes"));
    assert_eq!(schema.relation_payload(follows), Some(u32_shape));

    let edge = db.storage().relation_component(follows).unwrap();
    assert_eq!(schema.component_name(edge), Some("mod::Follows"));
    assert_eq!(schema.find_component("mod::Follows"), None);
    assert_eq!(schema.component_shape(edge), Some(static_edge));
    let edge_shape = schema.shape(schema.component_shape(edge).unwrap()).unwrap();
    assert_eq!(
        edge_shape.layout(),
        db.storage().component_def(edge).unwrap().layout()
    );

    let tag = db.storage().relation_component(likes).unwrap();
    assert_eq!(
        schema
            .shape(schema.component_shape(tag).unwrap())
            .unwrap()
            .size(),
        0
    );
}

#[test]
fn static_relations_match_their_declaration() {
    let mut db = Database::new();
    let u32_shape = db.schema_mut().shape_of::<u32>();
    let owns = Owns::RELATION.id();

    let schema = db.schema();
    assert_eq!(schema.relation_payload(owns), Some(u32_shape));
    let edge = Owns::KEY.id();
    assert_eq!(schema.component_name(edge), Some("test::declare::Owns"));

    assert_eq!(
        db.declare_relation("test::declare::Owns", &[], ONE, u32_shape, None),
        Ok(owns)
    );
    assert_eq!(
        db.declare_relation("test::declare::Owns", &[], MANY, u32_shape, None),
        Err(DeclareError::Name(NameError::Taken {
            name: "test::declare::Owns".into(),
            by: Def::Relation(owns),
        }))
    );
}

#[test]
fn tables_take_a_structure() {
    let mut db = Database::new();
    let schema = db.schema_mut();
    let (u32_shape, f32_shape, unit) = (
        schema.shape_of::<u32>(),
        schema.shape_of::<f32>(),
        schema.shape_of::<()>(),
    );
    let row = schema
        .structure(&[
            FieldDecl::new("count", u32_shape),
            FieldDecl::new("rate", f32_shape),
        ])
        .unwrap();
    let empty = schema
        .structure(&[
            FieldDecl::new("count", u32_shape),
            FieldDecl::new("none", unit),
        ])
        .unwrap();

    let stock = db
        .declare_table(
            "mod::Stock",
            &["mod::Inventory"],
            row,
            RowStorage::Rows,
            None,
        )
        .unwrap();
    assert_eq!(db.schema().find_table("mod::Inventory"), Some(stock));
    assert_eq!(db.schema().table_row(stock), Some(row));
    let def = db.storage().table_def(stock).unwrap();
    assert_eq!(def.fields.len(), 2);
    assert_eq!(def.storage, RowStorage::Rows);

    assert_eq!(
        db.declare_table(
            "mod::Stock",
            &["mod::Inventory"],
            row,
            RowStorage::Rows,
            None
        ),
        Ok(stock)
    );
    assert!(
        db.declare_table(
            "mod::Stock",
            &["mod::Inventory"],
            row,
            RowStorage::Columns,
            None
        )
        .is_err()
    );

    assert_eq!(
        db.declare_table("mod::Count", &[], u32_shape, RowStorage::Columns, None),
        Err(DeclareError::RowNotStruct(u32_shape))
    );
    assert!(matches!(
        db.declare_table("mod::Empty", &[], empty, RowStorage::Columns, None),
        Err(DeclareError::Register(xecs::RegisterError::Table(
            TableDefError::ZeroSized(_)
        )))
    ));
    assert_eq!(db.schema().find("mod::Empty"), None);

    let ledger = Ledger::KEY.id();
    let ledger_row = db.schema_mut().shape_of::<Ledger>();
    assert_eq!(
        db.declare_table(
            "test::declare::Ledger",
            &[],
            ledger_row,
            RowStorage::Columns,
            None
        ),
        Ok(ledger)
    );
}
