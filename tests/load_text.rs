use xecs::{
    Arity, Cycles, Database, Def, Id, Inserted, Native, OnDelete, Opt, RowStorage, ShapeKind, Str,
    bind, schema,
};

bind! {
    namespace test::load;

    pub Vec3 = glam::Vec3 { x: f32, y: f32, z: f32 };
}

#[derive(Clone, Copy, Debug, PartialEq, Native)]
#[repr(C, u8)]
pub enum State {
    Idle,
    Walking { speed: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Native)]
pub struct Stats {
    level: u8,
    hits: [u16; 2],
}

schema! {
    namespace test::load;

    pub component Health: f32;
    pub component Frozen;
    pub component Name: Str<8>;
    pub component Target: Opt<Id>;
    pub component Mode: State;
    pub component Score: Stats;
    pub component Velocity: Vec3;
    pub component Signed: i8;

    pub relation ChildOf { targets: one }
    pub relation Commands { sources: one, payload: u32 }
    pub relation Follows { targets: one, cycles: forbidden }
}

fn load(db: &mut Database, src: &str) -> Inserted {
    db.load_text(src)
        .unwrap_or_else(|e| panic!("{}", e.render(src)))
}

fn load_error(db: &mut Database, src: &str) -> String {
    match db.load_text(src) {
        Ok(_) => panic!("expected an error"),
        Err(e) => e.render(src),
    }
}

#[test]
fn values_of_every_kind() {
    let mut db = Database::new();
    let loaded = load(
        &mut db,
        r#"
        use test::load;

        player {
            load::Health: 50 + 25,
            load::Frozen,
            load::Name: "Ada",
            load::Target: Some(goblin),
            load::Mode: Walking { speed: 2.5 },
            load::Score: { level: 3, hits: [1, 2] },
            load::Velocity: { x: 1.0, y: -2.0, z: 0.5 },
            load::Signed: -128,
        }
        goblin {
            load::Target: None,
            load::Mode: Idle,
            load::Health,
        }
        "#,
    );

    let player = loaded.get("player").unwrap();
    let goblin = loaded.get("goblin").unwrap();
    assert_eq!(loaded.ids(), &[player, goblin]);
    assert_eq!(*db.get::<&Health>(player).unwrap(), 75.0);
    assert!(db.has::<Frozen>(player).unwrap());
    assert_eq!(db.get::<&Name>(player).unwrap().as_str(), "Ada");
    assert_eq!(db.get::<&Target>(player).unwrap().get(), Some(goblin));
    assert_eq!(
        *db.get::<&Mode>(player).unwrap(),
        State::Walking { speed: 2.5 }
    );
    assert_eq!(
        *db.get::<&Score>(player).unwrap(),
        Stats {
            level: 3,
            hits: [1, 2]
        }
    );
    assert_eq!(
        *db.get::<&Velocity>(player).unwrap(),
        glam::Vec3::new(1.0, -2.0, 0.5)
    );
    assert_eq!(*db.get::<&Signed>(player).unwrap(), -128);

    assert_eq!(db.get::<&Target>(goblin).unwrap().get(), None);
    assert_eq!(*db.get::<&Mode>(goblin).unwrap(), State::Idle);
    assert_eq!(*db.get::<&Health>(goblin).unwrap(), 0.0);
    assert!(!db.has::<Frozen>(goblin).unwrap());
}

#[test]
fn records_with_the_same_components_are_stored_together() {
    let mut db = Database::new();
    let loaded = load(
        &mut db,
        r#"
        namespace test::load;

        for i in 0..100 { unit[i] { Health: i, Signed: 1 } }
        loner { }
        "#,
    );
    assert_eq!(db.live_count(), 101);
    for i in 0..100 {
        let id = loaded.get(&format!("unit[{i}]")).unwrap();
        assert_eq!(*db.get::<&Health>(id).unwrap(), i as f32);
    }
    let loner = loaded.get("loner").unwrap();
    assert!(db.is_alive(loner));
    assert!(!db.has::<Health>(loner).unwrap());
}

#[test]
fn edges_scopes_and_payloads() {
    let mut db = Database::new();
    let loaded = load(
        &mut db,
        r#"
        namespace test::load;

        window {
            ChildOf <- {
                title { }
                row { ChildOf <- { ok { } } }
            }
        }
        chief {
            Commands: 5 -> {
                for i in 0..3 { goblin[i] { } }
            },
            Commands(goblin[2]): 9,
        }
        "#,
    );
    let id = |name: &str| loaded.get(name).unwrap();

    let child_of = db.relation::<ChildOf>();
    assert_eq!(child_of.edges(id("title"))[0].target(), id("window"));
    assert_eq!(child_of.edges(id("ok"))[0].target(), id("row"));
    assert_eq!(child_of.sources(id("window")), &[id("title"), id("row")]);

    let commands = db.relation::<Commands>();
    assert_eq!(commands.payload(id("chief"), id("goblin[0]")), Some(&5));
    assert_eq!(commands.payload(id("chief"), id("goblin[2]")), Some(&9));
    assert_eq!(commands.edges(id("chief")).len(), 3);
}

