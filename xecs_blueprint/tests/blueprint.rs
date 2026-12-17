use xecs_blueprint::{
    Arity, Cycles, DeclKind, Entry, Flat, FlatTemplate, Lit, Member, OnDelete, TypeArg, TypeExpr,
    expand, expand_template, parse,
};

fn flat(src: &str) -> Flat {
    let file = parse(src).unwrap_or_else(|e| panic!("{}", e.render(src)));
    expand(&file).unwrap_or_else(|e| panic!("{}", e.render(src)))
}

/// The file's only template, expanded.
fn template(src: &str) -> FlatTemplate {
    let file = parse(src).unwrap_or_else(|e| panic!("{}", e.render(src)));
    expand_template(&file.templates[0]).unwrap_or_else(|e| panic!("{}", e.render(src)))
}

/// The error of expanding `src`'s entities, then its templates.
fn error(src: &str) -> String {
    let expanded = parse(src).and_then(|f| {
        expand(&f)?;
        f.templates
            .iter()
            .try_for_each(|t| expand_template(t).map(drop))
    });
    match expanded {
        Ok(()) => panic!("expected an error"),
        Err(e) => e.render(src),
    }
}

/// The entity named `name`.
fn named<'f>(flat: &'f Flat, name: &str) -> (u32, &'f [Entry]) {
    let i = flat
        .entities
        .iter()
        .position(|e| e.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("no entity `{name}`"));
    (i as u32, &flat.entities[i].entries)
}

/// `(path, value)` of each value entry.
fn values(entries: &[Entry]) -> Vec<(String, Option<Lit>)> {
    entries
        .iter()
        .filter_map(|e| match e {
            Entry::Value { path, value, .. } => Some((path.to_string(), value.clone())),
            Entry::Edge { .. } | Entry::Spread { .. } => None,
        })
        .collect()
}

/// `(relation, target, payload)` of each edge entry.
fn edges(entries: &[Entry]) -> Vec<(String, Lit, Option<Lit>)> {
    entries
        .iter()
        .filter_map(|e| match e {
            Entry::Edge {
                rel,
                target,
                payload,
                ..
            } => Some((rel.to_string(), target.clone(), payload.clone())),
            Entry::Value { .. } | Entry::Spread { .. } => None,
        })
        .collect()
}

fn ident(name: &str, entity: Option<u32>) -> Lit {
    Lit::Ident {
        name: name.into(),
        entity,
    }
}

#[test]
fn declarations() {
    let file = parse(
        r#"
        namespace game::combat;
        use game::math::Vec3;

        #[alias(game::Hp)]
        pub component Health: f32;
        component Frozen;
        component Name: Str<24>;
        component Target: Opt<Id>;
        component Path: [Vec3; 4];
        component Mood: enum { Calm, Angry { level: u8 } };
        component Velocity: struct { x: f32, y: f32 };

        relation Follows { targets: one, cycles: forbidden };
        relation Commands {
            targets: many,
            sources: one,
            on_target_delete: delete,
            payload: u32,
        }
        relation Near;

        #[rows]
        #[derive(Debug, PartialEq)]
        table Placement { at: Vec3, shelf: u16 }
        table Audited;

        struct Pair { a: u8, b: u8 }
        enum State: u16 { Idle, Walking { speed: f32 } }
        "#,
    )
    .unwrap();

    assert_eq!(file.namespace.unwrap().to_string(), "game::combat");
    assert_eq!(file.uses[0].to_string(), "game::math::Vec3");
    assert_eq!(file.decls.len(), 14);

    let health = &file.decls[0];
    assert!(health.attrs.public);
    assert_eq!(health.attrs.aliases[0].to_string(), "game::Hp");

    assert_eq!(file.decls[1].kind, DeclKind::Component(None));
    let DeclKind::Component(Some(TypeExpr::Path(path, args))) = &file.decls[2].kind else {
        panic!()
    };
    assert_eq!(path.to_string(), "Str");
    assert_eq!(args, &[TypeArg::Int(24)]);
    let DeclKind::Component(Some(TypeExpr::Path(_, args))) = &file.decls[3].kind else {
        panic!()
    };
    assert!(matches!(&args[0], TypeArg::Type(TypeExpr::Path(p, _)) if p.to_string() == "Id"));
    assert!(matches!(
        &file.decls[4].kind,
        DeclKind::Component(Some(TypeExpr::Array(_, 4)))
    ));
    let DeclKind::Component(Some(TypeExpr::Enum(None, variants))) = &file.decls[5].kind else {
        panic!()
    };
    assert_eq!(variants[1].fields[0].name.name.as_ref(), "level");

    let DeclKind::Relation(follows) = &file.decls[7].kind else {
        panic!()
    };
    assert_eq!(
        (follows.targets, follows.sources, follows.cycles),
        (Arity::One, Arity::Many, Cycles::Forbidden)
    );
    let DeclKind::Relation(commands) = &file.decls[8].kind else {
        panic!()
    };
    assert_eq!(commands.sources, Arity::One);
    assert_eq!(commands.on_target_delete, OnDelete::Delete);
    assert!(commands.payload.is_some());
    let DeclKind::Relation(near) = &file.decls[9].kind else {
        panic!()
    };
    assert_eq!(near.payload, None);

    let placement = &file.decls[10];
    assert!(placement.attrs.rows);
    assert_eq!(placement.attrs.derives.len(), 2);
    assert_eq!(file.decls[11].kind, DeclKind::Table(Vec::new()));
    let DeclKind::Enum(Some(tag), _) = &file.decls[13].kind else {
        panic!()
    };
    assert_eq!(tag.name.as_ref(), "u16");
}

