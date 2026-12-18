use std::error::Error;

use xecs::{
    BlueprintError, Database, Edge, Id, Native, Query, Str, StrError, With, blueprint, format_str,
    schema,
};

#[derive(Clone, Copy, Debug, PartialEq, Native)]
#[repr(C, u8)]
pub enum Gait {
    Still,
    Walk { speed: f32 },
    Run(f32),
}

schema! {
    namespace test::blueprint;

    pub type Vec2 = glam::Vec2 { x: f32, y: f32 };

    pub component Name: Str<16>;
    pub component Health: u32;
    pub component Speed: f32;
    pub component Hostile;
    pub component Pos: Vec2;
    pub component Mode: Gait;
    pub component Owner: Id;
    pub component Grid: [u8; 3];
    #[default]
    pub component Level: u16;
    pub component Color { r: u8, g: u8, b: u8 }

    pub table Stats { strength: u8, agility: u8 }
    pub table Marked;
    #[default]
    #[derive(Default, Debug, PartialEq)]
    pub table Loot { gold: u32 }

    pub relation ChildOf { hierarchy }
    pub relation Likes { payload: u8 }
    pub relation Knows {}
    pub relation Friends { symmetric: many, payload: u8 }
    pub relation Before { targets: one, cycles: forbidden }
}

fn name(db: &Database, id: Id) -> String {
    db.get::<&Name>(id).unwrap().as_str().to_string()
}

fn edges<R: xecs::Relation>(db: &Database, id: Id) -> Vec<(Id, R::Payload)> {
    db.relation::<R>()
        .edges(id)
        .iter()
        .map(|e: &Edge<R::Payload>| (e.target(), e.payload))
        .collect()
}

mod values {
    use super::*;

    blueprint! {
        /// Every kind of value.
        all {
            Name: "all",
            Health: 10 * 3 + 2,
            Speed: -1.5,
            Hostile,
            Pos: { x: 1.0, y: 2.0 * 3.0 },
            Mode: Walk { speed: 2.5 },
            Owner: other,
            Grid: [1, 2, 3],
            Level,
            Color: { r: 1, g: 2, b: 3 },
        }
        other { Mode: Run(4.0), Color: { r: 9, g: 8, b: 7 }, Health: 7u32 as u32 }
        still { Mode: Still, Speed: 3 as f32 / 2.0 }
        path { Mode: crate::Gait::Run(1.0) }
    }
}

#[test]
fn every_kind_of_value() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let r = values::insert(&mut db)?;
    assert_eq!(name(&db, r.all), "all");
    assert_eq!(*db.get::<&Health>(r.all)?, 32);
    assert_eq!(*db.get::<&Speed>(r.all)?, -1.5);
    assert!(db.has::<Hostile>(r.all)?);
    assert_eq!(*db.get::<&Pos>(r.all)?, glam::Vec2::new(1.0, 6.0));
    assert_eq!(*db.get::<&Mode>(r.all)?, Gait::Walk { speed: 2.5 });
    assert_eq!(*db.get::<&Owner>(r.all)?, r.other);
    assert_eq!(*db.get::<&Grid>(r.all)?, [1, 2, 3]);
    assert_eq!(*db.get::<&Level>(r.all)?, 0);
    let c = *db.get::<&Color>(r.all)?;
    assert_eq!((c.r, c.g, c.b), (1, 2, 3));

    assert_eq!(*db.get::<&Mode>(r.other)?, Gait::Run(4.0));
    let c = *db.get::<&Color>(r.other)?;
    assert_eq!((c.r, c.g, c.b), (9, 8, 7));
    assert_eq!(*db.get::<&Health>(r.other)?, 7);
    assert_eq!(*db.get::<&Mode>(r.still)?, Gait::Still);
    assert_eq!(*db.get::<&Speed>(r.still)?, 1.5);
    assert_eq!(*db.get::<&Mode>(r.path)?, Gait::Run(1.0));
    Ok(())
}

mod tables {
    use super::*;

    blueprint! {
        a { Name: "a", Stats: { strength: 3, agility: 4 }, Marked, Loot }
        b { Stats: { strength: 1, agility: 2 }, Loot: { gold: 50 } }
        c { Marked }
    }
}

