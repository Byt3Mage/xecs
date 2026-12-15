use std::mem::offset_of;

use ahash::AHashMap;
use xecs_blueprint::{
    self as bp, DeclKind, Entry, Error, File, Flat, Lit, Path, Span, TypeArg, TypeExpr,
};

use crate::{
    Arity, ComponentDesc, ComponentId, Cycles, Id, OnDelete, RelationDesc, RelationId, RowBuf,
    TableId, TableLayout,
    ecs::Ecs,
    macros::declare_id,
    names::{Def, Generic, Names},
    shape::Tag,
    types::{ShapeError, ShapeField, ShapeId, ShapeKind, Types, write_uint},
};

declare_id!(TemplateId, "P");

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
        let scope = Scope::new(&file);
        declare(self, &file, &scope)?;

        let flat = {
            let ecs = &*self;
            let templates = |p: &Path| match scope.resolve(&ecs.names, p) {
                Some(Def::Template(t)) => Some(&ecs.templates[t.index()]),
                _ => None,
            };
            bp::expand(&file, &templates)?
        };
        instantiate(self, &flat, &scope)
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
struct Scope {
    namespace: Option<String>,
    uses: Vec<String>,
}

impl Scope {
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

    /// What `path` names: the first of its candidates that names an item.
    fn resolve(&self, names: &Names, path: &Path) -> Option<Def> {
        self.candidates(path)
            .iter()
            .filter_map(|c| names.find(c))
            .find(|&def| def != Def::Namespace)
    }
}

/// What a definition is, for errors.
fn kind(def: Def) -> &'static str {
    match def {
        Def::Namespace => "a namespace",
        Def::Component(_) => "a component",
        Def::Relation(_) => "a relation",
        Def::Table(_) => "a table",
        Def::Type(_) | Def::Generic(_) => "a type",
        Def::Template(_) => "a template",
    }
}

/// A declaration not yet registered.
enum Plan {
    Type(ShapeId),
    Component(ShapeId, Vec<Box<str>>),
    Relation(RelationDesc, ShapeId),
    Table(ShapeId, TableLayout),
}