#[test]
fn declaration_errors() {
    assert_eq!(
        error("relation R { targets: one, targets: many }"),
        "1:28: `targets` is given twice"
    );
    assert_eq!(
        error("relation R { kind: one }"),
        "1:14: expected `targets`, `sources`, `cycles`, `on_target_delete`, or `payload`"
    );
    assert_eq!(
        error("#[rows] component C;"),
        "1:19: `#[rows]` applies to tables"
    );
    assert_eq!(
        error("#[alias(a::B)] struct S { a: u8 }"),
        "1:23: a struct takes no alias"
    );
    assert_eq!(
        error("component C;\nnamespace a;"),
        "2:1: a file has one namespace, declared first"
    );
    assert_eq!(
        error("component C: Str<24"),
        "1:20: expected `>`, found the end"
    );
}

#[test]
fn entities_nest_and_separate() {
    let f = flat(
        r#"
        chief {
            Health: 100.0,
            Frozen,
            guard { Health: 5.0 }
            { Health: 1.0 }
            Frozen { Health: 2.0 }
        }
        { Name: "anon" }
        "#,
    );

    assert_eq!(f.entities.len(), 5);
    let (_, chief) = named(&f, "chief");
    assert_eq!(
        values(chief),
        [
            ("Health".into(), Some(Lit::Float(100.0))),
            ("Frozen".into(), None),
        ]
    );
    let (_, frozen) = named(&f, "Frozen");
    assert_eq!(values(frozen), [("Health".into(), Some(Lit::Float(2.0)))]);
    assert_eq!(f.entities[2].name, None);
    assert_eq!(
        values(&f.entities[4].entries),
        [("Name".into(), Some(Lit::Str("anon".into())))]
    );
}

#[test]
fn separators_are_required_between_entries() {
    assert_eq!(
        error("e { Frozen Health: 1.0 }"),
        "1:12: expected `,`, found `Health`"
    );
    assert_eq!(
        error("e { a::b { } }"),
        "1:5: an entity's name is one identifier"
    );
    assert_eq!(
        error("Health: 1.0"),
        "1:1: expected an entity or `for`, found `Health`"
    );
}

#[test]
fn values_and_expressions() {
    let f = flat(
        r#"
        e {
            A: 1 + 2 * 3,
            B: (1 + 2) * 3,
            C: 7 / 2,
            D: 7.0 / 2,
            E: -(4 % 3),
            F: true,
            G: "tab\there \u{263A} \"q\"",
            H: { x: 1.5, y: [1, 2, 3] },
            I: Walking { speed: 2.0 },
            J: Idle,
            K: 1_000_000,
            L: 2.5e2,
            M: Some(3),
        }
        "#,
    );
    let (_, e) = named(&f, "e");
    let v: Vec<_> = values(e).into_iter().map(|(_, v)| v.unwrap()).collect();
    assert_eq!(v[0], Lit::Int(7));
    assert_eq!(v[1], Lit::Int(9));
    assert_eq!(v[2], Lit::Int(3));
    assert_eq!(v[3], Lit::Float(3.5));
    assert_eq!(v[4], Lit::Int(-1));
    assert_eq!(v[5], Lit::Bool(true));
    assert_eq!(v[6], Lit::Str("tab\there \u{263A} \"q\"".into()));
    assert_eq!(
        v[7],
        Lit::Struct(vec![
            ("x".into(), Lit::Float(1.5)),
            (
                "y".into(),
                Lit::Array(vec![Lit::Int(1), Lit::Int(2), Lit::Int(3)])
            ),
        ])
    );
    assert_eq!(
        v[8],
        Lit::Variant("Walking".into(), vec![("speed".into(), Lit::Float(2.0))])
    );
    assert_eq!(v[9], ident("Idle", None));
    assert_eq!(v[10], Lit::Int(1_000_000));
    assert_eq!(v[11], Lit::Float(250.0));
    assert_eq!(
        v[12],
        Lit::Variant("Some".into(), vec![("0".into(), Lit::Int(3))])
    );
}

