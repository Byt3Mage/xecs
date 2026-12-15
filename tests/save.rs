use xecs::{
    Arity, Broken, Database, DefKind, FieldDecl, Id, Inserted, LoadError, Opt, RelationDesc,
    ShapeKind, UnboundReason, VariantDecl, schema, set,
};

schema! {
    namespace test::save;

    pub component Health: f32;
    pub component Frozen;
    pub component Target: Opt<Id>;

    pub relation ChildOf { targets: one }
    pub relation Likes { payload: u32 }

    #[derive(Debug, PartialEq)]
    pub table Ledger { amount: u32, from: Id }
}

set!(pub Full = (Health, Frozen, Target));
set!(pub Pair = (Health, Target));

/// Three records: `a` and `b` refer to each other, and `b` to `outside`.
fn world(db: &mut Database) -> [Id; 3] {
    let outside = db.insert_empty().unwrap();
    let a = db.insert_empty().unwrap();
    let b = db.insert_empty().unwrap();
    db.write::<Full>(a, (1.0, Frozen, Opt::Some(b))).unwrap();
    db.write::<Pair>(b, (2.0, Opt::Some(outside))).unwrap();
    db.relate::<ChildOf>(b, a).unwrap();
    db.relate_with::<Likes>(a, b, 7).unwrap();
    db.relate_with::<Likes>(a, outside, 8).unwrap();
    db.put(a, Ledger { amount: 5, from: b }).unwrap();
    [a, b, outside]
}

fn load(src: &str) -> (Database, Inserted) {
    let mut db = Database::new();
    let inserted = db
        .load_text(src)
        .unwrap_or_else(|e| panic!("{}", e.render(src)));
    (db, inserted)
}

#[test]
fn captured_records_are_copied() {
    let mut db = Database::new();
    let [a, b, outside] = world(&mut db);
    let plan = db.capture(&[a, b]).unwrap();
    assert_eq!(plan.len(), 2);

    let copies = db.insert_plan(&plan).unwrap();
    let (a2, b2) = (copies[0], copies[1]);
    assert_eq!(*db.get::<&Health>(a2).unwrap(), 1.0);
    assert!(db.has::<Frozen>(a2).unwrap());
    assert_eq!(db.get::<&Target>(a2).unwrap().get(), Some(b2));
    assert_eq!(db.get::<&Target>(b2).unwrap().get(), Some(outside));
    assert_eq!(db.relation::<ChildOf>().edges(b2)[0].target(), a2);
    let likes = db.relation::<Likes>();
    assert_eq!(likes.payload(a2, b2), Some(&7));
    assert_eq!(likes.payload(a2, outside), Some(&8));
    assert_eq!(
        db.row::<Ledger>(a2),
        Some(Ledger {
            amount: 5,
            from: b2
        })
    );

    // The originals are untouched.
    assert_eq!(db.get::<&Target>(a).unwrap().get(), Some(b));
    assert_eq!(db.row::<Ledger>(a), Some(Ledger { amount: 5, from: b }));
}

#[test]
fn plans_belong_to_their_database() {
    let mut db = Database::new();
    let [a, ..] = world(&mut db);
    let plan = db.capture(&[a]).unwrap();
    let mut other = Database::new();
    assert_eq!(
        other.insert_plan(&plan),
        Err(xecs::PlanError::StorageMismatch)
    );
    assert_eq!(other.save(&plan), Err(xecs::SaveError::StorageMismatch));
    assert_eq!(
        db.capture(&[a, a]).unwrap_err(),
        xecs::CaptureError::Repeated(a)
    );
}

