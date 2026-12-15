use ahash::AHashMap;
use xecs_blueprint::{
    self as bp, DeclKind, Entry, Error, File, FlatTemplate, Lit, Path, Span, TypeArg, TypeExpr,
};

use crate::{
    database::{Database, DeclareError},
    load::{
        Inserted, PLACEHOLDER,
        draft::{Draft, DraftEdge, Ref, Value},
        id_bytes,
        plan::Args,
        template::{Param, Template},
    },
    schema::{
        Def, FieldDecl, Fields, Generic, Leaf, NameError, Schema, ShapeError, ShapeId, ShapeKind,
        ShapeRef, VariantDecl, shape::Tag, write_uint,
    },
    storage::{Arity, Cycles, OnDelete, RegisterError, RelationDesc, RowStorage, TableDefError},
};

impl Database {
    /// Loads `src`, a blueprint: declares its items, then creates its
    /// records.
    ///
    /// Every declaration is checked before any is registered, and one
    /// matching what is already declared changes nothing. Templates are
    /// compiled once the file's other declarations are registered. Records
    /// are created together or not at all.
    pub fn load_text(&mut self, src: &str) -> Result<Inserted, Error> {
        let file = bp::parse(src)?;
        let scope = Scope::new(&file);
        let param_shapes = declare(self, &file, &scope)?;
        let templates = Compiler::new(self, &scope, &file, &param_shapes).run()?;
        register_templates(self, &file, &scope, templates)?;

        let flat = bp::expand(&file)?;
        let mut draft = Draft::new(flat.entities.len());
        let mut spans = Vec::new();
        let resolver = Resolver {
            db: self,
            scope: &scope,
            params: &[],
            local: &Local::NONE,
        };
        for (i, e) in flat.entities.iter().enumerate() {
            for entry in &e.entries {
                resolver.entry(&mut draft, &mut spans, i as u32, entry)?;
            }
        }

        let (plan, _) = draft.finish(self.storage.storage_id());
        let mut failed = Vec::new();
        let ids = self
            .storage
            .insert_plan_with(&plan, Args::NONE, &mut failed)
            .map_err(|e| error(Span::default(), e.to_string()))?;
        if let Some(&(edge, e)) = failed.first() {
            self.storage.delete_all(&ids);
            return Err(error(spans[edge as usize], e.to_string()));
        }

        let names = flat
            .entities
            .iter()
            .enumerate()
            .filter_map(|(i, e)| Some((e.name.clone()?, i as u32)))
            .collect();
        Ok(Inserted { ids, names })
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
    fn resolve(&self, schema: &Schema, path: &Path) -> Option<Def> {
        self.candidates(path)
            .iter()
            .filter_map(|c| schema.find(c))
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
enum Pending {
    Type(ShapeId),
    Component(ShapeId),
    Relation(RelationDesc, ShapeId),
    Table(ShapeId, RowStorage),
}

impl Pending {
    /// Whether `def` is what this declares, declared otherwise.
    fn same_kind(&self, def: Def) -> bool {
        matches!(
            (self, def),
            (Pending::Type(_), Def::Type(_))
                | (Pending::Component(_), Def::Component(_))
                | (Pending::Relation(..), Def::Relation(_))
                | (Pending::Table(..), Def::Table(_))
        )
    }
}

/// The message of a declaration of `name` that failed as `e`.
fn declare_error(name: &str, pending: &Pending, e: DeclareError) -> String {
    match e {
        DeclareError::Name(NameError::Taken { name: taken, by }) => {
            if (*taken == *name) && pending.same_kind(by) {
                format!("`{name}` is already declared differently")
            } else {
                format!("`{taken}` is already {}", kind(by))
            }
        }
        e => e.to_string(),
    }
}

/// Declares the types, components, relations, and tables of `file`, every
/// one checked before any is registered, and checks that its templates'
/// names can be claimed. Returns the shape of each template's parameters.
fn declare(db: &mut Database, file: &File, scope: &Scope) -> Result<Vec<Vec<ShapeId>>, Error> {
    if file.namespace.is_none() {
        let first = file
            .decls
            .iter()
            .map(|d| d.name.span)
            .chain(file.templates.iter().map(|t| t.name.span))
            .next();
        if let Some(span) = first {
            return Err(error(span, "declarations need a namespace"));
        }
    }

    let mut seen: Vec<&str> = Vec::new();
    let declared = file
        .decls
        .iter()
        .map(|d| &d.name)
        .chain(file.templates.iter().map(|t| &t.name));
    for name in declared {
        if seen.contains(&&*name.name) {
            return Err(error(
                name.span,
                format!("`{}` is declared twice", name.name),
            ));
        }
        seen.push(&name.name);
    }

    let mut builder = TypeBuilder::new(&mut db.schema, scope, file);
    let mut pending = Vec::with_capacity(file.decls.len());
    for d in &file.decls {
        let p = match &d.kind {
            DeclKind::Struct(_) | DeclKind::Enum(..) => {
                Pending::Type(builder.named(&scope.full(&d.name.name), d.name.span)?)
            }
            DeclKind::Component(data) => Pending::Component(builder.opt_ty(data.as_ref())?),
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
                Pending::Relation(desc, builder.opt_ty(props.payload.as_ref())?)
            }
            DeclKind::Table(fields) => {
                let storage = match d.attrs.rows {
                    true => RowStorage::Rows,
                    false => RowStorage::Columns,
                };
                Pending::Table(builder.structure(fields, d.name.span)?, storage)
            }
        };
        pending.push(p);
    }
    let param_shapes = file
        .templates
        .iter()
        .map(|t| t.params.iter().map(|p| builder.ty(&p.ty)).collect())
        .collect::<Result<_, _>>()?;

    // Check every declaration, keeping those not yet declared.
    let mut new = Vec::new();
    for (d, p) in file.decls.iter().zip(pending) {
        let name = scope.full(&d.name.name);
        let aliases: Vec<String> = d.attrs.aliases.iter().map(Path::to_string).collect();
        let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
        let found = match p {
            Pending::Type(shape) => db.check_type(&name, shape).map(|found| found.then_some(())),
            Pending::Component(shape) => db
                .check_component(&name, &alias_refs, shape, None)
                .map(|c| c.map(drop)),
            Pending::Relation(desc, payload) => db
                .check_relation(&name, &alias_refs, desc, payload, None)
                .map(|r| r.map(drop)),
            Pending::Table(row, storage) => db
                .check_table(&name, &alias_refs, row, storage, None)
                .map(|t| t.map(drop)),
        };
        match (found, &d.kind) {
            (Ok(Some(())), _) => {}
            (Ok(None), _) => new.push((name, aliases, d.name.span, p)),
            (
                Err(DeclareError::Register(RegisterError::Table(TableDefError::ZeroSized(i)))),
                DeclKind::Table(fields),
            ) => return Err(error(fields[i].name.span, "a table's fields have sizes")),
            (Err(e), _) => return Err(error(d.name.span, declare_error(&name, &p, e))),
        }
    }

    let mut claims: Vec<(&str, Span)> = Vec::new();
    for (name, aliases, span, _) in &new {
        claims.push((name, *span));
        claims.extend(aliases.iter().map(|a| (a.as_str(), *span)));
    }
    let template_names: Vec<String> = file
        .templates
        .iter()
        .map(|t| scope.full(&t.name.name))
        .collect();
    for (t, name) in file.templates.iter().zip(&template_names) {
        match db.schema.declared(name, &[]) {
            Ok(Some(Def::Template(_))) => {}
            Ok(Some(by)) => {
                return Err(error(
                    t.name.span,
                    format!("`{name}` is already {}", kind(by)),
                ));
            }
            Ok(None) => claims.push((name, t.name.span)),
            Err(e) => return Err(error(t.name.span, e.to_string())),
        }
    }
    let all: Vec<&str> = claims.iter().map(|&(name, _)| name).collect();
    if let Err(e) = db.schema.check_claims(&all) {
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

    for (name, aliases, span, p) in new {
        let aliases: Vec<&str> = aliases.iter().map(String::as_str).collect();
        let added = match p {
            Pending::Type(shape) => db.declare_type(&name, shape),
            Pending::Component(shape) => db.add_component(&name, &aliases, shape, None).map(drop),
            Pending::Relation(desc, payload) => db
                .add_relation(&name, &aliases, desc, payload, None)
                .map(drop),
            Pending::Table(row, storage) => {
                db.add_table(&name, &aliases, row, storage, None).map(drop)
            }
        };
        added.map_err(|e| error(span, e.to_string()))?;
    }
    Ok(param_shapes)
}

fn arity(a: bp::Arity) -> Arity {
    match a {
        bp::Arity::One => Arity::One,
        bp::Arity::Many => Arity::Many,
    }
}

/// Claims the name of each of the file's templates for it. A template
/// already declared under its name must create the same records.
fn register_templates(
    db: &mut Database,
    file: &File,
    scope: &Scope,
    templates: Vec<Template>,
) -> Result<(), Error> {
    for (t, template) in file.templates.iter().zip(templates) {
        let name = scope.full(&t.name.name);
        match db.schema.find(&name) {
            Some(Def::Template(id)) => {
                if !db.templates[id].same(&template) {
                    return Err(error(
                        t.name.span,
                        format!("`{name}` is already declared differently"),
                    ));
                }
            }
            _ => {
                let id = db
                    .templates
                    .push(template)
                    .ok_or_else(|| error(t.name.span, "too many templates"))?;
                db.schema.claim(&name, &[], Def::Template(id));
            }
        }
    }
    Ok(())
}

/// Builds the shapes of the types a file names.
struct TypeBuilder<'a> {
    schema: &'a mut Schema,
    scope: &'a Scope,
    /// The file's own `struct` and `enum` declarations, by full path.
    file: AHashMap<String, &'a bp::Decl>,
    built: AHashMap<String, ShapeId>,
    /// The file's types being built, to find types that contain themselves.
    building: Vec<String>,
}

impl<'a> TypeBuilder<'a> {
    fn new(schema: &'a mut Schema, scope: &'a Scope, file: &'a File) -> Self {
        Self {
            schema,
            scope,
            file: file
                .decls
                .iter()
                .filter(|d| matches!(d.kind, DeclKind::Struct(_) | DeclKind::Enum(..)))
                .map(|d| (scope.full(&d.name.name), d))
                .collect(),
            built: AHashMap::new(),
            building: Vec::new(),
        }
    }

    /// The shape of `ty`, or of the empty struct if there is none.
    fn opt_ty(&mut self, ty: Option<&TypeExpr>) -> Result<ShapeId, Error> {
        match ty {
            Some(ty) => self.ty(ty),
            None => Ok(self.schema.shape_of::<()>()),
        }
    }

    fn ty(&mut self, ty: &TypeExpr) -> Result<ShapeId, Error> {
        match ty {
            TypeExpr::Path(path, args) => self.path(path, args),
            TypeExpr::Array(elem, len) => {
                let elem = self.ty(elem)?;
                let len = usize::try_from(*len)
                    .map_err(|_| shape_error(Span::default(), ShapeError::TooLarge))?;
                self.schema
                    .array(elem, len)
                    .map_err(|e| shape_error(Span::default(), e))
            }
            TypeExpr::Struct(fields) => self.structure(fields, Span::default()),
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
            match self.schema.find(&name) {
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
                self.schema.str(cap).map_err(|e| shape_error(span, e))
            }
            (Generic::Opt, [TypeArg::Type(inner)]) => {
                let inner = self.ty(inner)?;
                self.schema.opt(inner).map_err(|e| shape_error(span, e))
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
            DeclKind::Struct(fields) => self.structure(fields, decl.name.span),
            DeclKind::Enum(tag, variants) => self.enumeration(tag.as_ref(), variants),
            _ => unreachable!("the file's types are structs and enums"),
        };
        self.building.pop();

        let shape = shape?;
        self.built.insert(name.to_string(), shape);
        Ok(shape)
    }

    /// The shapes of `fields`, each named.
    fn fields<'f>(&mut self, fields: &'f [bp::Field]) -> Result<Vec<FieldDecl<'f>>, Error> {
        fields
            .iter()
            .map(|f| Ok(FieldDecl::new(&f.name.name, self.ty(&f.ty)?)))
            .collect()
    }

    /// A struct of `fields`, laid out as `repr(C)` lays them out. Errors in
    /// the struct as a whole are reported at `span`.
    fn structure(&mut self, fields: &[bp::Field], span: Span) -> Result<ShapeId, Error> {
        let decls = self.fields(fields)?;
        self.schema.structure(&decls).map_err(|e| {
            let at = match &e {
                ShapeError::RepeatedName(name) => fields
                    .iter()
                    .rfind(|f| *f.name.name == **name)
                    .map_or(span, |f| f.name.span),
                _ => span,
            };
            shape_error(at, e)
        })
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

        let arms: Vec<Vec<FieldDecl<'_>>> = variants
            .iter()
            .map(|v| self.fields(&v.fields))
            .collect::<Result<_, _>>()?;
        let decls: Vec<VariantDecl<'_>> = variants
            .iter()
            .zip(&arms)
            .map(|(v, fields)| VariantDecl::new(&v.name.name, fields))
            .collect();
        self.schema.union(tag, &decls).map_err(|e| match e {
            ShapeError::TagTooSmall => shape_error(tag_span, e),
            _ => shape_error(first.name.span, e),
        })
    }
}

/// Reports a shape that could not be built.
fn shape_error(span: Span, e: ShapeError) -> Error {
    error(span, e.to_string())
}

/// Templates compiled from one file, by full name, before they are
/// registered.
struct Local<'a> {
    names: &'a [String],
    templates: &'a [Option<Template>],
}