/// Registers the declarations and templates of `file`: every one is checked
/// before any is registered.
fn declare(ecs: &mut Ecs, file: &File, scope: &Scope) -> Result<(), Error> {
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
        if seen.insert(scope.full(&name.name), ()).is_some() {
            return Err(error(
                name.span,
                format!("`{}` is declared twice", name.name),
            ));
        }
    }

    let mut builder = Builder {
        store: &mut ecs.types,
        names: &ecs.names,
        scope,
        file: file
            .decls
            .iter()
            .filter(|d| matches!(d.kind, DeclKind::Struct(_) | DeclKind::Enum(..)))
            .map(|d| (scope.full(&d.name.name), d))
            .collect(),
        built: AHashMap::new(),
        building: Vec::new(),
    };

    let mut plans = Vec::new();
    for d in &file.decls {
        let name = scope.full(&d.name.name);
        let span = d.name.span;
        let plan = match &d.kind {
            DeclKind::Struct(_) | DeclKind::Enum(..) => Plan::Type(builder.named(&name, span)?),
            DeclKind::Component(data) => {
                let shape = match data {
                    Some(ty) => builder.ty(ty)?,
                    None => builder.unit(),
                };
                let aliases = d
                    .attrs
                    .aliases
                    .iter()
                    .map(|a| a.to_string().into())
                    .collect();
                Plan::Component(shape, aliases)
            }
            DeclKind::Relation(props) => {
                let desc = RelationDesc {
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
                };
                let payload = match &props.payload {
                    Some(ty) => builder.ty(ty)?,
                    None => builder.unit(),
                };
                Plan::Relation(desc, payload)
            }
            DeclKind::Table(fields) => {
                let shape = builder.structure(fields)?;
                let row = builder.store.shape(shape);
                if let ShapeKind::Struct(built) = row.kind()
                    && let Some(i) = built.iter().position(|f| row.child(f.shape).size() == 0)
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

        let same = match (&plan, ecs.names.find(&name)) {
            (_, None) => {
                let aliased = !d.attrs.aliases.is_empty();
                if aliased && matches!(plan, Plan::Relation(..) | Plan::Table(..)) {
                    return Err(error(
                        span,
                        "aliases apply to components; a relation or table declared at runtime takes none",
                    ));
                }
                plans.push((name, span, plan));
                continue;
            }
            (Plan::Type(shape), Some(Def::Type(old))) => *shape == old,
            (Plan::Component(shape, _), Some(Def::Component(c))) => {
                *shape == ecs.components[c].shape
            }
            (Plan::Relation(desc, payload), Some(Def::Relation(r))) => {
                let old = &ecs.relations.list[r.index()];
                (*desc == old.desc) && (*payload == old.payload)
            }
            (Plan::Table(shape, layout), Some(Def::Table(t))) => {
                let old = ecs.tables.get(t).expect("a found table exists");
                (*layout == old.layout) && (*shape == old.shape)
            }
            (_, Some(other)) => {
                return Err(error(span, format!("`{name}` is already {}", kind(other))));
            }
        };
        if !same {
            return Err(error(
                span,
                format!("`{name}` is already declared differently"),
            ));
        }
    }

    let mut claims: Vec<(&str, Span)> = Vec::new();
    for (name, span, plan) in &plans {
        claims.push((name, *span));
        if let Plan::Component(_, aliases) = plan {
            claims.extend(aliases.iter().map(|a| (&**a, *span)));
        }
    }
    let mut templates = Vec::with_capacity(file.templates.len());
    for t in &file.templates {
        let name = scope.full(&t.name.name);
        let slot = match ecs.names.find(&name) {
            None => None,
            Some(Def::Template(id)) => Some(id),
            Some(other) => {
                return Err(error(
                    t.name.span,
                    format!("`{name}` is already {}", kind(other)),
                ));
            }
        };
        templates.push((name, t, slot));
    }
    claims.extend(
        templates
            .iter()
            .filter(|(_, _, slot)| slot.is_none())
            .map(|(name, t, _)| (name.as_str(), t.name.span)),
    );
    let all: Vec<&str> = claims.iter().map(|&(name, _)| name).collect();
    if let Err(e) = ecs.names.check(&all) {
        let taken = e.name();
        let span = claims
            .iter()
            .find(|&&(name, _)| {
                name.strip_prefix(taken)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
            })
            .map_or(Span::default(), |&(_, span)| span);
        return Err(error(span, e.to_string()));
    }

    for (name, span, plan) in plans {
        let registered = match plan {
            Plan::Type(shape) => ecs.new_type(&name, shape).map_err(|e| e.to_string()),
            Plan::Component(shape, aliases) => {
                let mut desc = ComponentDesc::new(name, shape);
                desc.aliases = aliases;
                ecs.new_component(desc).map(drop).map_err(|e| e.to_string())
            }
            Plan::Relation(desc, payload) => ecs
                .new_relation(&name, desc, payload)
                .map(drop)
                .map_err(|e| e.to_string()),
            Plan::Table(shape, layout) => ecs
                .new_table(&name, shape, layout)
                .map(drop)
                .map_err(|e| e.to_string()),
        };
        registered.map_err(|message| error(span, message))?;
    }

    for (name, t, slot) in templates {
        match slot {
            Some(id) => ecs.templates[id.index()] = t.clone(),
            None => {
                let id = TemplateId::from_raw(ecs.templates.len() as u32)
                    .ok_or_else(|| error(t.name.span, "too many templates"))?;
                ecs.templates.push(t.clone());
                ecs.names.insert(&[&name], Def::Template(id));
            }
        }
    }
    Ok(())
}

fn arity(a: bp::Arity) -> Arity {
    match a {
        bp::Arity::One => Arity::One,
        bp::Arity::Many => Arity::Many,
    }
}

/// Reports a shape that could not be built.
fn shape_error(span: Span, e: ShapeError) -> Error {
    error(span, e.to_string())
}

/// Builds the shapes of the types a file names into an `Ecs`'s store.
struct Builder<'a> {
    store: &'a mut Types,
    names: &'a Names,
    scope: &'a Scope,
    /// The file's own `struct` and `enum` declarations, by full path.
    file: AHashMap<String, &'a bp::Decl>,
    built: AHashMap<String, ShapeId>,
    /// The file's types being built, to find types that contain themselves.
    building: Vec<String>,
}

