use crate::{
    database::Database,
    id::Id,
    load::{
        TemplateId,
        draft::Draft,
        plan::{Args, Places, Plan, PlanError},
    },
    schema::{InvalidValue, ShapeId},
};

/// Records to create together, declared in text and compiled once: a root
/// record, which the template is spread into, and records created with it.
/// Parameters stand for whole values, written where they are used.
#[derive(Debug, Clone)]
pub(crate) struct Template {
    pub(crate) params: Vec<Param>,
    /// What the template writes, for spreading into other drafts. Record 0
    /// is the root.
    pub(crate) draft: Draft,
    /// The draft laid out on its own, for instantiating.
    pub(crate) plan: Plan,
    /// Where each parameter is written in `plan`.
    pub(crate) slots: Places<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Param {
    pub(crate) name: Box<str>,
    pub(crate) shape: ShapeId,
    /// A valid value of `shape`, with every byte outside its leaves zeroed.
    pub(crate) default: Option<Vec<u8>>,
}

impl Template {
    /// Whether `self` and `other` create the same records the same way.
    pub(crate) fn same(&self, other: &Template) -> bool {
        (self.params == other.params) && (self.draft == other.draft)
    }
}

/// A template could not be instantiated. Nothing was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InstantiateError {
    #[error("{0} is not a template of this database")]
    Unknown(TemplateId),
    #[error("the template takes {exp} arguments, and {got} are given")]
    TooManyArgs { exp: usize, got: usize },
    #[error("argument {0} is not given, and has no default")]
    MissingArg(usize),
    #[error("argument {index} is not valid: {invalid}")]
    InvalidArg { index: usize, invalid: InvalidValue },
    #[error(transparent)]
    Plan(#[from] PlanError),
}

impl Database {
    /// The parameters of `t`, each with its name and shape, in order.
    pub fn template_params(&self, t: TemplateId) -> Option<impl Iterator<Item = (&str, ShapeId)>> {
        let template = self.templates.get(t)?;
        Some(template.params.iter().map(|p| (&*p.name, p.shape)))
    }

    /// Creates the records of the template `t`, with `args` as the values
    /// of its first parameters, each a value of its parameter's shape, and
    /// the defaults of the rest. Returns their ids, the root's first.
    /// Creates nothing if an edge cannot be related.
    pub fn instantiate(
        &mut self,
        t: TemplateId,
        args: &[&[u8]],
    ) -> Result<Vec<Id>, InstantiateError> {
        let Self {
            storage,
            schema,
            templates,
            ..
        } = self;
        let template = templates.get(t).ok_or(InstantiateError::Unknown(t))?;
        let params = &template.params;
        if args.len() > params.len() {
            return Err(InstantiateError::TooManyArgs {
                exp: params.len(),
                got: args.len(),
            });
        }

        let mut values: Vec<&[u8]> = Vec::with_capacity(params.len());
        for (index, p) in params.iter().enumerate() {
            let value = match (args.get(index), &p.default) {
                (Some(&arg), _) => {
                    schema
                        .validate(p.shape, arg)
                        .map_err(|invalid| InstantiateError::InvalidArg { index, invalid })?;
                    arg
                }
                (None, Some(default)) => default.as_slice(),
                (None, None) => return Err(InstantiateError::MissingArg(index)),
            };
            values.push(value);
        }

        let args = Args {
            slots: &template.slots,
            values: &values,
        };
        let mut failed = Vec::new();
        let ids = storage.insert_plan_with(&template.plan, args, &mut failed)?;
        match failed.first() {
            None => Ok(ids),
            Some(&(edge, error)) => {
                storage.delete_all(&ids);
                Err(PlanError::Relate { edge, error }.into())
            }
        }
    }
}