impl Local<'_> {
    const NONE: Local<'static> = Local {
        names: &[],
        templates: &[],
    };

    /// The position of the file's template `name`.
    fn find(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n == name)
    }
}

/// Compiles a file's templates, each once, those it spreads first.
struct Compiler<'a> {
    db: &'a Database,
    scope: &'a Scope,
    file: &'a File,
    param_shapes: &'a [Vec<ShapeId>],
    names: Vec<String>,
    done: Vec<Option<Template>>,
    /// The templates being compiled, innermost last.
    active: Vec<usize>,
}

impl<'a> Compiler<'a> {
    fn new(
        db: &'a Database,
        scope: &'a Scope,
        file: &'a File,
        param_shapes: &'a [Vec<ShapeId>],
    ) -> Self {
        Self {
            db,
            scope,
            file,
            param_shapes,
            names: file
                .templates
                .iter()
                .map(|t| scope.full(&t.name.name))
                .collect(),
            done: vec![None; file.templates.len()],
            active: Vec::new(),
        }
    }

    fn run(mut self) -> Result<Vec<Template>, Error> {
        for i in 0..self.file.templates.len() {
            self.compile(i)?;
        }
        Ok(self
            .done
            .into_iter()
            .map(|t| t.expect("every template is compiled"))
            .collect())
    }