#[test]
fn saves_load_back_in_another_database() {
    let mut db = Database::new();
    let [a, b, outside] = world(&mut db);
    let bytes = db.save(&db.capture(&[a, b]).unwrap()).unwrap();

    let mut other = Database::new();
    let _ = other.insert_empty().unwrap();
    let loaded = other.load(&bytes).unwrap();
    let (a2, b2) = (loaded.get(a).unwrap(), loaded.get(b).unwrap());
    assert_eq!(loaded.ids(), &[a2, b2]);

    assert_eq!(*other.get::<&Health>(a2).unwrap(), 1.0);
    assert!(other.has::<Frozen>(a2).unwrap());
    assert_eq!(other.get::<&Target>(a2).unwrap().get(), Some(b2));
    assert_eq!(other.relation::<ChildOf>().edges(b2)[0].target(), a2);
    assert_eq!(other.relation::<Likes>().payload(a2, b2), Some(&7));
    assert_eq!(
        other.row::<Ledger>(a2),
        Some(Ledger {
            amount: 5,
            from: b2
        })
    );

    // `b` referred to `outside`, which was not saved.
    let dead = other.get::<&Target>(b2).unwrap().get().unwrap();
    assert!(!other.is_alive(dead));
    let dangling = loaded.dangling();
    assert_eq!(dangling.len(), 1);
    assert_eq!(dangling[0].holder, b2);
    assert_eq!(dangling[0].kind, DefKind::Component);
    assert_eq!(&*dangling[0].name, "test::save::Target");
    assert_eq!(dangling[0].saved, outside);

    let broken = loaded.broken_edges();
    assert_eq!(broken.len(), 1);
    assert_eq!(broken[0].reason, Broken::Dangling);
    assert_eq!((broken[0].source, broken[0].target), (a2, outside));
    assert_eq!(broken[0].payload, 8u32.to_ne_bytes());
    assert!(loaded.unbound().is_empty());
    assert!(!loaded.is_complete());
    assert_eq!(other.live_count(), 3);
}

#[test]
fn records_without_components_are_saved() {
    let mut db = Database::new();
    let ids = [db.insert_empty().unwrap(), db.insert_empty().unwrap()];
    db.relate::<ChildOf>(ids[1], ids[0]).unwrap();
    let bytes = db.save(&db.capture(&ids).unwrap()).unwrap();

    let mut other = Database::new();
    let loaded = other.load(&bytes).unwrap();
    assert!(loaded.is_complete());
    let [x, y] = [loaded.ids()[0], loaded.ids()[1]];
    assert_eq!(other.relation::<ChildOf>().edges(y)[0].target(), x);
    assert!(!other.has::<Health>(x).unwrap());
}

/// A save of three records under one schema of `game`.
fn old_save() -> Vec<u8> {
    let (db, inserted) = load(
        r#"
        namespace game;

        component Unit: struct { hp: f32, name: Str<8>, old: u8 };
        component Mode: enum { Idle, Walk { speed: f32 }, Run };
        component Gone: u8;
        component Kinded: u8;
        component Changed: u8;

        a { Unit: { hp: 10.0, name: "ada", old: 1 }, Mode: Walk { speed: 2.0 }, Gone: 3, Kinded: 4, Changed: 5 }
        b { Unit: { hp: 20.0, name: "bo", old: 2 }, Mode: Run }
        c { Mode: Idle }
        "#,
    );
    db.save(&db.capture(inserted.ids()).unwrap()).unwrap()
}

/// The bytes of a value of `shape`, with `fields` written at their
/// offsets by name.
fn value(db: &Database, shape: xecs::ShapeId, fields: &[(&str, &[u8])]) -> Vec<u8> {
    let s = db.schema().shape(shape).unwrap();
    let ShapeKind::Struct(all) = s.kind() else {
        panic!("a structure");
    };
    let mut out = vec![0; s.size()];
    for (name, bytes) in fields {
        let f = all.find(name).unwrap();
        out[f.offset()..(f.offset() + bytes.len())].copy_from_slice(bytes);
    }
    out
}