#[test]
fn failed_loads_create_nothing() {
    let mut db = Database::new();
    let src = r#"
        namespace test::load;

        a { Health: 1.0, Follows(b) }
        b { Follows(c) }
        c { Follows(a) }
    "#;
    assert_eq!(
        load_error(&mut db, src),
        "6:13: the edge would close a cycle"
    );
    assert_eq!(db.live_count(), 0);

    assert_eq!(
        load_error(
            &mut db,
            "namespace test::load;\na { Health: 1.0 }\nb { Name: \"far too long\" }"
        ),
        "3:5: `Name`: the text is 12 bytes, more than the 8 it holds"
    );
    assert_eq!(db.live_count(), 0);
}

#[test]
fn value_errors() {
    let mut db = Database::new();
    let cases = [
        (
            "e { Signed: 200 }",
            "2:5: `Signed`: 200 does not fit in 1 bytes",
        ),
        ("e { Health: true }", "2:5: `Health`: expected a number"),
        ("e { Signed: 1.5 }", "2:5: `Signed`: expected an integer"),
        ("e { Mode: Running }", "2:5: `Mode`: no variant `Running`"),
        ("e { Mode: Walking }", "2:5: `Mode`: `Walking` has fields"),
        (
            "e { Score: { level: 1 } }",
            "2:5: `Score`: `hits` is missing",
        ),
        (
            "e { Score: { level: 1, hits: [1], } }",
            "2:5: `Score`: `hits`: expected 2 items, found 1",
        ),
        (
            "e { Score: { level: 1, hits: [1, 2], extra: 0 } }",
            "2:5: `Score`: no field `extra`",
        ),
        (
            "e { Target: Some(nobody) }",
            "2:5: `Target`: `0`: no entity `nobody`",
        ),
        ("e { Missing: 1 }", "2:5: no component or table `Missing`"),
        (
            "e { ChildOf: 1 }",
            "2:5: `ChildOf`: a relation's edges are written as `ChildOf(target)`",
        ),
        ("e { Nope(e) }", "2:5: no relation `Nope`"),
        ("e { ChildOf(3) }", "2:5: `ChildOf`: expected an entity"),
        ("e { ..nothing }", "2:7: no template `nothing`"),
    ];
    for (body, expected) in cases {
        let src = format!("namespace test::load;\n{body}");
        assert_eq!(load_error(&mut db, &src), expected, "{body}");
    }
    assert_eq!(db.live_count(), 0);
}

#[test]
fn runtime_declarations() {
    let mut db = Database::new();
    let src = r#"
        namespace game::rt;
        use test::load::Vec3;

        struct Pair { a: u8, b: u32 }
        enum Phase: u16 { Day, Night { depth: u8 } }

        component Spot: Pair;
        #[alias(game::old::Marked)]
        component Tagged;
        component Text: Str<16>;
        component Maybe: Opt<Phase>;
        component Path: [Vec3; 2];
        component Inline: struct { x: u8, y: u64 };

        relation Linked { targets: one, cycles: forbidden, on_target_delete: delete, payload: Pair }

        #[rows]
        table Ledger { amount: u32, from: Id }
        table Marked;

        e { Spot: { a: 1, b: 2 }, Tagged, Text: "hi", Maybe: Some(Night { depth: 3 }) }
        f { Linked(e): { a: 4, b: 5 }, Ledger: { amount: 7, from: e }, Marked }
    "#;
    let loaded = load(&mut db, src);

    assert!(matches!(
        db.schema().find("game::rt::Pair"),
        Some(Def::Type(_))
    ));
    assert_eq!(Database::new().schema().find("game::rt::Pair"), None);
    let spot = db.schema().find_component("game::rt::Spot").unwrap();
    let tagged = db.schema().find_component("game::rt::Tagged").unwrap();
    assert_eq!(
        db.schema().find_component("game::old::Marked"),
        Some(tagged)
    );

    let linked = db.schema().find_relation("game::rt::Linked").unwrap();
    let desc = db.storage().relation_def(linked).unwrap().desc;
    assert_eq!(
        (
            desc.targets,
            desc.sources,
            desc.cycles,
            desc.on_target_delete
        ),
        (Arity::One, Arity::Many, Cycles::Forbidden, OnDelete::Delete)
    );
    let payload = db.schema().relation_payload(linked).unwrap();
    assert_eq!(db.schema().shape(payload).unwrap().size(), 8);

    let e = loaded.get("e").unwrap();
    let f = loaded.get("f").unwrap();
    assert_eq!(db.sources_in(linked, e).unwrap(), &[f]);
    let mut value = vec![0; 8];
    assert!(db.read_component(e, spot, &mut value).unwrap());
    assert_eq!(value[0], 1);
    assert_eq!(&value[4..], &2u32.to_ne_bytes());

    let ledger = db.schema().find_table("game::rt::Ledger").unwrap();
    assert_eq!(
        db.storage().table_def(ledger).unwrap().storage,
        RowStorage::Rows
    );
    let row_shape = db.schema().table_row(ledger).unwrap();
    let mut row = vec![0; db.schema().shape(row_shape).unwrap().size()];
    assert!(db.read_row(ledger, f, &mut row).unwrap());
    assert_eq!(&row[..4], &7u32.to_ne_bytes());
    assert_eq!(&row[8..12], &e.index.to_ne_bytes());
    let marked = db.schema().find_table("game::rt::Marked").unwrap();
    assert!(db.read_row(marked, f, &mut []).unwrap());

    let again = load(&mut db, src);
    assert_eq!(again.ids().len(), 2);
    assert_eq!(db.schema().find_component("game::rt::Spot"), Some(spot));
}