    /// The file's template a path names, if it names one. A path naming
    /// both one of the file's templates and an item of the database names
    /// whichever its candidates find first.
    fn local(&self, path: &Path) -> Option<usize> {
        for name in self.scope.candidates(path) {
            if let Some(i) = self.names.iter().position(|n| *n == name) {
                return Some(i);
            }
            if self
                .db
                .schema
                .find(&name)
                .is_some_and(|d| d != Def::Namespace)
            {
                return None;
            }
        }
        None
    }

    fn compile(&mut self, i: usize) -> Result<(), Error> {
        if self.done[i].is_some() {
            return Ok(());
        }
        let t = &self.file.templates[i];
        if self.active.contains(&i) {
            return Err(error(
                t.name.span,
                format!("`{}` spreads itself", t.name.name),
            ));
        }

        self.active.push(i);
        let flat = bp::expand_template(t)?;
        for entry in flat.flat.entities.iter().flat_map(|e| &e.entries) {
            if let Entry::Spread { template, .. } = entry
                && let Some(j) = self.local(template)
            {
                self.compile(j)?;
            }
        }
        let local = Local {
            names: &self.names,
            templates: &self.done,
        };
        let template = build_template(self.db, self.scope, &local, t, flat, &self.param_shapes[i])?;
        self.active.pop();
        self.done[i] = Some(template);
        Ok(())
    }
}

