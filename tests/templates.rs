use xecs::{Database, Id, InstantiateError, InvalidValue, Opt, Str, TemplateId, schema};

schema! {
    namespace test::tmpl;

    pub component Health: f32;
    pub component Name: Str<8>;
    pub component Damage: f32;
    pub component Leader: Opt<Id>;
    pub component Frozen;

    pub relation Follows { targets: one }
    pub relation Owner { targets: one }
    pub relation Wields { payload: u8 }
}

const ENEMY: &str = r#"
    namespace test::tmpl;

    template enemy($target: Id, $hp: f32 = 100.0) {
        Health: $hp,
        Follows($target),
        weapon { Damage: 10.0, Owner(super) }
        Wields(weapon): 3,
    }
"#;

fn load(db: &mut Database, src: &str) -> xecs::Inserted {
    db.load_text(src)
        .unwrap_or_else(|e| panic!("{}", e.render(src)))
}

fn load_error(db: &mut Database, src: &str) -> String {
    match db.load_text(src) {
        Ok(_) => panic!("expected an error"),
        Err(e) => e.render(src),
    }
}

/// The bytes of `id`, as an argument of shape `Id`.
fn id_arg(id: Id) -> [u8; 8] {
    let mut out = [0; 8];
    out[..4].copy_from_slice(&id.index.to_ne_bytes());
    out[4..].copy_from_slice(&id.version.get().to_ne_bytes());
    out
}

fn template(db: &Database, name: &str) -> TemplateId {
    db.schema().find_template(name).unwrap()
}

#[test]
fn spreads_merge_and_later_entries_override() {
    let mut db = Database::new();
    let loaded = load(
        &mut db,
        r#"
        namespace test::tmpl;

        template unit($hp: f32 = 10.0) { Health: $hp, Name: "unit" }

        e { ..unit(), Health: 99.0 }
        f { Health: 1.0, ..unit(5.0) }
        "#,
    );
    let e = loaded.get("e").unwrap();
    let f = loaded.get("f").unwrap();
    assert_eq!(*db.get::<&Health>(e).unwrap(), 99.0);
    assert_eq!(db.get::<&Name>(e).unwrap().as_str(), "unit");
    assert_eq!(*db.get::<&Health>(f).unwrap(), 5.0);
}

#[test]
fn templates_create_their_records() {
    let mut db = Database::new();
    load(&mut db, ENEMY);
    let loaded = load(
        &mut db,
        r#"
        namespace test::tmpl;

        player { }
        grunt { ..enemy(player), Health: 50.0 }
        boss { ..enemy(player, 500.0) }
        "#,
    );
    let id = |name: &str| loaded.get(name).unwrap();
    assert_eq!(db.live_count(), 5);
    assert_eq!(loaded.ids().len(), 5);

    assert_eq!(*db.get::<&Health>(id("grunt")).unwrap(), 50.0);
    assert_eq!(*db.get::<&Health>(id("boss")).unwrap(), 500.0);
    let follows = db.relation::<Follows>();
    assert_eq!(follows.edges(id("grunt"))[0].target(), id("player"));
    assert_eq!(follows.sources(id("player")), &[id("grunt"), id("boss")]);

    let wields = db.relation::<Wields>();
    let weapon = |holder: Id| wields.edges(holder)[0].target();
    let (gw, bw) = (weapon(id("grunt")), weapon(id("boss")));
    assert_ne!(gw, bw);
    assert_eq!(wields.payload(id("grunt"), gw), Some(&3));
    assert_eq!(*db.get::<&Damage>(gw).unwrap(), 10.0);
    let owner = db.relation::<Owner>();
    assert_eq!(owner.edges(gw)[0].target(), id("grunt"));
    assert_eq!(owner.edges(bw)[0].target(), id("boss"));
}

#[test]
fn parameters_stand_for_values_inside_values() {
    let mut db = Database::new();
    let loaded = load(
        &mut db,
        r#"
        namespace test::tmpl;

        template follower($leader: Id) { Leader: Some($leader) }

        chief { }
        scout { ..follower(chief) }
        "#,
    );
    let chief = loaded.get("chief").unwrap();
    let scout = loaded.get("scout").unwrap();
    assert_eq!(db.get::<&Leader>(scout).unwrap().get(), Some(chief));

    let t = template(&db, "test::tmpl::follower");
    let ids = db.instantiate(t, &[&id_arg(chief)]).unwrap();
    assert_eq!(db.get::<&Leader>(ids[0]).unwrap().get(), Some(chief));
}

