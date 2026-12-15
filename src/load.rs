use std::{alloc::Layout, mem::offset_of};

use ahash::AHashMap;
use xecs_blueprint::{
    self as bp, DeclKind, Entry, Error, File, Flat, Lit, Path, Span, TypeArg, TypeExpr,
};

use crate::{
    Arity, ComponentDesc, ComponentId, Cycles, Id, Native, OnDelete, RelationDesc, RelationId,
    RowBuf, Shape, TableId, TableLayout,
    ecs::Ecs,
    shape::{Field, Kind, Tag, Variant, write_uint},
    types::{GENERIC_BUILTINS, builtin, find_static_type},
};

/// The entities a load created, in the order they were declared, each with
/// the name it was declared with.
#[derive(Debug, Clone, Default)]
pub struct Loaded {
    pub entities: Vec<(Option<Box<str>>, Id)>,
}

impl Loaded {
    /// The entity declared as `name`, such as `chief` or `goblin[3]`.
    pub fn get(&self, name: &str) -> Option<Id> {
        self.entities
            .iter()
            .find(|(n, _)| n.as_deref() == Some(name))
            .map(|&(_, id)| id)
    }
}

impl Ecs {
    /// Loads a blueprint: registers its declarations, then creates its
    /// entities. Declarations are registered together or not at all, and a
    /// declaration matching one already registered changes nothing. Entities
    /// are created together or not at all, once the declarations are
    /// registered.
    pub fn load(&mut self, src: &str) -> Result<Loaded, Error> {
        let file = bp::parse(src)?;
        let names = Names::new(&file);
        declare(self, &file, &names)?;

        let flat = {
            let ecs = &*self;
            let templates = |p: &Path| {
                names
                    .candidates(p)
                    .iter()
                    .find_map(|c| ecs.templates.get(c.as_str()))
            };
            bp::expand(&file, &templates)?
        };
        instantiate(self, &flat, &names)
    }
}

fn error(span: Span, message: impl Into<String>) -> Error {
    Error {
        span,
        message: message.into(),
    }
}

/// How a file's paths resolve: through its `use` items, then its
/// namespace, then as written.
struct Names {
    namespace: Option<String>,
    uses: Vec<String>,
}

impl Names {
    fn new(file: &File) -> Self {
        Self {
            namespace: file.namespace.as_ref().map(Path::to_string),
            uses: file.uses.iter().map(Path::to_string).collect(),
        }
    }

    /// The full path of an item the file declares as `name`.
    fn full(&self, name: &str) -> String {
        match &self.namespace {
            Some(ns) => format!("{ns}::{name}"),
            None => name.to_string(),
        }
    }

    /// The full paths `path` may name, in the order they are tried. A path
    /// whose first segment is the last segment of a `use` names only what
    /// the `use` imports.
    fn candidates(&self, path: &Path) -> Vec<String> {
        let written = path.to_string();
        let first = &*path.segments[0].name;
        if let Some(u) = self
            .uses
            .iter()
            .find(|u| u.rsplit("::").next() == Some(first))
        {
            return vec![format!("{u}{}", &written[first.len()..])];
        }
        match &self.namespace {
            Some(ns) => vec![format!("{ns}::{written}"), written],
            None => vec![written],
        }
    }
}

/// What a path names in an `Ecs`.
enum Item {
    Component(ComponentId),
    Relation(RelationId),
    Table(TableId),
    Type(&'static Shape),
    Template,
}

impl Item {
    fn kind(&self) -> &'static str {
        match self {
            Item::Component(_) => "a component",
            Item::Relation(_) => "a relation",
            Item::Table(_) => "a table",
            Item::Type(_) => "a type",
            Item::Template => "a template",
        }
    }
}