/// The template `t`, expanded as `flat`, whose parameters have the shapes
/// `shapes`.
fn build_template(
    db: &Database,
    scope: &Scope,
    local: &Local<'_>,
    t: &bp::Template,
    flat: FlatTemplate,
    shapes: &[ShapeId],
) -> Result<Template, Error> {
    let plain = Resolver {
        db,
        scope,
        params: &[],
        local,
    };
    let mut params = Vec::with_capacity(t.params.len());
    for ((p, &shape), default) in t.params.iter().zip(shapes).zip(&flat.defaults) {
        let default = match (default, &p.default) {
            (Some(lit), Some(written)) => {
                let fail = |m: String| error(written.span, format!("`${}`: {m}", p.name.name));
                let value = plain.value(shape, Some(lit), None).map_err(fail)?;
                if !value.refs.is_empty() {
                    return Err(fail(
                        "a default is a plain value, referring to no entity".into(),
                    ));
                }
                Some(value.bytes)
            }
            _ => None,
        };
        params.push(Param {
            name: p.name.name.clone(),
            shape,
            default,
        });
    }

    let resolver = Resolver {
        db,
        scope,
        params: &params,
        local,
    };
    let mut draft = Draft::new(flat.flat.entities.len());
    let mut spans = Vec::new();
    for (i, e) in flat.flat.entities.iter().enumerate() {
        for entry in &e.entries {
            resolver.entry(&mut draft, &mut spans, i as u32, entry)?;
        }
    }

    let (plan, slots) = draft.finish(db.storage.storage_id());
    Ok(Template {
        params,
        draft,
        plan,
        slots,
    })
}