#[test]
fn spreads_nest_in_any_order() {
    let mut db = Database::new();
    let loaded = load(
        &mut db,
        r#"
        namespace test::tmpl;

        template frozen($w: f32) { ..unit($w), Frozen }
        template unit($v: f32) { Health: $v }

        e { ..frozen(3.0) }
        "#,
    );
    let e = loaded.get("e").unwrap();
    assert_eq!(*db.get::<&Health>(e).unwrap(), 3.0);
    assert!(db.has::<Frozen>(e).unwrap());
}

#[test]
fn instantiating_from_rust() {
    let mut db = Database::new();
    load(&mut db, ENEMY);
    let player = db.insert_empty().unwrap();
    let t = template(&db, "test::tmpl::enemy");

    let params: Vec<&str> = db.template_params(t).unwrap().map(|(n, _)| n).collect();
    assert_eq!(params, ["target", "hp"]);

    let ids = db
        .instantiate(t, &[&id_arg(player), &500f32.to_ne_bytes()])
        .unwrap();
    assert_eq!(ids.len(), 2);
    let (root, weapon) = (ids[0], ids[1]);
    assert_eq!(*db.get::<&Health>(root).unwrap(), 500.0);
    assert_eq!(db.relation::<Follows>().edges(root)[0].target(), player);
    assert_eq!(db.relation::<Wields>().payload(root, weapon), Some(&3));
    assert_eq!(db.relation::<Owner>().edges(weapon)[0].target(), root);

    let ids = db.instantiate(t, &[&id_arg(player)]).unwrap();
    assert_eq!(*db.get::<&Health>(ids[0]).unwrap(), 100.0);
    assert_eq!(
        db.relation::<Follows>().sources(player).len(),
        2,
        "each instance follows the player"
    );
}

#[test]
fn instantiation_errors_create_nothing() {
    let mut db = Database::new();
    load(&mut db, ENEMY);
    let t = template(&db, "test::tmpl::enemy");
    let player = db.insert_empty().unwrap();
    let live = db.live_count();

    assert_eq!(db.instantiate(t, &[]), Err(InstantiateError::MissingArg(0)));
    assert_eq!(
        db.instantiate(t, &[&id_arg(player), &[0; 4], &[]]),
        Err(InstantiateError::TooManyArgs { exp: 2, got: 3 })
    );
    assert_eq!(
        db.instantiate(t, &[&[0; 8]]),
        Err(InstantiateError::InvalidArg {
            index: 0,
            invalid: InvalidValue::InvalidOffset(4)
        })
    );
    assert_eq!(
        db.instantiate(t, &[&id_arg(player), &[0; 2]]),
        Err(InstantiateError::InvalidArg {
            index: 1,
            invalid: InvalidValue::SizeMismatch { exp: 4, got: 2 }
        })
    );
    assert_eq!(db.live_count(), live);
}

#[test]
fn templates_are_declared_once() {
    let mut db = Database::new();
    load(&mut db, ENEMY);
    load(&mut db, ENEMY);
    let changed = ENEMY.replace("Damage: 10.0", "Damage: 11.0");
    assert_eq!(
        load_error(&mut db, &changed),
        "4:14: `test::tmpl::enemy` is already declared differently"
    );
}

#[test]
fn template_errors() {
    let mut db = Database::new();
    load(&mut db, ENEMY);
    let cases = [
        ("template t() { ..t }", "2:10: `t` spreads itself"),
        (
            "template u() { ..v }\ntemplate v() { ..u }",
            "2:10: `u` spreads itself",
        ),
        (
            "e { ..enemy(e, 1.0, 2.0) }",
            "2:7: `enemy`: takes 2 arguments",
        ),
        ("e { ..enemy }", "2:7: `enemy`: needs `$target`"),
        (
            "e { ..enemy(e, true) }",
            "2:7: `enemy`: `$hp`: expected a number",
        ),
        (
            "template t($n: u8) { Health: $n }",
            "2:22: `Health`: `$n` is not of this type",
        ),
        (
            "template t($n: u8) { Follows($n) }",
            "2:22: `Follows`: `$n` is not an `Id`",
        ),
        (
            "template t($l: Id = x) { x { } }",
            "2:21: `$l`: a default is a plain value, referring to no entity",
        ),
        (
            "e { Health: 1.0 }\ntemplate t() { Health: $hp }",
            "3:25: no parameter `$hp`",
        ),
        (
            "e { enemy }",
            "2:5: `enemy`: a template is spread, as in `..enemy`",
        ),
    ];
    for (body, expected) in cases {
        let src = format!("namespace test::tmpl;\n{body}");
        assert_eq!(load_error(&mut db, &src), expected, "{body}");
    }
    assert_eq!(db.live_count(), 0);
}
