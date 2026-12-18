use xecs::{Catalog, Def, schema};

schema! {
    component Health: f32;
    table Ledger { amount: u32 }
}

mod deep {
    xecs::schema! {
        pub component Mana: u32;
    }
}

#[test]
fn every_kind_shares_one_tree() {
    let catalog = Catalog::get();
    assert_eq!(
        catalog.find("names::Health"),
        Some(Def::Component(<Health as xecs::Component>::KEY.id()))
    );
    assert!(matches!(catalog.find("names::Ledger"), Some(Def::Table(_))));
    assert_eq!(catalog.find("names"), Some(Def::Namespace));
    assert_eq!(catalog.find("names::deep"), Some(Def::Namespace));
    assert_eq!(
        catalog.find("names::deep::Mana"),
        Some(Def::Component(<deep::Mana as xecs::Component>::KEY.id()))
    );
    assert_eq!(catalog.find("names::Missing"), None);
    assert_eq!(catalog.find(""), None);
}

#[test]
fn namespaces_list_their_children() {
    let catalog = Catalog::get();

    let children: Vec<_> = catalog
        .children("names")
        .unwrap()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(children, ["Health", "Ledger", "deep"]);

    let deep: Vec<_> = catalog
        .children("names::deep")
        .unwrap()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(deep, ["Mana"]);

    assert!(catalog.children("names::Health").is_none());
    assert!(catalog.children("missing").is_none());

    let root: Vec<_> = catalog.children("").unwrap().map(|(n, _)| n).collect();
    assert!(root.contains(&"names"));
    assert!(root.contains(&"u32"));
    assert!(root.contains(&"Str"));
    assert!(!root.contains(&"deep"));
}

#[test]
fn built_in_names_are_taken() {
    let catalog = Catalog::get();
    for name in [
        "bool", "u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "f32", "f64", "Id",
    ] {
        assert!(matches!(catalog.find(name), Some(Def::Type(_))), "{name}");
    }
    assert_eq!(catalog.find("Str"), Some(Def::Generic(xecs::Generic::Str)));
    assert_eq!(catalog.find("Opt"), Some(Def::Generic(xecs::Generic::Opt)));
}