#[test]
fn value_errors() {
    assert_eq!(error("e { A: 1 / 0 }"), "1:8: division by zero");
    assert_eq!(error("e { A: 1 + true }"), "1:8: arithmetic takes numbers");
    assert_eq!(error("e { A: \"a\\0\" }"), "1:10: unknown escape");
    assert_eq!(error("e { A: \"\\u{0}\" }"), "1:9: strings cannot hold NUL");
    assert_eq!(error("e { A: { x: 1, x: 2 } }"), "1:16: `x` is given twice");
    assert_eq!(error("e { A: 3u8 }"), "1:8: numbers take no suffix");
    assert_eq!(error("_ { }"), "1:1: `_` is not a name");
}

#[test]
fn loops_and_indexed_names() {
    let f = flat(
        r#"
        for i in 0..3 {
            goblin[i] { Health: 100.0 - i * 10, Next: goblin[(i + 1) % 3] }
        }
        chief {
            for i in 1..3 {
                Commands(goblin[i]): i * 5,
            }
        }
        "#,
    );

    let goblins: Vec<u32> = (0..3)
        .map(|i| named(&f, &format!("goblin[{i}]")).0)
        .collect();
    let (_, g1) = named(&f, "goblin[1]");
    assert_eq!(
        values(g1),
        [
            ("Health".into(), Some(Lit::Float(90.0))),
            ("Next".into(), Some(Lit::Entity(goblins[2]))),
        ]
    );
    let (_, g2) = named(&f, "goblin[2]");
    assert_eq!(values(g2)[1].1, Some(Lit::Entity(goblins[0])));

    let (_, chief) = named(&f, "chief");
    assert_eq!(
        edges(chief),
        [
            (
                "Commands".into(),
                Lit::Entity(goblins[1]),
                Some(Lit::Int(5))
            ),
            (
                "Commands".into(),
                Lit::Entity(goblins[2]),
                Some(Lit::Int(10))
            ),
        ]
    );
}

#[test]
fn references_point_forward_and_resolve_by_name() {
    let f = flat(
        r#"
        a { Follows(b), Target: b }
        b { State: a }
        "#,
    );
    let (a, entries_a) = named(&f, "a");
    let (b, entries_b) = named(&f, "b");
    assert_eq!(
        edges(entries_a),
        [("Follows".into(), ident("b", Some(b)), None)]
    );
    assert_eq!(values(entries_a)[0].1, Some(ident("b", Some(b))));
    assert_eq!(values(entries_b)[0].1, Some(ident("a", Some(a))));
}

#[test]
fn reference_errors() {
    assert_eq!(error("a { T: b[1] }"), "1:8: no entity `b[1]`");
    assert_eq!(error("a { }\na { }"), "2:1: `a` is declared twice");
    assert_eq!(
        error("a { P: super }"),
        "1:8: `super` is used outside a nested entity"
    );
    assert_eq!(
        error("for i in 0..2 { a { } }"),
        "1:17: `a` is declared twice"
    );
}

#[test]
fn scopes_relate_each_entity_inside() {
    let f = flat(
        r#"
        window {
            ChildOf <- {
                title { Text: 1 }
                row {
                    ChildOf <- {
                        ok { }
                        cancel { }
                    }
                }
            }
        }
        chief {
            Commands: 5 -> {
                for i in 0..2 { goblin[i] { } }
            }
        }
        "#,
    );

    let (window, _) = named(&f, "window");
    let (row, _) = named(&f, "row");
    for (name, parent) in [
        ("title", window),
        ("row", window),
        ("ok", row),
        ("cancel", row),
    ] {
        let (_, entries) = named(&f, name);
        assert_eq!(
            edges(entries),
            [("ChildOf".into(), Lit::Entity(parent), None)],
            "{name}"
        );
    }

    let (_, chief) = named(&f, "chief");
    let g: Vec<u32> = (0..2)
        .map(|i| named(&f, &format!("goblin[{i}]")).0)
        .collect();
    assert_eq!(
        edges(chief),
        [
            ("Commands".into(), Lit::Entity(g[0]), Some(Lit::Int(5))),
            ("Commands".into(), Lit::Entity(g[1]), Some(Lit::Int(5))),
        ]
    );
}

#[test]
fn scopes_hold_only_entities() {
    assert_eq!(
        error("e { ChildOf <- { Health: 1 } }"),
        "1:18: expected an entity or `for`, found `Health`"
    );
}

