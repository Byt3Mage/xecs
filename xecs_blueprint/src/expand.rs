use ahash::AHashMap;

use crate::{
    Error, Span,
    parse::{
        Dir, EntityDef, EntityName, Expr, ExprKind, File, For, Ident, Member, Op, Param, Path,
        Template, Value, ValueKind,
    },
};

/// A blueprint expanded to entities: loops unrolled, expressions evaluated,
/// scopes turned into edges, and entity references turned into indices.
/// Paths are left as written, and spreads as spreads, for the caller to
/// resolve.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Flat {
    pub entities: Vec<Entity>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    /// The name it was declared with, such as `chief` or `goblin[3]`.
    pub name: Option<Box<str>>,
    /// In the order written. A later entry for the same component or table
    /// overrides an earlier one.
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    /// A component or table row, with its value or its default.
    Value {
        path: Path,
        value: Option<Lit>,
        span: Span,
    },
    /// An edge from the entity to `target`.
    Edge {
        rel: Path,
        target: Lit,
        payload: Option<Lit>,
        span: Span,
    },
    /// `..template(args)`: the template's entries, merged into the entity
    /// here, and its other entities, created with it.
    Spread {
        template: Path,
        args: Vec<Lit>,
        span: Span,
    },
}

/// An evaluated value. Numbers are untyped until resolved against a shape.
#[derive(Debug, Clone, PartialEq)]
pub enum Lit {
    Int(i128),
    Float(f64),
    Bool(bool),
    Str(Box<str>),
    /// An entity, by index into `Flat::entities`.
    Entity(u32),
    /// A bare identifier: an enum variant, or the entity of that name, if
    /// one is declared. The shape it resolves against decides.
    Ident {
        name: Box<str>,
        entity: Option<u32>,
    },
    Struct(Vec<(Box<str>, Lit)>),
    Array(Vec<Lit>),
    Variant(Box<str>, Vec<(Box<str>, Lit)>),
    /// A template's parameter, by position, standing for a whole value.
    Param(u32),
}

/// A template expanded on its own. Entity 0 is its root: the entity it is
/// spread into, whose entries it adds to. The others are created with it.
#[derive(Debug, Clone, PartialEq)]
pub struct FlatTemplate {
    pub flat: Flat,
    /// The default of each parameter, in order, if it has one.
    pub defaults: Vec<Option<Lit>>,
}

/// Expands the entities of `file`. Its templates are left to
/// [`expand_template`].
pub fn expand(file: &File) -> Result<Flat, Error> {
    let mut x = Expander::new(&[]);
    for fill in [false, true] {
        x.start(fill);
        x.group(&file.members, &mut Vec::new(), None, &mut Vec::new())?;
    }
    Ok(Flat {
        entities: x.entities,
    })
}

/// Expands `t` on its own: its parameters stay [`Lit::Param`]s, and its
/// entity names see only its own entities.
pub fn expand_template(t: &Template) -> Result<FlatTemplate, Error> {
    let mut x = Expander::new(&t.params);
    for fill in [false, true] {
        x.start(fill);
        let root = x.declare(None)?;
        x.body(&t.body, &mut Vec::new(), root, None)?;
    }

    // A default is a plain value: it refers to no other parameter.
    x.params = &[];
    let defaults = t
        .params
        .iter()
        .map(|p| x.opt_value(p.default.as_ref(), &Vec::new(), None))
        .collect::<Result<_, _>>()?;
    Ok(FlatTemplate {
        flat: Flat {
            entities: x.entities,
        },
        defaults,
    })
}

/// Loop variables, innermost last.
type Vars<'a> = Vec<(&'a str, i128)>;

/// Walks a file or template twice in the same order: first declaring every
/// entity and its name, then filling in entries, so that references may
/// point forward.
struct Expander<'a> {
    /// The parameters names may refer to.
    params: &'a [Param],
    /// Whether this is the second walk.
    fill: bool,
    entities: Vec<Entity>,
    names: AHashMap<Box<str>, u32>,
    next_entity: u32,
}