/// Resolves the entries of a file's or a template's records against the
/// database's schema, writing them into a draft.
struct Resolver<'a> {
    db: &'a Database,
    scope: &'a Scope,
    /// The parameters of the template being compiled; none for a file.
    params: &'a [Param],
    /// The file's templates not yet registered.
    local: &'a Local<'a>,
}

impl Resolver<'_> {
    /// Writes `entry` of `record` into `draft`, pushing the span of each
    /// edge it adds to `spans`.
    fn entry(
        &self,
        draft: &mut Draft,
        spans: &mut Vec<Span>,
        record: u32,
        entry: &Entry,
    ) -> Result<(), Error> {
        let schema = &self.db.schema;
        match entry {
            Entry::Value { path, value, span } => {
                let fail = |m: String| error(*span, format!("`{path}`: {m}"));
                match self.scope.resolve(schema, path) {
                    Some(Def::Component(c)) => {
                        let shape = schema
                            .component_shape(c)
                            .expect("a declared component has a shape");
                        let value = self
                            .value(shape, value.as_ref(), schema.component_default(c))
                            .map_err(fail)?;
                        draft.set_component(record, c, value);
                    }
                    Some(Def::Table(t)) => {
                        let shape = schema.table_row(t).expect("a declared table has a row");
                        let default = schema.table_default(t);
                        let size = schema.layout(shape).map_or(0, |l| l.size());
                        if value.is_none() && default.is_none() && (size > 0) {
                            return Err(fail(
                                "a table row is written whole; give every field".into(),
                            ));
                        }
                        let value = self.value(shape, value.as_ref(), default).map_err(fail)?;
                        draft.set_row(record, t, value);
                    }
                    Some(Def::Relation(_)) => {
                        return Err(fail(format!(
                            "a relation's edges are written as `{path}(target)`"
                        )));
                    }
                    Some(Def::Template(_)) => {
                        return Err(fail(format!("a template is spread, as in `..{path}`")));
                    }
                    Some(other) => {
                        return Err(fail(format!(
                            "expected a component or table, found {}",
                            kind(other)
                        )));
                    }
                    None => return Err(error(*span, format!("no component or table `{path}`"))),
                }
            }
            Entry::Edge {
                rel,
                target,
                payload,
                span,
            } => {
                let Some(Def::Relation(r)) = self.scope.resolve(schema, rel) else {
                    return Err(error(*span, format!("no relation `{rel}`")));
                };
                let fail = |m: String| error(*span, format!("`{rel}`: {m}"));
                let target = self.target(target).map_err(fail)?;
                let shape = schema
                    .relation_payload(r)
                    .expect("a declared relation has a payload");
                let payload = self
                    .value(shape, payload.as_ref(), schema.relation_default(r))
                    .map_err(fail)?;
                draft.push_edge(DraftEdge {
                    rel: r,
                    source: record,
                    target,
                    payload,
                });
                spans.push(*span);
            }
            Entry::Spread {
                template,
                args,
                span,
            } => {
                let t = self.template(template)?;
                let fail = |m: String| error(*span, format!("`{template}`: {m}"));
                if args.len() > t.params.len() {
                    return Err(fail(format!("takes {} arguments", t.params.len())));
                }

                let mut values = Vec::with_capacity(t.params.len());
                for (i, p) in t.params.iter().enumerate() {
                    let value = match (args.get(i), &p.default) {
                        (Some(arg), _) => self
                            .value(p.shape, Some(arg), None)
                            .map_err(|m| fail(format!("`${}`: {m}", p.name)))?,
                        (None, Some(default)) => Value {
                            bytes: default.clone(),
                            refs: Vec::new(),
                        },
                        (None, None) => return Err(fail(format!("needs `${}`", p.name))),
                    };
                    values.push(value);
                }

                let before = draft.edges.len();
                draft.spread(record, &t.draft, &values);
                spans.resize(spans.len() + (draft.edges.len() - before), *span);
            }
        }
        Ok(())
    }

    /// The template `path` names: one of the file's, or one registered.
    fn template(&self, path: &Path) -> Result<&Template, Error> {
        for name in self.scope.candidates(path) {
            if let Some(i) = self.local.find(&name) {
                return Ok(self.local.templates[i]
                    .as_ref()
                    .expect("templates are compiled after those they spread"));
            }
            match self.db.schema.find(&name) {
                Some(Def::Template(t)) => return Ok(&self.db.templates[t]),
                None | Some(Def::Namespace) => {}
                Some(other) => {
                    return Err(error(
                        path.span(),
                        format!("`{path}` is {}, not a template", kind(other)),
                    ));
                }
            }
        }
        Err(error(path.span(), format!("no template `{path}`")))
    }

    /// What an edge's target refers to.
    fn target(&self, lit: &Lit) -> Result<Ref, String> {
        match lit {
            Lit::Param(p) => {
                let param = &self.params[*p as usize];
                if param.shape != self.db.schema.find_type("Id").expect("`Id` is built in") {
                    return Err(format!("`${}` is not an `Id`", param.name));
                }
                Ok(Ref::Param(*p))
            }
            lit => entity(lit).map(Ref::Record),
        }
    }

    /// The value of `shape` that `lit` writes, or `default`, or the zero
    /// value if there is neither.
    fn value(
        &self,
        shape: ShapeId,
        lit: Option<&Lit>,
        default: Option<&[u8]>,
    ) -> Result<Value, String> {
        let shape = self
            .db
            .schema
            .shape(shape)
            .expect("the schema holds its definitions' shapes");
        let mut value = Value {
            bytes: vec![0; shape.size()],
            refs: Vec::new(),
        };
        match (lit, default) {
            (Some(lit), _) => self.encode(shape, lit, &mut value, 0)?,
            (None, Some(default)) => value.bytes.copy_from_slice(default),
            (None, None) => {
                if shape.validate(&value.bytes).is_err() {
                    return Err("its zero value is not valid; give a value".into());
                }
            }
        }
        Ok(value)
    }

    /// Writes `lit`, a value of `shape`, at `at` in `out`, whose bytes there
    /// are zeroed.
    fn encode(
        &self,
        shape: ShapeRef<'_>,
        lit: &Lit,
        out: &mut Value,
        at: usize,
    ) -> Result<(), String> {
        if let Lit::Param(p) = lit {
            let param = &self.params[*p as usize];
            if param.shape != shape.id() {
                return Err(format!("`${}` is not of this type", param.name));
            }
            out.refs.push((at as u32, Ref::Param(*p)));
            return Ok(());
        }

        let bytes = &mut out.bytes[at..(at + shape.size())];
        match (shape.kind(), lit) {
            (ShapeKind::Leaf(Leaf::Id), _) => {
                let r = entity(lit)?;
                bytes.copy_from_slice(&id_bytes(PLACEHOLDER));
                out.refs.push((at as u32, Ref::Record(r)));
                Ok(())
            }
            (ShapeKind::Leaf(leaf), _) => encode_leaf(leaf, lit, bytes),
            (ShapeKind::Str(cap), Lit::Str(s)) => {
                if s.len() > cap {
                    return Err(format!(
                        "the text is {} bytes, more than the {cap} it holds",
                        s.len()
                    ));
                }
                if s.contains('\0') {
                    return Err("the text holds a NUL".into());
                }
                bytes[..s.len()].copy_from_slice(s.as_bytes());
                Ok(())
            }
            (ShapeKind::Array(elem, len), Lit::Array(items)) => {
                if items.len() != len {
                    return Err(format!("expected {len} items, found {}", items.len()));
                }
                for (i, item) in items.iter().enumerate() {
                    self.encode(elem, item, out, at + (i * elem.size()))
                        .map_err(|m| format!("item {i}: {m}"))?;
                }
                Ok(())
            }
            (ShapeKind::Struct(fields), Lit::Struct(given)) => {
                self.encode_fields(fields, given, out, at)
            }
            (ShapeKind::Union(tag, variants), Lit::Ident { name, .. } | Lit::Variant(name, _)) => {
                let Some(v) = variants.find(name) else {
                    return Err(format!("no variant `{name}`"));
                };
                let given: &[(Box<str>, Lit)] = match lit {
                    Lit::Variant(_, given) => given,
                    _ if v.fields().is_empty() => &[],
                    _ => return Err(format!("`{name}` has fields")),
                };
                write_uint(&mut out.bytes[at..], tag.size(), v.value());
                self.encode_fields(v.fields(), given, out, at)
            }
            (kind, _) => Err(format!("expected {}", expected(&kind))),
        }
    }

    /// Writes each of `fields`, which `given` names exactly, at its offset
    /// from `at`.
    fn encode_fields(
        &self,
        fields: Fields<'_>,
        given: &[(Box<str>, Lit)],
        out: &mut Value,
        at: usize,
    ) -> Result<(), String> {
        if let Some((name, _)) = given.iter().find(|(n, _)| fields.find(n).is_none()) {
            return Err(format!("no field `{name}`"));
        }
        for f in fields.iter() {
            let Some((_, value)) = given.iter().find(|(n, _)| f.answers_to(n)) else {
                return Err(format!("`{}` is missing", f.name()));
            };
            self.encode(f.shape(), value, out, at + f.offset())
                .map_err(|m| format!("`{}`: {m}", f.name()))?;
        }
        Ok(())
    }
}

