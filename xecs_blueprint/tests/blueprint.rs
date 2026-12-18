use std::fmt::Write;

use xecs_blueprint::{
    Entry, Piece, Program, Source, Type, TypeArg, TypeId, Unit, Value, ValueId, compile,
};

fn src<'a>(text: &'a str) -> Source<'a> {
    Source {
        name: "main.bp",
        module: "",
        text,
    }
}

fn ok(text: &str) -> Program {
    match compile(src(text), &[]) {
        Ok(program) => program,
        Err(e) => panic!("{}", e.render(&[src(text)])),
    }
}

fn err(text: &str) -> String {
    match compile(src(text), &[]) {
        Ok(_) => panic!("compiled, expected an error"),
        Err(e) => e.render(&[src(text)]),
    }
}

fn value(p: &Program, v: ValueId) -> String {
    let join = |items: &[ValueId]| {
        items
            .iter()
            .map(|&i| value(p, i))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let fields = |fields: &[(xecs_blueprint::Symbol, ValueId)]| {
        fields
            .iter()
            .map(|&(n, v)| format!("{}: {}", p.name(n), value(p, v)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match p.value(v) {
        Value::Int(s) | Value::Float(s) => p.str(s).to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Str(s) => format!("{:?}", p.str(s)),
        Value::Struct(s) => format!("{{{}}}", fields(p.fields(s))),
        Value::Array(s) => format!("[{}]", join(p.items(s))),
        Value::Path(path) => p.path_text(path),
        Value::Tuple(path, s) => format!("{}({})", p.path_text(path), join(p.items(s))),
        Value::Named(path, s) => format!("{}{{{}}}", p.path_text(path), fields(p.fields(s))),
        Value::Record(r) => format!("#{r}"),
        Value::Param(i) => format!("${i}"),
        Value::Neg(a) => format!("-({})", value(p, a)),
        Value::Bin(op, a, b) => format!("({} {op:?} {})", value(p, a), value(p, b)),
        Value::Cast(a, ty) => format!("({} as {})", value(p, a), ty.name()),
        Value::Format(s) => {
            let mut out = String::from("f\"");
            for piece in p.pieces(s) {
                match *piece {
                    Piece::Text(t) => out.push_str(p.str(t)),
                    Piece::Hole { value: v, spec } => {
                        write!(out, "{{{}:{}}}", value(p, v), p.str(spec)).unwrap()
                    }
                }
            }
            out.push('"');
            out
        }
    }
}

fn ty(p: &Program, t: TypeId) -> String {
    match p.ty(t) {
        Type::Path(path, args) => {
            let args: Vec<String> = p
                .type_args(args)
                .iter()
                .map(|a| match *a {
                    TypeArg::Type(t) => ty(p, t),
                    TypeArg::Int(n) => n.to_string(),
                })
                .collect();
            if args.is_empty() {
                p.path_text(path)
            } else {
                format!("{}<{}>", p.path_text(path), args.join(", "))
            }
        }
        Type::Array(t, n) => format!("[{}; {n}]", ty(p, t)),
        Type::Tuple(list) => {
            let list: Vec<String> = p.type_list(list).iter().map(|&t| ty(p, t)).collect();
            format!("({})", list.join(", "))
        }
    }
}

/// One line per record: `#id name ^parent: entries`.
fn dump_unit(p: &Program, unit: &Unit) -> String {
    let mut out = String::new();
    for (id, record) in unit.records.iter().enumerate() {
        write!(out, "#{id}").unwrap();
        if let Some(name) = record.name {
            write!(out, " {}", p.name(name.symbol)).unwrap();
            if let Some(i) = name.index {
                write!(out, "[{i}]").unwrap();
            }
        }
        if let Some(parent) = record.parent {
            write!(out, " ^{parent}").unwrap();
        }
        out.push(':');
        for entry in unit.entries(id as u32) {
            match *entry {
                Entry::Set { path, value: v, .. } => {
                    write!(out, " {}", p.path_text(path)).unwrap();
                    if let Some(v) = v {
                        write!(out, "={}", value(p, v)).unwrap();
                    }
                }
                Entry::Edge {
                    rel,
                    target,
                    payload,
                    ..
                } => {
                    write!(out, " {}({})", p.path_text(rel), value(p, target)).unwrap();
                    if let Some(v) = payload {
                        write!(out, "={}", value(p, v)).unwrap();
                    }
                }
            }
            out.push(';');
        }
        out.push('\n');
    }
    out
}

fn dump(text: &str) -> String {
    let p = ok(text);
    dump_unit(&p, &p.main)
}

fn lines(expected: &str) -> String {
    expected
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| format!("{l}\n"))
        .collect()
}

#[test]
fn records_and_entries() {
    let out = dump(
        "
        player {
            Position: Vec2(1.0, 2.0),
            Health: 100,
            Player,
            Name: \"Ada\",
        }
        { Marker }
        ",
    );
    assert_eq!(
        out,
        lines(
            "
            #0 player: Position=Vec2(1.0, 2.0); Health=100; Player; Name=\"Ada\";
            #1: Marker;
            "
        )
    );
}

#[test]
fn value_forms() {
    let out = dump(
        r##"
        a {
            S: { x: 1, y: -2.5e3 },
            N: Color { r: 0xFFu8, g: 0b1010, b: 1_000 },
            A: [1, 2, [3, 4]],
            P: Mode::Fast,
            B: true,
            C: false,
            R: r#"raw "x""#,
            E: "line\n\t\"q\" \u{1F600} \x41",
            Arith: (1 + 2) * 3 - 4 / 2 % 5,
            Cast: 3 as f32 * 2.0,
            Neg: -(1.5),
            Long: crate::geo::Vec3 { x: 0.0, y: 0.0, z: 0.0 },
        }
        "##,
    );
    assert_eq!(
        out,
        lines(
            r#"
            #0 a: S={x: 1, y: -(2.5e3)}; N=Color{r: 0xFFu8, g: 0b1010, b: 1_000}; A=[1, 2, [3, 4]]; P=Mode::Fast; B=true; C=false; R="raw \"x\""; E="line\n\t\"q\" 😀 A"; Arith=(((1 Add 2) Mul 3) Sub ((4 Div 2) Rem 5)); Cast=((3 as f32) Mul 2.0); Neg=-(1.5); Long=crate::geo::Vec3{x: 0.0, y: 0.0, z: 0.0};
            "#
        )
    );
}

#[test]
fn comments_and_trailing_commas() {
    let out = dump(
        "
        // a line comment
        a { /* block /* nested */ */ Tag, }
        b {
            Tag
        }
        ",
    );
    assert_eq!(out, lines("#0 a: Tag;\n#1 b: Tag;"));
}

#[test]
fn nested_records_and_super() {
    let out = dump(
        "
        ship {
            Hull: 10,
            turret {
                Mount(super),
                barrel { Mount(super), Of(ship) }
            }
        }
        ",
    );
    assert_eq!(
        out,
        lines(
            "
            #0 ship: Hull=10;
            #1 turret ^0: Mount(#0);
            #2 barrel ^1: Mount(#1); Of(#0);
            "
        )
    );
}

#[test]
fn forward_references() {
    let out = dump(
        "
        a { Likes(b) }
        b { Likes(a) }
        ",
    );
    assert_eq!(out, lines("#0 a: Likes(#1);\n#1 b: Likes(#0);"));
}

#[test]
fn loops_and_indexed_names() {
    let out = dump(
        "
        for i in 0..3 {
            node[i] {
                Index: i,
                Scaled: i * 2 + 1,
            }
        }
        for i in 1..3 {
            link[i] { Next(node[i - 1]) }
        }
        ",
    );
    assert_eq!(
        out,
        lines(
            "
            #0 node[0]: Index=0; Scaled=((0 Mul 2) Add 1);
            #1 node[1]: Index=1; Scaled=((1 Mul 2) Add 1);
            #2 node[2]: Index=2; Scaled=((2 Mul 2) Add 1);
            #3 link[1]: Next(#0);
            #4 link[2]: Next(#1);
            "
        )
    );
}

#[test]
fn sparse_and_mixed_indices() {
    let out = dump(
        "
        n[5] { }
        n[3] { }
        n[1000] { }
        n[-7] { }
        n { }
        refs {
            A(n[5]), B(n[3]), C(n[1000]), D(n[-7]), E(n),
        }
        ",
    );
    assert_eq!(
        out,
        lines(
            "
            #0 n[5]:
            #1 n[3]:
            #2 n[1000]:
            #3 n[-7]:
            #4 n:
            #5 refs: A(#0); B(#1); C(#2); D(#3); E(#4);
            "
        )
    );
    assert_eq!(
        err("n[1000] { } n[1000] { }"),
        "main.bp:1:13: `n[1000]` is declared twice"
    );
    assert_eq!(
        err("n[2] { } x { A(n[200]) }"),
        "main.bp:1:16: no record `n[200]`"
    );
    assert_eq!(err("n { } n { }"), "main.bp:1:7: `n` is declared twice");
}

#[test]
fn loops_in_bodies_and_negative_variables() {
    let out = dump(
        "
        root {
            for i in -1..1 {
                child[i] { Off: i }
            }
        }
        ",
    );
    assert_eq!(
        out,
        lines(
            "
            #0 root:
            #1 child[-1] ^0: Off=-(1);
            #2 child[0] ^0: Off=0;
            "
        )
    );
}

#[test]
fn loop_bounds_fold() {
    let out = dump("for i in 2 * 2 - 3..(10 / 3) as u8 { x[i] {} }");
    assert_eq!(out, lines("#0 x[1]:\n#1 x[2]:"));
    let out = dump("for i in 0..(300 as u8) { }");
    assert_eq!(out, "");
    assert_eq!(
        err("for i in 0..2.0 { }"),
        "main.bp:1:13: expected an integer, found a float"
    );
    assert_eq!(
        err("for i in 0..(170141183460469231731687303715884105727 + 1) { }"),
        "main.bp:1:14: the integer overflows"
    );
    assert_eq!(
        err("for i in 0..1 / 0 { }"),
        "main.bp:1:13: division by zero"
    );
    assert_eq!(
        err("for i in 3..1 { }"),
        "main.bp:1:1: the loop's range 3..1 runs backwards"
    );
    assert_eq!(
        err("for i in 0..300u8 { }"),
        "main.bp:1:13: `300u8` is out of range for `u8`"
    );
    assert_eq!(
        err("for i in 0..(Size { n: 1 }) { }"),
        "main.bp:1:14: expected an integer: a literal, a loop variable, or arithmetic on them",
        "a struct in parentheses parses, and is refused by folding"
    );
    assert_eq!(
        err("for i in 0..n { }"),
        "main.bp:1:13: expected an integer: a literal, a loop variable, or arithmetic on them"
    );
}

#[test]
fn scopes_out_and_in() {
    let out = dump(
        "
        inventory {
            Contains -> {
                sword { Item }
                shield { Item }
            }
        }
        parent {
            ChildOf <- {
                for i in 0..2 { kid[i] { } }
            }
        }
        ",
    );
    assert_eq!(
        out,
        lines(
            "
            #0 inventory: Contains(#1); Contains(#2);
            #1 sword ^0: Item;
            #2 shield ^0: Item;
            #3 parent:
            #4 kid[0] ^3: ChildOf(#3);
            #5 kid[1] ^3: ChildOf(#3);
            "
        )
    );
}

#[test]
fn scope_payloads() {
    let out = dump(
        "
        a {
            Owes: 5 -> { b { } }
            Slot: 1 <- { c { } }
        }
        ",
    );
    assert_eq!(
        out,
        lines(
            "
            #0 a: Owes(#1)=5;
            #1 b ^0:
            #2 c ^0: Slot(#0)=1;
            "
        )
    );
}

#[test]
fn edge_payloads_and_overrides() {
    let out = dump(
        "
        a {
            Health: 1,
            Likes(b): 3,
            Health: 2,
            Likes(b): 4,
            Likes(a),
        }
        b { }
        ",
    );
    assert_eq!(out, lines("#0 a: Health=2; Likes(#1)=4; Likes(#0);\n#1 b:"));
}

#[test]
fn removals() {
    let out = dump(
        "
        a {
            Health: 1,
            Tag,
            Likes(b),
            Likes(c),
            !Tag,
            !Likes(b),
        }
        b { Likes(a), Likes(c), !Likes }
        c { }
        ",
    );
    assert_eq!(out, lines("#0 a: Health=1; Likes(#2);\n#1 b:\n#2 c:"));
    assert_eq!(
        err("a { !Tag }"),
        "main.bp:1:5: `Tag` has no value or edges here to remove"
    );
    assert_eq!(
        err("a { Likes(b), !Likes(a) } b { }"),
        "main.bp:1:15: there is no edge `Likes(a)` here to remove"
    );
}

#[test]
fn super_errors() {
    assert_eq!(
        err("a { Of(super) }"),
        "main.bp:1:8: `super` is used outside a nested record"
    );
    assert_eq!(
        err("template t { Of(super) }"),
        "main.bp:1:17: `super` is used at a template's root"
    );
}

#[test]
fn reference_errors() {
    assert_eq!(err("a { Of(b[1]) }"), "main.bp:1:8: no record `b[1]`");
    assert_eq!(
        err("a { Of(Thing) }"),
        "main.bp:1:8: an edge's target is a record or a parameter"
    );
    assert_eq!(err("a { } a { }"), "main.bp:1:7: `a` is declared twice");
    assert_eq!(
        err("for i in 0..2 { a[0] { } }"),
        "main.bp:1:17: `a[0]` is declared twice"
    );
}

#[test]
fn syntax_errors() {
    assert_eq!(
        err("a { X: 1 Y }"),
        "main.bp:1:10: expected `,` or `}`, found `Y`"
    );
    assert_eq!(err("a { X: }"), "main.bp:1:8: expected a value, found `}`");
    assert_eq!(
        err("a { X: 'c' }"),
        "main.bp:1:8: character literals are not supported; use a string"
    );
    assert_eq!(err("a { X: \"\\q\" }"), "main.bp:1:9: unknown escape `\\q`");
    assert_eq!(
        dump("a { X: \"one \\\r\n    two\", Y: \"three \\\n  four\" }"),
        lines("#0 a: X=\"one two\"; Y=\"three four\";")
    );
    assert_eq!(
        err("42"),
        "main.bp:1:1: expected a record, `for`, `template`, or `use`, found `42`"
    );
    assert_eq!(
        err("a { X: Y(super::) }"),
        "main.bp:1:17: expected a name, found `)`"
    );
}

#[test]
fn super_paths_are_paths() {
    let out = dump("a { X: super::Mode::A, super::Tag }");
    assert_eq!(out, lines("#0 a: X=super::Mode::A; super::Tag;"));
}

#[test]
fn arithmetic_operands() {
    assert_eq!(
        err("template t($n: u32) { X: $n + 1 }"),
        "main.bp:1:26: parameters are used whole and take no part in arithmetic"
    );
    assert_eq!(
        err("a { X: Mode::A * 2 }"),
        "main.bp:1:8: only numbers and loop variables take part in arithmetic"
    );
    assert_eq!(
        err("a { X: 1 as Foo }"),
        "main.bp:1:8: `as` takes a primitive numeric type"
    );
}

#[test]
fn templates_lower_on_their_own() {
    let p = ok("
        template goblin($hp: u32 = 10, $target: Entity, $pos: geo::Vec<f32, 2>) {
            Health: $hp,
            Hunts($target),
            Position: $pos,
            weapon { Held(super), Damage: [1, 2] }
        }
        template marker { Tag }
        ");
    assert_eq!(p.main.records.len(), 0);
    let t = p.template("goblin").unwrap();
    assert_eq!(t.params.len(), 3);
    assert_eq!(p.name(t.params[0].name), "hp");
    assert_eq!(ty(&p, t.params[0].ty), "u32");
    assert_eq!(value(&p, t.params[0].default.unwrap()), "10");
    assert_eq!(t.params[1].default, None);
    assert_eq!(ty(&p, t.params[2].ty), "geo::Vec<f32, 2>");
    assert_eq!(
        dump_unit(&p, &t.unit),
        lines(
            "
            #0: Health=$0; Position=$2; Hunts($1);
            #1 weapon ^0: Damage=[1, 2]; Held(#0);
            "
        )
    );
    let m = p.template("marker").unwrap();
    assert!(m.params.is_empty());
    assert_eq!(dump_unit(&p, &m.unit), "#0: Tag;\n");
}

#[test]
fn template_types() {
    let p = ok("template t($a: [u8; 4], $b: (f32, Vec<u8>), $c: ()) { }");
    let t = p.template("t").unwrap();
    let tys: Vec<String> = t.params.iter().map(|pa| ty(&p, pa.ty)).collect();
    assert_eq!(tys, ["[u8; 4]", "(f32, Vec<u8>)", "()"]);
}

#[test]
fn spreads() {
    let out = dump(
        "
        template base { Alive, Health: 1 }
        template goblin($hp: u32, $boss: Entity) {
            ..base,
            Health: $hp,
            Serves($boss),
            club { Held(super) }
        }
        king { }
        g { ..goblin(5, king), Health: 7 }
        ",
    );
    assert_eq!(
        out,
        lines(
            "
            #0 king:
            #1 g: Alive; Health=7; Serves(#0);
            #2 club ^1: Held(#1);
            "
        )
    );
}

#[test]
fn spread_names_are_scoped() {
    let out = dump(
        "
        template pair {
            left { Next(right) }
            right { Next(left) }
        }
        a { ..pair }
        b { ..pair }
        left { }
        ",
    );
    assert_eq!(
        out,
        lines(
            "
            #0 a:
            #1 left ^0: Next(#2);
            #2 right ^0: Next(#1);
            #3 b:
            #4 left ^3: Next(#5);
            #5 right ^3: Next(#4);
            #6 left:
            "
        )
    );
}

#[test]
fn spread_overrides_and_removals() {
    let out = dump(
        "
        template t($x: Entity) { A: 1, B, Likes($x) }
        x { }
        y { ..t(x), !B, A: 2, !Likes(x) }
        ",
    );
    assert_eq!(out, lines("#0 x:\n#1 y: A=2;"));
}

#[test]
fn template_param_edges_and_records_as_args() {
    let out = dump(
        "
        template follow($who: Entity) { Follows($who), Leader: $who }
        boss { }
        a { ..follow(boss) }
        b { ..follow(who: a) }
        ",
    );
    assert_eq!(
        out,
        lines(
            "
            #0 boss:
            #1 a: Leader=#0; Follows(#0);
            #2 b: Leader=#1; Follows(#1);
            "
        )
    );
}

#[test]
fn spreads_inside_loops_and_templates() {
    let out = dump(
        "
        template cell($i: i32) { Index: $i }
        template row { for i in 0..2 { c[i] { ..cell(i) } } }
        grid { ..row }
        ",
    );
    assert_eq!(
        out,
        lines(
            "
            #0 grid:
            #1 c[0] ^0: Index=0;
            #2 c[1] ^0: Index=1;
            "
        )
    );
}

#[test]
fn argument_rules() {
    let t = "template t($a: u32, $b: u32 = 2, $c: u32 = 3) { A: $a, B: $b, C: $c }\n";
    let with = |body: &str| format!("{t}x {{ {body} }}");

    assert_eq!(dump(&with("..t(1)")), lines("#0 x: A=1; B=2; C=3;"));
    assert_eq!(dump(&with("..t(1, 5)")), lines("#0 x: A=1; B=5; C=3;"));
    assert_eq!(
        dump(&with("..t(c: 9, a: 1)")),
        lines("#0 x: A=1; B=2; C=9;")
    );
    assert_eq!(dump(&with("..t(1, c: 9)")), lines("#0 x: A=1; B=2; C=9;"));
    assert_eq!(
        err(&with("..t(a: 1, 2)")),
        "main.bp:2:15: a positional argument cannot follow a named one"
    );
    assert_eq!(
        err(&with("..t(1, a: 2)")),
        "main.bp:2:12: `a` is given twice"
    );
    assert_eq!(
        err(&with("..t(1, 2, 3, 4)")),
        "main.bp:2:18: template `t` takes 3 arguments"
    );
    assert_eq!(
        err(&with("..t(d: 1)")),
        "main.bp:2:9: template `t` has no parameter `d`"
    );
    assert_eq!(err(&with("..t()")), "main.bp:2:5: template `t` needs `a`");
    assert_eq!(err(&with("..t")), "main.bp:2:5: template `t` needs `a`");
    assert_eq!(
        err("template u($a: u8, $b: u8) { }\nx { ..u(b: 1) }\ny { }"),
        "main.bp:2:5: template `u` needs `a`"
    );
    assert_eq!(
        err("template u($a: u8, $b: u8) { }\nx { ..u }"),
        "main.bp:2:5: template `u` needs `a`, `b`"
    );
}

#[test]
fn optional_parentheses() {
    let out = dump(
        "
        template d($a: u8 = 1, $b: u8 = 2) { A: $a, B: $b }
        template e { E }
        template f() { F }
        x { ..d, ..e, ..f, ..e(), ..f() }
        ",
    );
    assert_eq!(out, lines("#0 x: A=1; B=2; E; F;"));
}

#[test]
fn template_errors() {
    assert_eq!(err("x { ..nope }"), "main.bp:1:5: no template `nope`");
    assert_eq!(
        err("template t { ..t } x { ..t }"),
        "main.bp:1:14: template `t` spreads itself"
    );
    assert_eq!(
        err("template a { ..b } template b { ..a } x { }"),
        "main.bp:1:33: template `a` spreads itself"
    );
    assert_eq!(
        err("template t { } template t { }"),
        "main.bp:1:16: template `t` is declared twice"
    );
    assert_eq!(
        err("template t($a: u8, $a: u8) { }"),
        "main.bp:1:20: parameter `$a` is declared twice"
    );
    assert_eq!(
        err("template t($a: u8 = $b) { }"),
        "main.bp:1:21: a default cannot use parameters"
    );
    assert_eq!(
        err("template t { X: $p }"),
        "main.bp:1:17: no parameter `$p`"
    );
}

#[test]
fn extra_sources_and_modules() {
    let main = src("
        use monsters::goblin;
        use items::*;
        a { ..goblin, ..sword, ..monsters::orc(2), ..monsters::boss::king }
        ");
    let monsters = Source {
        name: "monsters.bp",
        module: "monsters",
        text: "
            template goblin { Goblin, ..self::boss::minion }
            template orc($n: u8) { Orc: $n, ..helper }
            template helper { Helper }
            ignored { Never }
        ",
    };
    let boss = Source {
        name: "boss.bp",
        module: "monsters::boss",
        text: "template king { King }\ntemplate minion { Minion }",
    };
    let items = Source {
        name: "items.bp",
        module: "items",
        text: "template sword { Sword }",
    };
    let p = compile(main, &[monsters, boss, items]).unwrap();
    assert_eq!(
        dump_unit(&p, &p.main),
        lines("#0 a: Goblin; Minion; Sword; Orc=2; Helper; King;")
    );
    assert!(
        p.templates.is_empty(),
        "only the main source's templates are kept"
    );
    assert_eq!(p.uses.len(), 2);
    assert!(!p.uses[0].glob);
    assert_eq!(p.path_text(p.uses[0].path), "monsters::goblin");
    assert!(p.uses[1].glob);
    assert_eq!(p.path_text(p.uses[1].path), "items");
}

#[test]
fn extra_source_errors_render_with_their_name() {
    let main = src("use lib::*;\na { ..broken }");
    let lib = Source {
        name: "lib.bp",
        module: "lib",
        text: "template broken {\n    Of(super)\n}",
    };
    let sources = [main, lib];
    let e = compile(main, &[lib]).unwrap_err();
    assert_eq!(
        e.render(&sources),
        "lib.bp:2:8: `super` is used at a template's root"
    );
}

#[test]
fn ambiguous_imports() {
    let main = src("use a::*;\nuse b::*;\nx { ..t }");
    let a = Source {
        name: "a.bp",
        module: "a",
        text: "template t { A }",
    };
    let b = Source {
        name: "b.bp",
        module: "b",
        text: "template t { B }",
    };
    let e = compile(main, &[a, b]).unwrap_err();
    assert_eq!(
        e.render(&[main, a, b]),
        "main.bp:3:5: template `t` is ambiguous: more than one `use` brings one in"
    );
    let own = src("use a::*;\ntemplate t { Own }\nx { ..t }");
    let p = compile(own, &[a]).unwrap();
    assert_eq!(
        dump_unit(&p, &p.main),
        "#0 x: Own;\n",
        "the own module comes first"
    );
}

#[test]
fn names_and_spans() {
    let p = ok("for i in 0..2 { n[i] { } }\nsolo { X: 1 }");
    let names: Vec<String> = p
        .main
        .names
        .iter()
        .map(|(n, id)| format!("{}{:?}={id}", p.name(n.symbol), n.index))
        .collect();
    assert_eq!(names, ["nSome(0)=0", "nSome(1)=1", "soloNone=2"]);
    let Entry::Set {
        value: Some(v),
        span,
        ..
    } = p.main.entries(2)[0]
    else {
        panic!("expected a set");
    };
    let text = "for i in 0..2 { n[i] { } }\nsolo { X: 1 }";
    assert_eq!(&text[(span.start as usize)..(span.end as usize)], "X: 1");
    let vs = p.value_span(v);
    assert_eq!(&text[(vs.start as usize)..(vs.end as usize)], "1");
}

#[test]
#[ignore = "timing run"]
fn hundred_thousand_records() {
    let mut text =
        String::from("template unit($i: i32) { Index: $i, Health: 100, Pos: Vec2(1.0, 2.0) }\n");
    text.push_str("for i in 0..100000 { u[i] { ..unit(i), Next(u[(i + 1) % 100000]) } }\n");
    let start = std::time::Instant::now();
    let p = ok(&text);
    let elapsed = start.elapsed();
    assert_eq!(p.main.records.len(), 100_000);
    println!(
        "100k records: {elapsed:?} ({:.0} ns/record)",
        (elapsed.as_nanos() as f64) / 100_000.0
    );
}

/// The text record 0's first entry holds.
fn shown(text: &str) -> String {
    let p = ok(text);
    let Entry::Set { value: Some(v), .. } = p.main.entries(0)[0] else {
        panic!("expected a set with a value");
    };
    match p.value(v) {
        Value::Str(s) => p.str(s).to_string(),
        other => panic!("expected text, found {other:?}"),
    }
}

/// Checks that the blueprint string `$bp` shows what `format!` shows.
macro_rules! same {
    ($bp:literal, $($rust:tt)+) => {
        assert_eq!(
            shown(&format!("a {{ X: \"{}\" }}", $bp)),
            format!($($rust)+),
            "blueprint string \"{}\"",
            $bp
        );
    };
}

#[test]
fn format_integers() {
    same!("{3}", "{}", 3);
    same!("{-3}", "{}", -3);
    same!(
        "{3:5}|{3:<5}|{3:^5}|{3:>5}",
        "{:5}|{:<5}|{:^5}|{:>5}",
        3,
        3,
        3,
        3
    );
    same!("{3:*^7}|{3:-<4}", "{:*^7}|{:-<4}", 3, 3);
    same!("{3:+}|{-3:+}|{0:+}", "{:+}|{:+}|{:+}", 3, -3, 0);
    same!(
        "{3:05}|{-3:05}|{3:+05}|{3:<05}",
        "{:05}|{:05}|{:+05}|{:<05}",
        3,
        -3,
        3,
        3
    );
    same!(
        "{255:x}|{255:X}|{255:#x}|{255:#010x}",
        "{:x}|{:X}|{:#x}|{:#010x}",
        255,
        255,
        255,
        255
    );
    same!(
        "{-1:x}|{-1i8:x}|{-1i64:X}|{-2:+x}",
        "{:x}|{:x}|{:X}|{:+x}",
        -1,
        -1i8,
        -1i64,
        -2
    );
    same!(
        "{5:o}|{5:#o}|{5:b}|{5:#b}|{5:#010b}",
        "{:o}|{:#o}|{:b}|{:#b}|{:#010b}",
        5,
        5,
        5,
        5,
        5
    );
    same!(
        "{1234:e}|{1234:.2e}|{1234:E}|{-1234:+e}",
        "{:e}|{:.2e}|{:E}|{:+e}",
        1234,
        1234,
        1234,
        -1234
    );
    same!(
        "{3:?}|{3:#?}|{255:x?}|{255:X?}|{3:5?}",
        "{:?}|{:#?}|{:x?}|{:X?}|{:5?}",
        3,
        3,
        255,
        255,
        3
    );
    same!(
        "{200u8:+}|{5:.3}|{-128i8:x}",
        "{:+}|{:.3}|{:x}",
        200u8,
        5,
        -128i8
    );
}

#[test]
#[allow(overflowing_literals, clippy::unnecessary_cast)]
fn format_arithmetic_and_casts() {
    same!(
        "{3 * 4 + 1}|{10 / 3}|{-7 % 3}|{7 - 10}",
        "{}|{}|{}|{}",
        3 * 4 + 1,
        10 / 3,
        -7 % 3,
        7 - 10
    );
    same!(
        "{(7 - 10) as u8}|{300 as u8 as i32}|{2u8 * 3}",
        "{}|{}|{}",
        (7 - 10) as u8,
        300 as u8 as i32,
        2u8 * 3
    );
    same!(
        "{1.5 as i32}|{-1.5 as u8}|{1e10 as i32}|{3 as f32 / 2.0}",
        "{}|{}|{}|{}",
        1.5 as i32,
        -1.5 as u8,
        1e10 as i32,
        3 as f32 / 2.0
    );
    same!(
        "{0.1f32 + 0.2f32}|{0.1 + 0.2}|{1.0 / 3.0}",
        "{}|{}|{}",
        0.1f32 + 0.2f32,
        0.1 + 0.2,
        1.0 / 3.0
    );
}

#[test]
fn format_floats() {
    same!(
        "{1.5}|{1.0}|{0.1f32}|{0.1}|{1e21}|{-0.0}",
        "{}|{}|{}|{}|{}|{}",
        1.5,
        1.0,
        0.1f32,
        0.1,
        1e21,
        -0.0
    );
    same!(
        "{1.5:.3}|{1.5:8.2}|{-1.5:08.2}|{1.5:+}|{1.5:<8}|{1.5:^9.1}",
        "{:.3}|{:8.2}|{:08.2}|{:+}|{:<8}|{:^9.1}",
        1.5,
        1.5,
        -1.5,
        1.5,
        1.5,
        1.5
    );
    same!(
        "{1.5:e}|{1234.5:.2E}|{1.0:?}|{0.1f32:?}|{2.5:.1?}",
        "{:e}|{:.2E}|{:?}|{:?}|{:.1?}",
        1.5,
        1234.5,
        1.0,
        0.1f32,
        2.5
    );
}

#[test]
fn format_text_and_booleans() {
    same!(
        r#"{"ab"}|{"ab":>5}|{"ab":-^6}|{"abcdef":.3}|{"abcdef":>5.3}"#,
        "{}|{:>5}|{:-^6}|{:.3}|{:>5.3}",
        "ab",
        "ab",
        "ab",
        "abcdef",
        "abcdef"
    );
    same!(
        r#"{"a\"b":?}|{"ab":10?}|{"ab":05}|{"ab":+}"#,
        "{:?}|{:10?}|{:05}|{:+}",
        "a\"b",
        "ab",
        "ab",
        "ab"
    );
    same!(
        "{true}|{false:>7}|{true:?}|{true:.2}|{false:^9?}",
        "{}|{:>7}|{:?}|{:.2}|{:^9?}",
        true,
        false,
        true,
        true,
        false
    );
    same!(r#"{{}} {3} a\n{{x}}"#, "{{}} {} a\n{{x}}", 3);
    same!(r#"{r"raw{}"}|é{"ü":>3}"#, "{}|é{:>3}", "raw{}", "ü");
}

#[test]
fn format_in_loops_and_spreads() {
    let out = dump(
        r#"
        template guard($n: u32, $tag: Str<8> = "east") { Name: "guard_{$n:03}_{$tag}" }
        for i in 0..3 {
            n[i] { Name: "goblin_{i}", Label: "{i * 10:>4}|" }
        }
        g { ..guard(7) }
        "#,
    );
    assert_eq!(
        out,
        lines(
            r#"
            #0 n[0]: Name="goblin_0"; Label="   0|";
            #1 n[1]: Name="goblin_1"; Label="  10|";
            #2 n[2]: Name="goblin_2"; Label="  20|";
            #3 g: Name="guard_007_east";
            "#
        )
    );
}

#[test]
fn format_holes_with_parameters_stay() {
    let p = ok(r#"
        template t($n: u32, $who: Str<8>) {
            Name: "{$who:>6}#{$n}",
            Fixed: "{2 + 3}{{x}}",
            Mixed: "a{1}b{$n:03}c{2}",
            Plain: "id {$n}",
        }
        "#);
    let t = p.template("t").unwrap();
    assert_eq!(
        dump_unit(&p, &t.unit),
        lines(
            r#"
            #0: Name=f"{$1:>6}#{$0:}"; Fixed="5{x}"; Mixed=f"a1b{$0:03}c2"; Plain=f"id {$0:}";
            "#
        )
    );
}

#[test]
fn format_errors() {
    let e = |text: &str| err(&format!("a {{ X: {text} }}"));
    assert_eq!(
        e(r#""{1.5:x}""#),
        "main.bp:1:10: a float cannot be shown in hexadecimal, octal, or binary"
    );
    assert_eq!(
        e(r#""{"a":x}""#),
        "main.bp:1:10: text cannot be shown in hexadecimal, octal, binary, or exponent form"
    );
    assert_eq!(
        e(r#""{n}""#),
        "main.bp:1:10: a hole shows a number, text, a boolean, a loop variable, or a parameter"
    );
    assert_eq!(
        e(r#""{3:w$}""#),
        "main.bp:1:12: width and precision are written as numbers here"
    );
    assert_eq!(
        e(r#""{3:.*}""#),
        "main.bp:1:12: width and precision are written as numbers here"
    );
    assert_eq!(
        e(r#""{3:zz}""#),
        "main.bp:1:12: `zz` is not a valid format spec"
    );
    assert_eq!(
        e(r#""{1 + 2.0}""#),
        "main.bp:1:10: an integer and a float cannot be combined; cast one with `as`"
    );
    assert_eq!(
        e(r#""{2u8 + 3i8}""#),
        "main.bp:1:10: mismatched types `u8` and `i8`; cast one with `as`"
    );
    assert_eq!(
        e(r#""{300u8}""#),
        "main.bp:1:10: the value 300 is out of range for `u8`"
    );
    assert_eq!(
        e(r#""{3000000000}""#),
        "main.bp:1:10: the value 3000000000 is out of range for `i32`"
    );
    assert_eq!(
        e(r#""{-1u8}""#),
        "main.bp:1:10: a value of the unsigned type `u8` cannot be negated"
    );
    assert_eq!(
        e(r#""{200u8 + 100}""#),
        "main.bp:1:10: the arithmetic overflows `u8`"
    );
    assert_eq!(e(r#""{1 / 0}""#), "main.bp:1:10: division by zero");
    assert_eq!(
        e(r#""a }""#),
        "main.bp:1:11: a `}` in a string is written `}}`"
    );
    assert_eq!(e(r#""{ {x: 1} }""#), "main.bp:1:11: a hole cannot hold `{`");
    assert_eq!(err(r#"a { X: "{3"#), "main.bp:1:11: unterminated string");
    assert_eq!(e(r#""{3:>4""#), "main.bp:1:11: unterminated hole");
    assert_eq!(
        e(r#""{true + 1}""#),
        "main.bp:1:10: only numbers and loop variables take part in arithmetic"
    );
    assert_eq!(
        err(r#"template t($p: u32) { X: "{$p + 1}" }"#),
        "main.bp:1:28: parameters are used whole and take no part in arithmetic"
    );
    assert_eq!(
        err("a { X: \"\\{\" }"),
        "main.bp:1:9: unknown escape `\\{`; a brace is written `{{`"
    );
}

#[test]
fn raw_identifiers() {
    let out = dump("r#type { r#struct::r#match: 1, Next(r#type) }");
    assert_eq!(out, lines("#0 r#type: r#struct::r#match=1; Next(#0);"));
}