#[test]
fn super_is_the_enclosing_entity() {
    let f = flat(
        r#"
        root {
            child { Owner(super), leaf { Owner(super) } }
        }
        "#,
    );
    let (root, _) = named(&f, "root");
    let (child, entries) = named(&f, "child");
    assert_eq!(edges(entries), [("Owner".into(), Lit::Entity(root), None)]);
    let (_, leaf) = named(&f, "leaf");
    assert_eq!(edges(leaf), [("Owner".into(), Lit::Entity(child), None)]);
}

#[test]
fn templates_expand_on_their_own() {
    let t = template(
        r#"
        template enemy($target: Id, $hp: f32 = 100.0) {
            Health: $hp,
            Follows($target),
            weapon { Damage: 10.0, Owner(super) }
            Wields(weapon),
        }
        "#,
    );
    assert_eq!(t.defaults, [None, Some(Lit::Float(100.0))]);

    let root = &t.flat.entities[0];
    assert_eq!(root.name, None);
    assert_eq!(
        values(&root.entries),
        [("Health".into(), Some(Lit::Param(1)))]
    );
    assert_eq!(
        edges(&root.entries),
        [
            ("Follows".into(), Lit::Param(0), None),
            ("Wields".into(), ident("weapon", Some(1)), None),
        ]
    );
    let (weapon, entries) = named(&t.flat, "weapon");
    assert_eq!(weapon, 1);
    assert_eq!(edges(entries), [("Owner".into(), Lit::Entity(0), None)]);
}

#[test]
fn spreads_stay_entries() {
    let f = flat(
        r#"
        player { }
        grunt { ..enemy(player), Health: 50.0 }
        "#,
    );
    let (player, _) = named(&f, "player");
    let (_, g) = named(&f, "grunt");
    let Entry::Spread { template, args, .. } = &g[0] else {
        panic!("expected a spread");
    };
    assert_eq!(template.to_string(), "enemy");
    assert_eq!(args, &[ident("player", Some(player))]);
    assert_eq!(values(g), [("Health".into(), Some(Lit::Float(50.0)))]);
}

#[test]
fn template_names_do_not_see_the_file() {
    let t = template("template t() { Target: outside }\noutside { }");
    assert_eq!(
        values(&t.flat.entities[0].entries)[0].1,
        Some(ident("outside", None))
    );
}

#[test]
fn template_errors() {
    assert_eq!(error("template t() { A: $b }"), "1:20: no parameter `$b`");
    assert_eq!(
        error("template t($a: f32) { A: $a * 2 }"),
        "1:27: `$a` stands for a whole value; it cannot be computed with"
    );
    assert_eq!(
        error("template t($n: u8) { for i in 0..$n { x[i] { } } }"),
        "1:35: `$n` stands for a whole value; it cannot be computed with"
    );
    assert_eq!(
        error("template t($a: u8, $b: u8 = $a) { }"),
        "1:30: no parameter `$a`"
    );
    assert_eq!(
        error("template t() { Owner(super) }"),
        "1:22: `super` is used outside a nested entity"
    );
    assert_eq!(error("e { A: $a }"), "1:9: no parameter `$a`");
}

#[test]
fn members_keep_their_order() {
    let file = parse("e { A: 1, B(x), C -> { }, ..t(), for i in 0..1 { } }\nx { }").unwrap();
    let Member::Entity(e) = &file.members[0] else {
        panic!()
    };
    assert!(matches!(e.body[0], Member::Value { .. }));
    assert!(matches!(e.body[1], Member::Edge { .. }));
    assert!(matches!(e.body[2], Member::Scope { .. }));
    assert!(matches!(e.body[3], Member::Spread { .. }));
    assert!(matches!(e.body[4], Member::For(_)));
}

#[test]
fn comments_are_skipped() {
    let f = flat("// line\ne { /* block */ A: 1, // trailing\n B: 2 }\n/* end */");
    assert_eq!(values(&f.entities[0].entries).len(), 2);
    assert_eq!(error("e { } /* open"), "1:7: unterminated comment");
}

#[test]
fn parentheses_are_optional_without_arguments() {
    let f = flat(
        r#"
        template frozen { Frozen }
        template unit($hp: f32 = 10.0) { Health: $hp }
        a { ..frozen, ..unit }
        b { ..frozen(), ..unit() }
        "#,
    );
    let spreads = |entries: &[Entry]| -> Vec<(String, usize)> {
        entries
            .iter()
            .map(|e| match e {
                Entry::Spread { template, args, .. } => (template.to_string(), args.len()),
                _ => panic!("expected a spread"),
            })
            .collect()
    };
    let (_, a) = named(&f, "a");
    let (_, b) = named(&f, "b");
    assert_eq!(spreads(a), spreads(b));
    assert_eq!(spreads(a), [("frozen".into(), 0), ("unit".into(), 0)]);
}