#[test]
fn table_rows() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let r = tables::insert(&mut db)?;
    let stats = db.row::<Stats>(r.a).unwrap();
    assert_eq!((stats.strength, stats.agility), (3, 4));
    assert!(db.row::<Marked>(r.a).is_some());
    assert_eq!(db.row::<Loot>(r.a), Some(Loot { gold: 0 }));
    assert_eq!(db.row::<Loot>(r.b), Some(Loot { gold: 50 }));
    assert!(db.row::<Marked>(r.b).is_none());
    assert!(db.row::<Marked>(r.c).is_some());
    assert!(db.is_alive(r.c));
    assert_eq!(name(&db, r.a), "a");
    Ok(())
}

mod edges {
    use super::*;

    blueprint! {
        root {
            Name: "root",
            ChildOf <- {
                left { Name: "left", ChildOf <- { leaf { Name: "leaf" } } }
                right { Name: "right" }
            }
            Knows -> { known_a { } known_b { } }
            Likes(right): 7,
        }
        pal { Friends(root): 3, Before(root) }
        loner { Likes(loner) }
    }
}

#[test]
fn edges_and_scopes() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let r = edges::insert(&mut db)?;
    let tree = db.relation::<ChildOf>();
    assert_eq!(tree.parent(r.left), Some(r.root));
    assert_eq!(tree.parent(r.right), Some(r.root));
    assert_eq!(tree.parent(r.leaf), Some(r.left));
    assert_eq!(tree.depth(r.leaf), Some(2));
    assert_eq!(tree.depth(r.root), Some(0));

    let known: Vec<Id> = edges::<Knows>(&db, r.root).iter().map(|e| e.0).collect();
    assert_eq!(known, [r.known_a, r.known_b]);
    assert_eq!(edges::<Likes>(&db, r.root), [(r.right, 7)]);
    assert_eq!(edges::<Likes>(&db, r.loner), [(r.loner, 0)]);
    assert_eq!(edges::<Friends>(&db, r.root), [(r.pal, 3)]);
    assert_eq!(edges::<Friends>(&db, r.pal), [(r.root, 3)]);
    assert_eq!(db.get::<&Before>(r.pal)?.target(), r.root);
    Ok(())
}

mod looped {
    use super::*;

    blueprint! {
        for i in 0..4 {
            /// A numbered goblin.
            goblin[i] {
                Name: "goblin_{i:02}",
                Health: 10 + i,
                Hostile,
            }
        }
        for i in 0..3 {
            { Name: "anon_{i}", Owner: goblin[i + 1] }
        }
    }
}

#[test]
fn loops_and_indexed_records() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let r = looped::insert(&mut db)?;
    assert_eq!(r.goblin.len(), 4);
    for (i, &g) in r.goblin.iter().enumerate() {
        assert_eq!(name(&db, g), format!("goblin_{i:02}"));
        assert_eq!(*db.get::<&Health>(g)?, 10 + i as u32);
    }
    let mut owners = Vec::new();
    Query::<(&Name, &Owner)>::new(&db).read(&db, |(n, o)| owners.push((n.to_string(), *o)))?;
    owners.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        owners,
        [
            ("anon_0".to_string(), r.goblin[1]),
            ("anon_1".to_string(), r.goblin[2]),
            ("anon_2".to_string(), r.goblin[3]),
        ]
    );
    Ok(())
}

#[test]
fn records_with_the_same_components_share_an_archetype() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    looped::insert(&mut db)?;
    let mut archetypes = 0;
    let mut rows = 0;
    Query::<Id, With<Hostile>>::new(&db).read_archetype(&db, |ids| {
        archetypes += 1;
        rows += ids.len();
    })?;
    assert_eq!((archetypes, rows), (1, 4));
    Ok(())
}

mod templates {
    use super::*;

    blueprint! {
        /// A guard of `$post`, numbered `$n`.
        template guard($n: u32, $post: Id, $hp: u32 = 30, $tag: Str<4> = "east") {
            Name: "guard_{$n:03}_{$tag}",
            Health: $hp,
            Owner: $post,
            Likes($post): 1,
            spear { ChildOf(super), Name: "spear" }
        }

        template marker { Hostile }

        post {
            Name: "post",
            g0 { ..guard(1, super) }
            g1 { ..guard(n: 2, post: super, hp: 50), ..marker }
        }
    }
}