/// The item named `name`. A relation shares its name with its component;
/// the relation is found first.
fn item(ecs: &Ecs, name: &str) -> Option<Item> {
    if let Some(r) = ecs.find_relation(name) {
        return Some(Item::Relation(r));
    }
    if let Some(c) = ecs.find_component(name) {
        return Some(Item::Component(c));
    }
    if let Some(t) = ecs.find_table(name) {
        return Some(Item::Table(t));
    }
    if let Some(&shape) = ecs.types.get(name) {
        return Some(Item::Type(shape));
    }
    if let Some(shape) = find_static_type(name) {
        return Some(Item::Type(shape));
    }
    ecs.templates.get(name).map(|_| Item::Template)
}

/// A declaration not yet registered.
enum Plan {
    Type(&'static Shape),
    Component(&'static Shape, Vec<Box<str>>),
    Relation(RelationDesc),
    Table(&'static Shape, TableLayout),
}

/// Registers the declarations and templates of `file`: every one is checked
/// before any is registered.
fn declare(ecs: &mut Ecs, file: &File, names: &Names) -> Result<(), Error> {
    if file.namespace.is_none() {
        let first = file
            .decls
            .first()
            .map(|d| d.name.span)
            .or_else(|| file.templates.first().map(|t| t.name.span));
        if let Some(span) = first {
            return Err(error(span, "declarations need a namespace"));
        }
    }

    let mut seen: AHashMap<String, ()> = AHashMap::new();
    let declared = file
        .decls
        .iter()
        .map(|d| &d.name)
        .chain(file.templates.iter().map(|t| &t.name));
    for name in declared {
        if seen.insert(names.full(&name.name), ()).is_some() {
            return Err(error(
                name.span,
                format!("`{}` is declared twice", name.name),
            ));
        }
    }

    let mut types = Types {
        ecs,
        names,
        file: file
            .decls
            .iter()
            .filter(|d| matches!(d.kind, DeclKind::Struct(_) | DeclKind::Enum(..)))
            .map(|d| (names.full(&d.name.name), d))
            .collect(),
        built: AHashMap::new(),
        building: Vec::new(),
    };

    let mut plans = Vec::new();
    for d in &file.decls {
        let name = names.full(&d.name.name);
        let span = d.name.span;
        let plan = match &d.kind {
            DeclKind::Struct(_) | DeclKind::Enum(..) => Plan::Type(types.named(&name, span)?),
            DeclKind::Component(data) => {
                let shape = match data {
                    Some(ty) => types.ty(ty)?,
                    None => <() as Native>::SHAPE,
                };
                let aliases = d
                    .attrs
                    .aliases
                    .iter()
                    .map(|a| a.to_string().into())
                    .collect();
                Plan::Component(shape, aliases)
            }
            DeclKind::Relation(props) => Plan::Relation(RelationDesc {
                targets: arity(props.targets),
                sources: arity(props.sources),
                cycles: match props.cycles {
                    bp::Cycles::Allowed => Cycles::Allowed,
                    bp::Cycles::Forbidden => Cycles::Forbidden,
                },
                on_target_delete: match props.on_target_delete {
                    bp::OnDelete::Remove => OnDelete::Remove,
                    bp::OnDelete::Delete => OnDelete::Delete,
                },
                payload: match &props.payload {
                    Some(ty) => types.ty(ty)?,
                    None => <() as Native>::SHAPE,
                },
            }),
            DeclKind::Table(fields) => {
                let shape = types.structure(fields)?;
                if let Kind::Struct(built) = shape.kind()
                    && let Some(i) = built.iter().position(|f| f.shape.size() == 0)
                {
                    return Err(error(fields[i].name.span, "a table's fields have sizes"));
                }
                let layout = match d.attrs.rows {
                    true => TableLayout::Rows,
                    false => TableLayout::Columns,
                };
                Plan::Table(shape, layout)
            }
        };

        let existing = item(types.ecs, &name);
        let same = match (&plan, &existing) {
            (_, None) => {
                let aliased = !d.attrs.aliases.is_empty();
                if aliased && matches!(plan, Plan::Relation(_) | Plan::Table(..)) {
                    return Err(error(
                        span,
                        "aliases apply to components; a relation or table declared at runtime takes none",
                    ));
                }
                plans.push((name, span, plan));
                continue;
            }
            (Plan::Type(shape), Some(Item::Type(old))) => shape.physically_eq(old),
            (Plan::Component(shape, _), Some(Item::Component(c))) => {
                let old = types
                    .ecs
                    .component_shape(*c)
                    .expect("a found component exists");
                shape.physically_eq(old)
            }
            (Plan::Relation(desc), Some(Item::Relation(r))) => {
                let old = types
                    .ecs
                    .relation_desc(*r)
                    .expect("a found relation exists");
                (desc.targets == old.targets)
                    && (desc.sources == old.sources)
                    && (desc.cycles == old.cycles)
                    && (desc.on_target_delete == old.on_target_delete)
                    && desc.payload.physically_eq(old.payload)
            }
            (Plan::Table(shape, layout), Some(Item::Table(t))) => {
                let old = types.ecs.tables.get(*t).expect("a found table exists");
                (*layout == old.layout) && shape.physically_eq(old.shape)
            }
            (_, Some(other)) => {
                return Err(error(span, format!("`{name}` is already {}", other.kind())));
            }
        };
        if !same {
            return Err(error(
                span,
                format!("`{name}` is already declared differently"),
            ));
        }
    }

    for t in &file.templates {
        let name = names.full(&t.name.name);
        match item(types.ecs, &name) {
            None | Some(Item::Template) => {}
            Some(other) => {
                return Err(error(
                    t.name.span,
                    format!("`{name}` is already {}", other.kind()),
                ));
            }
        }
    }

    for (name, span, plan) in plans {
        let registered = match plan {
            Plan::Type(shape) => {
                ecs.types.insert(name.into(), shape);
                Ok(())
            }
            Plan::Component(shape, aliases) => {
                let mut desc = ComponentDesc::new(name, shape);
                desc.aliases = aliases;
                ecs.new_component(desc).map(drop).map_err(|e| e.to_string())
            }
            Plan::Relation(desc) => ecs
                .new_relation(&name, desc)
                .map(drop)
                .map_err(|e| e.to_string()),
            Plan::Table(shape, layout) => ecs
                .new_table(&name, shape, layout)
                .map(drop)
                .map_err(|e| e.to_string()),
        };
        registered.map_err(|message| error(span, message))?;
    }

    for t in &file.templates {
        ecs.templates
            .insert(names.full(&t.name.name).into(), t.clone());
    }
    Ok(())
}

fn arity(a: bp::Arity) -> Arity {
    match a {
        bp::Arity::One => Arity::One,
        bp::Arity::Many => Arity::Many,
    }
}

/// Moves a value to the heap for good: shapes declared at runtime live as
/// long as the program.
fn leak<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

fn leak_str(s: &str) -> &'static str {
    Box::leak(s.into())
}

/// Builds the shapes of the types a file names.
struct Types<'a> {
    ecs: &'a Ecs,
    names: &'a Names,
    /// The file's own `struct` and `enum` declarations, by full path.
    file: AHashMap<String, &'a bp::Decl>,
    built: AHashMap<String, &'static Shape>,
    /// The file's types being built, to find types that contain themselves.
    building: Vec<String>,
}

impl Types<'_> {
    fn ty(&mut self, ty: &TypeExpr) -> Result<&'static Shape, Error> {
        match ty {
            TypeExpr::Path(path, args) => self.path(path, args),
            TypeExpr::Array(elem, len) => {
                let elem = self.ty(elem)?;
                let fits = usize::try_from(*len)
                    .ok()
                    .and_then(|len| elem.size().checked_mul(len))
                    .is_some_and(|size| size <= (isize::MAX as usize));
                if !fits {
                    return Err(error(Span::default(), "the array is too large"));
                }
                Ok(leak(Shape::array(elem, *len as usize)))
            }
            TypeExpr::Struct(fields) => self.structure(fields),
            TypeExpr::Enum(tag, variants) => self.enumeration(tag.as_ref(), variants),
        }
    }

    fn path(&mut self, path: &Path, args: &[TypeArg]) -> Result<&'static Shape, Error> {
        let span = path.span();
        if let Some(one) = path.single() {
            if let Some(shape) = builtin(&one.name) {
                if !args.is_empty() {
                    return Err(error(span, format!("`{}` takes no arguments", one.name)));
                }
                return Ok(shape);
            }
            match (&*one.name, args) {
                ("Str", [TypeArg::Int(cap)]) => {
                    return match usize::try_from(*cap) {
                        Ok(cap) if cap <= (isize::MAX as usize) => Ok(leak(Shape::str(cap))),
                        _ => Err(error(span, "the capacity is too large")),
                    };
                }
                ("Opt", [TypeArg::Type(inner)]) => {
                    let inner = self.ty(inner)?;
                    return union(
                        Tag::U8,
                        &[("None", Vec::new()), ("Some", vec![("0", inner)])],
                    )
                    .map_err(|m| error(span, m));
                }
                ("Str", _) => return Err(error(span, "`Str` takes a capacity, as in `Str<24>`")),
                ("Opt", _) => return Err(error(span, "`Opt` takes one type, as in `Opt<Id>`")),
                _ => {}
            }
        }
        if !args.is_empty() {
            return Err(error(
                span,
                format!(
                    "only {} take arguments",
                    GENERIC_BUILTINS.map(|n| format!("`{n}`")).join(" and ")
                ),
            ));
        }

        for name in self.names.candidates(path) {
            if self.file.contains_key(&name) {
                return self.named(&name, span);
            }
            if let Some(&shape) = self.ecs.types.get(name.as_str()) {
                return Ok(shape);
            }
            if let Some(shape) = find_static_type(&name) {
                return Ok(shape);
            }
        }
        Err(error(span, format!("no type `{path}`")))
    }

    /// The shape of the file's type `name`.
    fn named(&mut self, name: &str, span: Span) -> Result<&'static Shape, Error> {
        if let Some(&shape) = self.built.get(name) {
            return Ok(shape);
        }
        if self.building.iter().any(|n| n == name) {
            return Err(error(span, format!("`{name}` contains itself")));
        }

        self.building.push(name.to_string());
        let decl = self.file[name];
        let shape = match &decl.kind {
            DeclKind::Struct(fields) => self.structure(fields),
            DeclKind::Enum(tag, variants) => self.enumeration(tag.as_ref(), variants),
            _ => unreachable!("the file's types are structs and enums"),
        };
        self.building.pop();

        let shape = shape?;
        self.built.insert(name.to_string(), shape);
        Ok(shape)
    }

    /// A struct of `fields`, laid out as `repr(C)` lays them out.
    fn structure(&mut self, fields: &[bp::Field]) -> Result<&'static Shape, Error> {
        let mut shapes = Vec::with_capacity(fields.len());
        for (i, f) in fields.iter().enumerate() {
            if fields[..i].iter().any(|g| g.name.name == f.name.name) {
                return Err(error(
                    f.name.span,
                    format!("`{}` is given twice", f.name.name),
                ));
            }
            shapes.push((leak_str(&f.name.name), self.ty(&f.ty)?));
        }
        let span = fields.first().map_or(Span::default(), |f| f.name.span);
        let (layout, fields) = lay_out(&shapes, 0).map_err(|m| error(span, m))?;
        Ok(leak(Shape::structure(
            layout.size(),
            layout.align(),
            Box::leak(fields.into_boxed_slice()),
        )))
    }

    /// A union of `variants`, laid out as `repr(C, uN)` lays them out, with
    /// the tag `tag` or the smallest that fits.
    fn enumeration(
        &mut self,
        tag: Option<&bp::Ident>,
        variants: &[bp::Variant],
    ) -> Result<&'static Shape, Error> {
        let Some(first) = variants.first() else {
            return Err(error(
                tag.map_or(Span::default(), |t| t.span),
                "an enum has variants",
            ));
        };
        let tag = match tag {
            None => match variants.len() - 1 {
                0..=0xFF => Tag::U8,
                0x100..=0xFFFF => Tag::U16,
                _ => Tag::U32,
            },
            Some(t) => {
                let (tag, max) = match &*t.name {
                    "u8" => (Tag::U8, u64::from(u8::MAX)),
                    "u16" => (Tag::U16, u64::from(u16::MAX)),
                    "u32" => (Tag::U32, u64::from(u32::MAX)),
                    "u64" => (Tag::U64, u64::MAX),
                    _ => {
                        return Err(error(
                            t.span,
                            "an enum's tag is `u8`, `u16`, `u32`, or `u64`",
                        ));
                    }
                };
                if (variants.len() - 1) as u64 > max {
                    return Err(error(t.span, "the variants do not fit in the tag"));
                }
                tag
            }
        };

        let mut arms = Vec::with_capacity(variants.len());
        for (i, v) in variants.iter().enumerate() {
            if variants[..i].iter().any(|w| w.name.name == v.name.name) {
                return Err(error(
                    v.name.span,
                    format!("`{}` is given twice", v.name.name),
                ));
            }
            let mut fields = Vec::with_capacity(v.fields.len());
            for (j, f) in v.fields.iter().enumerate() {
                if v.fields[..j].iter().any(|g| g.name.name == f.name.name) {
                    return Err(error(
                        f.name.span,
                        format!("`{}` is given twice", f.name.name),
                    ));
                }
                fields.push((leak_str(&f.name.name), self.ty(&f.ty)?));
            }
            arms.push((leak_str(&v.name.name), fields));
        }
        union(tag, &arms).map_err(|m| error(first.name.span, m))
    }
}