impl<'a> Expander<'a> {
    fn new(params: &'a [Param]) -> Self {
        Self {
            params,
            fill: false,
            entities: Vec::new(),
            names: AHashMap::new(),
            next_entity: 0,
        }
    }

    /// Starts a walk: the declaring one, or the filling one.
    fn start(&mut self, fill: bool) {
        self.fill = fill;
        self.next_entity = 0;
    }

    /// The next entity, declared under `name` on the first walk.
    fn declare(&mut self, name: Option<(Box<str>, Span)>) -> Result<u32, Error> {
        let index = self.next_entity;
        self.next_entity += 1;
        if !self.fill {
            if let Some((name, span)) = &name
                && self.names.insert(name.clone(), index).is_some()
            {
                return Err(Error::new(*span, format!("`{name}` is declared twice")));
            }
            self.entities.push(Entity {
                name: name.map(|(name, _)| name),
                entries: Vec::new(),
            });
        }
        Ok(index)
    }

    /// Entities and loops of entities, each with `parent` as its enclosing
    /// entity. Pushes the entities declared directly to `out`.
    fn group(
        &mut self,
        members: &'a [Member],
        vars: &mut Vars<'a>,
        parent: Option<u32>,
        out: &mut Vec<u32>,
    ) -> Result<(), Error> {
        for member in members {
            match member {
                Member::Entity(e) => out.push(self.entity(e, vars, parent)?),
                Member::For(f) => {
                    for i in self.range(f, vars)? {
                        vars.push((&*f.var.name, i));
                        self.group(&f.body, vars, parent, out)?;
                        vars.pop();
                    }
                }
                _ => unreachable!("a group holds only entities and loops"),
            }
        }
        Ok(())
    }

    fn entity(
        &mut self,
        e: &'a EntityDef,
        vars: &mut Vars<'a>,
        parent: Option<u32>,
    ) -> Result<u32, Error> {
        let name = match (&e.name, self.fill) {
            (Some(n), false) => Some((self.name(n, vars)?, e.span)),
            _ => None,
        };
        let index = self.declare(name)?;
        self.body(&e.body, vars, index, parent)?;
        Ok(index)
    }

    /// The key of a declared name: `goblin`, or `goblin[3]` with its index
    /// evaluated.
    fn name(&self, n: &EntityName, vars: &Vars<'a>) -> Result<Box<str>, Error> {
        Ok(match &n.index {
            Some(index) => format!("{}[{}]", n.ident.name, self.int(index, vars)?).into(),
            None => n.ident.name.clone(),
        })
    }

