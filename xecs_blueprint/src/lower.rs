use std::hash::BuildHasherDefault;

use ahash::{AHashMap, AHasher, RandomState};
use hashbrown::{HashMap, HashTable};

use crate::{
    Error, Source, Span,
    ast::{Ast, Kind, NONE, Node},
    format::{self, Const},
    program::{
        Entry, Name, NumTy, Op, Param, PathId, Piece, Program, Record, Slice, StrId, Template,
        Type, TypeArg, TypeId, Unit, Use, Value, ValueId,
    },
    symbols::{Symbol, Symbols},
};

/// Lowers the parsed `asts` of `sources`, the main source first, into a
/// program.
pub(crate) fn lower(
    sources: &[Source<'_>],
    asts: &[Ast],
    symbols: Symbols,
) -> Result<Program, Error> {
    let mut l = Lower {
        sources,
        asts,
        p: Program {
            symbols,
            uses: Vec::new(),
            main: Unit::default(),
            templates: Vec::new(),
            values: Vec::new(),
            value_spans: Vec::new(),
            items: Vec::new(),
            fields: Vec::new(),
            pieces: Vec::new(),
            segments: Vec::new(),
            paths: Vec::new(),
            strings: String::new(),
            types: Vec::new(),
            type_args: Vec::new(),
            type_list: Vec::new(),
        },
        path_table: HashTable::new(),
        hasher: RandomState::new(),
        modules: Vec::new(),
        uses: Vec::new(),
        templates: AHashMap::new(),
        resolved: AHashMap::new(),
        defaults: AHashMap::new(),
        ast_paths: asts
            .iter()
            .map(|ast| vec![PathId(u32::MAX); ast.lists.len()])
            .collect(),
        symbol_buf: Vec::new(),
        spreading: Vec::new(),
        pool: Vec::new(),
        item_stack: Vec::new(),
        field_stack: Vec::new(),
    };
    l.index()?;

    let main_templates: Vec<u32> = asts[0]
        .list(asts[0].items)
        .iter()
        .copied()
        .filter(|&n| asts[0].node(n).kind == Kind::Template)
        .collect();
    for node in main_templates {
        let template = l.template(node)?;
        l.p.templates.push(template);
    }

    let mut unit = Unit::default();
    let mut scope = Scope::default();
    let mut env = Env::new(0);
    let items = asts[0].items;
    l.declare(&mut unit, &mut scope, &mut env, items, None)?;
    l.group(
        &mut unit,
        &mut scope,
        &mut env,
        items,
        None,
        None,
        &mut Vec::new(),
    )?;
    unit.names = scope.named;
    l.p.main = unit;
    Ok(l.p)
}

/// The names of one scope: the main source's top level, a template, or one
/// spread of a template.
#[derive(Default)]
struct Scope {
    names: HashMap<Symbol, Slot, BuildHasherDefault<AHasher>>,
    /// The named records, in declaration order.
    named: Vec<(Name, u32)>,
    /// Every record declared in the scope, in the order the declaring pass
    /// met them; the defining pass meets them in the same order.
    declared: Vec<u32>,
    /// How many of `declared` the defining pass has met.
    cursor: usize,
    /// Every spread in the scope, in the order the declaring pass met
    /// them: the template's source and node, and the scope of its records.
    spreads: Vec<(u32, u32, Scope)>,
    /// How many of `spreads` the defining pass has met.
    spread_cursor: usize,
}

/// The records one name declares: one without an index, and any number
/// with one.
struct Slot {
    plain: Option<u32>,
    indexed: Indexed,
}

/// The records of one name declared with an index. Loops declare runs of
/// adjacent indices, kept in an array; indices far from the run go to a map.
enum Indexed {
    Dense { first: i128, ids: Vec<u32> },
    Sparse(AHashMap<i128, u32>),
}

/// How far past either end of a dense run an index may land before the run
/// turns sparse.
const MAX_GAP: i128 = 64;

impl Slot {
    fn new() -> Self {
        Self {
            plain: None,
            indexed: Indexed::Dense {
                first: 0,
                ids: Vec::new(),
            },
        }
    }

    fn get(&self, index: Option<i128>) -> Option<u32> {
        let Some(index) = index else {
            return self.plain;
        };
        match &self.indexed {
            Indexed::Dense { first, ids } => {
                let at = usize::try_from(index.checked_sub(*first)?).ok()?;
                ids.get(at).copied().filter(|&id| id != u32::MAX)
            }
            Indexed::Sparse(map) => map.get(&index).copied(),
        }
    }

    /// Declares `id` under `index`, or returns false if a record has it.
    fn insert(&mut self, index: Option<i128>, id: u32) -> bool {
        let Some(index) = index else {
            return self.plain.replace(id).is_none();
        };
        if let Indexed::Dense { first, ids } = &mut self.indexed {
            if ids.is_empty() {
                *first = index;
            }
            let len = ids.len() as i128;
            let offset = index.saturating_sub(*first);
            if (0..(len + MAX_GAP)).contains(&offset) {
                let at = offset as usize;
                if at >= ids.len() {
                    ids.resize(at + 1, u32::MAX);
                }
                return std::mem::replace(&mut ids[at], id) == u32::MAX;
            }
            if (-MAX_GAP..0).contains(&offset) {
                let grow = (-offset) as usize;
                ids.splice(0..0, std::iter::repeat_n(u32::MAX, grow));
                ids[0] = id;
                *first = index;
                return true;
            }
            let map = ids
                .iter()
                .enumerate()
                .filter(|&(_, &id)| id != u32::MAX)
                .map(|(at, &id)| (*first + (at as i128), id))
                .collect();
            self.indexed = Indexed::Sparse(map);
        }
        match &mut self.indexed {
            Indexed::Sparse(map) => map.insert(index, id).is_none(),
            Indexed::Dense { .. } => unreachable!("a dense run turned sparse above"),
        }
    }
}

/// What names mean where a body is lowered.
struct Env {
    /// The source the body was written in.
    src: u32,
    /// The loop variables in scope, innermost last.
    loops: Vec<(Symbol, i128)>,
    /// The parameters in scope, and the value each stands for.
    params: Vec<(Symbol, ValueId)>,
    /// Whether a parameter's default is being lowered.
    default: bool,
}

impl Env {
    fn new(src: u32) -> Self {
        Self {
            src,
            loops: Vec::new(),
            params: Vec::new(),
            default: false,
        }
    }
}

/// What `super` names in the entries being lowered.
#[derive(Debug, Clone, Copy)]
enum Sup {
    Record(u32),
    TopLevel,
    TemplateRoot,
}

/// One record's entries while its body is lowered.
#[derive(Default)]
struct Builder {
    sets: Vec<(PathId, Option<ValueId>, Span)>,
    edges: Vec<(PathId, ValueId, Option<ValueId>, Span)>,
}

/// An edge every record of a scope starts with: `Rel <- { .. }`.
type Initial = Option<(PathId, ValueId, Option<ValueId>, Span)>;

struct Lower<'a> {
    sources: &'a [Source<'a>],
    asts: &'a [Ast],
    p: Program,
    /// Every interned path, found by its segments.
    path_table: HashTable<PathId>,
    hasher: RandomState,
    /// Each source's module.
    modules: Vec<PathId>,
    /// Each source's `use` lines: path, and whether it is a glob.
    uses: Vec<Vec<(PathId, bool)>>,
    /// Every template, by module and name: its source and node.
    templates: AHashMap<(PathId, Symbol), (u32, u32)>,
    /// The template each spread path resolved to, by the source it was
    /// written in.
    resolved: AHashMap<(u32, PathId), (u32, u32)>,
    /// The path each source's path lists name, by the list's offset, or
    /// `u32::MAX` before the list is first met.
    ast_paths: Vec<Vec<PathId>>,
    /// Scratch space for the segments of a path being interned.
    symbol_buf: Vec<Symbol>,
    /// Each parameter's lowered default, by its source and node.
    defaults: AHashMap<(u32, u32), ValueId>,
    /// The templates whose records are being declared, outermost first.
    spreading: Vec<(u32, u32)>,
    /// Builders not in use.
    pool: Vec<Builder>,
    /// Items of the arrays and tuples being lowered, innermost last.
    item_stack: Vec<ValueId>,
    /// Fields of the structs being lowered, innermost last.
    field_stack: Vec<(Symbol, ValueId)>,
}

