use std::rc::Rc;

use ahash::AHashMap;

use crate::{
    Error, Span,
    parse::{
        Dir, EntityDef, EntityName, Expr, ExprKind, File, For, Member, Op, Path, Template, Value,
        ValueKind,
    },
};

/// A blueprint expanded to entities: templates substituted, loops unrolled,
/// expressions evaluated, scopes turned into edges, and entity references
/// turned into indices. Paths are left as written, for the caller to
/// resolve.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Flat {
    pub entities: Vec<Entity>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    /// The name it was declared with, such as `chief` or `goblin[3]`.
    pub name: Option<Box<str>>,
    /// In the order written. A later entry for the same component, table,
    /// or edge target overrides an earlier one.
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
}

/// How deeply templates may spread into one another.
const MAX_DEPTH: u32 = 64;

/// Expands `file`. `templates` finds a template by the path a spread names.
pub fn expand<'a>(
    file: &'a File,
    templates: &dyn Fn(&Path) -> Option<&'a Template>,
) -> Result<Flat, Error> {
    let mut x = Expander {
        templates,
        fill: false,
        entities: Vec::new(),
        scopes: Vec::new(),
        next_entity: 0,
        next_scope: 0,
        depth: 0,
    };
    x.run(file)?;
    x.fill = true;
    x.next_entity = 0;
    x.next_scope = 0;
    x.run(file)?;
    Ok(Flat {
        entities: x.entities,
    })
}

