use xecs::{
    Arity, Cycles, Def, Ecs, Id, Native, OnDelete, Opt, ShapeKind, Str, StrError, bind, schema,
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

fn load(ecs: &mut Ecs, src: &str) -> xecs::Loaded {
    ecs.load(src)
        .unwrap_or_else(|e| panic!("{}", e.render(src)))
}

fn load_error(ecs: &mut Ecs, src: &str) -> String {
    match ecs.load(src) {
        Ok(_) => panic!("expected an error"),
        Err(e) => e.render(src),
    }
}

#[test]
fn values_of_every_kind() {
    let mut ecs = Ecs::new();
    let loaded = load(
        &mut ecs,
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
    assert_eq!(*ecs.get::<&Health>(player).unwrap(), 75.0);
    assert!(ecs.has::<Frozen>(player).unwrap());
    assert_eq!(ecs.get::<&Name>(player).unwrap().as_str(), "Ada");
    assert_eq!(ecs.get::<&Target>(player).unwrap().get(), Some(goblin));
    assert_eq!(
        *ecs.get::<&Mode>(player).unwrap(),
        State::Walking { speed: 2.5 }
    );
    assert_eq!(
        *ecs.get::<&Score>(player).unwrap(),
        Stats {
            level: 3,
            hits: [1, 2]
        }
    );
    assert_eq!(
        *ecs.get::<&Velocity>(player).unwrap(),
        glam::Vec3::new(1.0, -2.0, 0.5)
    );
    assert_eq!(*ecs.get::<&Signed>(player).unwrap(), -128);

    assert_eq!(ecs.get::<&Target>(goblin).unwrap().get(), None);
    assert_eq!(*ecs.get::<&Mode>(goblin).unwrap(), State::Idle);
    assert_eq!(*ecs.get::<&Health>(goblin).unwrap(), 0.0);
    assert!(!ecs.has::<Frozen>(goblin).unwrap());
}

#[test]
fn later_values_override_earlier_ones() {
    let mut ecs = Ecs::new();
    let loaded = load(
        &mut ecs,
        r#"
        namespace test::load;

        template unit($hp: f32 = 10.0) { Health: $hp, Name: "unit" }

        e { ..unit(), Health: 99.0 }
        "#,
    );
    let e = loaded.get("e").unwrap();
    assert_eq!(*ecs.get::<&Health>(e).unwrap(), 99.0);
    assert_eq!(ecs.get::<&Name>(e).unwrap().as_str(), "unit");
}

#[test]
fn edges_scopes_and_payloads() {
    let mut ecs = Ecs::new();
    let loaded = load(
        &mut ecs,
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

    assert_eq!(
        ecs.get::<&ChildOf>(id("title")).unwrap().target(),
        id("window")
    );
    assert_eq!(ecs.get::<&ChildOf>(id("ok")).unwrap().target(), id("row"));
    assert_eq!(
        ecs.relation::<ChildOf>().sources(id("window")),
        &[id("title"), id("row")]
    );

    let commands = ecs.relation::<Commands>();
    assert_eq!(commands.payload(id("chief"), id("goblin[0]")), Some(&5));
    assert_eq!(commands.payload(id("chief"), id("goblin[2]")), Some(&9));
    assert_eq!(commands.edges(id("chief")).len(), 3);
}

#[test]
fn failed_loads_create_nothing() {
    let mut ecs = Ecs::new();
    let src = r#"
        namespace test::load;

        a { Health: 1.0, Follows(b) }
        b { Follows(c) }
        c { Follows(a) }
    "#;
    assert_eq!(
        load_error(&mut ecs, src),
        "6:13: the edge would close a cycle"
    );
    assert_eq!(ecs.live_count(), 0);

    assert_eq!(
        load_error(
            &mut ecs,
            "namespace test::load;\na { Health: 1.0 }\nb { Name: \"far too long\" }"
        ),
        "3:5: `Name`: the text is 12 bytes, more than the 8 it holds"
    );
    assert_eq!(ecs.live_count(), 0);
}

#[test]
fn value_errors() {
    let mut ecs = Ecs::new();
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
    ];
    for (body, expected) in cases {
        let src = format!("namespace test::load;\n{body}");
        assert_eq!(load_error(&mut ecs, &src), expected, "{body}");
    }
    assert_eq!(ecs.live_count(), 0);
}

#[test]
fn runtime_declarations() {
    let mut ecs = Ecs::new();
    let src = r#"
        namespace game::rt;
        use test::load::Vec3;

        struct Pair { a: u8, b: u32 }
        enum Phase: u16 { Day, Night { depth: u8 } }

        component Spot: Pair;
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
    let loaded = load(&mut ecs, src);

    assert!(matches!(ecs.find_def("game::rt::Pair"), Some(Def::Type(_))));
    assert_eq!(Ecs::new().find_def("game::rt::Pair"), None);
    let spot = ecs.find_component("game::rt::Spot").unwrap();
    assert!(ecs.find_component("game::rt::Tagged").is_some());

    let linked = ecs.find_relation("game::rt::Linked").unwrap();
    let desc = ecs.relation_desc(linked).unwrap();
    assert_eq!(
        (
            desc.targets,
            desc.sources,
            desc.cycles,
            desc.on_target_delete
        ),
        (Arity::One, Arity::Many, Cycles::Forbidden, OnDelete::Delete)
    );
    let payload = ecs.relation_payload(linked).unwrap();
    assert_eq!(ecs.shape(payload).unwrap().size(), 8);

    let e = loaded.get("e").unwrap();
    let f = loaded.get("f").unwrap();
    assert_eq!(ecs.sources_of(linked, e).unwrap(), &[f]);

    let ledger = ecs.find_table("game::rt::Ledger").unwrap();
    let ledger_shape = ecs.table_shape(ledger).unwrap();
    let mut row = vec![0; ecs.shape(ledger_shape).unwrap().size()];
    assert!(ecs.read_bytes(ledger, f, &mut row).unwrap());
    assert_eq!(&row[..4], &7u32.to_ne_bytes());
    let marked = ecs.find_table("game::rt::Marked").unwrap();
    assert!(ecs.read_bytes(marked, f, &mut []).unwrap());

    let again = load(&mut ecs, src);
    assert_eq!(again.entities.len(), 2);
    assert_eq!(ecs.find_component("game::rt::Spot"), Some(spot));
}

#[test]
fn runtime_layouts_match_rust() {
    let mut ecs = Ecs::new();
    load(
        &mut ecs,
        r#"
        namespace game::layout;

        component State: enum { Idle, Walking { speed: f32 } };
        component Target: Opt<Id>;
        component Text: Str<8>;
        "#,
    );
    let shape = |ecs: &Ecs, name: &str| {
        let c = ecs.find_component(name).unwrap();
        ecs.component_shape(c).unwrap()
    };
    let text = shape(&ecs, "game::layout::Text");
    assert_eq!(shape(&ecs, "game::layout::State"), ecs.shape_of::<State>());
    assert_eq!(
        shape(&ecs, "game::layout::Target"),
        ecs.shape_of::<Opt<Id>>()
    );
    assert_eq!(text, ecs.shape_of::<Str<8>>());
    assert_eq!(ecs.shape(text).unwrap().kind(), &ShapeKind::Str(8));
}

#[test]
fn declarations_match_what_is_registered() {
    let mut ecs = Ecs::new();
    load(
        &mut ecs,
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
            "#[alias(old::R)] relation R;",
            "2:27: aliases apply to components; a relation or table declared at runtime takes none",
        ),
        (
            "table T { tag: struct { } }",
            "2:11: a table's fields have sizes",
        ),
    ];
    for (decls, expected) in cases {
        let src = format!("namespace test::load;\n{decls}");
        assert_eq!(load_error(&mut ecs, &src), expected, "{decls}");
    }

    assert_eq!(
        load_error(&mut ecs, "component C: u8;"),
        "1:11: declarations need a namespace"
    );
}

#[test]
fn failed_declarations_register_nothing() {
    let mut ecs = Ecs::new();
    let src = "namespace game::atomic;\ncomponent A: u8;\ncomponent B: Missing;";
    assert_eq!(load_error(&mut ecs, src), "3:14: no type `Missing`");
    assert!(ecs.find_component("game::atomic::A").is_none());
}

#[test]
fn templates_outlive_their_file() {
    let mut ecs = Ecs::new();
    load(
        &mut ecs,
        "namespace test::load::kits;\ntemplate guard($hp: f32) { test::load::Health: $hp, test::load::Frozen }",
    );
    let loaded = load(&mut ecs, "use test::load::kits;\ng { ..kits::guard(30.0) }");
    let g = loaded.get("g").unwrap();
    assert_eq!(*ecs.get::<&Health>(g).unwrap(), 30.0);
    assert!(ecs.has::<Frozen>(g).unwrap());
}

#[test]
fn str_holds_bounded_text() {
    let s = Str::<4>::try_from("abcd").unwrap();
    assert_eq!(&*s, "abcd");
    assert_eq!(s.len(), 4);
    assert_eq!(Str::<4>::try_from("ab").unwrap().len(), 2);
    assert!(Str::<4>::EMPTY.is_empty());
    assert_eq!(
        Str::<4>::try_from("abcde"),
        Err(StrError::TooLong { len: 5, cap: 4 })
    );
    assert_eq!(Str::<4>::try_from("a\0"), Err(StrError::Nul));

    let mut ecs = Ecs::new();
    let id = ecs.shape_of::<Str<4>>();
    let shape = ecs.shape(id).unwrap();
    assert!(shape.validate(b"ab\0\0").is_ok());
    assert!(shape.validate(b"abcd").is_ok());
    assert!(shape.validate(b"a\0b\0").is_err());
    assert!(shape.validate(&[0xFF, 0, 0, 0]).is_err());
}