/// `fields` laid out one after another from `start`, each at the next
/// offset its alignment allows. Returns the padded layout of the whole, and
/// the fields at their offsets.
fn lay_out(
    fields: &[(&'static str, &'static Shape)],
    start: usize,
) -> Result<(Layout, Vec<Field>), &'static str> {
    const TOO_LARGE: &str = "the type is too large";
    let mut layout = Layout::from_size_align(start, 1).map_err(|_| TOO_LARGE)?;
    let mut out = Vec::with_capacity(fields.len());
    for &(name, shape) in fields {
        let (next, offset) = layout.extend(shape.layout()).map_err(|_| TOO_LARGE)?;
        layout = next;
        out.push(Field::new(name, offset, shape));
    }
    Ok((layout.pad_to_align(), out))
}

/// A union with tag values `0`, `1`, and so on, laid out as `repr(C, uN)`
/// lays out an enum: the tag, then the fields of every variant, each laid
/// out as a struct, at the first offset that suits them all.
fn union(
    tag: Tag,
    variants: &[(&'static str, Vec<(&'static str, &'static Shape)>)],
) -> Result<&'static Shape, &'static str> {
    const TOO_LARGE: &str = "the type is too large";
    let mut payload = Layout::new::<()>();
    for (_, fields) in variants {
        let (layout, _) = lay_out(fields, 0)?;
        let size = payload.size().max(layout.size());
        let align = payload.align().max(layout.align());
        payload = Layout::from_size_align(size, align).map_err(|_| TOO_LARGE)?;
    }

    let start = tag.size().next_multiple_of(payload.align());
    let align = tag.size().max(payload.align());
    let size = start
        .checked_add(payload.size())
        .map(|end| end.next_multiple_of(align))
        .filter(|&size| size <= (isize::MAX as usize))
        .ok_or(TOO_LARGE)?;

    let arms: Vec<Variant> = variants
        .iter()
        .enumerate()
        .map(|(value, (name, fields))| {
            let (_, fields) = lay_out(fields, 0).expect("laid out above");
            let fields: Vec<Field> = fields
                .into_iter()
                .map(|f| Field::new(f.name, start + f.offset, f.shape))
                .collect();
            Variant::new(name, value as u64, Box::leak(fields.into_boxed_slice()))
        })
        .collect();
    Ok(leak(Shape::union(
        size,
        align,
        tag,
        Box::leak(arms.into_boxed_slice()),
    )))
}

/// A component's or table's values for one entity, merged in the order
/// written.
#[derive(Default)]
struct Values {
    components: Vec<(ComponentId, Vec<u8>)>,
    tables: Vec<(TableId, Vec<u8>)>,
}

/// An edge to relate once every entity holds its values.
struct Edge {
    rel: RelationId,
    src: Id,
    tgt: Id,
    payload: Vec<u8>,
    span: Span,
}

/// Creates the entities of `flat`, or none of them.
fn instantiate(ecs: &mut Ecs, flat: &Flat, names: &Names) -> Result<Loaded, Error> {
    let mut ids = Vec::with_capacity(flat.entities.len());
    for _ in &flat.entities {
        match ecs.insert_empty() {
            Ok(id) => ids.push(id),
            Err(e) => {
                rollback(ecs, &ids);
                return Err(error(Span::default(), e.to_string()));
            }
        }
    }

    if let Err(e) = fill(ecs, flat, names, &ids) {
        rollback(ecs, &ids);
        return Err(e);
    }

    Ok(Loaded {
        entities: flat
            .entities
            .iter()
            .zip(&ids)
            .map(|(e, &id)| (e.name.clone(), id))
            .collect(),
    })
}

fn rollback(ecs: &mut Ecs, ids: &[Id]) {
    for &id in ids.iter().rev() {
        let _ = ecs.delete(id);
    }
}

/// Writes every entity's values, then relates every edge.
fn fill(ecs: &mut Ecs, flat: &Flat, names: &Names, ids: &[Id]) -> Result<(), Error> {
    let mut values = Vec::with_capacity(flat.entities.len());
    let mut edges = Vec::new();
    for (e, &id) in flat.entities.iter().zip(ids) {
        let mut v = Values::default();
        for entry in &e.entries {
            match entry {
                Entry::Value { path, value, span } => {
                    value_entry(ecs, names, ids, &mut v, path, value.as_ref(), *span)?;
                }
                Entry::Edge {
                    rel,
                    target,
                    payload,
                    span,
                } => {
                    let r = names
                        .candidates(rel)
                        .iter()
                        .find_map(|c| ecs.find_relation(c))
                        .ok_or_else(|| error(*span, format!("no relation `{rel}`")))?;
                    let tgt =
                        entity(target, ids).map_err(|m| error(*span, format!("`{rel}`: {m}")))?;
                    let shape = ecs
                        .relation_desc(r)
                        .expect("a found relation exists")
                        .payload;
                    let payload = bytes(shape, payload.as_ref(), ids)
                        .map_err(|m| error(*span, format!("`{rel}`: {m}")))?;
                    edges.push(Edge {
                        rel: r,
                        src: id,
                        tgt,
                        payload,
                        span: *span,
                    });
                }
            }
        }
        values.push(v);
    }

    let mut row = RowBuf::new();
    for (v, &id) in values.iter().zip(ids) {
        row.clear();
        for (c, bytes) in &v.components {
            row.put(*c, bytes)
                .map_err(|e| error(Span::default(), e.to_string()))?;
        }
        if !v.components.is_empty() {
            ecs.write_row(id, &row)
                .map_err(|e| error(Span::default(), e.to_string()))?;
        }
        for (t, bytes) in &v.tables {
            ecs.put_bytes(*t, id, bytes)
                .map_err(|e| error(Span::default(), e.to_string()))?;
        }
    }

    for e in edges {
        ecs.relate_bytes(e.rel, e.src, e.tgt, &e.payload)
            .map_err(|err| error(e.span, err.to_string()))?;
    }
    Ok(())
}

/// Adds the value of a component or table entry to `v`, replacing an
/// earlier value of the same component.
fn value_entry(
    ecs: &Ecs,
    names: &Names,
    ids: &[Id],
    v: &mut Values,
    path: &Path,
    value: Option<&Lit>,
    span: Span,
) -> Result<(), Error> {
    let fail = |m: String| error(span, format!("`{path}`: {m}"));
    for name in names.candidates(path) {
        if ecs.find_relation(&name).is_some() {
            return Err(fail(format!(
                "a relation's edges are written as `{path}(target)`"
            )));
        }
        if let Some(c) = ecs.find_component(&name) {
            let shape = ecs.component_shape(c).expect("a found component exists");
            let bytes = bytes(shape, value, ids).map_err(fail)?;
            match v.components.iter_mut().find(|(d, _)| *d == c) {
                Some(slot) => slot.1 = bytes,
                None => v.components.push((c, bytes)),
            }
            return Ok(());
        }
        if let Some(t) = ecs.find_table(&name) {
            let shape = ecs.table_shape(t).expect("a found table exists");
            if value.is_none() && shape.size() > 0 {
                return Err(fail(
                    "a table row is written whole; give every field".into(),
                ));
            }
            let bytes = bytes(shape, value, ids).map_err(fail)?;
            v.tables.push((t, bytes));
            return Ok(());
        }
    }
    Err(error(span, format!("no component or table `{path}`")))
}

/// The bytes of `value`, or of the zero value when there is none.
fn bytes(shape: &Shape, value: Option<&Lit>, ids: &[Id]) -> Result<Vec<u8>, String> {
    let mut out = vec![0; shape.size()];
    match value {
        Some(lit) => encode(shape, lit, ids, &mut out)?,
        None => {
            if shape.validate(&out).is_err() {
                return Err("its zero value is not valid; give a value".into());
            }
        }
    }
    Ok(out)
}

/// The entity `lit` refers to.
fn entity(lit: &Lit, ids: &[Id]) -> Result<Id, String> {
    match lit {
        Lit::Entity(i) => Ok(ids[*i as usize]),
        Lit::Ident {
            entity: Some(i), ..
        } => Ok(ids[*i as usize]),
        Lit::Ident { name, entity: None } => Err(format!("no entity `{name}`")),
        _ => Err("expected an entity".into()),
    }
}

/// Writes `lit` into `out`, one zeroed value of `shape`.
fn encode(shape: &Shape, lit: &Lit, ids: &[Id], out: &mut [u8]) -> Result<(), String> {
    match (shape.kind(), lit) {
        (Kind::U8, Lit::Int(n)) => int(out, u8::try_from(*n).map(u8::to_ne_bytes), *n),
        (Kind::U16, Lit::Int(n)) => int(out, u16::try_from(*n).map(u16::to_ne_bytes), *n),
        (Kind::U32, Lit::Int(n)) => int(out, u32::try_from(*n).map(u32::to_ne_bytes), *n),
        (Kind::U64, Lit::Int(n)) => int(out, u64::try_from(*n).map(u64::to_ne_bytes), *n),
        (Kind::I8, Lit::Int(n)) => int(out, i8::try_from(*n).map(i8::to_ne_bytes), *n),
        (Kind::I16, Lit::Int(n)) => int(out, i16::try_from(*n).map(i16::to_ne_bytes), *n),
        (Kind::I32, Lit::Int(n)) => int(out, i32::try_from(*n).map(i32::to_ne_bytes), *n),
        (Kind::I64, Lit::Int(n)) => int(out, i64::try_from(*n).map(i64::to_ne_bytes), *n),
        (Kind::F32, Lit::Int(n)) => write(out, &(*n as f32).to_ne_bytes()),
        (Kind::F32, Lit::Float(f)) => write(out, &(*f as f32).to_ne_bytes()),
        (Kind::F64, Lit::Int(n)) => write(out, &(*n as f64).to_ne_bytes()),
        (Kind::F64, Lit::Float(f)) => write(out, &f.to_ne_bytes()),
        (Kind::Bool, Lit::Bool(b)) => write(out, &[u8::from(*b)]),
        (Kind::Id, _) => {
            let id = entity(lit, ids)?;
            let index = offset_of!(Id, index);
            let version = offset_of!(Id, version);
            out[index..(index + 4)].copy_from_slice(&id.index.to_ne_bytes());
            out[version..(version + 4)].copy_from_slice(&id.version.get().to_ne_bytes());
            Ok(())
        }
        (Kind::Str(cap), Lit::Str(s)) => {
            if s.len() > *cap {
                return Err(format!(
                    "the text is {} bytes, more than the {cap} it holds",
                    s.len()
                ));
            }
            out[..s.len()].copy_from_slice(s.as_bytes());
            Ok(())
        }
        (Kind::Array(elem, len), Lit::Array(items)) => {
            if items.len() != *len {
                return Err(format!("expected {len} items, found {}", items.len()));
            }
            let size = elem.size();
            for (i, item) in items.iter().enumerate() {
                encode(elem, item, ids, &mut out[(i * size)..((i + 1) * size)])
                    .map_err(|m| format!("item {i}: {m}"))?;
            }
            Ok(())
        }
        (Kind::Struct(fields), Lit::Struct(given)) => encode_fields(fields, given, ids, out),
        (Kind::Union(tag, variants), Lit::Ident { name, .. } | Lit::Variant(name, _)) => {
            let Some(v) = variants.iter().find(|v| v.name == &**name) else {
                return Err(format!("no variant `{name}`"));
            };
            let given: &[(Box<str>, Lit)] = match lit {
                Lit::Variant(_, given) => given,
                _ if v.fields.is_empty() => &[],
                _ => return Err(format!("`{name}` has fields")),
            };
            write_uint(out, tag.size(), v.value);
            encode_fields(v.fields, given, ids, out)
        }
        (kind, _) => Err(format!("expected {}", expected(kind))),
    }
}

/// Writes the bytes of a leaf.
fn write(out: &mut [u8], bytes: &[u8]) -> Result<(), String> {
    out.copy_from_slice(bytes);
    Ok(())
}

/// Writes the bytes of the integer `n`, or reports that it does not fit.
fn int<const N: usize, E>(
    out: &mut [u8],
    bytes: Result<[u8; N], E>,
    n: i128,
) -> Result<(), String> {
    match bytes {
        Ok(bytes) => write(out, &bytes),
        Err(_) => Err(format!("{n} does not fit in {N} bytes")),
    }
}

/// Writes each of `fields`, which `given` names exactly, at its offset.
fn encode_fields(
    fields: &[Field],
    given: &[(Box<str>, Lit)],
    ids: &[Id],
    out: &mut [u8],
) -> Result<(), String> {
    if let Some((name, _)) = given
        .iter()
        .find(|(n, _)| !fields.iter().any(|f| f.name == &**n))
    {
        return Err(format!("no field `{name}`"));
    }
    for f in fields {
        let Some((_, value)) = given.iter().find(|(n, _)| &**n == f.name) else {
            return Err(format!("`{}` is missing", f.name));
        };
        let at = f.offset..(f.offset + f.shape.size());
        encode(f.shape, value, ids, &mut out[at]).map_err(|m| format!("`{}`: {m}", f.name))?;
    }
    Ok(())
}

/// What a value of `kind` is written as, for errors.
fn expected(kind: &Kind) -> &'static str {
    match kind {
        Kind::U8 | Kind::U16 | Kind::U32 | Kind::U64 => "an unsigned integer",
        Kind::I8 | Kind::I16 | Kind::I32 | Kind::I64 => "an integer",
        Kind::F32 | Kind::F64 => "a number",
        Kind::Bool => "`true` or `false`",
        Kind::Id => "an entity",
        Kind::Str(_) => "a string",
        Kind::Array(..) => "an array, as in `[a, b]`",
        Kind::Struct(_) => "a struct, as in `{ x: 1 }`",
        Kind::Union(..) => "a variant",
    }
}