#[test]
fn saved_values_migrate_by_name() {
    let bytes = old_save();

    let mut db = Database::new();
    let s = db.schema_mut();
    let (f32_, u8_, u16_) = (s.shape_of::<f32>(), s.shape_of::<u8>(), s.shape_of::<u16>());
    let str8 = s.str(8).unwrap();
    let unit = s
        .structure(&[
            FieldDecl::new("health", f32_).with_aliases(&["hp"]),
            FieldDecl::new("name", str8),
            FieldDecl::new("armor", u16_),
        ])
        .unwrap();
    let walk = [FieldDecl::new("speed", f32_), FieldDecl::new("dir", u8_)];
    let mode = s
        .union(
            None,
            &[
                VariantDecl::new("Rest", &[]).with_aliases(&["Idle"]),
                VariantDecl::new("Walk", &walk),
                VariantDecl::new("Fly", &[]),
            ],
        )
        .unwrap();

    let unit_default = value(&db, unit, &[("armor", &5u16.to_ne_bytes())]);
    let unit_c = db
        .declare_component("game::Unit", &[], unit, Some(&unit_default))
        .unwrap();
    let (walk_tag, idle_tag, speed_at, dir_at, mode_size) = {
        let mode_shape = db.schema().shape(mode).unwrap();
        let ShapeKind::Union(_, variants) = mode_shape.kind() else {
            panic!("a union");
        };
        let walk = variants.find("Walk").unwrap();
        (
            walk.value() as u8,
            variants.find("Rest").unwrap().value() as u8,
            walk.fields().find("speed").unwrap().offset(),
            walk.fields().find("dir").unwrap().offset(),
            mode_shape.size(),
        )
    };
    let mut mode_default = vec![0; mode_size];
    mode_default[0] = walk_tag;
    mode_default[speed_at..(speed_at + 4)].copy_from_slice(&1f32.to_ne_bytes());
    mode_default[dir_at] = 9;
    let mode_c = db
        .declare_component("game::Mode", &[], mode, Some(&mode_default))
        .unwrap();
    let unit_desc = RelationDesc {
        targets: Arity::Many,
        sources: Arity::Many,
        cycles: xecs::Cycles::Allowed,
        on_target_delete: xecs::OnDelete::Remove,
    };
    let unit_shape = db.schema_mut().shape_of::<()>();
    db.declare_relation("game::Kinded", &[], unit_desc, unit_shape, None)
        .unwrap();
    db.declare_component("game::Changed", &[], u16_, None)
        .unwrap();

    let loaded = db.load(&bytes).unwrap();
    let [a, b, c] = [loaded.ids()[0], loaded.ids()[1], loaded.ids()[2]];

    let mut out = vec![0; unit_default.len()];
    assert!(db.read_component(a, unit_c, &mut out).unwrap());
    let at = |name: &str| {
        let unit_ref = db.schema().shape(unit).unwrap();
        let ShapeKind::Struct(fields) = unit_ref.kind() else {
            panic!("a structure");
        };
        fields.find(name).unwrap().offset()
    };
    assert_eq!(&out[at("health")..(at("health") + 4)], &10f32.to_ne_bytes());
    assert_eq!(&out[at("name")..(at("name") + 3)], b"ada");
    assert_eq!(&out[at("armor")..(at("armor") + 2)], &5u16.to_ne_bytes());

    let mut out = vec![0; mode_default.len()];
    assert!(db.read_component(a, mode_c, &mut out).unwrap());
    assert_eq!(out[0], walk_tag);
    assert_eq!(&out[speed_at..(speed_at + 4)], &2f32.to_ne_bytes());
    assert_eq!(out[dir_at], 9);
    assert!(db.read_component(c, mode_c, &mut out).unwrap());
    assert_eq!(out[0], idle_tag);
    assert!(!db.read_component(b, mode_c, &mut out).unwrap());
    assert!(db.has_component(unit_c, b).unwrap());

    let mut unbound: Vec<_> = loaded
        .unbound()
        .iter()
        .map(|u| (&*u.name, u.kind, u.reason, u.ids.clone()))
        .collect();
    unbound.sort_by_key(|u| u.0);
    let kinded = db.schema().find("game::Kinded").unwrap();
    assert_eq!(
        unbound,
        [
            (
                "game::Changed",
                DefKind::Component,
                UnboundReason::Shape,
                vec![a]
            ),
            (
                "game::Gone",
                DefKind::Component,
                UnboundReason::Missing,
                vec![a]
            ),
            (
                "game::Kinded",
                DefKind::Component,
                UnboundReason::Kind(kinded),
                vec![a]
            ),
            (
                "game::Mode",
                DefKind::Component,
                UnboundReason::Value,
                vec![b]
            ),
        ]
    );

    let gone = loaded
        .unbound()
        .iter()
        .find(|u| &*u.name == "game::Gone")
        .unwrap();
    assert_eq!(gone.values, [3]);
    let saved = loaded.shape(gone.shape).unwrap();
    assert!(matches!(saved.kind(), ShapeKind::Leaf(xecs::Leaf::U8)));

    let run = loaded
        .unbound()
        .iter()
        .find(|u| &*u.name == "game::Mode")
        .unwrap();
    let saved = loaded.shape(run.shape).unwrap();
    let ShapeKind::Union(tag, saved_variants) = saved.kind() else {
        panic!("a union");
    };
    assert_eq!(tag.size(), 1);
    assert_eq!(
        saved_variants
            .by_value(u64::from(run.values[0]))
            .unwrap()
            .name(),
        "Run"
    );
}

