use std::fmt;

use crate::{
    Error, Span,
    lex::{Kw, P, Tok, lex},
};

/// A name, with where it was written.
#[derive(Debug, Clone, PartialEq)]
pub struct Ident {
    pub name: Box<str>,
    pub span: Span,
}

/// Identifiers joined by `::`.
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    pub segments: Vec<Ident>,
}

impl Path {
    pub fn span(&self) -> Span {
        let first = self.segments[0].span;
        first.to(self.segments[self.segments.len() - 1].span)
    }

    /// The only segment, if there is exactly one.
    pub fn single(&self) -> Option<&Ident> {
        match self.segments.as_slice() {
            [one] => Some(one),
            _ => None,
        }
    }
}

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, s) in self.segments.iter().enumerate() {
            if i > 0 {
                f.write_str("::")?;
            }
            f.write_str(&s.name)?;
        }
        Ok(())
    }
}

/// A parsed file: its declarations, templates, and entities.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct File {
    pub namespace: Option<Path>,
    pub uses: Vec<Path>,
    pub decls: Vec<Decl>,
    pub templates: Vec<Template>,
    /// Top-level entities and loops of entities.
    pub members: Vec<Member>,
}

/// The attributes and visibility written before a declaration.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Attrs {
    pub public: bool,
    pub aliases: Vec<Path>,
    pub rows: bool,
    pub derives: Vec<Path>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Decl {
    pub attrs: Attrs,
    pub name: Ident,
    pub kind: DeclKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DeclKind {
    /// The data type, or `None` for a tag.
    Component(Option<TypeExpr>),
    Relation(RelationProps),
    /// The fields; none for a table recording only which ids it holds.
    Table(Vec<Field>),
    Struct(Vec<Field>),
    /// The tag type, if given, and the variants.
    Enum(Option<Ident>, Vec<Variant>),
}

/// How many edges one side of a relation may have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arity {
    One,
    Many,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cycles {
    Allowed,
    Forbidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnDelete {
    Remove,
    Delete,
}

/// A relation's properties, with defaults for those not written.
#[derive(Debug, Clone, PartialEq)]
pub struct RelationProps {
    pub targets: Arity,
    pub sources: Arity,
    pub cycles: Cycles,
    pub on_target_delete: OnDelete,
    /// The data type each edge carries, or `None` for the relation itself.
    pub payload: Option<TypeExpr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: Ident,
    pub ty: TypeExpr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    pub name: Ident,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeExpr {
    /// A named type with its arguments, such as `Vec3`, `Str<24>`, or
    /// `Opt<Id>`.
    Path(Path, Vec<TypeArg>),
    Array(Box<TypeExpr>, u64),
    Struct(Vec<Field>),
    Enum(Option<Ident>, Vec<Variant>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeArg {
    Type(TypeExpr),
    Int(u64),
}

/// A template: an entity body, spread into entities. Its parameters, if it
/// has any, are written in parentheses after its name.
#[derive(Debug, Clone, PartialEq)]
pub struct Template {
    pub attrs: Attrs,
    pub name: Ident,
    pub params: Vec<Param>,
    pub body: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: Ident,
    pub ty: TypeExpr,
    pub default: Option<Value>,
}

/// An entity: an optional name and a body.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityDef {
    pub name: Option<EntityName>,
    pub body: Vec<Member>,
    pub span: Span,
}

/// An entity's name, indexed when declared in a loop, such as `goblin[i]`.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityName {
    pub ident: Ident,
    pub index: Option<Expr>,
}

/// Which way a relation scope's edges point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    /// `->`: from the enclosing entity to each entity in the scope.
    Out,
    /// `<-`: from each entity in the scope to the enclosing entity.
    In,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Member {
    /// A component or table row, with its value or its default.
    Value {
        path: Path,
        value: Option<Value>,
    },
    /// `Rel(target)` with an optional payload.
    Edge {
        rel: Path,
        target: Value,
        payload: Option<Value>,
    },
    /// `Rel -> { .. }` or `Rel <- { .. }`, with an optional payload.
    Scope {
        rel: Path,
        dir: Dir,
        payload: Option<Value>,
        body: Vec<Member>,
    },
    /// `..template(args)`, or `..template` without arguments.
    Spread {
        template: Path,
        args: Vec<Value>,
    },
    Entity(EntityDef),
    For(For),
}

#[derive(Debug, Clone, PartialEq)]
pub struct For {
    pub var: Ident,
    pub start: Expr,
    pub end: Expr,
    pub body: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Value {
    pub kind: ValueKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ValueKind {
    Expr(Expr),
    Str(Box<str>),
    Struct(Vec<(Ident, Value)>),
    Array(Vec<Value>),
    /// An enum variant with fields, named as in `Walking { speed: 2.0 }` or
    /// positional as in `Some(x)`, whose fields are named `0`, `1`, and so
    /// on. A variant without fields is a bare identifier.
    Variant(Ident, Vec<(Ident, Value)>),
    Super,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Int(u128),
    Float(f64),
    Bool(bool),
    /// `$name`.
    Param(Ident),
    /// A loop variable, an entity, or an enum variant.
    Ident(Ident),
    /// An entity declared in a loop, such as `goblin[2]`.
    Index(Ident, Box<Expr>),
    Neg(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

/// Parses `src` into a file.
pub fn parse(src: &str) -> Result<File, Error> {
    let toks = lex(src)?;
    Parser { toks, pos: 0 }.file()
}

/// What a list of members may hold.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ctx {
    /// An entity or template body: every kind of member.
    Body,
    /// The top level or a relation scope: entities and loops of them.
    Group,
}

struct Parser {
    toks: Vec<(Tok, Span)>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].0
    }

    fn peek_at(&self, ahead: usize) -> &Tok {
        &self.toks[(self.pos + ahead).min(self.toks.len() - 1)].0
    }

    fn span(&self) -> Span {
        self.toks[self.pos].1
    }

    /// The span of the last token taken.
    fn prev(&self) -> Span {
        self.toks[self.pos.saturating_sub(1)].1
    }

    fn bump(&mut self) -> (Tok, Span) {
        let tok = self.toks[self.pos].clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        tok
    }

    fn at(&self, p: P) -> bool {
        *self.peek() == Tok::P(p)
    }

    fn at_kw(&self, kw: Kw) -> bool {
        *self.peek() == Tok::Kw(kw)
    }

    fn eat(&mut self, p: P) -> bool {
        let at = self.at(p);
        if at {
            self.bump();
        }
        at
    }

    fn error(&self, message: impl Into<String>) -> Error {
        Error::new(self.span(), message)
    }

    fn expected(&self, what: &str) -> Error {
        let found = match self.peek() {
            Tok::Ident(name) => format!("`{name}`"),
            Tok::Kw(_) => "a keyword".to_string(),
            Tok::Int(_) | Tok::Float(_) => "a number".to_string(),
            Tok::Str(_) => "a string".to_string(),
            Tok::P(p) => format!("`{}`", p.text()),
            Tok::Eof => "the end".to_string(),
        };
        self.error(format!("expected {what}, found {found}"))
    }

    fn expect(&mut self, p: P) -> Result<Span, Error> {
        if self.at(p) {
            Ok(self.bump().1)
        } else {
            Err(self.expected(&format!("`{}`", p.text())))
        }
    }

    fn ident(&mut self) -> Result<Ident, Error> {
        match self.peek().clone() {
            Tok::Ident(name) => Ok(Ident {
                name,
                span: self.bump().1,
            }),
            _ => Err(self.expected("a name")),
        }
    }

    fn path(&mut self) -> Result<Path, Error> {
        let mut segments = vec![self.ident()?];
        while self.at(P::ColonColon) {
            self.bump();
            segments.push(self.ident()?);
        }
        Ok(Path { segments })
    }

    fn int(&mut self) -> Result<u64, Error> {
        match *self.peek() {
            Tok::Int(n) => {
                let span = self.bump().1;
                u64::try_from(n).map_err(|_| Error::new(span, "integer too large"))
            }
            _ => Err(self.expected("an integer")),
        }
    }

    fn file(&mut self) -> Result<File, Error> {
        let mut file = File::default();
        if self.at_kw(Kw::Namespace) {
            self.bump();
            file.namespace = Some(self.path()?);
            self.expect(P::Semi)?;
        }

        while *self.peek() != Tok::Eof {
            if self.at_kw(Kw::Use) {
                self.bump();
                file.uses.push(self.path()?);
                self.expect(P::Semi)?;
                continue;
            }
            if self.at_kw(Kw::Namespace) {
                return Err(self.error("a file has one namespace, declared first"));
            }

            let attrs = self.attrs()?;
            let decl = match self.peek() {
                Tok::Kw(Kw::Component) => Some(self.component(attrs)?),
                Tok::Kw(Kw::Relation) => Some(self.relation(attrs)?),
                Tok::Kw(Kw::Table) => Some(self.table(attrs)?),
                Tok::Kw(Kw::Struct) => Some(self.structure(attrs)?),
                Tok::Kw(Kw::Enum) => Some(self.enumeration(attrs)?),
                Tok::Kw(Kw::Template) => {
                    file.templates.push(self.template(attrs)?);
                    None
                }
                _ => {
                    if attrs != Attrs::default() {
                        return Err(self.expected("a declaration"));
                    }
                    file.members.push(self.member(Ctx::Group)?);
                    None
                }
            };
            file.decls.extend(decl);
        }
        Ok(file)
    }

    fn attrs(&mut self) -> Result<Attrs, Error> {
        let mut attrs = Attrs::default();
        while self.at(P::Hash) {
            self.bump();
            self.expect(P::LBracket)?;
            let name = self.ident()?;
            match &*name.name {
                "alias" => {
                    self.expect(P::LParen)?;
                    attrs.aliases.push(self.path()?);
                    self.expect(P::RParen)?;
                }
                "rows" => attrs.rows = true,
                "derive" => {
                    self.expect(P::LParen)?;
                    while !self.at(P::RParen) {
                        attrs.derives.push(self.path()?);
                        if !self.eat(P::Comma) {
                            break;
                        }
                    }
                    self.expect(P::RParen)?;
                }
                _ => {
                    return Err(Error::new(
                        name.span,
                        "expected `alias`, `rows`, or `derive`",
                    ));
                }
            }
            self.expect(P::RBracket)?;
        }
        if let (Tok::Ident(name), Tok::Kw(kw)) = (self.peek(), self.peek_at(1))
            && &**name == "pub"
            && matches!(
                kw,
                Kw::Component | Kw::Relation | Kw::Table | Kw::Struct | Kw::Enum | Kw::Template
            )
        {
            self.bump();
            attrs.public = true;
        }
        Ok(attrs)
    }

    /// Rejects attributes that `kind` cannot take.
    fn check_attrs(attrs: &Attrs, name: &Ident, kind: &str, aliases: bool) -> Result<(), Error> {
        if attrs.rows && kind != "table" {
            return Err(Error::new(name.span, "`#[rows]` applies to tables"));
        }
        if !aliases && !attrs.aliases.is_empty() {
            return Err(Error::new(name.span, format!("a {kind} takes no alias")));
        }
        Ok(())
    }

    fn component(&mut self, attrs: Attrs) -> Result<Decl, Error> {
        self.bump();
        let name = self.ident()?;
        Self::check_attrs(&attrs, &name, "component", true)?;
        let data = if self.eat(P::Colon) {
            Some(self.ty()?)
        } else {
            None
        };
        self.expect(P::Semi)?;
        Ok(Decl {
            attrs,
            name,
            kind: DeclKind::Component(data),
        })
    }

    fn relation(&mut self, attrs: Attrs) -> Result<Decl, Error> {
        self.bump();
        let name = self.ident()?;
        Self::check_attrs(&attrs, &name, "relation", true)?;

        let mut props = RelationProps {
            targets: Arity::Many,
            sources: Arity::Many,
            cycles: Cycles::Allowed,
            on_target_delete: OnDelete::Remove,
            payload: None,
        };
        if self.eat(P::LBrace) {
            let mut seen: Vec<Box<str>> = Vec::new();
            while !self.at(P::RBrace) {
                let key = self.ident()?;
                if seen.contains(&key.name) {
                    return Err(Error::new(
                        key.span,
                        format!("`{}` is given twice", key.name),
                    ));
                }
                self.expect(P::Colon)?;
                match &*key.name {
                    "targets" => props.targets = self.arity()?,
                    "sources" => props.sources = self.arity()?,
                    "cycles" => {
                        props.cycles = match &*self.ident()?.name {
                            "allowed" => Cycles::Allowed,
                            "forbidden" => Cycles::Forbidden,
                            _ => {
                                return Err(Error::new(
                                    self.prev(),
                                    "expected `allowed` or `forbidden`",
                                ));
                            }
                        }
                    }
                    "on_target_delete" => {
                        props.on_target_delete = match &*self.ident()?.name {
                            "remove" => OnDelete::Remove,
                            "delete" => OnDelete::Delete,
                            _ => {
                                return Err(Error::new(
                                    self.prev(),
                                    "expected `remove` or `delete`",
                                ));
                            }
                        }
                    }
                    "payload" => props.payload = Some(self.ty()?),
                    _ => {
                        return Err(Error::new(
                            key.span,
                            "expected `targets`, `sources`, `cycles`, `on_target_delete`, or `payload`",
                        ));
                    }
                }
                seen.push(key.name);
                if !self.eat(P::Comma) {
                    break;
                }
            }
            self.expect(P::RBrace)?;
            self.eat(P::Semi);
        } else {
            self.expect(P::Semi)?;
        }
        Ok(Decl {
            attrs,
            name,
            kind: DeclKind::Relation(props),
        })
    }

    fn arity(&mut self) -> Result<Arity, Error> {
        match &*self.ident()?.name {
            "one" => Ok(Arity::One),
            "many" => Ok(Arity::Many),
            _ => Err(Error::new(self.prev(), "expected `one` or `many`")),
        }
    }

    fn table(&mut self, attrs: Attrs) -> Result<Decl, Error> {
        self.bump();
        let name = self.ident()?;
        Self::check_attrs(&attrs, &name, "table", true)?;
        let fields = if self.eat(P::Semi) {
            Vec::new()
        } else {
            self.fields()?
        };
        Ok(Decl {
            attrs,
            name,
            kind: DeclKind::Table(fields),
        })
    }

    fn structure(&mut self, attrs: Attrs) -> Result<Decl, Error> {
        self.bump();
        let name = self.ident()?;
        Self::check_attrs(&attrs, &name, "struct", false)?;
        let fields = self.fields()?;
        Ok(Decl {
            attrs,
            name,
            kind: DeclKind::Struct(fields),
        })
    }

    fn enumeration(&mut self, attrs: Attrs) -> Result<Decl, Error> {
        self.bump();
        let name = self.ident()?;
        Self::check_attrs(&attrs, &name, "enum", false)?;
        let (tag, variants) = self.enum_body()?;
        Ok(Decl {
            attrs,
            name,
            kind: DeclKind::Enum(tag, variants),
        })
    }

    /// `{ name: Ty, .. }`.
    fn fields(&mut self) -> Result<Vec<Field>, Error> {
        self.expect(P::LBrace)?;
        let mut fields = Vec::new();
        while !self.at(P::RBrace) {
            let name = self.ident()?;
            self.expect(P::Colon)?;
            fields.push(Field {
                name,
                ty: self.ty()?,
            });
            if !self.eat(P::Comma) {
                break;
            }
        }
        self.expect(P::RBrace)?;
        Ok(fields)
    }

    /// `(: tag)? { Variant, Variant { fields }, .. }`.
    fn enum_body(&mut self) -> Result<(Option<Ident>, Vec<Variant>), Error> {
        let tag = if self.eat(P::Colon) {
            Some(self.ident()?)
        } else {
            None
        };
        self.expect(P::LBrace)?;
        let mut variants = Vec::new();
        while !self.at(P::RBrace) {
            let name = self.ident()?;
            let fields = if self.at(P::LBrace) {
                self.fields()?
            } else {
                Vec::new()
            };
            variants.push(Variant { name, fields });
            if !self.eat(P::Comma) {
                break;
            }
        }
        self.expect(P::RBrace)?;
        Ok((tag, variants))
    }

    fn ty(&mut self) -> Result<TypeExpr, Error> {
        if self.eat(P::LBracket) {
            let elem = self.ty()?;
            self.expect(P::Semi)?;
            let len = self.int()?;
            self.expect(P::RBracket)?;
            return Ok(TypeExpr::Array(Box::new(elem), len));
        }
        if self.at_kw(Kw::Struct) {
            self.bump();
            return Ok(TypeExpr::Struct(self.fields()?));
        }
        if self.at_kw(Kw::Enum) {
            self.bump();
            let (tag, variants) = self.enum_body()?;
            return Ok(TypeExpr::Enum(tag, variants));
        }

        let path = self.path()?;
        let mut args = Vec::new();
        if self.eat(P::Lt) {
            while !self.at(P::Gt) {
                args.push(match self.peek() {
                    Tok::Int(_) => TypeArg::Int(self.int()?),
                    _ => TypeArg::Type(self.ty()?),
                });
                if !self.eat(P::Comma) {
                    break;
                }
            }
            self.expect(P::Gt)?;
        }
        Ok(TypeExpr::Path(path, args))
    }

    fn template(&mut self, attrs: Attrs) -> Result<Template, Error> {
        self.bump();
        let name = self.ident()?;
        Self::check_attrs(&attrs, &name, "template", false)?;
        let mut params = Vec::new();
        if self.eat(P::LParen) {
            self.params(&mut params)?;
        }
        let body = self.block(Ctx::Body)?;
        Ok(Template {
            attrs,
            name,
            params,
            body,
        })
    }

    /// `$name: Ty = default, ..)`, after the opening parenthesis.
    fn params(&mut self, params: &mut Vec<Param>) -> Result<(), Error> {
        while !self.at(P::RParen) {
            self.expect(P::Dollar)?;
            let name = self.ident()?;
            self.expect(P::Colon)?;
            let ty = self.ty()?;
            let default = if self.eat(P::Eq) {
                Some(self.value()?)
            } else {
                None
            };
            params.push(Param { name, ty, default });
            if !self.eat(P::Comma) {
                break;
            }
        }
        self.expect(P::RParen)?;
        Ok(())
    }

    /// `{ member* }`. A member ending in `}` needs no comma after it; any
    /// other needs one unless it ends the block.
    fn block(&mut self, ctx: Ctx) -> Result<Vec<Member>, Error> {
        self.expect(P::LBrace)?;
        let mut members = Vec::new();
        while !self.at(P::RBrace) {
            let member = self.member(ctx)?;
            let braced = matches!(
                member,
                Member::Scope { .. } | Member::Entity(_) | Member::For(_)
            );
            members.push(member);
            if !self.eat(P::Comma) && !braced && !self.at(P::RBrace) {
                return Err(self.expected("`,`"));
            }
        }
        self.expect(P::RBrace)?;
        Ok(members)
    }

    fn member(&mut self, ctx: Ctx) -> Result<Member, Error> {
        if self.at_kw(Kw::For) {
            return self.for_loop(ctx);
        }
        if self.at(P::LBrace) {
            return self.entity(None);
        }
        if let (Tok::Ident(_), Tok::P(P::LBrace | P::LBracket)) = (self.peek(), self.peek_at(1)) {
            let ident = self.ident()?;
            let index = if self.eat(P::LBracket) {
                let index = self.expr()?;
                self.expect(P::RBracket)?;
                Some(index)
            } else {
                None
            };
            return self.entity(Some(EntityName { ident, index }));
        }
        if ctx == Ctx::Group {
            return Err(self.expected("an entity or `for`"));
        }

        if self.eat(P::DotDot) {
            let template = self.path()?;
            let mut args = Vec::new();
            if self.eat(P::LParen) {
                while !self.at(P::RParen) {
                    args.push(self.value()?);
                    if !self.eat(P::Comma) {
                        break;
                    }
                }
                self.expect(P::RParen)?;
            }
            return Ok(Member::Spread { template, args });
        }

        let path = self.path()?;
        if self.at(P::LBrace) {
            return Err(Error::new(
                path.span(),
                "an entity's name is one identifier",
            ));
        }
        if self.eat(P::LParen) {
            let target = self.value()?;
            self.expect(P::RParen)?;
            let payload = if self.eat(P::Colon) {
                Some(self.value()?)
            } else {
                None
            };
            return Ok(Member::Edge {
                rel: path,
                target,
                payload,
            });
        }

        let value = if self.eat(P::Colon) {
            Some(self.value()?)
        } else {
            None
        };
        let dir = if self.eat(P::Arrow) {
            Dir::Out
        } else if self.eat(P::LArrow) {
            Dir::In
        } else {
            return Ok(Member::Value { path, value });
        };
        Ok(Member::Scope {
            rel: path,
            dir,
            payload: value,
            body: self.block(Ctx::Group)?,
        })
    }

    fn entity(&mut self, name: Option<EntityName>) -> Result<Member, Error> {
        let start = name.as_ref().map_or(self.span(), |n| n.ident.span);
        let body = self.block(Ctx::Body)?;
        Ok(Member::Entity(EntityDef {
            name,
            body,
            span: start.to(self.prev()),
        }))
    }

    fn for_loop(&mut self, ctx: Ctx) -> Result<Member, Error> {
        self.bump();
        let var = self.ident()?;
        if !self.at_kw(Kw::In) {
            return Err(self.expected("`in`"));
        }
        self.bump();
        let start = self.expr()?;
        self.expect(P::DotDot)?;
        let end = self.expr()?;
        let body = self.block(ctx)?;
        Ok(Member::For(For {
            var,
            start,
            end,
            body,
        }))
    }

    fn value(&mut self) -> Result<Value, Error> {
        let start = self.span();
        let kind = match self.peek().clone() {
            Tok::Str(s) => {
                self.bump();
                ValueKind::Str(s)
            }
            Tok::P(P::LBrace) => ValueKind::Struct(self.field_values()?),
            Tok::P(P::LBracket) => {
                self.bump();
                let mut items = Vec::new();
                while !self.at(P::RBracket) {
                    items.push(self.value()?);
                    if !self.eat(P::Comma) {
                        break;
                    }
                }
                self.expect(P::RBracket)?;
                ValueKind::Array(items)
            }
            Tok::Kw(Kw::Super) => {
                self.bump();
                ValueKind::Super
            }
            Tok::Ident(_) if *self.peek_at(1) == Tok::P(P::LBrace) => {
                let name = self.ident()?;
                ValueKind::Variant(name, self.field_values()?)
            }
            Tok::Ident(_) if *self.peek_at(1) == Tok::P(P::LParen) => {
                let name = self.ident()?;
                self.bump();
                let mut fields = Vec::new();
                while !self.at(P::RParen) {
                    let value = self.value()?;
                    let label = Ident {
                        name: fields.len().to_string().into(),
                        span: value.span,
                    };
                    fields.push((label, value));
                    if !self.eat(P::Comma) {
                        break;
                    }
                }
                self.expect(P::RParen)?;
                ValueKind::Variant(name, fields)
            }
            _ => ValueKind::Expr(self.expr()?),
        };
        Ok(Value {
            kind,
            span: start.to(self.prev()),
        })
    }

    /// `{ name: value, .. }`.
    fn field_values(&mut self) -> Result<Vec<(Ident, Value)>, Error> {
        self.expect(P::LBrace)?;
        let mut fields = Vec::new();
        while !self.at(P::RBrace) {
            let name = self.ident()?;
            self.expect(P::Colon)?;
            fields.push((name, self.value()?));
            if !self.eat(P::Comma) {
                break;
            }
        }
        self.expect(P::RBrace)?;
        Ok(fields)
    }

    fn expr(&mut self) -> Result<Expr, Error> {
        self.binary(0)
    }

    /// Operators binding at least as tightly as `level`: 0 for `+` and `-`,
    /// 1 for `*`, `/`, and `%`.
    fn binary(&mut self, level: u8) -> Result<Expr, Error> {
        let mut lhs = if level == 0 {
            self.binary(1)?
        } else {
            self.unary()?
        };
        loop {
            let op = match (level, self.peek()) {
                (0, Tok::P(P::Plus)) => Op::Add,
                (0, Tok::P(P::Minus)) => Op::Sub,
                (1, Tok::P(P::Star)) => Op::Mul,
                (1, Tok::P(P::Slash)) => Op::Div,
                (1, Tok::P(P::Percent)) => Op::Rem,
                _ => return Ok(lhs),
            };
            self.bump();
            let rhs = if level == 0 {
                self.binary(1)?
            } else {
                self.unary()?
            };
            lhs = Expr {
                span: lhs.span.to(rhs.span),
                kind: ExprKind::Bin(op, Box::new(lhs), Box::new(rhs)),
            };
        }
    }

    fn unary(&mut self) -> Result<Expr, Error> {
        let start = self.span();
        if self.eat(P::Minus) {
            let inner = self.unary()?;
            return Ok(Expr {
                span: start.to(inner.span),
                kind: ExprKind::Neg(Box::new(inner)),
            });
        }

        let kind = match self.peek().clone() {
            Tok::Int(n) => {
                self.bump();
                ExprKind::Int(n)
            }
            Tok::Float(f) => {
                self.bump();
                ExprKind::Float(f)
            }
            Tok::Kw(Kw::True) => {
                self.bump();
                ExprKind::Bool(true)
            }
            Tok::Kw(Kw::False) => {
                self.bump();
                ExprKind::Bool(false)
            }
            Tok::P(P::Dollar) => {
                self.bump();
                ExprKind::Param(self.ident()?)
            }
            Tok::P(P::LParen) => {
                self.bump();
                let inner = self.expr()?;
                self.expect(P::RParen)?;
                return Ok(Expr {
                    span: start.to(self.prev()),
                    kind: inner.kind,
                });
            }
            Tok::Ident(_) => {
                let ident = self.ident()?;
                if self.eat(P::LBracket) {
                    let index = self.expr()?;
                    self.expect(P::RBracket)?;
                    ExprKind::Index(ident, Box::new(index))
                } else {
                    ExprKind::Ident(ident)
                }
            }
            _ => return Err(self.expected("a value")),
        };
        Ok(Expr {
            kind,
            span: start.to(self.prev()),
        })
    }
}