/// The record `lit` refers to.
fn entity(lit: &Lit) -> Result<u32, String> {
    match lit {
        Lit::Entity(i)
        | Lit::Ident {
            entity: Some(i), ..
        } => Ok(*i),
        Lit::Ident { name, entity: None } => Err(format!("no entity `{name}`")),
        _ => Err("expected an entity".into()),
    }
}

/// Writes `lit`, a value of the leaf `leaf`, to `out`.
fn encode_leaf(leaf: Leaf, lit: &Lit, out: &mut [u8]) -> Result<(), String> {
    match (leaf, lit) {
        (Leaf::U8, Lit::Int(n)) => int(out, u8::try_from(*n).map(u8::to_ne_bytes), *n),
        (Leaf::U16, Lit::Int(n)) => int(out, u16::try_from(*n).map(u16::to_ne_bytes), *n),
        (Leaf::U32, Lit::Int(n)) => int(out, u32::try_from(*n).map(u32::to_ne_bytes), *n),
        (Leaf::U64, Lit::Int(n)) => int(out, u64::try_from(*n).map(u64::to_ne_bytes), *n),
        (Leaf::I8, Lit::Int(n)) => int(out, i8::try_from(*n).map(i8::to_ne_bytes), *n),
        (Leaf::I16, Lit::Int(n)) => int(out, i16::try_from(*n).map(i16::to_ne_bytes), *n),
        (Leaf::I32, Lit::Int(n)) => int(out, i32::try_from(*n).map(i32::to_ne_bytes), *n),
        (Leaf::I64, Lit::Int(n)) => int(out, i64::try_from(*n).map(i64::to_ne_bytes), *n),
        (Leaf::F32, Lit::Int(n)) => write(out, &(*n as f32).to_ne_bytes()),
        (Leaf::F32, Lit::Float(f)) => write(out, &(*f as f32).to_ne_bytes()),
        (Leaf::F64, Lit::Int(n)) => write(out, &(*n as f64).to_ne_bytes()),
        (Leaf::F64, Lit::Float(f)) => write(out, &f.to_ne_bytes()),
        (Leaf::Bool, Lit::Bool(b)) => write(out, &[u8::from(*b)]),
        (leaf, _) => Err(format!("expected {}", expected(&ShapeKind::Leaf(leaf)))),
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

/// What a value of `kind` is written as, for errors.
fn expected(kind: &ShapeKind<'_>) -> &'static str {
    match kind {
        ShapeKind::Leaf(Leaf::U8 | Leaf::U16 | Leaf::U32 | Leaf::U64) => "an unsigned integer",
        ShapeKind::Leaf(Leaf::I8 | Leaf::I16 | Leaf::I32 | Leaf::I64) => "an integer",
        ShapeKind::Leaf(Leaf::F32 | Leaf::F64) => "a number",
        ShapeKind::Leaf(Leaf::Bool) => "`true` or `false`",
        ShapeKind::Leaf(Leaf::Id) => "an entity",
        ShapeKind::Str(_) => "a string",
        ShapeKind::Array(..) => "an array, as in `[a, b]`",
        ShapeKind::Struct(_) => "a struct, as in `{ x: 1 }`",
        ShapeKind::Union(..) => "a variant",
    }
}