#[test]
fn templates_spread_and_run_as_functions() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let r = templates::insert(&mut db)?;
    assert_eq!(name(&db, r.g0), "guard_001_east");
    assert_eq!(*db.get::<&Health>(r.g0)?, 30);
    assert_eq!(*db.get::<&Health>(r.g1)?, 50);
    assert!(db.has::<Hostile>(r.g1)? && !db.has::<Hostile>(r.g0)?);
    assert_eq!(edges::<Likes>(&db, r.g1), [(r.post, 1)]);
    let spears = db.relation::<ChildOf>().children(r.g0).to_vec();
    assert_eq!(spears.len(), 1);
    assert_eq!(name(&db, spears[0]), "spear");

    let tag = Str::<4>::try_from("west")?;
    let g = templates::guard(&mut db, 12, r.post, 99, tag)?;
    assert_eq!(name(&db, g), "guard_012_west");
    assert_eq!(*db.get::<&Health>(g)?, 99);
    assert_eq!(*db.get::<&Owner>(g)?, r.post);
    assert_eq!(edges::<Likes>(&db, g), [(r.post, 1)]);
    let spear = db.relation::<ChildOf>().children(g)[0];
    assert_eq!(name(&db, spear), "spear");

    let m = templates::marker(&mut db)?;
    assert!(db.has::<Hostile>(m)?);
    Ok(())
}

#[test]
fn template_functions_check_before_creating() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let r = templates::insert(&mut db)?;
    let live = db.live_count();

    let dead = db.insert::<Hostile>(Hostile)?;
    db.delete(dead)?;
    let live_before = db.live_count();
    let tag = Str::<4>::try_from("n")?;
    assert_eq!(
        templates::guard(&mut db, 1, dead, 1, tag),
        Err(BlueprintError::NotAlive(xecs::NotAlive(dead)))
    );
    assert_eq!(db.live_count(), live_before);

    assert_eq!(
        templates::guard(&mut db, 123_456_789, r.post, 1, tag),
        Err(BlueprintError::TextTooLong {
            text: "\"guard_{$n:03}_{$tag}\"",
            len: 17,
            cap: 16,
        })
    );
    assert_eq!(db.live_count(), live_before);
    assert_eq!(live, live_before);
    Ok(())
}

mod cycle {
    use super::*;

    blueprint! {
        a { Name: "a", Before(b) }
        b { Name: "b", Before(a) }
    }
}

#[test]
fn a_cycle_fails_after_creating() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    assert_eq!(
        cycle::insert(&mut db),
        Err(BlueprintError::FormsCycle { edge: "Before(a)" })
    );
    assert_eq!(db.live_count(), 2);
    Ok(())
}

mod docs_and_names {
    use super::*;

    blueprint! {
        //! An inner doc comment documents nothing here.

        /// The keep.
        r#type { Name: "type", r#struct { Name: "struct" } }
    }
}

#[test]
fn doc_comments_and_raw_names() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let r = docs_and_names::insert(&mut db)?;
    assert_eq!(name(&db, r.r#type), "type");
    assert_eq!(name(&db, r.r#struct), "struct");
    Ok(())
}

#[test]
fn format_str_builds_text() {
    let s: Str<8> = format_str!("n_{:03}", 7).unwrap();
    assert_eq!(s.as_str(), "n_007");
    let r: Result<Str<4>, _> = format_str!("{}", "toolong");
    assert_eq!(r, Err(StrError::TooLong { len: 7, cap: 4 }));
    let r: Result<Str<4>, _> = format_str!("a{}b", '\0');
    assert_eq!(r, Err(StrError::Nul));
    let s: Str<4> = format_str!("{}", "full").unwrap();
    assert_eq!(s.as_str(), "full");
}

#[test]
fn str_lit_builds_text() {
    const S: Str<5> = Str::lit("abc");
    assert_eq!(S.as_str(), "abc");
    assert_eq!(Str::<3>::lit("abc").as_str(), "abc");
}