impl Builder<'_> {
    /// The shape of the empty struct.
    fn unit(&mut self) -> ShapeId {
        self.store.intern(<() as crate::Native>::SHAPE)
    }

    fn ty(&mut self, ty: &TypeExpr) -> Result<ShapeId, Error> {
        match ty {
            TypeExpr::Path(path, args) => self.path(path, args),
            TypeExpr::Array(elem, len) => {
                let elem = self.ty(elem)?;
                let len = usize::try_from(*len)
                    .map_err(|_| shape_error(Span::default(), ShapeError::TooLarge))?;
                self.store
                    .array(elem, len)
                    .map_err(|e| shape_error(Span::default(), e))
            }
            TypeExpr::Struct(fields) => self.structure(fields),
            TypeExpr::Enum(tag, variants) => self.enumeration(tag.as_ref(), variants),
        }
    }

    fn path(&mut self, path: &Path, args: &[TypeArg]) -> Result<ShapeId, Error> {
        let span = path.span();
        let no_args = |shape| match args.is_empty() {
            true => Ok(shape),
            false => Err(error(span, format!("`{path}` takes no arguments"))),
        };
        for name in self.scope.candidates(path) {
            if self.file.contains_key(&name) {
                let shape = self.named(&name, span)?;
                return no_args(shape);
            }
            match self.names.find(&name) {
                None | Some(Def::Namespace) => {}
                Some(Def::Type(shape)) => return no_args(shape),
                Some(Def::Generic(g)) => return self.generic(g, args, span),
                Some(other) => {
                    return Err(error(
                        span,
                        format!("`{path}` is {}, not a type", kind(other)),
                    ));
                }
            }
        }
        Err(error(span, format!("no type `{path}`")))
    }

    /// The shape of the built-in `g` with the arguments `args`.
    fn generic(&mut self, g: Generic, args: &[TypeArg], span: Span) -> Result<ShapeId, Error> {
        match (g, args) {
            (Generic::Str, [TypeArg::Int(cap)]) => {
                let cap =
                    usize::try_from(*cap).map_err(|_| shape_error(span, ShapeError::TooLarge))?;
                self.store.str(cap).map_err(|e| shape_error(span, e))
            }
            (Generic::Opt, [TypeArg::Type(inner)]) => {
                let inner = self.ty(inner)?;
                self.store.opt(inner).map_err(|e| shape_error(span, e))
            }
            (Generic::Str, _) => Err(error(span, "`Str` takes a capacity, as in `Str<24>`")),
            (Generic::Opt, _) => Err(error(span, "`Opt` takes one type, as in `Opt<Id>`")),
        }
    }

    /// The shape of the file's type `name`.
    fn named(&mut self, name: &str, span: Span) -> Result<ShapeId, Error> {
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

    /// The shapes of `fields`, each named, after checking that no name is
    /// given twice.
    fn fields<'f>(&mut self, fields: &'f [bp::Field]) -> Result<Vec<(&'f str, ShapeId)>, Error> {
        let mut shapes = Vec::with_capacity(fields.len());
        for (i, f) in fields.iter().enumerate() {
            if fields[..i].iter().any(|g| g.name.name == f.name.name) {
                return Err(error(
                    f.name.span,
                    format!("`{}` is given twice", f.name.name),
                ));
            }
            shapes.push((&*f.name.name, self.ty(&f.ty)?));
        }
        Ok(shapes)
    }

    /// A struct of `fields`, laid out as `repr(C)` lays them out.
    fn structure(&mut self, fields: &[bp::Field]) -> Result<ShapeId, Error> {
        let shapes = self.fields(fields)?;
        let span = fields.first().map_or(Span::default(), |f| f.name.span);
        self.store
            .structure(&shapes)
            .map_err(|e| shape_error(span, e))
    }

    /// A union of `variants`, laid out as `repr(C, uN)` lays them out, with
    /// the tag `tag` or the smallest that fits.
    fn enumeration(
        &mut self,
        tag: Option<&bp::Ident>,
        variants: &[bp::Variant],
    ) -> Result<ShapeId, Error> {
        let tag_span = tag.map_or(Span::default(), |t| t.span);
        let Some(first) = variants.first() else {
            return Err(error(tag_span, "an enum has variants"));
        };
        let tag = match tag {
            None => None,
            Some(t) => Some(match &*t.name {
                "u8" => Tag::U8,
                "u16" => Tag::U16,
                "u32" => Tag::U32,
                "u64" => Tag::U64,
                _ => {
                    return Err(error(
                        t.span,
                        "an enum's tag is `u8`, `u16`, `u32`, or `u64`",
                    ));
                }
            }),
        };

        let mut arms = Vec::with_capacity(variants.len());
        for (i, v) in variants.iter().enumerate() {
            if variants[..i].iter().any(|w| w.name.name == v.name.name) {
                return Err(error(
                    v.name.span,
                    format!("`{}` is given twice", v.name.name),
                ));
            }
            arms.push((&*v.name.name, self.fields(&v.fields)?));
        }
        let arms: Vec<(&str, &[(&str, ShapeId)])> =
            arms.iter().map(|(n, f)| (*n, f.as_slice())).collect();
        self.store.union(tag, &arms).map_err(|e| match e {
            ShapeError::TagTooSmall => shape_error(tag_span, e),
            _ => shape_error(first.name.span, e),
        })
    }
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
fn instantiate(ecs: &mut Ecs, flat: &Flat, scope: &Scope) -> Result<Loaded, Error> {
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

    if let Err(e) = fill(ecs, flat, scope, &ids) {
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
fn fill(ecs: &mut Ecs, flat: &Flat, scope: &Scope, ids: &[Id]) -> Result<(), Error> {
    let mut values = Vec::with_capacity(flat.entities.len());
    let mut edges = Vec::new();
    for (e, &id) in flat.entities.iter().zip(ids) {
        let mut v = Values::default();
        for entry in &e.entries {
            match entry {
                Entry::Value { path, value, span } => {
                    value_entry(ecs, scope, ids, &mut v, path, value.as_ref(), *span)?;
                }
                Entry::Edge {
                    rel,
                    target,
                    payload,
                    span,
                } => {
                    let Some(Def::Relation(r)) = scope.resolve(&ecs.names, rel) else {
                        return Err(error(*span, format!("no relation `{rel}`")));
                    };
                    let tgt =
                        entity(target, ids).map_err(|m| error(*span, format!("`{rel}`: {m}")))?;
                    let shape = ecs.relations.list[r.index()].payload;
                    let payload = bytes(&ecs.types, shape, payload.as_ref(), ids)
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
    scope: &Scope,
    ids: &[Id],
    v: &mut Values,
    path: &Path,
    value: Option<&Lit>,
    span: Span,
) -> Result<(), Error> {
    let fail = |m: String| error(span, format!("`{path}`: {m}"));
    match scope.resolve(&ecs.names, path) {
        Some(Def::Relation(_)) => Err(fail(format!(
            "a relation's edges are written as `{path}(target)`"
        ))),
        Some(Def::Component(c)) => {
            let shape = ecs.components[c].shape;
            let bytes = bytes(&ecs.types, shape, value, ids).map_err(fail)?;
            match v.components.iter_mut().find(|(d, _)| *d == c) {
                Some(slot) => slot.1 = bytes,
                None => v.components.push((c, bytes)),
            }
            Ok(())
        }
        Some(Def::Table(t)) => {
            let shape = ecs.tables.get(t).expect("a found table exists").shape;
            if value.is_none() && ecs.types.shape(shape).size() > 0 {
                return Err(fail(
                    "a table row is written whole; give every field".into(),
                ));
            }
            let bytes = bytes(&ecs.types, shape, value, ids).map_err(fail)?;
            v.tables.push((t, bytes));
            Ok(())
        }
        Some(other) => Err(fail(format!(
            "expected a component or table, found {}",
            kind(other)
        ))),
        None => Err(error(span, format!("no component or table `{path}`"))),
    }
}

/// The bytes of `value`, one value of `shape`, or of the zero value when
/// there is none.
fn bytes(
    types: &Types,
    shape: ShapeId,
    value: Option<&Lit>,
    ids: &[Id],
) -> Result<Vec<u8>, String> {
    let mut out = vec![0; types.shape(shape).size()];
    match value {
        Some(lit) => encode(types, shape, lit, ids, &mut out)?,
        None => {
            if types.validate(shape, &out).is_err() {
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
fn encode(
    types: &Types,
    shape: ShapeId,
    lit: &Lit,
    ids: &[Id],
    out: &mut [u8],
) -> Result<(), String> {
    use ShapeKind as Kind;
    match (types.shape(shape).kind(), lit) {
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
            let size = types.shape(*elem).size();
            for (i, item) in items.iter().enumerate() {
                encode(
                    types,
                    *elem,
                    item,
                    ids,
                    &mut out[(i * size)..((i + 1) * size)],
                )
                .map_err(|m| format!("item {i}: {m}"))?;
            }
            Ok(())
        }
        (Kind::Struct(fields), Lit::Struct(given)) => encode_fields(types, fields, given, ids, out),
        (Kind::Union(tag, variants), Lit::Ident { name, .. } | Lit::Variant(name, _)) => {
            let Some(v) = variants.iter().find(|v| v.name == *name) else {
                return Err(format!("no variant `{name}`"));
            };
            let given: &[(Box<str>, Lit)] = match lit {
                Lit::Variant(_, given) => given,
                _ if v.fields.is_empty() => &[],
                _ => return Err(format!("`{name}` has fields")),
            };
            write_uint(out, tag.size(), v.value);
            encode_fields(types, &v.fields, given, ids, out)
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
    types: &Types,
    fields: &[ShapeField],
    given: &[(Box<str>, Lit)],
    ids: &[Id],
    out: &mut [u8],
) -> Result<(), String> {
    if let Some((name, _)) = given
        .iter()
        .find(|(n, _)| !fields.iter().any(|f| f.name == *n))
    {
        return Err(format!("no field `{name}`"));
    }
    for f in fields {
        let Some((_, value)) = given.iter().find(|(n, _)| *n == f.name) else {
            return Err(format!("`{}` is missing", f.name));
        };
        let at = f.offset..(f.offset + types.shape(f.shape).size());
        encode(types, f.shape, value, ids, &mut out[at])
            .map_err(|m| format!("`{}`: {m}", f.name))?;
    }
    Ok(())
}

/// What a value of `kind` is written as, for errors.
fn expected(kind: &ShapeKind) -> &'static str {
    use ShapeKind as Kind;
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