    /// The members of `entity`'s body, whose enclosing entity is `parent`.
    fn body(
        &mut self,
        members: &'a [Member],
        vars: &mut Vars<'a>,
        entity: u32,
        parent: Option<u32>,
    ) -> Result<(), Error> {
        for member in members {
            match member {
                Member::Value { path, value } => {
                    if self.fill {
                        let span = value
                            .as_ref()
                            .map_or(path.span(), |v| path.span().to(v.span));
                        let value = self.opt_value(value.as_ref(), vars, parent)?;
                        self.push(
                            entity,
                            Entry::Value {
                                path: path.clone(),
                                value,
                                span,
                            },
                        );
                    }
                }
                Member::Edge {
                    rel,
                    target,
                    payload,
                } => {
                    if self.fill {
                        let span = rel
                            .span()
                            .to(payload.as_ref().map_or(target.span, |p| p.span));
                        let target = self.value(target, vars, parent)?;
                        let payload = self.opt_value(payload.as_ref(), vars, parent)?;
                        self.push(
                            entity,
                            Entry::Edge {
                                rel: rel.clone(),
                                target,
                                payload,
                                span,
                            },
                        );
                    }
                }
                Member::Scope {
                    rel,
                    dir,
                    payload,
                    body,
                } => {
                    let payload = match self.fill {
                        true => self.opt_value(payload.as_ref(), vars, parent)?,
                        false => None,
                    };
                    let mut inner = Vec::new();
                    self.group(body, vars, Some(entity), &mut inner)?;
                    if self.fill {
                        for e in inner {
                            let (from, to) = match dir {
                                Dir::Out => (entity, e),
                                Dir::In => (e, entity),
                            };
                            self.push(
                                from,
                                Entry::Edge {
                                    rel: rel.clone(),
                                    target: Lit::Entity(to),
                                    payload: payload.clone(),
                                    span: rel.span(),
                                },
                            );
                        }
                    }
                }
                Member::Spread { template, args } => {
                    if self.fill {
                        let span = args
                            .last()
                            .map_or(template.span(), |a| template.span().to(a.span));
                        let args = args
                            .iter()
                            .map(|a| self.value(a, vars, parent))
                            .collect::<Result<_, _>>()?;
                        self.push(
                            entity,
                            Entry::Spread {
                                template: template.clone(),
                                args,
                                span,
                            },
                        );
                    }
                }
                Member::Entity(e) => {
                    self.entity(e, vars, Some(entity))?;
                }
                Member::For(f) => {
                    for i in self.range(f, vars)? {
                        vars.push((&*f.var.name, i));
                        self.body(&f.body, vars, entity, parent)?;
                        vars.pop();
                    }
                }
            }
        }
        Ok(())
    }

    fn push(&mut self, entity: u32, entry: Entry) {
        self.entities[entity as usize].entries.push(entry);
    }

    fn range(&self, f: &For, vars: &Vars<'a>) -> Result<std::ops::Range<i128>, Error> {
        Ok(self.int(&f.start, vars)?..self.int(&f.end, vars)?)
    }

    fn opt_value(
        &self,
        v: Option<&Value>,
        vars: &Vars<'a>,
        parent: Option<u32>,
    ) -> Result<Option<Lit>, Error> {
        v.map(|v| self.value(v, vars, parent)).transpose()
    }

    fn value(&self, v: &Value, vars: &Vars<'a>, parent: Option<u32>) -> Result<Lit, Error> {
        Ok(match &v.kind {
            ValueKind::Expr(Expr {
                kind: ExprKind::Param(name),
                ..
            }) => Lit::Param(self.param(name)?),
            ValueKind::Expr(e) => self.expr(e, vars)?,
            ValueKind::Str(s) => Lit::Str(s.clone()),
            ValueKind::Struct(fields) => Lit::Struct(self.fields(fields, vars, parent)?),
            ValueKind::Array(items) => Lit::Array(
                items
                    .iter()
                    .map(|i| self.value(i, vars, parent))
                    .collect::<Result<_, _>>()?,
            ),
            ValueKind::Variant(name, fields) => {
                Lit::Variant(name.name.clone(), self.fields(fields, vars, parent)?)
            }
            ValueKind::Super => match parent {
                Some(p) => Lit::Entity(p),
                None => {
                    return Err(Error::new(
                        v.span,
                        "`super` is used outside a nested entity",
                    ));
                }
            },
        })
    }

    fn fields(
        &self,
        fields: &[(Ident, Value)],
        vars: &Vars<'a>,
        parent: Option<u32>,
    ) -> Result<Vec<(Box<str>, Lit)>, Error> {
        let mut out: Vec<(Box<str>, Lit)> = Vec::with_capacity(fields.len());
        for (name, value) in fields {
            if out.iter().any(|(n, _)| *n == name.name) {
                return Err(Error::new(
                    name.span,
                    format!("`{}` is given twice", name.name),
                ));
            }
            out.push((name.name.clone(), self.value(value, vars, parent)?));
        }
        Ok(out)
    }

    /// The position of the parameter `name`.
    fn param(&self, name: &Ident) -> Result<u32, Error> {
        match self.params.iter().position(|p| p.name.name == name.name) {
            Some(i) => Ok(i as u32),
            None => Err(Error::new(
                name.span,
                format!("no parameter `${}`", name.name),
            )),
        }
    }