/// What names mean where a member is expanded.
struct Env<'a> {
    /// The scope entity names are declared in and looked up in: the file's,
    /// or one per spread of a template.
    scope: u32,
    /// Loop variables, innermost last.
    vars: Vec<(&'a str, i128)>,
    params: Rc<Vec<(&'a str, Lit)>>,
}

/// Walks a file twice in the same order: first declaring every entity and
/// its name, then filling in entries, so that references may point forward.
struct Expander<'a, 't> {
    templates: &'t dyn Fn(&Path) -> Option<&'a Template>,
    /// Whether this is the second walk.
    fill: bool,
    entities: Vec<Entity>,
    /// Entity names by scope.
    scopes: Vec<AHashMap<Box<str>, u32>>,
    next_entity: u32,
    next_scope: u32,
    depth: u32,
}

impl<'a> Expander<'a, '_> {
    fn run(&mut self, file: &'a File) -> Result<(), Error> {
        let mut env = Env {
            scope: self.new_scope(),
            vars: Vec::new(),
            params: Rc::default(),
        };
        self.group(&file.members, &mut env, None, &mut Vec::new())
    }

    fn new_scope(&mut self) -> u32 {
        if !self.fill {
            self.scopes.push(AHashMap::new());
        }
        self.next_scope += 1;
        self.next_scope - 1
    }

    /// Entities and loops of entities, each with `parent` as its enclosing
    /// entity. Pushes the entities declared directly to `out`.
    fn group(
        &mut self,
        members: &'a [Member],
        env: &mut Env<'a>,
        parent: Option<u32>,
        out: &mut Vec<u32>,
    ) -> Result<(), Error> {
        for member in members {
            match member {
                Member::Entity(e) => out.push(self.entity(e, env, parent)?),
                Member::For(f) => {
                    for i in self.range(f, env)? {
                        env.vars.push((&*f.var.name, i));
                        self.group(&f.body, env, parent, out)?;
                        env.vars.pop();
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
        env: &mut Env<'a>,
        parent: Option<u32>,
    ) -> Result<u32, Error> {
        let index = self.next_entity;
        self.next_entity += 1;
        if !self.fill {
            let name = match &e.name {
                Some(n) => Some(self.name(n, env)?),
                None => None,
            };
            if let Some(name) = &name {
                let names = &mut self.scopes[env.scope as usize];
                if names.insert(name.clone(), index).is_some() {
                    return Err(Error::new(e.span, format!("`{name}` is declared twice")));
                }
            }
            self.entities.push(Entity {
                name,
                entries: Vec::new(),
            });
        }
        self.body(&e.body, env, index, parent)?;
        Ok(index)
    }

    /// The key of a declared name: `goblin`, or `goblin[3]` with its index
    /// evaluated.
    fn name(&self, n: &EntityName, env: &Env<'a>) -> Result<Box<str>, Error> {
        Ok(match &n.index {
            Some(index) => format!("{}[{}]", n.ident.name, self.int(index, env)?).into(),
            None => n.ident.name.clone(),
        })
    }

    /// The members of `entity`'s body, whose enclosing entity is `parent`.
    fn body(
        &mut self,
        members: &'a [Member],
        env: &mut Env<'a>,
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
                        let value = self.opt_value(value.as_ref(), env, parent)?;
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
                        let target = self.value(target, env, parent)?;
                        let payload = self.opt_value(payload.as_ref(), env, parent)?;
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
                        true => self.opt_value(payload.as_ref(), env, parent)?,
                        false => None,
                    };
                    let mut inner = Vec::new();
                    self.group(body, env, Some(entity), &mut inner)?;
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
                    self.spread(template, args, env, entity, parent)?;
                }
                Member::Entity(e) => {
                    self.entity(e, env, Some(entity))?;
                }
                Member::For(f) => {
                    for i in self.range(f, env)? {
                        env.vars.push((&*f.var.name, i));
                        self.body(&f.body, env, entity, parent)?;
                        env.vars.pop();
                    }
                }
            }
        }
        Ok(())
    }

    fn push(&mut self, entity: u32, entry: Entry) {
        self.entities[entity as usize].entries.push(entry);
    }

    /// Spreads the template at `path` into `entity`'s body, in a scope of
    /// its own.
    fn spread(
        &mut self,
        path: &Path,
        args: &'a [Value],
        env: &mut Env<'a>,
        entity: u32,
        parent: Option<u32>,
    ) -> Result<(), Error> {
        let Some(t) = (self.templates)(path) else {
            return Err(Error::new(path.span(), format!("no template `{path}`")));
        };
        if args.len() > t.params.len() {
            return Err(Error::new(
                args[t.params.len()].span,
                format!("`{path}` takes {} arguments", t.params.len()),
            ));
        }
        if self.depth == MAX_DEPTH {
            return Err(Error::new(path.span(), "templates spread too deeply"));
        }

        let mut inner = Env {
            scope: self.new_scope(),
            vars: Vec::new(),
            params: Rc::default(),
        };
        let mut params = Vec::with_capacity(t.params.len());
        for (i, p) in t.params.iter().enumerate() {
            let value = match (args.get(i), &p.default) {
                (Some(arg), _) => self.value(arg, env, parent)?,
                (None, Some(default)) => {
                    inner.params = Rc::new(params.clone());
                    self.value(default, &inner, parent)?
                }
                (None, None) => {
                    return Err(Error::new(
                        path.span(),
                        format!("`{path}` needs `${}`", p.name.name),
                    ));
                }
            };
            params.push((&*p.name.name, value));
        }
        inner.params = Rc::new(params);

        self.depth += 1;
        let result = self.body(&t.body, &mut inner, entity, parent);
        self.depth -= 1;
        result
    }

    fn range(&self, f: &For, env: &Env<'a>) -> Result<std::ops::Range<i128>, Error> {
        Ok(self.int(&f.start, env)?..self.int(&f.end, env)?)
    }

    fn opt_value(
        &self,
        v: Option<&Value>,
        env: &Env<'a>,
        parent: Option<u32>,
    ) -> Result<Option<Lit>, Error> {
        v.map(|v| self.value(v, env, parent)).transpose()
    }

    fn value(&self, v: &Value, env: &Env<'a>, parent: Option<u32>) -> Result<Lit, Error> {
        Ok(match &v.kind {
            ValueKind::Expr(e) => self.expr(e, env)?,
            ValueKind::Str(s) => Lit::Str(s.clone()),
            ValueKind::Struct(fields) => Lit::Struct(self.fields(fields, env, parent)?),
            ValueKind::Array(items) => Lit::Array(
                items
                    .iter()
                    .map(|i| self.value(i, env, parent))
                    .collect::<Result<_, _>>()?,
            ),
            ValueKind::Variant(name, fields) => {
                Lit::Variant(name.name.clone(), self.fields(fields, env, parent)?)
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
        fields: &[(crate::Ident, Value)],
        env: &Env<'a>,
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
            out.push((name.name.clone(), self.value(value, env, parent)?));
        }
        Ok(out)
    }

    fn int(&self, e: &Expr, env: &Env<'a>) -> Result<i128, Error> {
        match self.expr(e, env)? {
            Lit::Int(n) => Ok(n),
            _ => Err(Error::new(e.span, "expected an integer")),
        }
    }

    /// The entity named `name` in the current scope. Names are only known
    /// once every entity is declared, so the first walk, which writes no
    /// entries, gets a placeholder.
    fn entity_ref(&self, name: &str, env: &Env<'a>, span: Span) -> Result<Lit, Error> {
        if !self.fill {
            return Ok(Lit::Entity(u32::MAX));
        }
        match self.scopes[env.scope as usize].get(name) {
            Some(&e) => Ok(Lit::Entity(e)),
            None => Err(Error::new(span, format!("no entity `{name}`"))),
        }
    }

    fn expr(&self, e: &Expr, env: &Env<'a>) -> Result<Lit, Error> {
        Ok(match &e.kind {
            ExprKind::Int(n) => match i128::try_from(*n) {
                Ok(n) => Lit::Int(n),
                Err(_) => return Err(Error::new(e.span, "integer too large")),
            },
            ExprKind::Float(f) => Lit::Float(*f),
            ExprKind::Bool(b) => Lit::Bool(*b),
            ExprKind::Param(name) => match env.params.iter().find(|(n, _)| **n == *name.name) {
                Some((_, value)) => value.clone(),
                None => {
                    return Err(Error::new(
                        name.span,
                        format!("no parameter `${}`", name.name),
                    ));
                }
            },
            ExprKind::Ident(name) => match env.vars.iter().rev().find(|(n, _)| **n == *name.name) {
                Some(&(_, i)) => Lit::Int(i),
                None => Lit::Ident {
                    name: name.name.clone(),
                    entity: self.scopes[env.scope as usize].get(&name.name).copied(),
                },
            },
            ExprKind::Index(name, index) => {
                let key = format!("{}[{}]", name.name, self.int(index, env)?);
                self.entity_ref(&key, env, e.span)?
            }
            ExprKind::Neg(inner) => match self.expr(inner, env)? {
                Lit::Int(n) => match n.checked_neg() {
                    Some(n) => Lit::Int(n),
                    None => return Err(Error::new(e.span, "integer overflow")),
                },
                Lit::Float(f) => Lit::Float(-f),
                _ => return Err(Error::new(e.span, "only numbers can be negated")),
            },
            ExprKind::Bin(op, lhs, rhs) => {
                let (l, r) = (self.expr(lhs, env)?, self.expr(rhs, env)?);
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
        if b == 0 && matches!(op, Op::Div | Op::Rem) {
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
