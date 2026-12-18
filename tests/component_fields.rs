use std::error::Error;

use xecs::{
    Catalog, CommandBuffer, Component, DataType, Database, Def, DefaultFn, Native, insert, schema,
    shape::Kind,
};

schema! {
    namespace test::component_fields;

    pub type Vec2 = glam::Vec2 { x: f32, y: f32 };

    /// An RGBA color.
    #[derive(Debug, PartialEq)]
    pub component Color {
        /// Red.
        r: u8,
        g: u8,
        b: u8,
        #[alias(alpha)] a: u8,
    }

    #[default]
    #[derive(Debug, Default, PartialEq)]
    pub component Motion { velocity: Vec2, spin: f32 }

    pub component Tint: Color;
    pub component Hidden;
    pub component Health: f32;

    pub table Swatch { color: Color, weight: f32 }
    pub relation Paints { targets: one, payload: Color }
}

const RED: Color = Color {
    r: 255,
    g: 0,
    b: 0,
    a: 255,
};

#[test]
fn fields_insert_without_their_type_repeated() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let a = insert!(db, {
        Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        }
    })?;
    assert_eq!(*db.get::<&Color>(a)?, RED);

    let b = insert!(db, { Hidden, Color { r: 1, g: 2, b: 3, a: 4 }, Health: 5.0 })?;
    assert_eq!(
        *db.get::<&Color>(b)?,
        Color {
            r: 1,
            g: 2,
            b: 3,
            a: 4
        }
    );
    assert!(db.has::<Hidden>(b)?);
    assert_eq!(*db.get::<&Health>(b)?, 5.0);

    insert!(db, b, { Color { r: 9, g: 9, b: 9, a: 9 }, Health: 6.0, })?;
    assert_eq!(db.get::<&Color>(b)?.r, 9);
    assert_eq!(*db.get::<&Health>(b)?, 6.0);

    let c = insert!(db, { Color: RED })?;
    assert_eq!(*db.get::<&Color>(c)?, RED);
    Ok(())
}

#[test]
fn commands_insert_fields() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let a = insert!(db, { Hidden })?;
    let mut buf = CommandBuffer::new();
    let mut cmds = buf.record(&db);
    insert!(cmds, a, {
        Color {
            r: 4,
            g: 3,
            b: 2,
            a: 1,
        }
    });
    let b = insert!(cmds, { Color { r: 1, g: 1, b: 1, a: 1 }, Hidden })?;
    assert_eq!(buf.apply(&mut db), 0);
    assert_eq!(
        *db.get::<&Color>(a)?,
        Color {
            r: 4,
            g: 3,
            b: 2,
            a: 1
        }
    );
    assert_eq!(db.get::<&Color>(b)?.a, 1);
    Ok(())
}

#[test]
fn the_struct_is_its_own_data() {
    fn data_is<C: Component<Data = C>>() {}
    data_is::<Color>();
    data_is::<Motion>();
    assert!(std::ptr::eq(Color::KEY.shape(), <Color as Native>::SHAPE));
    assert_eq!(
        Color::KEY.def().layout(),
        std::alloc::Layout::new::<Color>()
    );
}

#[test]
fn fields_keep_aliases_and_bound_types() {
    let Kind::Struct(fields) = Color::KEY.shape().kind() else {
        panic!("expected a struct shape");
    };
    let names: Vec<_> = fields.iter().map(|f| f.name).collect();
    assert_eq!(names, ["r", "g", "b", "a"]);
    assert_eq!(fields[3].aliases, ["alpha"]);

    let Kind::Struct(fields) = Motion::KEY.shape().kind() else {
        panic!("expected a struct shape");
    };
    assert!(std::ptr::eq(fields[0].shape, <Vec2 as DataType>::SHAPE));
    let motion = Motion {
        velocity: glam::Vec2::new(1.0, 2.0),
        spin: 0.5,
    };
    assert_eq!(motion.velocity.y, 2.0);
}

#[test]
fn defaults_come_from_default() {
    let default: DefaultFn = Motion::KEY.default().unwrap();
    let mut value = None;
    // SAFETY: the default hands out a valid `Motion`.
    default(&mut |ptr| value = Some(unsafe { ptr.cast::<Motion>().read() }));
    assert_eq!(value, Some(Motion::default()));
    assert!(Color::KEY.default().is_none());
}

#[test]
fn the_struct_is_a_data_type_for_other_items() -> Result<(), Box<dyn Error>> {
    let mut db = Database::new();
    let a = insert!(db, { Tint: RED })?;
    assert_eq!(*db.get::<&Tint>(a)?, RED);
    assert!(std::ptr::eq(Tint::KEY.shape(), Color::KEY.shape()));

    db.put::<Swatch>(
        a,
        Swatch {
            color: RED,
            weight: 2.0,
        },
    )?;
    assert_eq!(db.row::<Swatch>(a).map(|s| s.color), Some(RED));

    let b = insert!(db, { Hidden })?;
    db.relate_with::<Paints>(a, b, RED)?;
    assert_eq!(db.relation::<Paints>().payload(a, b), Some(&RED));
    Ok(())
}

#[test]
fn the_struct_is_named_only_as_a_component() {
    let _ = Database::new();
    assert!(matches!(
        Catalog::get().find("test::component_fields::Color"),
        Some(Def::Component(_))
    ));
}