#[test]
fn added_fields_need_a_default() {
    let bytes = old_save();
    let mut db = Database::new();
    let s = db.schema_mut();
    let (f32_, u16_) = (s.shape_of::<f32>(), s.shape_of::<u16>());
    let str8 = s.str(8).unwrap();
    let unit = s
        .structure(&[
            FieldDecl::new("hp", f32_),
            FieldDecl::new("name", str8),
            FieldDecl::new("armor", u16_),
        ])
        .unwrap();
    db.declare_component("game::Unit", &[], unit, None).unwrap();

    let loaded = db.load(&bytes).unwrap();
    let unit = loaded
        .unbound()
        .iter()
        .find(|u| &*u.name == "game::Unit")
        .unwrap();
    assert_eq!(unit.reason, UnboundReason::Shape);
    assert_eq!(unit.ids.len(), 2);
}

#[test]
fn edges_the_relation_now_rejects_are_reported() {
    let (db, inserted) = load(
        r#"
        namespace game;

        relation Rel;
        relation Chain;

        a { Rel(b), Rel(c), Chain(b) }
        b { Chain(a) }
        c { }
        "#,
    );
    let bytes = db.save(&db.capture(inserted.ids()).unwrap()).unwrap();

    let (mut other, _) = load(
        r#"
        namespace game;

        relation Rel { targets: one }
        relation Chain { cycles: forbidden }
        "#,
    );
    let loaded = other.load(&bytes).unwrap();
    let [a, b, c] = [loaded.ids()[0], loaded.ids()[1], loaded.ids()[2]];
    let rel = other.schema().find_relation("game::Rel").unwrap();
    let chain = other.schema().find_relation("game::Chain").unwrap();

    let broken: Vec<_> = loaded
        .broken_edges()
        .iter()
        .map(|e| (e.relation, e.source, e.target, e.reason))
        .collect();
    assert_eq!(
        broken,
        [(rel, a, c, Broken::Targets), (chain, b, a, Broken::Cycle),]
    );
    let mut edges = Vec::new();
    assert_eq!(other.read_edges(rel, a, &mut edges).unwrap(), 1);
    assert_eq!(other.sources_in(chain, b).unwrap(), &[a]);
}

#[test]
fn corrupt_bytes_fail_without_creating_anything() {
    let mut db = Database::new();
    let [a, b, _] = world(&mut db);
    let bytes = db.save(&db.capture(&[a, b]).unwrap()).unwrap();

    let mut other = Database::new();
    for len in 0..bytes.len() {
        assert!(
            matches!(other.load(&bytes[..len]), Err(LoadError::Corrupt(_))),
            "{len} bytes"
        );
    }
    assert_eq!(other.live_count(), 0);

    let mut wrong = bytes.clone();
    wrong[4] = 99;
    assert_eq!(other.load(&wrong).unwrap_err(), LoadError::Version(99));
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(matches!(other.load(&longer), Err(LoadError::Corrupt(_))));
    assert_eq!(other.live_count(), 0);
    assert!(other.load(&bytes).is_ok());
}