impl Lower<'_> {
    #[inline]
    fn span(src: u32, node: &Node) -> Span {
        Span::new(src, node.start, node.end)
    }

    fn text(&self, src: u32, node: &Node) -> &str {
        &self.sources[src as usize].text[(node.start as usize)..(node.end as usize)]
    }

    fn intern_path(&mut self, segments: &[Symbol]) -> PathId {
        let hash = self.hasher.hash_one(segments);
        let (paths, all) = (&self.p.paths, &self.p.segments);
        let get = |id: &PathId| {
            let s = paths[id.0 as usize];
            &all[(s.start as usize)..((s.start + s.len) as usize)]
        };
        if let Some(&id) = self.path_table.find(hash, |id| get(id) == segments) {
            return id;
        }
        let id = PathId(self.p.paths.len() as u32);
        let start = self.p.segments.len() as u32;
        self.p.segments.extend_from_slice(segments);
        self.p.paths.push(Slice {
            start,
            len: segments.len() as u32,
        });
        let (paths, all, hasher) = (&self.p.paths, &self.p.segments, &self.hasher);
        self.path_table.insert_unique(hash, id, |id| {
            let s = paths[id.0 as usize];
            hasher.hash_one(&all[(s.start as usize)..((s.start + s.len) as usize)])
        });
        id
    }

    /// The path written as the symbol list at `list` in source `src`.
    /// Each path is interned once, the first time it is met, and found
    /// again by its list's offset.
    fn ast_path(&mut self, src: u32, list: u32) -> PathId {
        let cached = self.ast_paths[src as usize][list as usize];
        if cached.0 != u32::MAX {
            return cached;
        }
        let asts = self.asts;
        self.symbol_buf.clear();
        self.symbol_buf.extend(
            asts[src as usize]
                .list(list)
                .iter()
                .map(|&s| Symbol::from_raw(s)),
        );
        let buf = std::mem::take(&mut self.symbol_buf);
        let id = self.intern_path(&buf);
        self.symbol_buf = buf;
        self.ast_paths[src as usize][list as usize] = id;
        id
    }

    fn string(&mut self, text: &str) -> StrId {
        let start = self.p.strings.len() as u32;
        self.p.strings.push_str(text);
        StrId(Slice {
            start,
            len: text.len() as u32,
        })
    }

    fn push_value(&mut self, value: Value, span: Span) -> ValueId {
        let id = ValueId(self.p.values.len() as u32);
        self.p.values.push(value);
        self.p.value_spans.push(span);
        id
    }

    /// Records every source's module, `use` lines, and templates.
    fn index(&mut self) -> Result<(), Error> {
        for (src, source) in self.sources.iter().enumerate() {
            let segments: Vec<Symbol> = source
                .module
                .split("::")
                .filter(|s| !s.is_empty())
                .map(|s| self.p.symbols.intern(s))
                .collect();
            let module = self.intern_path(&segments);
            self.modules.push(module);

            let src = src as u32;
            let ast = &self.asts[src as usize];
            let mut uses = Vec::new();
            for &item in ast.list(ast.items) {
                let node = *ast.node(item);
                match node.kind {
                    Kind::Use => {
                        let path = self.ast_path(src, node.a);
                        let glob = node.b == 1;
                        uses.push((path, glob));
                        if src == 0 {
                            self.p.uses.push(Use {
                                path,
                                glob,
                                span: Self::span(src, &node),
                            });
                        }
                    }
                    Kind::Template => {
                        let name = Symbol::from_raw(node.a);
                        if self.templates.insert((module, name), (src, item)).is_some() {
                            return Err(Error::new(
                                Self::span(src, &node),
                                format!("template `{}` is declared twice", self.p.name(name)),
                            ));
                        }
                    }
                    _ => {}
                }
            }
            self.uses.push(uses);
        }
        Ok(())
    }

    /// Lowers the main source's template at `node` on its own.
    fn template(&mut self, node: u32) -> Result<Template, Error> {
        let ast = &self.asts[0];
        let t = *ast.node(node);
        let mut unit = Unit::default();
        unit.records.push(Record {
            name: None,
            parent: None,
            entries: Slice::default(),
            span: Self::span(0, &t),
        });

        let mut params = Vec::new();
        let mut env = Env::new(0);
        for (i, &param) in ast.list(t.b).iter().enumerate() {
            let pn = *self.asts[0].node(param);
            let name = Symbol::from_raw(pn.a);
            let span = Self::span(0, &pn);
            if env.params.iter().any(|&(n, _)| n == name) {
                return Err(Error::new(
                    span,
                    format!("parameter `${}` is declared twice", self.p.name(name)),
                ));
            }
            let ty = self.ty(0, pn.b)?;
            let default = self.default(0, pn.c)?;
            let value = self.push_value(Value::Param(i as u32), span);
            env.params.push((name, value));
            params.push(Param {
                name,
                ty,
                default,
                span,
            });
        }

        let mut scope = Scope::default();
        self.spreading.push((0, node));
        let declared = self.declare(&mut unit, &mut scope, &mut env, t.c, Some(0));
        self.spreading.pop();
        declared?;
        let mut b = self.pool.pop().unwrap_or_default();
        self.members(
            &mut unit,
            &mut scope,
            &mut env,
            t.c,
            0,
            Sup::TemplateRoot,
            &mut b,
        )?;
        self.flush(&mut unit, 0, b);
        unit.names = scope.named;
        Ok(Template {
            name: Symbol::from_raw(t.a),
            params,
            unit,
            span: Self::span(0, &t),
        })
    }

    /// The default value of the parameter at `param` in source `src`, if it
    /// has one, lowered once and shared by every spread.
    fn cached_default(&mut self, src: u32, param: u32) -> Result<Option<ValueId>, Error> {
        if let Some(&value) = self.defaults.get(&(src, param)) {
            return Ok(Some(value));
        }
        let node = self.asts[src as usize].node(param).c;
        let value = self.default(src, node)?;
        if let Some(value) = value {
            self.defaults.insert((src, param), value);
        }
        Ok(value)
    }

    /// The default value at `node` in source `src`, if any.
    fn default(&mut self, src: u32, node: u32) -> Result<Option<ValueId>, Error> {
        if node == NONE {
            return Ok(None);
        }
        let mut env = Env::new(src);
        env.default = true;
        let value = self.value(&Scope::default(), &env, node, Sup::TemplateRoot)?;
        Ok(Some(value))
    }

    fn ty(&mut self, src: u32, node: u32) -> Result<TypeId, Error> {
        let asts = self.asts;
        let n = *self.asts[src as usize].node(node);
        let ty = match n.kind {
            Kind::TyPath => {
                let path = self.ast_path(src, n.a);
                let mut args = Vec::new();
                for &arg in asts[src as usize].list(n.b) {
                    let an = *self.asts[src as usize].node(arg);
                    args.push(if an.kind == Kind::TyInt {
                        TypeArg::Int(self.ty_int(src, &an)?)
                    } else {
                        TypeArg::Type(self.ty(src, arg)?)
                    });
                }
                let start = self.p.type_args.len() as u32;
                let len = args.len() as u32;
                self.p.type_args.extend(args);
                Type::Path(path, Slice { start, len })
            }
            Kind::TyArray => {
                let elem = self.ty(src, n.a)?;
                let len = self.ty_int(src, self.asts[src as usize].node(n.b))?;
                Type::Array(elem, len)
            }
            Kind::TyTuple => {
                let mut list = Vec::new();
                for &t in asts[src as usize].list(n.a) {
                    list.push(self.ty(src, t)?);
                }
                let start = self.p.type_list.len() as u32;
                let len = list.len() as u32;
                self.p.type_list.extend(list);
                Type::Tuple(Slice { start, len })
            }
            _ => unreachable!("the parser builds only type nodes here"),
        };
        let id = TypeId(self.p.types.len() as u32);
        self.p.types.push(ty);
        Ok(id)
    }

    fn ty_int(&self, src: u32, node: &Node) -> Result<u64, Error> {
        let value =
            parse_int(self.text(src, node)).map_err(|m| Error::new(Self::span(src, node), m))?;
        u64::try_from(value).map_err(|_| {
            Error::new(
                Self::span(src, node),
                "expected a non-negative integer that fits in 64 bits",
            )
        })
    }

    /// Declares every record of the list at `list`, recursing into loops,
    /// scopes, and records: allocates each one, numbers it in `scope`, and
    /// names it. Records found directly in the list get `parent`.
    fn declare(
        &mut self,
        unit: &mut Unit,
        scope: &mut Scope,
        env: &mut Env,
        list: u32,
        parent: Option<u32>,
    ) -> Result<(), Error> {
        let asts = self.asts;
        let src = env.src;
        for &member in asts[src as usize].list(list) {
            let n = *self.asts[src as usize].node(member);
            match n.kind {
                Kind::Record => {
                    let id = unit.records.len() as u32;
                    let name = if n.a == NONE {
                        None
                    } else {
                        let index = if n.b == NONE {
                            None
                        } else {
                            Some(self.fold(env, n.b)?)
                        };
                        Some(Name {
                            symbol: Symbol::from_raw(n.a),
                            index,
                        })
                    };
                    if let Some(name) = name {
                        let slot = scope.names.entry(name.symbol).or_insert_with(Slot::new);
                        if !slot.insert(name.index, id) {
                            return Err(Error::new(
                                Self::span(src, &n),
                                format!("`{}` is declared twice", self.name_text(name)),
                            ));
                        }
                        scope.named.push((name, id));
                    }
                    unit.records.push(Record {
                        name,
                        parent,
                        entries: Slice::default(),
                        span: Self::span(src, &n),
                    });
                    scope.declared.push(id);
                    self.declare(unit, scope, env, n.c, Some(id))?;
                }
                Kind::For => {
                    let (from, to) = self.bounds(env, &n)?;
                    for i in from..to {
                        env.loops.push((Symbol::from_raw(n.a), i));
                        let result = self.declare(unit, scope, env, n.d, parent);
                        env.loops.pop();
                        result?;
                    }
                }
                Kind::ScopeOut | Kind::ScopeIn => self.declare(unit, scope, env, n.c, parent)?,
                Kind::Spread => {
                    let span = Self::span(src, &n);
                    let path = self.ast_path(src, n.a);
                    let (t_src, t_node) = self.resolve(src, path, span)?;
                    if self.spreading.contains(&(t_src, t_node)) {
                        return Err(Error::new(
                            span,
                            format!("template `{}` spreads itself", self.p.path_text(path)),
                        ));
                    }
                    let body = self.asts[t_src as usize].node(t_node).c;
                    let mut t_scope = Scope::default();
                    let mut t_env = Env::new(t_src);
                    self.spreading.push((t_src, t_node));
                    let result = self.declare(unit, &mut t_scope, &mut t_env, body, parent);
                    self.spreading.pop();
                    result?;
                    scope.spreads.push((t_src, t_node, t_scope));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// A loop's bounds.
    fn bounds(&self, env: &Env, n: &Node) -> Result<(i128, i128), Error> {
        let from = self.fold(env, n.b)?;
        let to = self.fold(env, n.c)?;
        if from > to {
            return Err(Error::new(
                Self::span(env.src, n),
                format!("the loop's range {from}..{to} runs backwards"),
            ));
        }
        Ok((from, to))
    }

    fn name_text(&self, name: Name) -> String {
        match name.index {
            Some(i) => format!("{}[{i}]", self.p.name(name.symbol)),
            None => self.p.name(name.symbol).to_string(),
        }
    }

    /// Defines the records of the group at `list`: the top level or a
    /// scope. Each record found directly in it is a child of `owner` and
    /// starts with `initial`; their ids are pushed to `ids`.
    #[allow(clippy::too_many_arguments)]
    fn group(
        &mut self,
        unit: &mut Unit,
        scope: &mut Scope,
        env: &mut Env,
        list: u32,
        owner: Option<u32>,
        initial: Initial,
        ids: &mut Vec<u32>,
    ) -> Result<(), Error> {
        let asts = self.asts;
        let src = env.src;
        for &member in asts[src as usize].list(list) {
            let n = *self.asts[src as usize].node(member);
            match n.kind {
                Kind::Record => {
                    let id = self.record(unit, scope, env, &n, owner, initial)?;
                    ids.push(id);
                }
                Kind::For => {
                    let (from, to) = self.bounds(env, &n)?;
                    for i in from..to {
                        env.loops.push((Symbol::from_raw(n.a), i));
                        let result = self.group(unit, scope, env, n.d, owner, initial, ids);
                        env.loops.pop();
                        result?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Defines the record declared at `n`, the next in `scope`, starting
    /// with `initial`, and returns its id.
    fn record(
        &mut self,
        unit: &mut Unit,
        scope: &mut Scope,
        env: &mut Env,
        n: &Node,
        owner: Option<u32>,
        initial: Initial,
    ) -> Result<u32, Error> {
        let id = scope.declared[scope.cursor];
        scope.cursor += 1;
        let mut b = self.pool.pop().unwrap_or_default();
        if let Some(edge) = initial {
            b.edges.push(edge);
        }
        let sup = owner.map_or(Sup::TopLevel, Sup::Record);
        let result = self.members(unit, scope, env, n.c, id, sup, &mut b);
        self.flush(unit, id, b);
        result.map(|()| id)
    }

    /// Moves `b`'s entries into `unit` as `record`'s, and returns `b` to the
    /// pool.
    fn flush(&mut self, unit: &mut Unit, record: u32, mut b: Builder) {
        let start = unit.entries.len() as u32;
        unit.entries
            .extend(
                b.sets
                    .drain(..)
                    .map(|(path, value, span)| Entry::Set { path, value, span }),
            );
        unit.entries.extend(
            b.edges
                .drain(..)
                .map(|(rel, target, payload, span)| Entry::Edge {
                    rel,
                    target,
                    payload,
                    span,
                }),
        );
        unit.records[record as usize].entries = Slice {
            start,
            len: (unit.entries.len() as u32) - start,
        };
        self.pool.push(b);
    }

    /// Lowers the body at `list` into `b`, the builder of `record`, whose
    /// entries see `sup` as `super`.
    #[allow(clippy::too_many_arguments)]
    fn members(
        &mut self,
        unit: &mut Unit,
        scope: &mut Scope,
        env: &mut Env,
        list: u32,
        record: u32,
        sup: Sup,
        b: &mut Builder,
    ) -> Result<(), Error> {
        let asts = self.asts;
        let src = env.src;
        for &member in asts[src as usize].list(list) {
            let n = *self.asts[src as usize].node(member);
            let span = Self::span(src, &n);
            match n.kind {
                Kind::Record => {
                    self.record(unit, scope, env, &n, Some(record), None)?;
                }
                Kind::For => {
                    let (from, to) = self.bounds(env, &n)?;
                    for i in from..to {
                        env.loops.push((Symbol::from_raw(n.a), i));
                        let result = self.members(unit, scope, env, n.d, record, sup, b);
                        env.loops.pop();
                        result?;
                    }
                }
                Kind::Set => {
                    let path = self.ast_path(src, n.a);
                    let value = if n.b == NONE {
                        None
                    } else {
                        Some(self.value(scope, env, n.b, sup)?)
                    };
                    match b.sets.iter_mut().find(|e| e.0 == path) {
                        Some(e) => *e = (path, value, span),
                        None => b.sets.push((path, value, span)),
                    }
                }
                Kind::Edge => {
                    let rel = self.ast_path(src, n.a);
                    let target = self.target(scope, env, n.b, sup)?;
                    let payload = if n.c == NONE {
                        None
                    } else {
                        Some(self.value(scope, env, n.c, sup)?)
                    };
                    self.edge(b, (rel, target, payload, span));
                }
                Kind::ScopeOut | Kind::ScopeIn => {
                    let rel = self.ast_path(src, n.a);
                    let payload = if n.b == NONE {
                        None
                    } else {
                        Some(self.value(scope, env, n.b, sup)?)
                    };
                    let mut ids = Vec::new();
                    if n.kind == Kind::ScopeIn {
                        let me = self.push_value(Value::Record(record), span);
                        let initial = Some((rel, me, payload, span));
                        self.group(unit, scope, env, n.c, Some(record), initial, &mut ids)?;
                    } else {
                        self.group(unit, scope, env, n.c, Some(record), None, &mut ids)?;
                        for id in ids {
                            let target = self.push_value(Value::Record(id), span);
                            self.edge(b, (rel, target, payload, span));
                        }
                    }
                }
                Kind::Remove => {
                    let path = self.ast_path(src, n.a);
                    if n.b == NONE {
                        let before = b.sets.len() + b.edges.len();
                        b.sets.retain(|e| e.0 != path);
                        b.edges.retain(|e| e.0 != path);
                        if b.sets.len() + b.edges.len() == before {
                            return Err(Error::new(
                                span,
                                format!(
                                    "`{}` has no value or edges here to remove",
                                    self.p.path_text(path)
                                ),
                            ));
                        }
                    } else {
                        let target = self.target(scope, env, n.b, sup)?;
                        let wanted = self.p.value(target);
                        let p = &self.p;
                        match b
                            .edges
                            .iter()
                            .position(|e| (e.0 == path) && (p.value(e.1) == wanted))
                        {
                            Some(i) => {
                                b.edges.remove(i);
                            }
                            None => {
                                return Err(Error::new(
                                    span,
                                    format!(
                                        "there is no edge `{}({})` here to remove",
                                        self.p.path_text(path),
                                        self.text(src, self.asts[src as usize].node(n.b))
                                    ),
                                ));
                            }
                        }
                    }
                }
                Kind::Spread => self.spread(unit, scope, env, &n, record, sup, b)?,
                _ => {}
            }
        }
        Ok(())
    }

    /// Adds `edge` to `b`, replacing the payload of an edge with the same
    /// relation and target.
    fn edge(&self, b: &mut Builder, edge: (PathId, ValueId, Option<ValueId>, Span)) {
        let target = self.p.value(edge.1);
        match b
            .edges
            .iter_mut()
            .find(|e| (e.0 == edge.0) && (self.p.value(e.1) == target))
        {
            Some(e) => *e = edge,
            None => b.edges.push(edge),
        }
    }

    /// An edge's target: a record or a parameter.
    fn target(&mut self, scope: &Scope, env: &Env, node: u32, sup: Sup) -> Result<ValueId, Error> {
        let value = self.value(scope, env, node, sup)?;
        match self.p.value(value) {
            Value::Record(_) | Value::Param(_) => Ok(value),
            _ => Err(Error::new(
                Self::span(env.src, self.asts[env.src as usize].node(node)),
                "an edge's target is a record or a parameter",
            )),
        }
    }

    /// Inlines the spread at `n`, the next of `scope`'s declared spreads,
    /// into `record`, whose entries see `sup`.
    #[allow(clippy::too_many_arguments)]
    fn spread(
        &mut self,
        unit: &mut Unit,
        scope: &mut Scope,
        env: &mut Env,
        n: &Node,
        record: u32,
        sup: Sup,
        b: &mut Builder,
    ) -> Result<(), Error> {
        let src = env.src;
        let span = Self::span(src, n);
        let path = self.ast_path(src, n.a);
        let (t_src, t_node, mut t_scope) = std::mem::take(&mut scope.spreads[scope.spread_cursor]);
        scope.spread_cursor += 1;

        let asts = self.asts;
        let t = *asts[t_src as usize].node(t_node);
        let params = asts[t_src as usize].list(t.b);
        let args = asts[src as usize].list(n.b);

        let unbound = ValueId(u32::MAX);
        let mut t_env = Env::new(t_src);
        t_env.params = params
            .iter()
            .map(|&p| (Symbol::from_raw(asts[t_src as usize].node(p).a), unbound))
            .collect();
        let mut named = false;
        for (i, &arg) in args.iter().enumerate() {
            let arg = *asts[src as usize].node(arg);
            let arg_span = Self::span(src, &arg);
            let slot = if arg.a == NONE {
                if named {
                    return Err(Error::new(
                        arg_span,
                        "a positional argument cannot follow a named one",
                    ));
                }
                if i >= params.len() {
                    return Err(Error::new(
                        arg_span,
                        format!(
                            "template `{}` takes {} argument{}",
                            self.p.path_text(path),
                            params.len(),
                            if params.len() == 1 { "" } else { "s" }
                        ),
                    ));
                }
                i
            } else {
                named = true;
                let name = Symbol::from_raw(arg.a);
                match t_env.params.iter().position(|&(p, _)| p == name) {
                    Some(slot) => {
                        if t_env.params[slot].1 != unbound {
                            return Err(Error::new(
                                arg_span,
                                format!("`{}` is given twice", self.p.name(name)),
                            ));
                        }
                        slot
                    }
                    None => {
                        return Err(Error::new(
                            arg_span,
                            format!(
                                "template `{}` has no parameter `{}`",
                                self.p.path_text(path),
                                self.p.name(name)
                            ),
                        ));
                    }
                }
            };
            t_env.params[slot].1 = self.value(scope, env, arg.b, sup)?;
        }

        let mut missing = Vec::new();
        for (slot, &param) in params.iter().enumerate() {
            if t_env.params[slot].1 == unbound {
                match self.cached_default(t_src, param)? {
                    Some(value) => t_env.params[slot].1 = value,
                    None => missing.push(format!("`{}`", self.p.name(t_env.params[slot].0))),
                }
            }
        }
        if !missing.is_empty() {
            return Err(Error::new(
                span,
                format!(
                    "template `{}` needs {}",
                    self.p.path_text(path),
                    missing.join(", ")
                ),
            ));
        }

        self.members(
            unit,
            &mut t_scope,
            &mut t_env,
            t.c,
            record,
            Sup::TemplateRoot,
            b,
        )
    }

    /// The template a spread in source `src` names by `path`: its source
    /// and node.
    fn resolve(&mut self, src: u32, path: PathId, span: Span) -> Result<(u32, u32), Error> {
        if let Some(&found) = self.resolved.get(&(src, path)) {
            return Ok(found);
        }
        let found = self.resolve_uncached(src, path, span)?;
        self.resolved.insert((src, path), found);
        Ok(found)
    }

    fn resolve_uncached(
        &mut self,
        src: u32,
        path: PathId,
        span: Span,
    ) -> Result<(u32, u32), Error> {
        let segments = self.p.path(path).to_vec();
        let module = self.modules[src as usize];
        let (last, prefix) = segments.split_last().expect("a path has a segment");

        if prefix.is_empty() {
            if let Some(&found) = self.templates.get(&(module, *last)) {
                return Ok(found);
            }
            let mut found: Option<(u32, u32)> = None;
            for &(used, glob) in self.uses[src as usize].clone().iter() {
                let used_segments = self.p.path(used).to_vec();
                let from = if glob {
                    used
                } else if used_segments.last() == Some(last) {
                    let (_, prefix) = used_segments.split_last().expect("a path has a segment");
                    self.intern_path(prefix)
                } else {
                    continue;
                };
                if let Some(&candidate) = self.templates.get(&(from, *last)) {
                    if found.is_some_and(|f| f != candidate) {
                        return Err(Error::new(
                            span,
                            format!(
                                "template `{}` is ambiguous: more than one `use` brings one in",
                                self.p.name(*last)
                            ),
                        ));
                    }
                    found = Some(candidate);
                }
            }
            return found
                .ok_or_else(|| Error::new(span, format!("no template `{}`", self.p.name(*last))));
        }

        let module_path = if self.p.name(prefix[0]) == "self" {
            let mut segments = self.p.path(module).to_vec();
            segments.extend_from_slice(&prefix[1..]);
            self.intern_path(&segments)
        } else {
            self.intern_path(prefix)
        };
        self.templates
            .get(&(module_path, *last))
            .copied()
            .ok_or_else(|| Error::new(span, format!("no template `{}`", self.p.path_text(path))))
    }

    /// Folds the integer expression at `node` of `env`'s source.
    fn fold(&self, env: &Env, node: u32) -> Result<i128, Error> {
        let src = env.src;
        let n = *self.asts[src as usize].node(node);
        let span = Self::span(src, &n);
        let err = |m: &str| Error::new(span, m.to_string());
        match n.kind {
            Kind::Int => {
                let text = self.text(src, &n);
                let value = parse_int(text).map_err(|m| err(&m))?;
                match int_suffix(text) {
                    Some(ty) if cast_int(value, ty) != value => Err(err(&format!(
                        "`{text}` is out of range for `{}`",
                        ty.name()
                    ))),
                    _ => Ok(value),
                }
            }
            Kind::Path => {
                let list = self.asts[src as usize].list(n.a);
                if let [s] = list
                    && let Some(&(_, v)) = env.loops.iter().rev().find(|(name, _)| name.raw() == *s)
                {
                    return Ok(v);
                }
                Err(err(
                    "expected an integer: a literal, a loop variable, or arithmetic on them",
                ))
            }
            Kind::Neg => self
                .fold(env, n.a)?
                .checked_neg()
                .ok_or_else(|| err("the integer overflows")),
            Kind::Bin => {
                let (a, b) = (self.fold(env, n.a)?, self.fold(env, n.b)?);
                let result = match op_of(n.c) {
                    Op::Add => a.checked_add(b),
                    Op::Sub => a.checked_sub(b),
                    Op::Mul => a.checked_mul(b),
                    Op::Div if b == 0 => return Err(err("division by zero")),
                    Op::Div => a.checked_div(b),
                    Op::Rem if b == 0 => return Err(err("remainder by zero")),
                    Op::Rem => a.checked_rem(b),
                };
                result.ok_or_else(|| err("the integer overflows"))
            }
            Kind::Cast => {
                let ty = NumTy::from_name(self.p.name(Symbol::from_raw(n.b)));
                match ty {
                    Some(ty) if !matches!(ty, NumTy::F32 | NumTy::F64) => {
                        Ok(cast_int(self.fold(env, n.a)?, ty))
                    }
                    _ => Err(err("an integer here casts only to an integer type")),
                }
            }
            Kind::Float => Err(err("expected an integer, found a float")),
            _ => Err(err(
                "expected an integer: a literal, a loop variable, or arithmetic on them",
            )),
        }
    }

    /// Lowers the value at `node` of `env`'s source, naming records of
    /// `scope`, with `super` meaning `sup`.
    fn value(&mut self, scope: &Scope, env: &Env, node: u32, sup: Sup) -> Result<ValueId, Error> {
        let src = env.src;
        let n = *self.asts[src as usize].node(node);
        let span = Self::span(src, &n);
        let value = match n.kind {
            Kind::Int => Value::Int(self.string_of(src, &n)),
            Kind::Float => Value::Float(self.string_of(src, &n)),
            Kind::Bool => Value::Bool(n.a == 1),
            Kind::Str => {
                let text = self.text(src, &n);
                let unescaped = unescape(&text[1..(text.len() - 1)]).map_err(|(at, m)| {
                    let at = n.start + 1 + (at as u32);
                    Error::new(Span::new(src, at, at + 1), m)
                })?;
                Value::Str(self.string(&unescaped))
            }
            Kind::Format => return self.format(scope, env, &n, sup),
            Kind::RawStr => {
                let text = self.text(src, &n);
                let hashes = text[1..].bytes().take_while(|&c| c == b'#').count();
                let content = text[(2 + hashes)..(text.len() - 1 - hashes)].to_string();
                Value::Str(self.string(&content))
            }
            Kind::Struct => Value::Struct(self.fields(scope, env, n.a, sup)?),
            Kind::Array => Value::Array(self.items(scope, env, n.a, sup)?),
            Kind::Call => {
                let path = self.ast_path(src, n.a);
                Value::Tuple(path, self.items(scope, env, n.b, sup)?)
            }
            Kind::Named => {
                let path = self.ast_path(src, n.a);
                Value::Named(path, self.fields(scope, env, n.b, sup)?)
            }
            Kind::Path => {
                let list = self.asts[src as usize].list(n.a);
                if let [s] = list {
                    let symbol = Symbol::from_raw(*s);
                    if let Some(&(_, v)) = env.loops.iter().rev().find(|(name, _)| *name == symbol)
                    {
                        return Ok(self.int(v, span));
                    }
                    if let Some(id) = scope.names.get(&symbol).and_then(|s| s.get(None)) {
                        return Ok(self.push_value(Value::Record(id), span));
                    }
                }
                Value::Path(self.ast_path(src, n.a))
            }
            Kind::Indexed => {
                let index = self.fold(env, n.b)?;
                let symbol = Symbol::from_raw(n.a);
                match scope.names.get(&symbol).and_then(|s| s.get(Some(index))) {
                    Some(id) => Value::Record(id),
                    None => {
                        return Err(Error::new(
                            span,
                            format!("no record `{}[{index}]`", self.p.name(symbol)),
                        ));
                    }
                }
            }
            Kind::ParamRef => {
                let symbol = Symbol::from_raw(n.a);
                if env.default {
                    return Err(Error::new(span, "a default cannot use parameters"));
                }
                return match env.params.iter().find(|&&(name, _)| name == symbol) {
                    Some(&(_, value)) => Ok(value),
                    None => Err(Error::new(
                        span,
                        format!("no parameter `${}`", self.p.name(symbol)),
                    )),
                };
            }
            Kind::Super => match sup {
                _ if env.default => {
                    return Err(Error::new(span, "a default cannot name records"));
                }
                Sup::Record(id) => Value::Record(id),
                Sup::TopLevel => {
                    return Err(Error::new(span, "`super` is used outside a nested record"));
                }
                Sup::TemplateRoot => {
                    return Err(Error::new(span, "`super` is used at a template's root"));
                }
            },
            Kind::Neg => {
                self.check_arith(env, n.a)?;
                Value::Neg(self.value(scope, env, n.a, sup)?)
            }
            Kind::Bin => {
                self.check_arith(env, n.a)?;
                self.check_arith(env, n.b)?;
                let a = self.value(scope, env, n.a, sup)?;
                let b = self.value(scope, env, n.b, sup)?;
                Value::Bin(op_of(n.c), a, b)
            }
            Kind::Cast => {
                self.check_arith(env, n.a)?;
                let Some(ty) = NumTy::from_name(self.p.name(Symbol::from_raw(n.b))) else {
                    return Err(Error::new(span, "`as` takes a primitive numeric type"));
                };
                Value::Cast(self.value(scope, env, n.a, sup)?, ty)
            }
            _ => unreachable!("the parser builds only value nodes here"),
        };
        Ok(self.push_value(value, span))
    }

    /// Lowers the string with holes `n`: holes showing constants are
    /// formatted into its text now, and holes showing template parameters
    /// stay holes.
    fn format(&mut self, scope: &Scope, env: &Env, n: &Node, sup: Sup) -> Result<ValueId, Error> {
        let asts = self.asts;
        let src = env.src;
        let span = Self::span(src, n);
        let mut text = String::new();
        let mut pieces: Vec<Piece> = Vec::new();
        for &piece in asts[src as usize].list(n.a) {
            let p = *asts[src as usize].node(piece);
            if p.kind == Kind::Text {
                let raw = self.text(src, &p);
                let unescaped = unescape(raw).map_err(|(at, m)| {
                    let at = p.start + (at as u32);
                    Error::new(Span::new(src, at, at + 1), m)
                })?;
                text.push_str(&unescaped);
                continue;
            }

            let spec_text = self.text(src, &p).to_string();
            let spec_span = Self::span(src, &p);
            let spec = format::parse_spec(&spec_text).map_err(|m| Error::new(spec_span, m))?;
            self.check_hole(env, p.a)?;
            let value = self.value(scope, env, p.a, sup)?;
            if let Value::Param(_) = self.p.value(value) {
                if !text.is_empty() {
                    pieces.push(Piece::Text(self.string(&text)));
                    text.clear();
                }
                let spec = self.string(&spec_text);
                pieces.push(Piece::Hole { value, spec });
            } else {
                let constant = self.constant(value)?;
                let shown = format::format(&constant, &spec)
                    .map_err(|m| Error::new(self.p.value_span(value), m))?;
                text.push_str(&shown);
            }
        }

        if pieces.is_empty() {
            let text = self.string(&text);
            return Ok(self.push_value(Value::Str(text), span));
        }
        if !text.is_empty() {
            pieces.push(Piece::Text(self.string(&text)));
        }
        let start = self.p.pieces.len() as u32;
        let len = pieces.len() as u32;
        self.p.pieces.extend(pieces);
        Ok(self.push_value(Value::Format(Slice { start, len }), span))
    }

    /// Checks that the value at `node` may be shown in a hole: a literal, a
    /// loop variable, arithmetic on numbers, or a parameter.
    fn check_hole(&self, env: &Env, node: u32) -> Result<(), Error> {
        let src = env.src;
        let n = *self.asts[src as usize].node(node);
        match n.kind {
            Kind::Int
            | Kind::Float
            | Kind::Bool
            | Kind::Str
            | Kind::RawStr
            | Kind::Format
            | Kind::Neg
            | Kind::Bin
            | Kind::Cast
            | Kind::ParamRef => Ok(()),
            Kind::Path
                if matches!(
                    self.asts[src as usize].list(n.a),
                    [s] if env.loops.iter().any(|(name, _)| name.raw() == *s)
                ) =>
            {
                Ok(())
            }
            _ => Err(Error::new(
                Self::span(src, &n),
                "a hole shows a number, text, a boolean, a loop variable, or a parameter",
            )),
        }
    }

    /// The constant `value` holds, its numbers typed as Rust types them:
    /// unsuffixed integers as `i32` and unsuffixed floats as `f64`, unless
    /// an operand fixes the type.
    fn constant(&self, value: ValueId) -> Result<Const, Error> {
        match self.infer(value)? {
            Ty::Int(ty) => self.eval(value, ty.unwrap_or(NumTy::I32)),
            Ty::Float(ty) => self.eval(value, ty.unwrap_or(NumTy::F64)),
            Ty::Str => match self.p.value(value) {
                Value::Str(s) => Ok(Const::Str(self.p.str(s).to_string())),
                _ => unreachable!("only a string has the string type"),
            },
            Ty::Bool => match self.p.value(value) {
                Value::Bool(b) => Ok(Const::Bool(b)),
                _ => unreachable!("only a boolean has the boolean type"),
            },
        }
    }

    /// The type of the constant `value`, numbers left untyped where nothing
    /// fixes their type.
    fn infer(&self, value: ValueId) -> Result<Ty, Error> {
        let span = self.p.value_span(value);
        Ok(match self.p.value(value) {
            Value::Int(text) => Ty::Int(int_suffix(self.p.str(text))),
            Value::Float(text) => Ty::Float(float_suffix(self.p.str(text))),
            Value::Str(_) => Ty::Str,
            Value::Bool(_) => Ty::Bool,
            Value::Neg(a) => match self.infer(a)? {
                t @ (Ty::Int(_) | Ty::Float(_)) => t,
                _ => return Err(Error::new(span, "only a number can be negated")),
            },
            Value::Bin(_, a, b) => match (self.infer(a)?, self.infer(b)?) {
                (Ty::Int(x), Ty::Int(y)) => Ty::Int(unify(x, y, span)?),
                (Ty::Float(x), Ty::Float(y)) => Ty::Float(unify(x, y, span)?),
                (Ty::Int(_), Ty::Float(_)) | (Ty::Float(_), Ty::Int(_)) => {
                    return Err(Error::new(
                        span,
                        "an integer and a float cannot be combined; cast one with `as`",
                    ));
                }
                _ => return Err(Error::new(span, "only numbers take part in arithmetic")),
            },
            Value::Cast(a, ty) => {
                if !matches!(self.infer(a)?, Ty::Int(_) | Ty::Float(_)) {
                    return Err(Error::new(span, "only a number can be cast"));
                }
                if is_float(ty) {
                    Ty::Float(Some(ty))
                } else {
                    Ty::Int(Some(ty))
                }
            }
            _ => {
                return Err(Error::new(
                    span,
                    "a hole shows a number, text, or a boolean, not this value",
                ));
            }
        })
    }

    /// Evaluates the numeric constant `value` as type `ty`, which `infer`
    /// resolved for it.
    fn eval(&self, value: ValueId, ty: NumTy) -> Result<Const, Error> {
        let span = self.p.value_span(value);
        let err = |m: String| Error::new(span, m);
        let int = |v: i128| -> Result<Const, Error> {
            if fits(v, ty) {
                Ok(Const::Int(v, ty))
            } else {
                Err(err(format!(
                    "the value {v} is out of range for `{}`",
                    ty.name()
                )))
            }
        };
        let float = |v: f64| match ty {
            NumTy::F32 => Const::Float(f64::from(v as f32), ty),
            _ => Const::Float(v, ty),
        };
        match self.p.value(value) {
            Value::Int(text) => {
                let text = self.p.str(text);
                int(parse_int(text).map_err(err)?)
            }
            Value::Float(text) => {
                let text = self.p.str(text);
                let digits: String = text
                    .trim_end_matches("f32")
                    .trim_end_matches("f64")
                    .chars()
                    .filter(|&c| c != '_')
                    .collect();
                let v: f64 = digits
                    .parse()
                    .map_err(|_| err(format!("`{text}` is not a valid float")))?;
                Ok(float(v))
            }
            Value::Neg(a) if matches!(self.p.value(a), Value::Int(_)) && is_signed(ty) => {
                // A negated literal is one value, so `-128i8` fits.
                let Value::Int(text) = self.p.value(a) else {
                    unreachable!("matched above")
                };
                int(-parse_int(self.p.str(text)).map_err(err)?)
            }
            Value::Neg(a) => match self.eval(a, ty)? {
                Const::Int(v, _) => {
                    if !is_signed(ty) {
                        return Err(err(format!(
                            "a value of the unsigned type `{}` cannot be negated",
                            ty.name()
                        )));
                    }
                    int(v
                        .checked_neg()
                        .ok_or_else(|| err(format!("the arithmetic overflows `{}`", ty.name())))?)
                }
                Const::Float(v, _) => Ok(float(-v)),
                _ => unreachable!("`infer` accepts only numbers here"),
            },
            Value::Bin(op, a, b) => match (self.eval(a, ty)?, self.eval(b, ty)?) {
                (Const::Int(x, _), Const::Int(y, _)) => {
                    let result = match op {
                        Op::Add => x.checked_add(y),
                        Op::Sub => x.checked_sub(y),
                        Op::Mul => x.checked_mul(y),
                        Op::Div if y == 0 => return Err(err("division by zero".into())),
                        Op::Div => x.checked_div(y),
                        Op::Rem if y == 0 => return Err(err("remainder by zero".into())),
                        Op::Rem => x.checked_rem(y),
                    };
                    match result {
                        Some(v) if fits(v, ty) => Ok(Const::Int(v, ty)),
                        _ => Err(err(format!("the arithmetic overflows `{}`", ty.name()))),
                    }
                }
                (Const::Float(x, _), Const::Float(y, _)) => Ok(float(match op {
                    Op::Add => x + y,
                    Op::Sub => x - y,
                    Op::Mul => x * y,
                    Op::Div => x / y,
                    Op::Rem => x % y,
                })),
                _ => unreachable!("`infer` makes both operands of one type"),
            },
            Value::Cast(a, to) => {
                let from = match self.infer(a)? {
                    Ty::Int(t) => t.unwrap_or(NumTy::I32),
                    Ty::Float(t) => t.unwrap_or(NumTy::F64),
                    _ => unreachable!("`infer` accepts only numbers here"),
                };
                Ok(match (self.eval(a, from)?, is_float(to)) {
                    (Const::Int(v, _), false) => Const::Int(cast_int(v, to), to),
                    (Const::Int(v, _), true) => float(v as f64),
                    (Const::Float(v, _), false) => Const::Int(cast_float(v, to), to),
                    (Const::Float(v, _), true) => float(v),
                    _ => unreachable!("`infer` accepts only numbers here"),
                })
            }
            _ => unreachable!("`infer` accepts only constants"),
        }
    }

    /// Checks that the operand at `node` may take part in arithmetic: a
    /// number, a loop variable, or arithmetic on them.
    fn check_arith(&self, env: &Env, node: u32) -> Result<(), Error> {
        let src = env.src;
        let n = *self.asts[src as usize].node(node);
        let span = Self::span(src, &n);
        match n.kind {
            Kind::Int | Kind::Float | Kind::Neg | Kind::Bin | Kind::Cast => Ok(()),
            Kind::Path => {
                let list = self.asts[src as usize].list(n.a);
                match list {
                    [s] if env.loops.iter().any(|(name, _)| name.raw() == *s) => Ok(()),
                    _ => Err(Error::new(
                        span,
                        "only numbers and loop variables take part in arithmetic",
                    )),
                }
            }
            Kind::ParamRef => Err(Error::new(
                span,
                "parameters are used whole and take no part in arithmetic",
            )),
            _ => Err(Error::new(
                span,
                "only numbers and loop variables take part in arithmetic",
            )),
        }
    }

    /// The integer literal `v`, negated when below zero.
    fn int(&mut self, v: i128, span: Span) -> ValueId {
        let text = self.string(&v.unsigned_abs().to_string());
        let literal = self.push_value(Value::Int(text), span);
        if v < 0 {
            self.push_value(Value::Neg(literal), span)
        } else {
            literal
        }
    }

    fn string_of(&mut self, src: u32, n: &Node) -> StrId {
        let text = self.sources[src as usize].text;
        self.string(&text[(n.start as usize)..(n.end as usize)])
    }

    fn fields(&mut self, scope: &Scope, env: &Env, list: u32, sup: Sup) -> Result<Slice, Error> {
        let asts = self.asts;
        let src = env.src;
        let mark = self.field_stack.len();
        for &field in asts[src as usize].list(list) {
            let f = *self.asts[src as usize].node(field);
            let name = Symbol::from_raw(f.a);
            if self.field_stack[mark..].iter().any(|&(n, _)| n == name) {
                self.field_stack.truncate(mark);
                return Err(Error::new(
                    Self::span(src, &f),
                    format!("field `{}` is given twice", self.p.name(name)),
                ));
            }
            match self.value(scope, env, f.b, sup) {
                Ok(value) => self.field_stack.push((name, value)),
                Err(e) => {
                    self.field_stack.truncate(mark);
                    return Err(e);
                }
            }
        }
        let start = self.p.fields.len() as u32;
        let len = (self.field_stack.len() - mark) as u32;
        self.p.fields.extend(self.field_stack.drain(mark..));
        Ok(Slice { start, len })
    }

    fn items(&mut self, scope: &Scope, env: &Env, list: u32, sup: Sup) -> Result<Slice, Error> {
        let asts = self.asts;
        let src = env.src;
        let mark = self.item_stack.len();
        for &item in asts[src as usize].list(list) {
            match self.value(scope, env, item, sup) {
                Ok(value) => self.item_stack.push(value),
                Err(e) => {
                    self.item_stack.truncate(mark);
                    return Err(e);
                }
            }
        }
        let start = self.p.items.len() as u32;
        let len = (self.item_stack.len() - mark) as u32;
        self.p.items.extend(self.item_stack.drain(mark..));
        Ok(Slice { start, len })
    }
}

/// The type of a constant shown in a hole, numbers untyped while nothing
/// fixes their type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ty {
    Int(Option<NumTy>),
    Float(Option<NumTy>),
    Str,
    Bool,
}

/// The type both operands of an operator take.
fn unify(x: Option<NumTy>, y: Option<NumTy>, span: Span) -> Result<Option<NumTy>, Error> {
    match (x, y) {
        (Some(a), Some(b)) if a != b => Err(Error::new(
            span,
            format!(
                "mismatched types `{}` and `{}`; cast one with `as`",
                a.name(),
                b.name()
            ),
        )),
        (Some(a), _) | (_, Some(a)) => Ok(Some(a)),
        (None, None) => Ok(None),
    }
}

fn is_float(ty: NumTy) -> bool {
    matches!(ty, NumTy::F32 | NumTy::F64)
}

fn is_signed(ty: NumTy) -> bool {
    matches!(
        ty,
        NumTy::I8
            | NumTy::I16
            | NumTy::I32
            | NumTy::I64
            | NumTy::I128
            | NumTy::Isize
            | NumTy::F32
            | NumTy::F64
    )
}

/// Whether `v` is a value of the integer type `ty`.
fn fits(v: i128, ty: NumTy) -> bool {
    match ty {
        NumTy::U128 => v >= 0,
        _ => cast_int(v, ty) == v,
    }
}

/// The float type the literal `text` names by its suffix.
fn float_suffix(text: &str) -> Option<NumTy> {
    if text.ends_with("f32") {
        Some(NumTy::F32)
    } else if text.ends_with("f64") {
        Some(NumTy::F64)
    } else {
        None
    }
}

/// `v` cast to the integer type `ty` as Rust's `as` casts a float: toward
/// zero, saturating at the type's bounds, and NaN as zero.
fn cast_float(v: f64, ty: NumTy) -> i128 {
    match ty {
        NumTy::U8 => i128::from(v as u8),
        NumTy::U16 => i128::from(v as u16),
        NumTy::U32 => i128::from(v as u32),
        NumTy::U64 | NumTy::Usize => i128::from(v as u64),
        NumTy::U128 => (v as u128).min(i128::MAX as u128) as i128,
        NumTy::I8 => i128::from(v as i8),
        NumTy::I16 => i128::from(v as i16),
        NumTy::I32 => i128::from(v as i32),
        NumTy::I64 | NumTy::Isize => i128::from(v as i64),
        NumTy::I128 | NumTy::F32 | NumTy::F64 => v as i128,
    }
}

fn op_of(raw: u32) -> Op {
    match raw {
        0 => Op::Add,
        1 => Op::Sub,
        2 => Op::Mul,
        3 => Op::Div,
        _ => Op::Rem,
    }
}

/// The value of the integer literal `text`, its suffix ignored.
fn parse_int(text: &str) -> Result<i128, String> {
    let (radix, digits) = match text.get(..2) {
        Some("0x") => (16, &text[2..]),
        Some("0o") => (8, &text[2..]),
        Some("0b") => (2, &text[2..]),
        _ => (10, text),
    };
    let end = digits.find(['u', 'i']).unwrap_or(digits.len());
    let too_big = || format!("`{text}` does not fit in 128 bits");
    let mut value: u128 = 0;
    for c in digits[..end].chars().filter(|&c| c != '_') {
        let digit = c.to_digit(radix).ok_or_else(too_big)?;
        value = value
            .checked_mul(u128::from(radix))
            .and_then(|v| v.checked_add(u128::from(digit)))
            .ok_or_else(too_big)?;
    }
    i128::try_from(value).map_err(|_| too_big())
}

/// The integer type the literal `text` names by its suffix.
fn int_suffix(text: &str) -> Option<NumTy> {
    let at = text.rfind(['u', 'i'])?;
    NumTy::from_name(&text[at..])
}

/// `value` cast to `ty` as Rust's `as` casts integers, with `usize` and
/// `isize` 64 bits wide.
fn cast_int(value: i128, ty: NumTy) -> i128 {
    match ty {
        NumTy::U8 => i128::from(value as u8),
        NumTy::U16 => i128::from(value as u16),
        NumTy::U32 => i128::from(value as u32),
        NumTy::U64 | NumTy::Usize => i128::from(value as u64),
        NumTy::U128 => (value as u128) as i128,
        NumTy::I8 => i128::from(value as i8),
        NumTy::I16 => i128::from(value as i16),
        NumTy::I32 => i128::from(value as i32),
        NumTy::I64 | NumTy::Isize => i128::from(value as i64),
        NumTy::I128 | NumTy::F32 | NumTy::F64 => value,
    }
}

/// The text of a string literal, its escapes resolved and doubled braces
/// halved, or the byte offset and message of a bad escape.
fn unescape(text: &str) -> Result<String, (usize, String)> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        if (c == '{') || (c == '}') {
            // The lexer accepts a brace in text only doubled.
            chars.next();
            out.push(c);
            continue;
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some((_, e)) = chars.next() else {
            return Err((at, "a string cannot end in `\\`".into()));
        };
        match e {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '\\' => out.push('\\'),
            '0' => out.push('\0'),
            '\'' => out.push('\''),
            '"' => out.push('"'),
            '{' | '}' => {
                return Err((
                    at,
                    format!("unknown escape `\\{e}`; a brace is written `{e}{e}`"),
                ));
            }
            '\n' | '\r' => {
                while chars.clone().next().is_some_and(|(_, c)| c.is_whitespace()) {
                    chars.next();
                }
            }
            'x' => {
                let hex: String = chars.by_ref().take(2).map(|(_, c)| c).collect();
                match u8::from_str_radix(&hex, 16) {
                    Ok(v) if v <= 0x7F && hex.len() == 2 => out.push(v as char),
                    _ => return Err((at, "`\\x` takes two hex digits up to 7F".into())),
                }
            }
            'u' => {
                if chars.next().map(|(_, c)| c) != Some('{') {
                    return Err((at, "`\\u` takes `{` and hex digits".into()));
                }
                let mut hex = String::new();
                loop {
                    match chars.next() {
                        Some((_, '}')) => break,
                        Some((_, c)) if c.is_ascii_hexdigit() || c == '_' => {
                            if c != '_' {
                                hex.push(c);
                            }
                        }
                        _ => return Err((at, "`\\u{..}` takes hex digits and `}`".into())),
                    }
                }
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(c) if hex.len() <= 6 => out.push(c),
                    _ => return Err((at, format!("`\\u{{{hex}}}` is not a character"))),
                }
            }
            _ => return Err((at, format!("unknown escape `\\{e}`"))),
        }
    }
    Ok(out)
}