    fn int(&self, e: &Expr, vars: &Vars<'a>) -> Result<i128, Error> {
        match self.expr(e, vars)? {
            Lit::Int(n) => Ok(n),
            _ => Err(Error::new(e.span, "expected an integer")),
        }
    }

    /// The entity named `name`. Names are only known once every entity is
    /// declared, so the first walk, which writes no entries, gets a
    /// placeholder.
    fn entity_ref(&self, name: &str, span: Span) -> Result<Lit, Error> {
        if !self.fill {
            return Ok(Lit::Entity(u32::MAX));
        }
        match self.names.get(name) {
            Some(&e) => Ok(Lit::Entity(e)),
            None => Err(Error::new(span, format!("no entity `{name}`"))),
        }
    }

    /// A value computed from `e`, which holds no parameter: a parameter
    /// stands only for a whole value.
    fn expr(&self, e: &Expr, vars: &Vars<'a>) -> Result<Lit, Error> {
        Ok(match &e.kind {
            ExprKind::Int(n) => match i128::try_from(*n) {
                Ok(n) => Lit::Int(n),
                Err(_) => return Err(Error::new(e.span, "integer too large")),
            },
            ExprKind::Float(f) => Lit::Float(*f),
            ExprKind::Bool(b) => Lit::Bool(*b),
            ExprKind::Param(name) => {
                self.param(name)?;
                return Err(Error::new(
                    name.span,
                    format!(
                        "`${}` stands for a whole value; it cannot be computed with",
                        name.name
                    ),
                ));
            }
            ExprKind::Ident(name) => match vars.iter().rev().find(|(n, _)| **n == *name.name) {
                Some(&(_, i)) => Lit::Int(i),
                None => Lit::Ident {
                    name: name.name.clone(),
                    entity: self.names.get(&name.name).copied(),
                },
            },
            ExprKind::Index(name, index) => {
                let key = format!("{}[{}]", name.name, self.int(index, vars)?);
                self.entity_ref(&key, e.span)?
            }
            ExprKind::Neg(inner) => match self.expr(inner, vars)? {
                Lit::Int(n) => match n.checked_neg() {
                    Some(n) => Lit::Int(n),
                    None => return Err(Error::new(e.span, "integer overflow")),
                },
                Lit::Float(f) => Lit::Float(-f),
                _ => return Err(Error::new(e.span, "only numbers can be negated")),
            },
            ExprKind::Bin(op, lhs, rhs) => {
                let (l, r) = (self.expr(lhs, vars)?, self.expr(rhs, vars)?);
                arith(*op, l, r).map_err(|message| Error::new(e.span, message))?
            }
        })
    }
}

/// `l op r`: integer arithmetic for two integers, and floating-point
/// arithmetic once either is a float.
fn arith(op: Op, l: Lit, r: Lit) -> Result<Lit, &'static str> {
    if let (Lit::Int(a), Lit::Int(b)) = (&l, &r) {
        let (a, b) = (*a, *b);
        if (b == 0) && matches!(op, Op::Div | Op::Rem) {
            return Err("division by zero");
        }
        let n = match op {
            Op::Add => a.checked_add(b),
            Op::Sub => a.checked_sub(b),
            Op::Mul => a.checked_mul(b),
            Op::Div => a.checked_div(b),
            Op::Rem => a.checked_rem(b),
        };
        return n.map(Lit::Int).ok_or("integer overflow");
    }

    let float = |v: &Lit| match *v {
        Lit::Int(n) => Some(n as f64),
        Lit::Float(f) => Some(f),
        _ => None,
    };
    let (Some(a), Some(b)) = (float(&l), float(&r)) else {
        return Err("arithmetic takes numbers");
    };
    Ok(Lit::Float(match op {
        Op::Add => a + b,
        Op::Sub => a - b,
        Op::Mul => a * b,
        Op::Div => a / b,
        Op::Rem => a % b,
    }))
}