#[test]
fn runtime_layouts_match_rust() {
    let mut db = Database::new();
    load(
        &mut db,
        r#"
        namespace game::layout;

        component State: enum { Idle, Walking { speed: f32 } };
        component Target: Opt<Id>;
        component Text: Str<8>;
        "#,
    );
    let shape = |db: &Database, name: &str| {
        let c = db.schema().find_component(name).unwrap();
        db.schema().component_shape(c).unwrap()
    };
    let text = shape(&db, "game::layout::Text");
    assert_eq!(
        shape(&db, "game::layout::State"),
        db.schema_mut().shape_of::<State>()
    );
    assert_eq!(
        shape(&db, "game::layout::Target"),
        db.schema_mut().shape_of::<Opt<Id>>()
    );
    assert_eq!(text, db.schema_mut().shape_of::<Str<8>>());
    assert!(matches!(
        db.schema().shape(text).unwrap().kind(),
        ShapeKind::Str(8)
    ));
}

#[test]
fn declarations_match_what_is_registered() {
    let mut db = Database::new();
    load(
        &mut db,
        "namespace test::load;\ncomponent Health: f32;\nrelation Commands { sources: one, payload: u32 }",
    );

    let cases = [
        (
            "component Health: u32;",
            "2:11: `test::load::Health` is already declared differently",
        ),
        (
            "component ChildOf: u32;",
            "2:11: `test::load::ChildOf` is already a relation",
        ),
        (
            "relation Health;",
            "2:10: `test::load::Health` is already a component",
        ),
        (
            "relation Commands { payload: u8 }",
            "2:10: `test::load::Commands` is already declared differently",
        ),
        (
            "struct Vec3 { x: f32 }",
            "2:8: `test::load::Vec3` is already declared differently",
        ),
        (
            "template Health() { }",
            "2:10: `test::load::Health` is already a component",
        ),
        (
            "struct A { b: B }\nstruct B { a: A }",
            "3:15: `test::load::A` contains itself",
        ),
        ("component C: Nope;", "2:14: no type `Nope`"),
        (
            "component C: Str;",
            "2:14: `Str` takes a capacity, as in `Str<24>`",
        ),
        ("component C: u8<2>;", "2:14: `u8` takes no arguments"),
        ("enum E: u8 { }", "2:9: an enum has variants"),
        (
            "component C: u8;\ncomponent C: u8;",
            "3:11: `C` is declared twice",
        ),
        (
            "#[alias(test::load::Health)] component Life: f32;",
            "2:40: `test::load::Health` is already a component",
        ),
        (
            "table T { tag: struct { } }",
            "2:11: a table's fields have sizes",
        ),
    ];
    for (decls, expected) in cases {
        let src = format!("namespace test::load;\n{decls}");
        assert_eq!(load_error(&mut db, &src), expected, "{decls}");
    }

    assert_eq!(
        load_error(&mut db, "component C: u8;"),
        "1:11: declarations need a namespace"
    );
}

#[test]
fn failed_declarations_register_nothing() {
    let mut db = Database::new();
    let src = "namespace game::atomic;\ncomponent A: u8;\ncomponent B: Missing;";
    assert_eq!(load_error(&mut db, src), "3:14: no type `Missing`");
    assert!(db.schema().find_component("game::atomic::A").is_none());

    let src = "namespace game::atomic;\ncomponent A: u8;\ncomponent B: u8;\nrelation B;";
    assert_eq!(load_error(&mut db, src), "4:10: `B` is declared twice");
    assert!(db.schema().find_component("game::atomic::A").is_none());
}
