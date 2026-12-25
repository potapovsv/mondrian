use crate::database::Database;
use crate::format::format_value;
use crate::hierarchy::{
    DescendantsFlag, calculated_member_level, level_members, level_members_sql, level_position,
    path_below_all,
};
use crate::model::{ALL_LEVEL, EvalMember, HierarchyData, MEASURES_LEVEL, escape};
use crate::sql::{
    aggregate, measure_expression, member_predicates, qualified_column, standalone_relation,
};
use async_recursion::async_recursion;
use futures::stream::{self, StreamExt, TryStreamExt};
use mondrian::{
    Axis, AxisOrdinal, Cell, ConnectionConfig, Error, NonFinite, Position, QueryResult, Result,
    ScalarValue,
};
use mondrian_mdx::{
    BinaryOperator, Expr, Formula, Identifier, MemberProperty, Query, Segment, UnaryOperator,
};
use mondrian_schema::{CalculatedMember, Cube, Dimension, Hierarchy, Measure, Schema};
use mondrian_security::{Access, AccessContext, SchemaAccess};
use rust_decimal::Decimal;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

pub struct Connection {
    schema: Arc<Schema>,
    database: Database,
    hierarchy_cache: RwLock<HashMap<String, Arc<HierarchyData>>>,
    cell_cache: RwLock<HashMap<String, Cell>>,
    access: SchemaAccess,
    role: Option<String>,
}

impl Connection {
    pub async fn connect(config: ConnectionConfig) -> Result<Self> {
        let schema = Schema::from_file(&config.catalog)?;
        let database = Database::connect(&config.database_url).await?;
        let access =
            SchemaAccess::from_schema(&schema).map_err(|error| Error::Schema(error.to_string()))?;
        let role = config.role.clone().or_else(|| schema.default_role.clone());
        if let Some(role_name) = &role {
            access
                .profile(role_name)
                .map_err(|error| Error::Schema(error.to_string()))?;
        }
        Ok(Self {
            schema: Arc::new(schema),
            database,
            hierarchy_cache: RwLock::new(HashMap::new()),
            cell_cache: RwLock::new(HashMap::new()),
            access,
            role,
        })
    }

    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    pub fn role(&self) -> Option<&str> {
        self.role.as_deref()
    }

    pub fn visible_cubes(&self) -> Result<Vec<String>> {
        let Some(role) = &self.role else {
            return Ok(self
                .schema
                .cubes
                .iter()
                .map(|cube| cube.name.clone())
                .collect());
        };
        let profile = self
            .access
            .profile(role)
            .map_err(|error| Error::Validation(error.to_string()))?;
        self.schema
            .cubes
            .iter()
            .filter_map(|cube| match profile.cube_access(&cube.name) {
                Ok(Access::None) => None,
                Ok(_) => Some(Ok(cube.name.clone())),
                Err(error) => Some(Err(Error::Validation(error.to_string()))),
            })
            .collect()
    }

    fn ensure_cube_access(&self, cube: &str) -> Result<()> {
        let Some(role) = &self.role else {
            return Ok(());
        };
        let profile = self
            .access
            .profile(role)
            .map_err(|error| Error::Validation(error.to_string()))?;
        if profile
            .cube_access(cube)
            .map_err(|error| Error::Validation(error.to_string()))?
            == Access::None
        {
            return Err(Error::Validation(format!(
                "role '{role}' denies access to cube '{cube}'"
            )));
        }
        let filters = profile
            .required_filters(
                cube,
                &AccessContext {
                    members: Vec::new(),
                },
            )
            .map_err(|error| Error::Validation(error.to_string()))?;
        if !filters.is_unrestricted() {
            return Err(Error::Unsupported(format!(
                "role '{role}' requires hierarchy/member SQL constraints for cube '{cube}'"
            )));
        }
        Ok(())
    }

    pub async fn members(
        &self,
        cube_name: &str,
        dimension_name: &str,
        hierarchy_name: Option<&str>,
        level_name: Option<&str>,
    ) -> Result<Vec<mondrian::Member>> {
        self.ensure_cube_access(cube_name)?;
        let cube = self
            .schema
            .cube(cube_name)
            .ok_or_else(|| Error::Validation(format!("cube '{cube_name}' not found")))?;
        let (dimension, foreign_key) = self
            .schema
            .resolve_dimension(cube, dimension_name)
            .ok_or_else(|| Error::Validation(format!("dimension '{dimension_name}' not found")))?;
        let hierarchy = match hierarchy_name {
            Some(name) => dimension
                .hierarchies
                .iter()
                .find(|hierarchy| {
                    hierarchy
                        .display_name(&dimension.name)
                        .eq_ignore_ascii_case(name)
                })
                .ok_or_else(|| Error::Validation(format!("hierarchy '{name}' not found")))?,
            None => dimension.hierarchies.first().ok_or_else(|| {
                Error::Schema(format!("dimension '{dimension_name}' has no hierarchy"))
            })?,
        };
        let query = Query {
            formulas: Vec::new(),
            axes: Vec::new(),
            cube: Identifier::new(cube_name),
            slicer: None,
            cell_properties: Vec::new(),
        };
        let cancellation = CancellationToken::new();
        let execution = Execution {
            connection: self,
            cube,
            query: &query,
            cancellation: &cancellation,
            named_set_stack: std::sync::Mutex::new(Vec::new()),
        };
        let data = execution
            .load_hierarchy(dimension, hierarchy, foreign_key.clone())
            .await?;
        let mut members = Vec::new();
        if hierarchy.has_all && level_name.is_none_or(|name| name.eq_ignore_ascii_case("(All)")) {
            members.push(EvalMember::all(dimension, hierarchy, foreign_key).public);
        }
        if !level_name.is_some_and(|name| name.eq_ignore_ascii_case("(All)")) {
            for (index, level) in hierarchy.levels.iter().enumerate() {
                if level_name.is_none_or(|name| {
                    name.eq_ignore_ascii_case(&level.name) || name == index.to_string()
                }) {
                    members.extend(
                        data.levels[index]
                            .iter()
                            .map(|member| member.public.clone()),
                    );
                }
            }
        }
        Ok(members)
    }

    pub async fn clear_cache(&self) {
        self.hierarchy_cache.write().await.clear();
        self.cell_cache.write().await.clear();
    }

    pub fn statement(&self) -> Statement<'_> {
        Statement {
            connection: self,
            cancellation: CancellationToken::new(),
            timeout: None,
        }
    }

    pub async fn execute(&self, mdx: &str) -> Result<QueryResult> {
        self.statement().execute(mdx).await
    }

    pub async fn execute_query(&self, query: &Query) -> Result<QueryResult> {
        self.statement().execute_query(query).await
    }
}

pub struct Statement<'a> {
    connection: &'a Connection,
    cancellation: CancellationToken,
    timeout: Option<std::time::Duration>,
}

impl Statement<'_> {
    pub fn cancellation_token(&self) -> CancellationToken {
        self.cancellation.clone()
    }

    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn cancel(&self) {
        self.cancellation.cancel();
    }

    pub async fn execute(&self, mdx: &str) -> Result<QueryResult> {
        let query = mondrian_mdx::parse_query(mdx)?;
        self.execute_query(&query).await
    }

    pub async fn execute_query(&self, query: &Query) -> Result<QueryResult> {
        let cube_name = query
            .cube
            .last()
            .ok_or_else(|| Error::Validation("query has no cube".into()))?;
        self.connection.ensure_cube_access(cube_name)?;
        let cube = self
            .connection
            .schema
            .cube(cube_name)
            .ok_or_else(|| Error::Validation(format!("cube '{cube_name}' not found")))?;
        let execution = Execution {
            connection: self.connection,
            cube,
            query,
            cancellation: &self.cancellation,
            named_set_stack: std::sync::Mutex::new(Vec::new()),
        };
        if let Some(timeout) = self.timeout {
            tokio::time::timeout(timeout, execution.run())
                .await
                .map_err(|_| Error::Timeout)?
        } else {
            execution.run().await
        }
    }
}

/// A schema element whose properties an expression can read.
#[derive(Eq, PartialEq)]
enum Element {
    Null,
    Dimension(String),
    Hierarchy {
        dimension: String,
        hierarchy: String,
    },
    Level {
        dimension: String,
        hierarchy: String,
        level: String,
        depth: usize,
    },
}

impl Element {
    fn property(&self, name: &str) -> Option<ScalarValue> {
        let is = |expected: &str| name.eq_ignore_ascii_case(expected);
        let quote = |name: &str| format!("[{}]", escape(name));
        let hierarchy_unique_name = |dimension: &str, hierarchy: &str| {
            if dimension == hierarchy {
                quote(dimension)
            } else {
                format!("{}.{}", quote(dimension), quote(hierarchy))
            }
        };
        let (element_name, unique_name) = match self {
            Self::Null => return Some(ScalarValue::Null),
            Self::Dimension(dimension) => (dimension.clone(), quote(dimension)),
            Self::Hierarchy {
                dimension,
                hierarchy,
            } => (
                // Java names every hierarchy but the default one "Dimension.Hierarchy".
                if dimension == hierarchy {
                    dimension.clone()
                } else {
                    format!("{dimension}.{hierarchy}")
                },
                hierarchy_unique_name(dimension, hierarchy),
            ),
            Self::Level {
                dimension,
                hierarchy,
                level,
                depth,
            } => {
                if is("Ordinal") {
                    return Some(ScalarValue::Integer(*depth as i64));
                }
                let hierarchy = hierarchy_unique_name(dimension, hierarchy);
                (level.clone(), format!("{hierarchy}.{}", quote(level)))
            }
        };
        if is("Name") || is("Caption") {
            Some(ScalarValue::String(element_name))
        } else if is("UniqueName") {
            Some(ScalarValue::String(unique_name))
        } else {
            None
        }
    }
}

/// Builds the SQL for one cell of a stored measure.
struct CellQuery<'a> {
    execution: &'a Execution<'a>,
    fact_aliases: HashMap<String, String>,
    from: String,
    /// Table aliases of every hierarchy joined so far.
    joined: HashMap<(String, String), HashMap<String, String>>,
    predicates: Vec<String>,
}

impl<'a> CellQuery<'a> {
    fn new(execution: &'a Execution<'a>) -> Self {
        let fact = standalone_relation(&execution.connection.database, &execution.cube.fact, "f");
        Self {
            execution,
            fact_aliases: fact.aliases,
            from: fact.from,
            joined: HashMap::new(),
            predicates: Vec::new(),
        }
    }

    fn restrict_to(&mut self, member: &EvalMember) -> Result<()> {
        let hierarchy = (member.dimension.clone(), member.hierarchy.clone());
        if self.joined.contains_key(&hierarchy) {
            return Ok(());
        }
        let predicates = self.member_predicates(member)?;
        self.predicates.extend(predicates);
        Ok(())
    }

    /// Keeps the facts that belong to at least one tuple, each of them once.
    fn restrict_to_union(&mut self, tuples: &[Vec<EvalMember>]) -> Result<()> {
        let mut alternatives = Vec::new();
        for tuple in tuples {
            let mut predicates = Vec::new();
            for member in tuple {
                predicates.extend(self.member_predicates(member)?);
            }
            if predicates.is_empty() {
                // A tuple of all members covers every fact.
                return Ok(());
            }
            let alternative = format!("({})", predicates.join(" AND "));
            if !alternatives.contains(&alternative) {
                alternatives.push(alternative);
            }
        }
        self.predicates
            .push(format!("({})", alternatives.join(" OR ")));
        Ok(())
    }

    /// Joins the hierarchy of `member` when it is needed and returns the member's conditions.
    fn member_predicates(&mut self, member: &EvalMember) -> Result<Vec<String>> {
        if member.dimension == "Measures" || member.is_all() {
            return Ok(Vec::new());
        }
        let database = &self.execution.connection.database;
        let cube = self.execution.cube;
        if member.foreign_key.is_empty() {
            return Err(Error::Schema(format!(
                "dimension '{}' has no foreign key in cube '{}'",
                member.dimension, cube.name
            )));
        }
        let (dimension, foreign_key) = self
            .execution
            .connection
            .schema
            .resolve_dimension(cube, &member.dimension)
            .ok_or_else(|| {
                Error::Validation(format!("dimension '{}' not found", member.dimension))
            })?;
        let hierarchy = dimension
            .hierarchies
            .iter()
            .find(|hierarchy| hierarchy.display_name(&dimension.name) == member.hierarchy)
            .ok_or_else(|| {
                Error::Validation(format!("hierarchy '{}' not found", member.hierarchy))
            })?;
        let key = (member.dimension.clone(), member.hierarchy.clone());
        if !self.joined.contains_key(&key) {
            let aliases = if let Some(relation) = &hierarchy.relation {
                let prefix = format!("d{}", self.joined.len() + 1);
                let relation_sql = standalone_relation(database, relation, &prefix);
                let primary_table = hierarchy
                    .primary_key_table
                    .as_ref()
                    .filter(|table| !table.is_empty())
                    .and_then(|table| relation_sql.aliases.get(table))
                    .or_else(|| relation_sql.aliases.values().next())
                    .ok_or_else(|| {
                        Error::Schema(format!(
                            "no primary table for dimension '{}'",
                            dimension.name
                        ))
                    })?;
                let primary_key = hierarchy.primary_key.as_deref().unwrap_or(&foreign_key);
                self.from.push_str(&format!(
                    " JOIN {} ON {} = {}",
                    relation_sql.from,
                    qualified_column(database, "f", &foreign_key),
                    qualified_column(database, primary_table, primary_key)
                ));
                relation_sql.aliases
            } else {
                self.fact_aliases.clone()
            };
            self.joined.insert(key.clone(), aliases);
        }
        member_predicates(database, member, hierarchy, &self.joined[&key])
    }

    fn sql(&self, measure: &Measure) -> Result<String> {
        let database = &self.execution.connection.database;
        let expression = measure_expression(database, measure, &self.fact_aliases)?;
        let aggregate = aggregate(measure, &expression)?;
        let mut sql = format!(
            "SELECT CAST({aggregate} AS {}) FROM {}",
            database.string_type(),
            self.from
        );
        if !self.predicates.is_empty() {
            // Without facts the cell is empty; a bare COUNT would return zero instead.
            sql.push_str(&format!(
                " WHERE {} HAVING COUNT(*) > 0",
                self.predicates.join(" AND ")
            ));
        }
        Ok(sql)
    }
}

type EvaluatedAxes = Vec<(bool, Vec<Vec<EvalMember>>)>;

/// Where a calculated member stands: its hierarchy, its level and the name it continues.
struct CalculatedPlace {
    hierarchy: String,
    level: String,
    parent_unique_name: String,
}

struct Execution<'a> {
    connection: &'a Connection,
    cube: &'a Cube,
    query: &'a Query,
    cancellation: &'a CancellationToken,
    named_set_stack: std::sync::Mutex<Vec<String>>,
}

impl Execution<'_> {
    async fn run(&self) -> Result<QueryResult> {
        self.check_cancellation()?;
        let slicer = match &self.query.slicer {
            Some(expression) => Some(self.eval_tuple_in_context(expression, &[]).await?),
            None => None,
        };
        let slicer_context = slicer.clone().unwrap_or_default();
        // A slicer with a null member selects no facts: every cell is empty.
        let null_slicer = slicer_context.iter().any(|member| member.is_null);
        let mut evaluated_axes: Vec<(usize, bool, Vec<Vec<EvalMember>>)> = Vec::new();
        for axis in &self.query.axes {
            let positions = self.eval_set(&axis.expression, &slicer_context).await?;
            evaluated_axes.push((axis.ordinal, axis.non_empty, positions));
        }
        let mut on_axes = HashSet::new();
        let first_tuples = evaluated_axes
            .iter()
            .filter_map(|(_, _, positions)| positions.first())
            .chain(&slicer);
        for tuple in first_tuples {
            for member in tuple.iter().filter(|member| member.union.is_none()) {
                if !on_axes.insert(hierarchy_key(member)) {
                    return Err(Error::Validation(format!(
                        "Hierarchy '{}' appears in more than one independent axis.",
                        hierarchy_label(member)
                    )));
                }
            }
        }
        let max_ordinal = self
            .query
            .axes
            .iter()
            .map(|axis| axis.ordinal)
            .max()
            .unwrap_or(0);
        let mut axes = Vec::with_capacity(max_ordinal + 1);
        for ordinal in 0..=max_ordinal {
            if let Some((_, non_empty, positions)) = evaluated_axes
                .iter()
                .find(|(number, _, _)| *number == ordinal)
            {
                axes.push((*non_empty, positions.clone()));
            } else {
                axes.push((false, vec![Vec::new()]));
            }
        }

        let lengths: Vec<usize> = axes.iter().map(|(_, positions)| positions.len()).collect();
        let cell_count = lengths
            .iter()
            .try_fold(1usize, |total, length| total.checked_mul(*length))
            .ok_or_else(|| Error::ResultLimit("cell ordinal overflow".into()))?;
        if cell_count > 1_000_000 {
            return Err(Error::ResultLimit(format!(
                "{cell_count} cells exceeds initial safety limit 1000000"
            )));
        }
        let cells = stream::iter(0..cell_count)
            .map(|ordinal| {
                let lengths = &lengths;
                let axes = &axes;
                let slicer = &slicer;
                async move {
                    self.check_cancellation()?;
                    if null_slicer {
                        return Ok(make_cell(ordinal, ScalarValue::Null, None));
                    }
                    let coordinates = coordinates(ordinal, lengths);
                    let mut tuple = Vec::new();
                    for (axis_index, coordinate) in coordinates.iter().enumerate() {
                        tuple.extend(axes[axis_index].1[*coordinate].clone());
                    }
                    if let Some(slicer) = slicer {
                        tuple.extend(slicer.clone());
                    }
                    self.load_cell(ordinal, &tuple, 0).await
                }
            })
            .buffered(8)
            .try_collect::<Vec<_>>()
            .await?;

        let nonempty = axes.iter().map(|axis| axis.0).collect::<Vec<_>>();
        let (axes, cells) = prune_nonempty(axes, cells, &nonempty)?;
        let public_axes = axes
            .into_iter()
            .enumerate()
            .map(|(ordinal, (_, positions))| Axis {
                ordinal: AxisOrdinal::from_number(ordinal),
                positions: positions.into_iter().map(public_position).collect(),
            })
            .collect();
        let slicer = slicer.map(|members| Axis {
            ordinal: AxisOrdinal::Slicer,
            positions: if null_slicer {
                Vec::new()
            } else {
                vec![public_position(members)]
            },
        });
        Ok(QueryResult {
            axes: public_axes,
            slicer,
            cells,
        })
    }

    #[async_recursion]
    async fn eval_set(
        &self,
        expression: &Expr,
        context: &[EvalMember],
    ) -> Result<Vec<Vec<EvalMember>>> {
        if let Expr::Identifier(identifier) = expression {
            if let Some(set_expression) =
                self.query
                    .formulas
                    .iter()
                    .find_map(|formula| match formula {
                        Formula::Set { name, expression } if identifier_eq(name, identifier) => {
                            Some(expression)
                        }
                        _ => None,
                    })
            {
                let names_set = |expression: &Expr| {
                    matches!(expression, Expr::Identifier(identifier)
                        if self.query.formulas.iter().any(|formula| matches!(formula,
                            Formula::Set { name, .. } if identifier_eq(name, identifier))))
                };
                if !names_set(set_expression) && is_not_set(set_expression) {
                    return Err(Error::Validation(format!(
                        "Set expression '{identifier}' must be a set"
                    )));
                }
                let key = identifier.to_string().to_lowercase();
                {
                    let mut stack = self.named_set_stack.lock().unwrap();
                    if stack.contains(&key) || stack.len() >= 64 {
                        return Err(Error::Validation(format!(
                            "named set recursion detected at '{identifier}'"
                        )));
                    }
                    stack.push(key.clone());
                }
                let result = self.eval_set(set_expression, context).await;
                self.named_set_stack.lock().unwrap().pop();
                return result;
            }
        }
        match expression {
            Expr::Set(expressions) => {
                let mut result: Vec<Vec<EvalMember>> = Vec::new();
                for expression in expressions {
                    let start = result.len();
                    // A set of the query hides a dimension of the same name.
                    let names_set = matches!(expression, Expr::Identifier(identifier)
                        if self.query.formulas.iter().any(|formula| matches!(formula,
                            Formula::Set { name, .. } if identifier_eq(name, identifier))));
                    if names_set || is_set_expression(expression) {
                        result.extend(self.eval_set(expression, context).await?);
                    } else {
                        let tuple = self.eval_tuple_in_context(expression, context).await?;
                        // A null member, or a tuple that holds one, is no element of a set.
                        if !tuple.iter().any(|member| member.is_null) {
                            result.push(tuple);
                        }
                    }
                    if let (Some(first), Some(added)) = (result.first(), result.get(start)) {
                        if !first
                            .iter()
                            .map(hierarchy_key)
                            .eq(added.iter().map(hierarchy_key))
                        {
                            return Err(Error::Validation(
                                "All arguments to function '{}' must have same hierarchy.".into(),
                            ));
                        }
                    }
                }
                Ok(result)
            }
            Expr::Tuple(expressions)
                if expressions.len() == 1 && is_set_expression(&expressions[0]) =>
            {
                self.eval_set(&expressions[0], context).await
            }
            Expr::Binary {
                left,
                operator: BinaryOperator::Multiply,
                right,
            } => {
                let left = self.eval_set(left, context).await?;
                let right = self.eval_set(right, context).await?;
                cross_join(left, &right)
            }
            Expr::Binary {
                left,
                operator: BinaryOperator::Range,
                right,
            } => {
                let first = self.contextual_member(left, context).await?;
                let last = self.contextual_member(right, context).await?;
                // A range with a null endpoint is empty, whatever the other endpoint is.
                if first.is_null || last.is_null {
                    return Ok(Vec::new());
                }
                if first.dimension != last.dimension
                    || first.hierarchy != last.hierarchy
                    || first.level_index != last.level_index
                {
                    return Err(Error::Validation(
                        "range endpoints must share a level".into(),
                    ));
                }
                let Some(level_index) = first.level_index else {
                    // The all level holds one member, so the range is that member. Measures
                    // and calculated members have no stored level to enumerate.
                    return if first.is_all() && last.is_all() {
                        Ok(vec![vec![first]])
                    } else {
                        Err(Error::Unsupported(
                            "range over measures or calculated members".into(),
                        ))
                    };
                };
                let data = self.hierarchy_data_for_member(&first).await?;
                let members = &data.levels[level_index];
                let start = members
                    .iter()
                    .position(|member| member.public.unique_name == first.public.unique_name);
                let end = members
                    .iter()
                    .position(|member| member.public.unique_name == last.public.unique_name);
                match (start, end) {
                    (Some(start), Some(end)) if start <= end => Ok(members[start..=end]
                        .iter()
                        .cloned()
                        .map(|member| vec![member])
                        .collect()),
                    // Endpoints given backwards still list the members in hierarchy order.
                    (Some(start), Some(end)) => Ok(members[end..=start]
                        .iter()
                        .cloned()
                        .map(|member| vec![member])
                        .collect()),
                    _ => Err(Error::Validation(
                        "range endpoint is absent from hierarchy".into(),
                    )),
                }
            }
            Expr::Tuple(_) | Expr::Identifier(_) => {
                Ok(vec![self.eval_tuple_in_context(expression, context).await?])
            }
            Expr::Property { expression, name } => {
                self.eval_set_property(expression, name, context).await
            }
            Expr::Method {
                expression,
                name,
                args,
            } if args.is_empty() => self.eval_set_property(expression, name, context).await,
            Expr::Function { name, args } if name.eq_ignore_ascii_case("CrossJoin") => {
                if args.len() != 2 {
                    return Err(Error::Validation("CrossJoin expects two sets".into()));
                }
                let left = self.eval_set(&args[0], context).await?;
                let right = self.eval_set(&args[1], context).await?;
                cross_join(left, &right)
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("Hierarchize") && args.len() == 1 =>
            {
                let mut result = self.eval_set(&args[0], context).await?;
                result.sort_by(|left, right| {
                    let left = left.iter().map(|member| &member.position);
                    left.cmp(right.iter().map(|member| &member.position))
                });
                Ok(result)
            }
            Expr::Function { name, args }
                if (name.eq_ignore_ascii_case("Head") || name.eq_ignore_ascii_case("Tail"))
                    && (args.len() == 1 || args.len() == 2) =>
            {
                let set = self.eval_set(&args[0], context).await?;
                let count = if args.len() == 2 {
                    scalar_usize(&args[1])?
                } else {
                    1
                };
                if name.eq_ignore_ascii_case("Head") {
                    Ok(set.into_iter().take(count).collect())
                } else {
                    Ok(set.into_iter().rev().take(count).rev().collect())
                }
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("Filter") && args.len() == 2 =>
            {
                let set = self.eval_set(&args[0], context).await?;
                let mut result = Vec::new();
                for tuple in set {
                    let mut scoped = context.to_vec();
                    scoped = merge_context(&scoped, &tuple);
                    if boolean_value(&self.eval_scalar(&args[1], &scoped, 0).await?)?
                        .unwrap_or(false)
                    {
                        result.push(tuple);
                    }
                }
                Ok(result)
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("Union") && args.len() >= 2 =>
            {
                let all =
                    args.len() == 3 && expression_flag(&args[2]).is_ok_and(|flag| flag == "ALL");
                let arguments = if all { &args[..2] } else { args };
                let mut result: Vec<Vec<EvalMember>> = Vec::new();
                for argument in arguments {
                    for tuple in self.eval_set(argument, context).await? {
                        if all
                            || !result
                                .iter()
                                .any(|current| tuple_key(current) == tuple_key(&tuple))
                        {
                            result.push(tuple);
                        }
                    }
                }
                Ok(result)
            }
            Expr::Function { name, args }
                if (name.eq_ignore_ascii_case("Intersect")
                    || name.eq_ignore_ascii_case("Except"))
                    && (args.len() == 2 || args.len() == 3) =>
            {
                let left = self.eval_set(&args[0], context).await?;
                let right = self.eval_set(&args[1], context).await?;
                let intersect = name.eq_ignore_ascii_case("Intersect");
                let all = args
                    .get(2)
                    .map(expression_flag)
                    .transpose()?
                    .is_some_and(|flag| flag == "ALL");
                let mut result = left
                    .into_iter()
                    .filter(|tuple| {
                        right
                            .iter()
                            .any(|other| tuple_key(other) == tuple_key(tuple))
                            == intersect
                    })
                    .collect::<Vec<_>>();
                if !all {
                    let mut distinct: Vec<Vec<EvalMember>> = Vec::new();
                    for tuple in result {
                        if !distinct
                            .iter()
                            .any(|current| tuple_key(current) == tuple_key(&tuple))
                        {
                            distinct.push(tuple);
                        }
                    }
                    result = distinct;
                }
                Ok(result)
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("Distinct") && args.len() == 1 =>
            {
                let mut result: Vec<Vec<EvalMember>> = Vec::new();
                for tuple in self.eval_set(&args[0], context).await? {
                    if !result
                        .iter()
                        .any(|current| tuple_key(current) == tuple_key(&tuple))
                    {
                        result.push(tuple);
                    }
                }
                Ok(result)
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("Subset") && (args.len() == 2 || args.len() == 3) =>
            {
                let set = self.eval_set(&args[0], context).await?;
                let start = scalar_usize(&args[1])?;
                let count = if args.len() == 3 {
                    scalar_usize(&args[2])?
                } else {
                    set.len().saturating_sub(start)
                };
                Ok(set.into_iter().skip(start).take(count).collect())
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("Order") && (args.len() == 2 || args.len() == 3) =>
            {
                let set = self.eval_set(&args[0], context).await?;
                let flag = args
                    .get(2)
                    .map(expression_flag)
                    .transpose()?
                    .unwrap_or_else(|| "ASC".into());
                let descending = matches!(flag.as_str(), "DESC" | "BDESC");
                if flag.starts_with('B') {
                    self.sort_by_value(set, &args[1], descending, context).await
                } else {
                    self.sort_within_hierarchy(set, &args[1], descending, context)
                        .await
                }
            }
            Expr::Function { name, args }
                if (name.eq_ignore_ascii_case("TopCount")
                    || name.eq_ignore_ascii_case("BottomCount"))
                    && (args.len() == 2 || args.len() == 3) =>
            {
                let set = self.eval_set(&args[0], context).await?;
                let count = scalar_usize(&args[1])?;
                let descending = name.eq_ignore_ascii_case("TopCount");
                if args.len() == 2 {
                    // Without a value the set keeps its order: the first or the last members.
                    let skipped = if descending {
                        0
                    } else {
                        set.len().saturating_sub(count)
                    };
                    return Ok(set.into_iter().skip(skipped).take(count).collect());
                }
                Ok(self
                    .sort_by_value(set, &args[2], descending, context)
                    .await?
                    .into_iter()
                    .take(count)
                    .collect())
            }
            Expr::Function { name, args }
                if ["TOPSUM", "BOTTOMSUM", "TOPPERCENT", "BOTTOMPERCENT"]
                    .iter()
                    .any(|function| name.eq_ignore_ascii_case(function))
                    && args.len() == 3 =>
            {
                let set = self.eval_set(&args[0], context).await?;
                let target = self.eval_scalar(&args[1], context, 0).await?;
                let descending =
                    name.eq_ignore_ascii_case("TopSum") || name.eq_ignore_ascii_case("TopPercent");
                let sorted = self.scored(set, &args[2], descending, context).await?;
                let zero = ScalarValue::Number(Decimal::ZERO);
                let target = if name.to_ascii_lowercase().contains("percent") {
                    let mut total = zero.clone();
                    for (_, value) in &sorted {
                        total = eval_binary(total, BinaryOperator::Add, value.clone())?;
                    }
                    let share = eval_binary(total, BinaryOperator::Multiply, target)?;
                    let hundred = ScalarValue::Integer(100);
                    eval_binary(share, BinaryOperator::Divide, hundred)?
                } else {
                    target
                };
                let mut total = zero;
                let mut result = Vec::new();
                for (tuple, value) in sorted {
                    if compare_scalar(&total, &target).is_ge() {
                        break;
                    }
                    total = eval_binary(total, BinaryOperator::Add, value)?;
                    result.push(tuple);
                }
                Ok(result)
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("Generate")
                    && (args.len() == 2 || args.len() == 3) =>
            {
                let outer = self.eval_set(&args[0], context).await?;
                let all = args
                    .get(2)
                    .map(expression_flag)
                    .transpose()?
                    .is_some_and(|flag| flag == "ALL");
                let mut result: Vec<Vec<EvalMember>> = Vec::new();
                for tuple in outer {
                    let mut scoped = context.to_vec();
                    scoped = merge_context(&scoped, &tuple);
                    for generated in self.eval_set(&args[1], &scoped).await? {
                        if all
                            || !result
                                .iter()
                                .any(|current| tuple_key(current) == tuple_key(&generated))
                        {
                            result.push(generated);
                        }
                    }
                }
                Ok(result)
            }
            Expr::Function { name, args }
                if (name.eq_ignore_ascii_case("PeriodsToDate")
                    || name.eq_ignore_ascii_case("YTD")
                    || name.eq_ignore_ascii_case("QTD")
                    || name.eq_ignore_ascii_case("MTD")) =>
            {
                self.periods_to_date(name, args, context).await
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("DrillDownLevel") && (1..=3).contains(&args.len()) =>
            {
                let set = self.eval_set(&args[0], context).await?;
                let target_level = args
                    .get(1)
                    .map(|expression| match expression {
                        Expr::Identifier(identifier) => identifier
                            .last()
                            .map(str::to_owned)
                            .ok_or_else(|| Error::Validation("empty DrillDownLevel level".into())),
                        _ => Err(Error::Unsupported("DrillDownLevel level expression".into())),
                    })
                    .transpose()?;
                let mut result = Vec::new();
                for (index, tuple) in set.iter().enumerate() {
                    // A member followed by one of its descendants is drilled already.
                    let is_drilled = match (tuple.as_slice(), set.get(index + 1).map(Vec::as_slice))
                    {
                        ([member], Some([next])) => {
                            hierarchy_key(member) == hierarchy_key(next)
                                && next.level_index.is_some()
                                && next.position.len() > member.position.len()
                                && next.position.starts_with(&member.position)
                        }
                        _ => false,
                    };
                    let drill = !is_drilled
                        && target_level.as_ref().is_none_or(|level| {
                            tuple
                                .iter()
                                .any(|member| member.public.level.eq_ignore_ascii_case(level))
                        });
                    result.push(tuple.clone());
                    if drill {
                        for member in tuple {
                            result.extend(self.children(member).await?);
                        }
                    }
                }
                Ok(result)
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("Descendants") && (1..=3).contains(&args.len()) =>
            {
                self.descendants(args, context).await
            }
            _ => Err(Error::Unsupported(format!("set expression {expression}"))),
        }
    }

    async fn sort_by_value(
        &self,
        set: Vec<Vec<EvalMember>>,
        value_expression: &Expr,
        descending: bool,
        context: &[EvalMember],
    ) -> Result<Vec<Vec<EvalMember>>> {
        let scored = self
            .scored(set, value_expression, descending, context)
            .await?;
        Ok(scored.into_iter().map(|(tuple, _)| tuple).collect())
    }

    /// Sorts siblings by value and leaves every member after its parent.
    ///
    /// Members whose ancestors differ are ordered by the values of those ancestors, even when
    /// the ancestors are not in the set. Tuples are compared member by member.
    async fn sort_within_hierarchy(
        &self,
        set: Vec<Vec<EvalMember>>,
        value_expression: &Expr,
        descending: bool,
        context: &[EvalMember],
    ) -> Result<Vec<Vec<EvalMember>>> {
        let mut values = HashMap::new();
        let mut keyed = Vec::with_capacity(set.len());
        for tuple in set {
            let mut scoped = context.to_vec();
            let mut keys = Vec::with_capacity(tuple.len());
            for (index, member) in tuple.iter().enumerate() {
                let mut path = Vec::new();
                for step in self.path_from_root(member).await? {
                    let id = (tuple_key(&tuple[..index]), step.public.unique_name.clone());
                    if !values.contains_key(&id) {
                        let at_step = merge_context(&scoped, std::slice::from_ref(&step));
                        let value = self.eval_scalar(value_expression, &at_step, 0).await?;
                        values.insert(id.clone(), value);
                    }
                    path.push((id.1.clone(), values[&id].clone(), step.position));
                }
                keys.push(path);
                scoped = merge_context(&scoped, std::slice::from_ref(member));
            }
            keyed.push((keys, tuple));
        }
        let direct = |ordering: std::cmp::Ordering, reverse: bool| {
            if reverse {
                ordering.reverse()
            } else {
                ordering
            }
        };
        keyed.sort_by(|(left, tuple), (right, _)| {
            for (left, right) in left.iter().zip(right) {
                let differs = left
                    .iter()
                    .zip(right)
                    .find(|(left, right)| left.0 != right.0);
                let ordering = match differs {
                    // Equal values keep the hierarchical order; Java reverses it for tuples.
                    Some((left, right)) => direct(compare_scalar(&left.1, &right.1), descending)
                        .then_with(|| direct(left.2.cmp(&right.2), descending && tuple.len() > 1)),
                    None => left.len().cmp(&right.len()),
                };
                if ordering.is_ne() {
                    return ordering;
                }
            }
            std::cmp::Ordering::Equal
        });
        Ok(keyed.into_iter().map(|(_, tuple)| tuple).collect())
    }

    /// The member's ancestors below the all member, from the top, and then the member itself.
    async fn path_from_root(&self, member: &EvalMember) -> Result<Vec<EvalMember>> {
        if member.is_all() || member.is_null {
            return Ok(Vec::new());
        }
        let mut path = Vec::new();
        if member.level_index.is_some() {
            let data = self.hierarchy_data_for_member(member).await?;
            let ancestors = &member.position[..member.position.len().saturating_sub(1)];
            for (level, index) in ancestors.iter().enumerate() {
                path.extend(data.levels[level].get(*index).cloned());
            }
        }
        path.push(member.clone());
        Ok(path)
    }

    /// Sorts tuples by value and keeps the values.
    async fn scored(
        &self,
        set: Vec<Vec<EvalMember>>,
        value_expression: &Expr,
        descending: bool,
        context: &[EvalMember],
    ) -> Result<Vec<(Vec<EvalMember>, ScalarValue)>> {
        let mut scored = Vec::new();
        for tuple in set {
            let mut scoped = context.to_vec();
            scoped = merge_context(&scoped, &tuple);
            let value = self.eval_scalar(value_expression, &scoped, 0).await?;
            scored.push((tuple, value));
        }
        scored.sort_by(|left, right| {
            let ordering = compare_scalar(&left.1, &right.1);
            if descending {
                ordering.reverse()
            } else {
                ordering
            }
        });
        Ok(scored)
    }

    async fn periods_to_date(
        &self,
        name: &str,
        args: &[Expr],
        context: &[EvalMember],
    ) -> Result<Vec<Vec<EvalMember>>> {
        let (level_expression, member_expression) = if name.eq_ignore_ascii_case("PeriodsToDate") {
            if args.is_empty() || args.len() > 2 {
                return Err(Error::Validation(
                    "PeriodsToDate expects level and optional member".into(),
                ));
            }
            (Some(&args[0]), args.get(1))
        } else {
            if args.len() > 1 {
                return Err(Error::Validation(format!(
                    "{name} expects an optional member"
                )));
            }
            (None, args.first())
        };
        let member = match member_expression {
            Some(expression) => self.contextual_member(expression, context).await?,
            None => {
                let time_dimension = self
                    .cube
                    .dimensions
                    .iter()
                    .find_map(|dimension| {
                        let name = match dimension {
                            mondrian_schema::CubeDimension::Shared { name, .. } => name,
                            mondrian_schema::CubeDimension::Private(dimension) => &dimension.name,
                        };
                        self.connection
                            .schema
                            .resolve_dimension(self.cube, name)
                            .and_then(|(dimension, _)| {
                                (dimension.dimension_type.as_deref() == Some("TimeDimension"))
                                    .then(|| Identifier::new(name))
                            })
                    })
                    .ok_or_else(|| Error::Validation("cube has no time dimension".into()))?;
                self.contextual_member(&Expr::Identifier(time_dimension), context)
                    .await?
            }
        };
        if member.is_null {
            return Ok(Vec::new());
        }
        let Some(current_level) = member.level_index else {
            return Ok(Vec::new());
        };
        let (dimension, _) = self
            .connection
            .schema
            .resolve_dimension(self.cube, &member.dimension)
            .ok_or_else(|| {
                Error::Validation(format!("dimension '{}' not found", member.dimension))
            })?;
        if level_expression.is_none()
            && dimension.dimension_type.as_deref() != Some("TimeDimension")
        {
            let mut function = name.to_ascii_lowercase();
            function[..1].make_ascii_uppercase();
            return Err(Error::Validation(format!(
                "Argument to function '{function}' must belong to Time hierarchy"
            )));
        }
        let hierarchy = dimension
            .hierarchies
            .iter()
            .find(|hierarchy| hierarchy.display_name(&dimension.name) == member.hierarchy)
            .ok_or_else(|| {
                Error::Validation(format!("hierarchy '{}' not found", member.hierarchy))
            })?;
        let target_level = if let Some(expression) = level_expression {
            let Expr::Identifier(identifier) = expression else {
                return Err(Error::Unsupported("PeriodsToDate level expression".into()));
            };
            let level_name = identifier
                .last()
                .ok_or_else(|| Error::Validation("empty period level".into()))?;
            hierarchy
                .levels
                .iter()
                .position(|level| level.name.eq_ignore_ascii_case(level_name))
                .ok_or_else(|| Error::Validation(format!("level '{level_name}' not found")))?
        } else {
            let level_type = if name.eq_ignore_ascii_case("YTD") {
                "TimeYears"
            } else if name.eq_ignore_ascii_case("QTD") {
                "TimeQuarters"
            } else {
                "TimeMonths"
            };
            hierarchy
                .levels
                .iter()
                .position(|level| level.level_type.as_deref() == Some(level_type))
                .ok_or_else(|| Error::Validation(format!("no {level_type} level in hierarchy")))?
        };
        if target_level > current_level {
            return Ok(Vec::new());
        }
        let path = member.path();
        let ancestor = &path[..=target_level];
        let data = self.hierarchy_data_for_member(&member).await?;
        let members = &data.levels[current_level];
        let current_position = members
            .iter()
            .position(|candidate| candidate.public.unique_name == member.public.unique_name)
            .ok_or_else(|| {
                Error::Validation("current period is absent from hierarchy cache".into())
            })?;
        Ok(members
            .iter()
            .take(current_position + 1)
            .filter(|candidate| candidate.path().starts_with(ancestor))
            .cloned()
            .map(|member| vec![member])
            .collect())
    }

    #[async_recursion]
    async fn descendants(
        &self,
        args: &[Expr],
        context: &[EvalMember],
    ) -> Result<Vec<Vec<EvalMember>>> {
        let member = self.contextual_member(&args[0], context).await?;
        if member.is_null {
            return Ok(Vec::new());
        }
        // Without a level the function returns the member and everything below it.
        let default_flag = if args.len() == 1 {
            "SELF_BEFORE_AFTER"
        } else {
            "SELF"
        };
        let flag = args
            .get(2)
            .map(expression_flag)
            .transpose()?
            .unwrap_or_else(|| default_flag.into());
        let flag = DescendantsFlag::parse(&flag)
            .ok_or_else(|| Error::Validation(format!("unknown Descendants flag {flag}")))?;
        let is_depth = args.get(1).is_some_and(is_numeric_literal);
        // Depth below the member; a level above the member gives a negative one.
        let target = match args.get(1) {
            None => 0,
            Some(depth) if is_depth => scalar_isize(depth)?,
            Some(level) => {
                let level = self.level_depth(level, &member, context).await?;
                level as isize - self.member_depth(&member) as isize
            }
        };
        let data = if member.dimension == "Measures" {
            Arc::new(HierarchyData::new(Vec::new()))
        } else {
            self.hierarchy_data_for_member(&member).await?
        };
        let members = data.descendants(&member, |depth, is_leaf| {
            let depth = depth as isize;
            match flag {
                DescendantsFlag::Range { before, at, after } => match depth.cmp(&target) {
                    std::cmp::Ordering::Less => before,
                    std::cmp::Ordering::Equal => at,
                    std::cmp::Ordering::Greater => after,
                },
                // By level: the level itself, or childless members above it.
                DescendantsFlag::Leaves if !is_depth => {
                    depth == target || is_leaf && depth < target
                }
                // By depth, Java looks one step further than the given number, and any negative
                // number means no limit.
                DescendantsFlag::Leaves => {
                    let in_range = if depth == 0 {
                        target >= 0
                    } else {
                        target < 0 || depth <= target + 1
                    };
                    is_leaf && in_range
                }
            }
        });
        Ok(members.into_iter().map(|member| vec![member]).collect())
    }

    /// Depth of the member's level; the top level of a hierarchy has depth zero.
    fn member_depth(&self, member: &EvalMember) -> usize {
        self.level_names(&member.dimension, &member.hierarchy)
            .iter()
            .position(|level| level.eq_ignore_ascii_case(&member.public.level))
            .unwrap_or(0)
    }

    /// Depth of the level that `expression` denotes in the hierarchy of `member`.
    async fn level_depth(
        &self,
        expression: &Expr,
        member: &EvalMember,
        context: &[EvalMember],
    ) -> Result<usize> {
        let name = match expression {
            Expr::Identifier(identifier) => identifier.last().map(str::to_owned),
            // The parser reads a level called Name, as in [Customers].[Name], as a property.
            Expr::Property { expression, name }
                if matches!(expression.as_ref(), Expr::Identifier(_))
                    && !name.eq_ignore_ascii_case("Level") =>
            {
                Some(name.clone())
            }
            _ => match self.metadata_element(expression, context).await? {
                Some(Element::Level { level, .. }) => Some(level),
                _ => None,
            },
        };
        let name =
            name.ok_or_else(|| Error::Unsupported(format!("level expression {expression}")))?;
        self.level_names(&member.dimension, &member.hierarchy)
            .iter()
            .position(|level| level.eq_ignore_ascii_case(&name))
            .ok_or_else(|| Error::Validation(format!("level '{name}' not found")))
    }

    #[async_recursion]
    async fn eval_set_property(
        &self,
        expression: &Expr,
        name: &str,
        context: &[EvalMember],
    ) -> Result<Vec<Vec<EvalMember>>> {
        if name.eq_ignore_ascii_case("Members") || name.eq_ignore_ascii_case("AllMembers") {
            return self.eval_members(expression).await;
        }
        if name.eq_ignore_ascii_case("Children") {
            let member = self.contextual_member(expression, context).await?;
            return self.children(&member).await;
        }
        Err(Error::Unsupported(format!(
            "property {name} in a set expression"
        )))
    }

    /// Finds a level named without its dimension. A dimension of the same name wins, so
    /// `[Store Type].Members` includes the all member of the `Store Type` dimension.
    fn find_level<'a>(
        &'a self,
        name: &str,
    ) -> Option<(&'a Dimension, String, &'a Hierarchy, usize)> {
        if self
            .connection
            .schema
            .resolve_dimension(self.cube, name)
            .is_some()
        {
            return None;
        }
        self.cube.dimensions.iter().find_map(|cube_dimension| {
            let dimension_name = match cube_dimension {
                mondrian_schema::CubeDimension::Shared { name, .. } => name,
                mondrian_schema::CubeDimension::Private(dimension) => &dimension.name,
            };
            self.connection
                .schema
                .resolve_dimension(self.cube, dimension_name)
                .and_then(|(dimension, foreign_key)| {
                    dimension.hierarchies.iter().find_map(|hierarchy| {
                        hierarchy
                            .levels
                            .iter()
                            .position(|level| level.name.eq_ignore_ascii_case(name))
                            .map(|index| (dimension, foreign_key.clone(), hierarchy, index))
                    })
                })
        })
    }

    async fn eval_members(&self, expression: &Expr) -> Result<Vec<Vec<EvalMember>>> {
        let Expr::Identifier(identifier) = expression else {
            return Err(Error::Unsupported(
                "Members is currently supported on dimensions, hierarchies and levels".into(),
            ));
        };
        if identifier.segments.len() == 1
            && identifier.segments[0].name.eq_ignore_ascii_case("Measures")
        {
            let mut result = self
                .cube
                .measures
                .iter()
                .filter(|measure| measure.visible)
                .map(|measure| vec![EvalMember::measure(self.cube, measure)])
                .collect::<Vec<_>>();
            for member in self
                .cube
                .calculated_members
                .iter()
                .filter(|member| member.visible)
            {
                result.push(vec![self.schema_calculated_member(member)?]);
            }
            for formula in &self.query.formulas {
                if let Formula::Member {
                    name,
                    expression,
                    properties,
                } = formula
                {
                    result.push(vec![self.formula_member(
                        name,
                        expression.clone(),
                        properties,
                    )?]);
                }
            }
            return Ok(result);
        }
        if identifier.segments.len() == 1 {
            if let Some((dimension, foreign_key, hierarchy, level_index)) =
                self.find_level(&identifier.segments[0].name)
            {
                let data = self
                    .load_hierarchy(dimension, hierarchy, foreign_key)
                    .await?;
                return Ok(data.levels[level_index]
                    .iter()
                    .cloned()
                    .map(|member| vec![member])
                    .collect());
            }
        }
        let dimension_name = &identifier.segments[0].name;
        let (dimension, foreign_key) = self
            .connection
            .schema
            .resolve_dimension(self.cube, dimension_name)
            .ok_or_else(|| Error::Validation(format!("dimension '{dimension_name}' not found")))?;
        let hierarchy = self.select_hierarchy(dimension, identifier)?;
        let names_all_level = identifier
            .segments
            .iter()
            .skip(1)
            .any(|segment| segment.name.eq_ignore_ascii_case(ALL_LEVEL));
        if hierarchy.has_all && names_all_level {
            return Ok(vec![vec![EvalMember::all(
                dimension,
                hierarchy,
                foreign_key,
            )]]);
        }
        let data = self
            .load_hierarchy(dimension, hierarchy, foreign_key.clone())
            .await?;
        if let Some(level_index) = identifier.segments.iter().skip(1).find_map(|segment| {
            hierarchy
                .levels
                .iter()
                .position(|level| level.name.eq_ignore_ascii_case(&segment.name))
        }) {
            return Ok(data.levels[level_index]
                .iter()
                .cloned()
                .map(|member| vec![member])
                .collect());
        }
        let mut result = Vec::new();
        if hierarchy.has_all {
            result.push(vec![EvalMember::all(
                dimension,
                hierarchy,
                foreign_key.clone(),
            )]);
        }
        for level in &data.levels {
            result.extend(level.iter().cloned().map(|member| vec![member]));
        }
        Ok(result)
    }

    #[async_recursion]
    async fn eval_member(&self, expression: &Expr) -> Result<EvalMember> {
        match expression {
            Expr::Identifier(identifier) => self.resolve_member(identifier).await,
            Expr::Tuple(expressions) if expressions.len() == 1 => {
                self.eval_member(&expressions[0]).await
            }
            Expr::Property { expression, name } if name.eq_ignore_ascii_case("CurrentMember") => {
                self.eval_member(expression).await
            }
            Expr::Property { expression, name } if name.eq_ignore_ascii_case("DefaultMember") => {
                self.eval_member(expression).await
            }
            _ => Err(Error::Unsupported(format!(
                "member expression {expression}"
            ))),
        }
    }

    #[async_recursion]
    async fn eval_tuple_in_context(
        &self,
        expression: &Expr,
        context: &[EvalMember],
    ) -> Result<Vec<EvalMember>> {
        match expression {
            Expr::Tuple(expressions) => {
                let mut members = Vec::new();
                for expression in expressions {
                    members.push(self.contextual_member(expression, context).await?);
                }
                check_tuple(&members)?;
                Ok(members)
            }
            Expr::Method {
                expression,
                name,
                args,
            } if name.eq_ignore_ascii_case("Item") && args.len() == 1 => {
                let set = self.eval_set(expression, context).await?;
                let index = scalar_usize(&args[0])?;
                set.get(index).cloned().ok_or_else(|| {
                    Error::Validation(format!("tuple Item index {index} is outside set"))
                })
            }
            _ => Ok(vec![self.contextual_member(expression, context).await?]),
        }
    }

    #[async_recursion]
    async fn contextual_member(
        &self,
        expression: &Expr,
        context: &[EvalMember],
    ) -> Result<EvalMember> {
        match expression {
            Expr::Property { expression, name } if name.eq_ignore_ascii_case("CurrentMember") => {
                self.contextual_member(expression, context).await
            }
            Expr::Property { expression, name } if name.eq_ignore_ascii_case("DefaultMember") => {
                self.eval_member(expression).await
            }
            Expr::Property { expression, name }
                if ["LEVEL", "HIERARCHY", "DIMENSION"]
                    .iter()
                    .any(|property| name.eq_ignore_ascii_case(property)) =>
            {
                self.contextual_member(expression, context).await
            }
            Expr::Property { expression, name }
                if [
                    "PARENT",
                    "PREVMEMBER",
                    "NEXTMEMBER",
                    "FIRSTCHILD",
                    "LASTCHILD",
                    "FIRSTSIBLING",
                    "LASTSIBLING",
                ]
                .iter()
                .any(|property| name.eq_ignore_ascii_case(property)) =>
            {
                let member = self.contextual_member(expression, context).await?;
                self.navigate_member(&member, name, 0).await
            }
            Expr::Method {
                expression,
                name,
                args,
            } if (name.eq_ignore_ascii_case("Lag") || name.eq_ignore_ascii_case("Lead"))
                && args.len() <= 1 =>
            {
                let member = self.contextual_member(expression, context).await?;
                let distance = if args.is_empty() {
                    1
                } else {
                    scalar_isize(&args[0])?
                };
                let offset = if name.eq_ignore_ascii_case("Lag") {
                    -distance
                } else {
                    distance
                };
                self.navigate_member(&member, "OFFSET", offset).await
            }
            Expr::Method {
                expression,
                name,
                args,
            } if name.eq_ignore_ascii_case("Item") && args.len() == 1 => {
                let tuple = self.eval_tuple_in_context(expression, context).await?;
                let index = scalar_usize(&args[0])?;
                tuple.get(index).cloned().ok_or_else(|| {
                    Error::Validation(format!("member Item index {index} is outside tuple"))
                })
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("Dimensions") && args.len() == 1 =>
            {
                let dimension_name = match &args[0] {
                    Expr::Literal(ScalarValue::String(name)) => name.clone(),
                    Expr::Literal(ScalarValue::Number(index)) => {
                        let index = index.to_string().parse::<usize>().map_err(|_| {
                            Error::Validation("Dimensions index must be an integer".into())
                        })?;
                        if index == 0 {
                            "Measures".to_owned()
                        } else {
                            match self.cube.dimensions.get(index - 1) {
                                Some(mondrian_schema::CubeDimension::Shared { name, .. }) => {
                                    name.clone()
                                }
                                Some(mondrian_schema::CubeDimension::Private(dimension)) => {
                                    dimension.name.clone()
                                }
                                None => {
                                    return Err(Error::Validation(format!(
                                        "dimension index {index} is outside cube"
                                    )));
                                }
                            }
                        }
                    }
                    _ => return Err(Error::Unsupported("Dimensions argument".into())),
                };
                self.resolve_member(&Identifier::new(dimension_name)).await
            }
            Expr::Function { name, args }
                if (name.eq_ignore_ascii_case("OpeningPeriod")
                    || name.eq_ignore_ascii_case("ClosingPeriod"))
                    && args.len() <= 2 =>
            {
                self.opening_or_closing_period(name, args, context).await
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("Ancestor") && args.len() == 2 =>
            {
                let member = self.contextual_member(&args[0], context).await?;
                self.ancestor(&member, &args[1], context).await
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("Cousin") && args.len() == 2 =>
            {
                self.cousin(&args[0], &args[1], context).await
            }
            Expr::Identifier(identifier) => {
                if identifier.segments.len() == 1 {
                    if let Some((dimension, _, _, _)) =
                        self.find_level(&identifier.segments[0].name)
                    {
                        if let Some(current) = context
                            .iter()
                            .find(|member| member.dimension == dimension.name)
                        {
                            return Ok(current.clone());
                        }
                        return self.resolve_member(&Identifier::new(&dimension.name)).await;
                    }
                }
                if let Some(first) = identifier.segments.first() {
                    if let Some(current) = context
                        .iter()
                        .find(|member| member.dimension.eq_ignore_ascii_case(&first.name))
                    {
                        let hierarchy_matches = identifier.segments.get(1).is_none_or(|segment| {
                            segment.name.eq_ignore_ascii_case(&current.hierarchy)
                                || segment.name.eq_ignore_ascii_case(&current.public.level)
                        });
                        let explicitly_named_member =
                            identifier.segments.len() > 1 && !hierarchy_matches;
                        if !explicitly_named_member {
                            return Ok(current.clone());
                        }
                    }
                }
                self.eval_member(expression).await
            }
            _ => self.eval_member(expression).await,
        }
    }

    #[async_recursion]
    async fn opening_or_closing_period(
        &self,
        name: &str,
        args: &[Expr],
        context: &[EvalMember],
    ) -> Result<EvalMember> {
        let member = if let Some(expression) = args.get(1) {
            self.contextual_member(expression, context).await?
        } else {
            // Without a member the period is taken below the current time member.
            let cube_dimension = self
                .cube
                .dimensions
                .iter()
                .find_map(|dimension| {
                    let name = match dimension {
                        mondrian_schema::CubeDimension::Shared { name, .. } => name,
                        mondrian_schema::CubeDimension::Private(dimension) => &dimension.name,
                    };
                    self.connection
                        .schema
                        .resolve_dimension(self.cube, name)
                        .and_then(|(dimension, _)| {
                            (dimension.dimension_type.as_deref() == Some("TimeDimension"))
                                .then(|| Identifier::new(name))
                        })
                })
                .ok_or_else(|| Error::Validation("cube has no time dimension".into()))?;
            self.contextual_member(&Expr::Identifier(cube_dimension), context)
                .await?
        };
        let target_level = if let Some(expression) = args.first() {
            let Expr::Identifier(identifier) = expression else {
                return Err(Error::Unsupported("period level expression".into()));
            };
            let level_name = identifier
                .last()
                .ok_or_else(|| Error::Validation("empty period level".into()))?;
            if let Some(Element::Level {
                dimension,
                hierarchy,
                ..
            }) = self.named_element(identifier)
            {
                let level_key = (dimension.to_lowercase(), hierarchy.to_lowercase());
                if level_key != hierarchy_key(&member) {
                    let level_hierarchy = Element::Hierarchy {
                        dimension,
                        hierarchy,
                    }
                    .property("UniqueName");
                    return Err(Error::Validation(format!(
                        "The <level> and <member> arguments to {name} must be from the same \
                         hierarchy. The level was from '{}' but the member was from '{}'.",
                        match level_hierarchy {
                            Some(ScalarValue::String(name)) => name,
                            _ => String::new(),
                        },
                        hierarchy_label(&member)
                    )));
                }
            }
            let (dimension, _) = self
                .connection
                .schema
                .resolve_dimension(self.cube, &member.dimension)
                .ok_or_else(|| {
                    Error::Validation(format!("dimension '{}' not found", member.dimension))
                })?;
            let hierarchy = dimension
                .hierarchies
                .iter()
                .find(|hierarchy| hierarchy.display_name(&dimension.name) == member.hierarchy)
                .ok_or_else(|| {
                    Error::Validation(format!("hierarchy '{}' not found", member.hierarchy))
                })?;
            hierarchy
                .levels
                .iter()
                .position(|level| level.name.eq_ignore_ascii_case(level_name))
                .ok_or_else(|| Error::Validation(format!("level '{level_name}' not found")))?
        } else {
            // Without a level the period is a child of the member.
            member.level_index.map_or(0, |level| level + 1)
        };
        let mut current = member.clone();
        if member.is_null || member.level_index.is_some_and(|level| target_level < level) {
            return Ok(member.null_like());
        }
        while current.level_index.unwrap_or(0) < target_level {
            let children = self.children(&current).await?;
            let child = if name.eq_ignore_ascii_case("OpeningPeriod") {
                children.first()
            } else {
                children.last()
            };
            let Some(child) = child.and_then(|tuple| tuple.first()) else {
                return Ok(member.null_like());
            };
            current = child.clone();
        }
        Ok(current)
    }

    #[async_recursion]
    async fn ancestor(
        &self,
        member: &EvalMember,
        target: &Expr,
        context: &[EvalMember],
    ) -> Result<EvalMember> {
        let depth = self.member_depth(member);
        let target = if is_numeric_literal(target) {
            depth.checked_sub(scalar_usize(target)?)
        } else {
            Some(self.level_depth(target, member, context).await?)
        };
        let Some(distance) = target.and_then(|target| depth.checked_sub(target)) else {
            return Ok(member.null_like());
        };
        let mut current = member.clone();
        for _ in 0..distance {
            current = self.navigate_member(&current, "Parent", 0).await?;
        }
        Ok(current)
    }

    /// The all member of the hierarchy that `member` belongs to, if it has one.
    fn all_member(&self, member: &EvalMember) -> Option<EvalMember> {
        let (dimension, foreign_key) = self
            .connection
            .schema
            .resolve_dimension(self.cube, &member.dimension)?;
        let hierarchy = dimension.hierarchies.iter().find(|hierarchy| {
            hierarchy.has_all && hierarchy.display_name(&dimension.name) == member.hierarchy
        })?;
        Some(EvalMember::all(dimension, hierarchy, foreign_key))
    }

    #[async_recursion]
    async fn cousin(
        &self,
        member_expression: &Expr,
        ancestor_expression: &Expr,
        context: &[EvalMember],
    ) -> Result<EvalMember> {
        let member = self.contextual_member(member_expression, context).await?;
        let ancestor = self.contextual_member(ancestor_expression, context).await?;
        let (Some(member_level), Some(ancestor_level)) = (member.level_index, ancestor.level_index)
        else {
            return Ok(member.null_like());
        };
        if member.dimension != ancestor.dimension
            || member.hierarchy != ancestor.hierarchy
            || member_level < ancestor_level
        {
            return Ok(member.null_like());
        }
        if member_level == ancestor_level {
            return Ok(ancestor);
        }
        let data = self.hierarchy_data_for_member(&member).await?;
        let source_path = &member.parent_keys[..=ancestor_level];
        let Some(mut source) = data.levels[ancestor_level]
            .iter()
            .find(|candidate| candidate.path() == source_path)
            .cloned()
        else {
            return Ok(member.null_like());
        };
        let mut target = ancestor;
        for level in ancestor_level + 1..=member_level {
            let source_children = self
                .children(&source)
                .await?
                .into_iter()
                .filter_map(|tuple| tuple.into_iter().next())
                .collect::<Vec<_>>();
            let expected_key = if level == member_level {
                member.key.clone()
            } else {
                member.parent_keys.get(level).cloned()
            };
            let Some(position) = source_children
                .iter()
                .position(|candidate| candidate.key == expected_key)
            else {
                return Ok(member.null_like());
            };
            source = source_children[position].clone();
            let target_children = self
                .children(&target)
                .await?
                .into_iter()
                .filter_map(|tuple| tuple.into_iter().next())
                .collect::<Vec<_>>();
            let Some(next_target) = target_children.get(position) else {
                return Ok(member.null_like());
            };
            target = next_target.clone();
        }
        Ok(target)
    }

    async fn hierarchy_data_for_member(&self, member: &EvalMember) -> Result<Arc<HierarchyData>> {
        let (dimension, foreign_key) = self
            .connection
            .schema
            .resolve_dimension(self.cube, &member.dimension)
            .ok_or_else(|| {
                Error::Validation(format!("dimension '{}' not found", member.dimension))
            })?;
        let hierarchy = dimension
            .hierarchies
            .iter()
            .find(|hierarchy| hierarchy.display_name(&dimension.name) == member.hierarchy)
            .ok_or_else(|| {
                Error::Validation(format!("hierarchy '{}' not found", member.hierarchy))
            })?;
        self.load_hierarchy(dimension, hierarchy, foreign_key).await
    }

    #[async_recursion]
    async fn navigate_member(
        &self,
        member: &EvalMember,
        name: &str,
        offset: isize,
    ) -> Result<EvalMember> {
        if member.is_null {
            return Ok(member.clone());
        }
        if name.eq_ignore_ascii_case("FirstChild") || name.eq_ignore_ascii_case("LastChild") {
            let children = self.children(member).await?;
            let child = if name.eq_ignore_ascii_case("FirstChild") {
                children.first()
            } else {
                children.last()
            };
            return Ok(child
                .and_then(|tuple| tuple.first())
                .cloned()
                .unwrap_or_else(|| member.null_like()));
        }
        if name.eq_ignore_ascii_case("Parent") {
            let Some(level_index) = member.level_index else {
                return Ok(member.null_like());
            };
            if level_index == 0 {
                return Ok(self
                    .all_member(member)
                    .unwrap_or_else(|| member.null_like()));
            }
            let parent_index = level_index - 1;
            let data = self.hierarchy_data_for_member(member).await?;
            return Ok(data.levels[parent_index]
                .iter()
                .find(|candidate| {
                    candidate.key == member.parent_keys.get(parent_index).cloned()
                        && candidate
                            .parent_keys
                            .iter()
                            .eq(member.parent_keys.iter().take(parent_index))
                })
                .cloned()
                .unwrap_or_else(|| member.null_like()));
        }
        let Some(level_index) = member.level_index else {
            // The all member is its own first and last sibling.
            let is_sibling = ["FirstSibling", "LastSibling"]
                .iter()
                .any(|sibling| name.eq_ignore_ascii_case(sibling));
            return Ok(if member.is_all() && is_sibling {
                member.clone()
            } else {
                member.null_like()
            });
        };
        let data = self.hierarchy_data_for_member(member).await?;
        let level = &data.levels[level_index];
        let mut siblings = level
            .iter()
            .filter(|candidate| candidate.parent_keys == member.parent_keys);
        if name.eq_ignore_ascii_case("FirstSibling") {
            return Ok(siblings
                .next()
                .cloned()
                .unwrap_or_else(|| member.null_like()));
        }
        if name.eq_ignore_ascii_case("LastSibling") {
            return Ok(siblings
                .next_back()
                .cloned()
                .unwrap_or_else(|| member.null_like()));
        }
        // The previous and next members may have another parent: March precedes April.
        let position = level
            .iter()
            .position(|candidate| candidate.public.unique_name == member.public.unique_name);
        let offset = if name.eq_ignore_ascii_case("PrevMember") {
            -1
        } else if name.eq_ignore_ascii_case("NextMember") {
            1
        } else {
            offset
        };
        let target = position.and_then(|position| {
            let target = position as isize + offset;
            usize::try_from(target)
                .ok()
                .and_then(|target| level.get(target))
        });
        Ok(target.cloned().unwrap_or_else(|| member.null_like()))
    }

    #[async_recursion]
    async fn resolve_member(&self, identifier: &Identifier) -> Result<EvalMember> {
        if identifier.segments.is_empty() {
            return Err(Error::Validation("empty member identifier".into()));
        }
        let first = &identifier.segments[0].name;
        if identifier.segments.len() == 1 {
            if let Some(measure) = self.cube.measure(first) {
                return Ok(EvalMember::measure(self.cube, measure));
            }
            if let Some(calculated) = self.cube.calculated_members.iter().find(|member| {
                member.dimension.eq_ignore_ascii_case("Measures")
                    && member.name.eq_ignore_ascii_case(first)
            }) {
                return self.schema_calculated_member(calculated);
            }
        }
        if let Some((name, expression, properties)) =
            self.query
                .formulas
                .iter()
                .find_map(|formula| match formula {
                    Formula::Member {
                        name,
                        expression,
                        properties,
                    } if identifier_eq(name, identifier) => Some((name, expression, properties)),
                    _ => None,
                })
        {
            return self.formula_member(name, expression.clone(), properties);
        }
        if !first.eq_ignore_ascii_case("Measures") {
            if let Some(calculated) = self.cube.calculated_members.iter().find(|member| {
                member.dimension.eq_ignore_ascii_case(first)
                    && member.name.eq_ignore_ascii_case(identifier.last().unwrap())
            }) {
                return self.schema_calculated_member(calculated);
            }
        }
        if first.eq_ignore_ascii_case("Measures") {
            let name = if identifier.segments.len() == 1 {
                self.cube
                    .default_measure
                    .as_deref()
                    .or_else(|| {
                        self.cube
                            .measures
                            .first()
                            .map(|measure| measure.name.as_str())
                    })
                    .ok_or_else(|| Error::Validation("cube has no default measure".into()))?
            } else {
                identifier.last().unwrap()
            };
            if let Some(measure) = self.cube.measure(name) {
                return Ok(EvalMember::measure(self.cube, measure));
            }
            if let Some((formula_name, expression, properties)) = self
                .query
                .formulas
                .iter()
                .find_map(|formula| match formula {
                    Formula::Member {
                        name: formula_name,
                        expression,
                        properties,
                    } if formula_name.matches(name) => Some((formula_name, expression, properties)),
                    _ => None,
                })
            {
                return self.formula_member(formula_name, expression.clone(), properties);
            }
            let calculated = self
                .cube
                .calculated_members
                .iter()
                .find(|member| member.name.eq_ignore_ascii_case(name))
                .ok_or_else(|| Error::Validation(format!("measure '{name}' not found")))?;
            return self.schema_calculated_member(calculated);
        }
        let (dimension, foreign_key) =
            self.connection
                .schema
                .resolve_dimension(self.cube, first)
                .ok_or_else(|| Error::Validation(format!("dimension '{first}' not found")))?;
        let hierarchy = self.select_hierarchy(dimension, identifier)?;
        let mut path = &identifier.segments[1..];
        if path.first().is_some_and(|segment| {
            segment
                .name
                .eq_ignore_ascii_case(&hierarchy.display_name(&dimension.name))
        }) {
            path = &path[1..];
        }
        if path.is_empty() && hierarchy.has_all {
            return Ok(EvalMember::all(dimension, hierarchy, foreign_key));
        }
        let Some(path) = path_below_all(dimension, hierarchy, path) else {
            return Ok(EvalMember::all(dimension, hierarchy, foreign_key));
        };
        let data = self
            .load_hierarchy(dimension, hierarchy, foreign_key)
            .await?;
        if !path.is_empty() {
            return data
                .find(hierarchy, path)
                .cloned()
                .ok_or_else(|| Error::Validation(format!("member '{identifier}' not found")));
        }
        if let Some(default_member) = &hierarchy.default_member {
            let default_identifier = if default_member.contains('.') {
                return Err(Error::Unsupported(format!(
                    "qualified defaultMember '{default_member}'"
                )));
            } else {
                Identifier::new(default_member.trim_matches(['[', ']']))
            };
            let last = default_identifier.last().unwrap();
            for level in &data.levels {
                if let Some(member) = level
                    .iter()
                    .find(|member| member.public.caption.eq_ignore_ascii_case(last))
                {
                    return Ok(member.clone());
                }
            }
        }
        data.levels
            .first()
            .and_then(|level| level.first())
            .cloned()
            .ok_or_else(|| {
                Error::Validation(format!("dimension '{}' has no members", dimension.name))
            })
    }

    fn formula_member(
        &self,
        name: &Identifier,
        expression: Expr,
        properties: &[MemberProperty],
    ) -> Result<EvalMember> {
        let (first, rest) = name
            .segments
            .split_first()
            .ok_or_else(|| Error::Validation("empty calculated member name".into()))?;
        // Names are case-insensitive, but the context is keyed by the declared spelling.
        let dimension = if first.name.eq_ignore_ascii_case("Measures") {
            "Measures".to_owned()
        } else {
            self.connection
                .schema
                .resolve_dimension(self.cube, &first.name)
                .map_or_else(
                    || first.name.clone(),
                    |(dimension, _)| dimension.name.clone(),
                )
        };
        let parents = &rest[..rest.len().saturating_sub(1)];
        let parent = Identifier {
            segments: name.segments[..name.segments.len() - 1].to_vec(),
        };
        let parent_is_calculated = self.query.formulas.iter().any(|formula| {
            matches!(formula, Formula::Member { name, .. } if identifier_eq(name, &parent))
        });
        if parent_is_calculated {
            return Err(Error::Validation(format!(
                "The '{parent}' calculated member cannot be used as a parent of another \
                 calculated member."
            )));
        }
        let place =
            self.calculated_place(&dimension, parents, name.last().unwrap_or(&dimension))?;
        let name = name.last().unwrap_or(&dimension);
        let member = CalculatedMember {
            name: name.to_owned(),
            dimension,
            formula: expression.to_string(),
            format_string: properties
                .iter()
                .find(|property| {
                    property.name.matches("FORMAT_STRING") || property.name.matches("FORMAT")
                })
                .map(|property| property.value.to_string()),
            caption: None,
            visible: true,
            solve_order: properties
                .iter()
                .find(|property| property.name.matches("SOLVE_ORDER"))
                .and_then(|property| property.value.as_f64())
                .map_or(0, |value| value as i32),
        };
        let mut member = EvalMember::calculated(&member, expression, place.level);
        // The unique name continues the name of the parent, as for a stored member.
        member.public.unique_name = format!(
            "{}.[{}]",
            place.parent_unique_name,
            escape(&member.public.caption)
        );
        member.public.hierarchy.clone_from(&place.hierarchy);
        member.hierarchy = place.hierarchy;
        Ok(member)
    }

    fn schema_calculated_member(&self, member: &CalculatedMember) -> Result<EvalMember> {
        Ok(EvalMember::calculated(
            member,
            mondrian_mdx::parse_expression(&member.formula)?,
            self.calculated_place(&member.dimension, &[], &member.name)?
                .level,
        ))
    }

    /// Hierarchy, level and parent name of a calculated member declared under `parents`.
    fn calculated_place(
        &self,
        dimension_name: &str,
        parents: &[Segment],
        member_name: &str,
    ) -> Result<CalculatedPlace> {
        if dimension_name.eq_ignore_ascii_case("Measures") {
            return Ok(CalculatedPlace {
                hierarchy: "Measures".to_owned(),
                level: MEASURES_LEVEL.to_owned(),
                parent_unique_name: "[Measures]".to_owned(),
            });
        }
        let (dimension, _) = self
            .connection
            .schema
            .resolve_dimension(self.cube, dimension_name)
            .ok_or_else(|| {
                Error::Validation(format!(
                    "calculated member dimension '{dimension_name}' not found"
                ))
            })?;
        let named = parents.first().and_then(|segment| {
            dimension.hierarchies.iter().find(|hierarchy| {
                hierarchy
                    .display_name(&dimension.name)
                    .eq_ignore_ascii_case(&segment.name)
            })
        });
        let (hierarchy, parents) = match named {
            Some(hierarchy) => (hierarchy, &parents[1..]),
            None => {
                let hierarchy = dimension.hierarchies.first().ok_or_else(|| {
                    Error::Schema(format!("dimension '{}' has no hierarchy", dimension.name))
                })?;
                (hierarchy, parents)
            }
        };
        let hierarchy_name = hierarchy.display_name(&dimension.name);
        let mut parent_unique_name = format!("[{}]", escape(&dimension.name));
        if hierarchy_name != dimension.name {
            write!(parent_unique_name, ".[{}]", escape(&hierarchy_name)).ok();
        }
        let hierarchy_unique_name = parent_unique_name.clone();
        // The all member and a level name add nothing to the names of the members below.
        let below_all = path_below_all(dimension, hierarchy, parents).unwrap_or_default();
        let named_level = below_all
            .first()
            .is_some_and(|segment| level_position(hierarchy, segment).is_some());
        for segment in below_all.iter().skip(usize::from(named_level)) {
            write!(parent_unique_name, ".[{}]", escape(&segment.name)).ok();
        }
        // Below a member of the lowest level there is no level for a calculated member; a
        // parent-child level is as deep as its data.
        let parent_depth = below_all.len() - usize::from(named_level);
        let is_parent_child = hierarchy
            .levels
            .iter()
            .any(|level| level.parent_column.is_some());
        if parent_depth >= hierarchy.levels.len() && !is_parent_child {
            return Err(Error::Validation(format!(
                "The '[{}]' calculated member cannot be created because its parent is at the \
                 lowest level in the {hierarchy_unique_name} hierarchy.",
                escape(member_name)
            )));
        }
        Ok(CalculatedPlace {
            level: calculated_member_level(dimension, hierarchy, parents),
            hierarchy: hierarchy_name,
            parent_unique_name,
        })
    }

    fn select_hierarchy<'a>(
        &self,
        dimension: &'a Dimension,
        identifier: &Identifier,
    ) -> Result<&'a Hierarchy> {
        if let Some(segment) = identifier.segments.get(1) {
            if let Some(hierarchy) = dimension.hierarchies.iter().find(|hierarchy| {
                hierarchy
                    .display_name(&dimension.name)
                    .eq_ignore_ascii_case(&segment.name)
            }) {
                return Ok(hierarchy);
            }
        }
        dimension.hierarchies.first().ok_or_else(|| {
            Error::Schema(format!("dimension '{}' has no hierarchy", dimension.name))
        })
    }

    async fn load_hierarchy(
        &self,
        dimension: &Dimension,
        hierarchy: &Hierarchy,
        foreign_key: String,
    ) -> Result<Arc<HierarchyData>> {
        let key = format!(
            "{}\0{}\0{}",
            self.cube.name,
            dimension.name,
            hierarchy.display_name(&dimension.name)
        );
        if let Some(data) = self.connection.hierarchy_cache.read().await.get(&key) {
            return Ok(data.clone());
        }
        let relation = hierarchy.relation.as_ref().unwrap_or(&self.cube.fact);
        let relation_sql = standalone_relation(&self.connection.database, relation, "h");
        let mut levels = Vec::new();
        for level_index in 0..hierarchy.levels.len() {
            self.check_cancellation()?;
            let sql = level_members_sql(
                &self.connection.database,
                &relation_sql,
                &hierarchy.levels[..=level_index],
            )?;
            let rows = self.text_rows(&sql).await?;
            levels.push(level_members(
                dimension,
                hierarchy,
                &foreign_key,
                level_index,
                rows,
            ));
        }
        let data = Arc::new(HierarchyData::new(levels));
        self.connection
            .hierarchy_cache
            .write()
            .await
            .insert(key, data.clone());
        Ok(data)
    }

    async fn children(&self, member: &EvalMember) -> Result<Vec<Vec<EvalMember>>> {
        if member.dimension == "Measures" || member.calculation.is_some() {
            return Ok(Vec::new());
        }
        let (dimension, foreign_key) = self
            .connection
            .schema
            .resolve_dimension(self.cube, &member.dimension)
            .ok_or_else(|| {
                Error::Validation(format!("dimension '{}' not found", member.dimension))
            })?;
        let hierarchy = dimension
            .hierarchies
            .iter()
            .find(|hierarchy| hierarchy.display_name(&dimension.name) == member.hierarchy)
            .ok_or_else(|| {
                Error::Validation(format!("hierarchy '{}' not found", member.hierarchy))
            })?;
        let data = self
            .load_hierarchy(dimension, hierarchy, foreign_key)
            .await?;
        let next_level = member.level_index.map(|index| index + 1).unwrap_or(0);
        let Some(level) = data.levels.get(next_level) else {
            return Ok(Vec::new());
        };
        Ok(level
            .iter()
            .filter(|child| match member.level_index {
                None => true,
                Some(index) => {
                    child.parent_keys.get(index) == member.key.as_ref()
                        && child
                            .parent_keys
                            .iter()
                            .take(index)
                            .eq(member.parent_keys.iter().take(index))
                }
            })
            .cloned()
            .map(|member| vec![member])
            .collect())
    }

    /// Position of the member's hierarchy in the cube; `Measures` is always first.
    fn dimension_ordinal(&self, member: &EvalMember) -> usize {
        if member.dimension.eq_ignore_ascii_case("Measures") {
            return 0;
        }
        self.cube
            .dimensions
            .iter()
            .position(|dimension| {
                let name = match dimension {
                    mondrian_schema::CubeDimension::Shared { name, .. } => name,
                    mondrian_schema::CubeDimension::Private(dimension) => &dimension.name,
                };
                name.eq_ignore_ascii_case(&member.dimension)
            })
            .map_or(usize::MAX, |index| index + 1)
    }

    /// Format string of a cell with calculated members.
    ///
    /// It comes from the member with the highest solve order that has a format; stored measures
    /// rank below every calculated member.
    fn cell_format(&self, tuple: &[EvalMember]) -> Result<Option<String>> {
        let default_measure = tuple
            .iter()
            .all(|member| member.dimension != "Measures")
            .then(|| self.resolve_measure(&Identifier::new("Measures")))
            .transpose()?
            .flatten();
        let mut best = None;
        for member in tuple.iter().chain(&default_measure) {
            let Some(format) = self.member_format(member, &mut Vec::new())? else {
                continue;
            };
            let solve_order = member
                .calculation
                .as_ref()
                .map_or(-1, |(calculated, _)| calculated.solve_order);
            let rank = (
                solve_order,
                std::cmp::Reverse(self.dimension_ordinal(member)),
            );
            if best.as_ref().is_none_or(|(current, _)| rank > *current) {
                best = Some((rank, format));
            }
        }
        Ok(best.map(|(_, format)| format))
    }

    /// Format of a member. A calculated measure without its own format takes that of the first
    /// member in its formula that has one; other calculated members never infer a format.
    fn member_format(
        &self,
        member: &EvalMember,
        visited: &mut Vec<String>,
    ) -> Result<Option<String>> {
        if let Some(measure) = &member.measure {
            let format = measure.format_string.clone();
            return Ok(Some(format.unwrap_or_else(|| "Standard".into())));
        }
        let Some((calculated, expression)) = &member.calculation else {
            return Ok(None);
        };
        if calculated.format_string.is_some() || member.dimension != "Measures" {
            return Ok(calculated.format_string.clone());
        }
        let name = calculated.name.to_lowercase();
        if visited.contains(&name) {
            return Ok(None);
        }
        visited.push(name);
        self.expression_format(expression, visited)
    }

    fn expression_format(
        &self,
        expression: &Expr,
        visited: &mut Vec<String>,
    ) -> Result<Option<String>> {
        let parts: Vec<&Expr> = match expression {
            Expr::Identifier(identifier) => {
                return match self.resolve_measure(identifier)? {
                    Some(measure) => self.member_format(&measure, visited),
                    None => Ok(None),
                };
            }
            Expr::Literal(_) => Vec::new(),
            Expr::Set(parts) | Expr::Tuple(parts) => parts.iter().collect(),
            Expr::Function { args, .. } => args.iter().collect(),
            Expr::Method {
                expression, args, ..
            } => std::iter::once(expression.as_ref()).chain(args).collect(),
            Expr::Property { expression, .. } | Expr::Unary { expression, .. } => {
                vec![expression.as_ref()]
            }
            Expr::Binary { left, right, .. } => vec![left.as_ref(), right.as_ref()],
            Expr::Case {
                operand,
                branches,
                else_expression,
            } => {
                let branches = branches.iter().flat_map(|(when, then)| [when, then]);
                let operand = operand.iter().map(Box::as_ref);
                let otherwise = else_expression.iter().map(Box::as_ref);
                operand.chain(branches).chain(otherwise).collect()
            }
        };
        for part in parts {
            if let Some(format) = self.expression_format(part, visited)? {
                return Ok(Some(format));
            }
        }
        Ok(None)
    }

    /// Resolves an identifier that denotes a stored or calculated measure.
    fn resolve_measure(&self, identifier: &Identifier) -> Result<Option<EvalMember>> {
        let name = match identifier.segments.as_slice() {
            [measures] if measures.name.eq_ignore_ascii_case("Measures") => {
                let default = self.cube.default_measure.as_deref();
                let measure = default
                    .and_then(|name| self.cube.measure(name))
                    .or_else(|| self.cube.measures.first());
                return Ok(measure.map(|measure| EvalMember::measure(self.cube, measure)));
            }
            [name] => &name.name,
            [measures, name] if measures.name.eq_ignore_ascii_case("Measures") => &name.name,
            _ => return Ok(None),
        };
        if let Some(measure) = self.cube.measure(name) {
            return Ok(Some(EvalMember::measure(self.cube, measure)));
        }
        for formula in &self.query.formulas {
            if let Formula::Member {
                name: formula_name,
                expression,
                properties,
            } = formula
            {
                let is_measure = formula_name.segments[0]
                    .name
                    .eq_ignore_ascii_case("Measures");
                if is_measure && formula_name.matches(name) {
                    return self
                        .formula_member(formula_name, expression.clone(), properties)
                        .map(Some);
                }
            }
        }
        self.cube
            .calculated_members
            .iter()
            .find(|member| {
                member.dimension.eq_ignore_ascii_case("Measures")
                    && member.name.eq_ignore_ascii_case(name)
            })
            .map(|member| self.schema_calculated_member(member))
            .transpose()
    }

    /// Picks the calculated member to expand first: the highest solve order, and on a tie the
    /// one whose hierarchy comes first in the cube (Java `RolapEvaluator.expandsBefore`).
    fn first_calculation(&self, tuple: &[EvalMember]) -> Option<usize> {
        tuple
            .iter()
            .enumerate()
            .filter_map(|(index, member)| {
                let (calculated, _) = member.calculation.as_ref()?;
                let hierarchy = std::cmp::Reverse(self.dimension_ordinal(member));
                Some((calculated.solve_order, hierarchy, index))
            })
            .max()
            .map(|(_, _, index)| index)
    }

    // Boxed, like the other steps of evaluation: nested formulas must not exhaust the stack.
    #[async_recursion]
    async fn load_cell(&self, ordinal: usize, tuple: &[EvalMember], depth: usize) -> Result<Cell> {
        if tuple.iter().any(|member| member.is_null) {
            return Ok(make_cell(ordinal, ScalarValue::Null, None));
        }
        let mut filters = tuple.to_vec();
        if let Some(index) = self.first_calculation(&filters) {
            // The formula sees the default member in place of the member being expanded.
            let member = filters.remove(index);
            if let Some((_, expression)) = member.calculation {
                let value = self.eval_scalar(&expression, &filters, depth + 1).await?;
                // Only the cell itself is shown, so nested values need no format.
                let format = (depth == 0).then(|| self.cell_format(tuple)).transpose()?;
                return Ok(make_cell(ordinal, value, format.flatten().as_deref()));
            }
        }
        let present: HashSet<String> = filters
            .iter()
            .chain(filters.iter().flat_map(|member| {
                let tuples = member.union.iter().flat_map(|tuples| tuples.iter());
                tuples.flatten()
            }))
            .map(|member| member.dimension.to_lowercase())
            .collect();
        for dimension in &self.cube.dimensions {
            let name = match dimension {
                mondrian_schema::CubeDimension::Shared { name, .. } => name,
                mondrian_schema::CubeDimension::Private(dimension) => &dimension.name,
            };
            if !present.contains(&name.to_lowercase()) {
                let default = self.resolve_member(&Identifier::new(name)).await?;
                if !default.is_all() {
                    filters.push(default);
                }
            }
        }
        let measure_member = filters
            .iter()
            .find(|member| member.dimension == "Measures")
            .cloned()
            .or_else(|| {
                self.cube
                    .default_measure
                    .as_ref()
                    .and_then(|name| self.cube.measure(name))
                    .map(|measure| EvalMember::measure(self.cube, measure))
            })
            .or_else(|| {
                self.cube
                    .measures
                    .first()
                    .map(|measure| EvalMember::measure(self.cube, measure))
            })
            .ok_or_else(|| {
                Error::Validation("query has no measure in its evaluation context".into())
            })?;
        let measure = measure_member.measure.ok_or_else(|| {
            Error::Validation(
                "selected Measures member has no stored measure or calculation".into(),
            )
        })?;
        let mut query = CellQuery::new(self);
        for member in &filters {
            match &member.union {
                Some(tuples) => query.restrict_to_union(tuples)?,
                None => query.restrict_to(member)?,
            }
        }
        let sql = query.sql(&measure)?;
        if let Some(cached) = self.connection.cell_cache.read().await.get(&sql).cloned() {
            return Ok(Cell { ordinal, ..cached });
        }
        let mut rows = self.text_rows(&sql).await?;
        let text = rows.pop().and_then(|row| row.into_iter().next()).flatten();
        let value = match text {
            None => ScalarValue::Null,
            Some(value)
                if measure.aggregator.eq_ignore_ascii_case("count")
                    || measure.aggregator.eq_ignore_ascii_case("distinct-count") =>
            {
                ScalarValue::Integer(
                    value
                        .parse()
                        .map_err(|_| Error::Database(format!("invalid count value '{value}'")))?,
                )
            }
            Some(value) => ScalarValue::Number(
                Decimal::from_str(&value)
                    .map_err(|_| Error::Database(format!("invalid numeric value '{value}'")))?,
            ),
        };
        let cell = make_cell(ordinal, value, measure.format_string.as_deref());
        let mut cache = self.connection.cell_cache.write().await;
        if cache.len() >= 10_000 {
            cache.clear();
        }
        cache.insert(sql, cell.clone());
        drop(cache);
        Ok(cell)
    }

    /// Resolves an expression that denotes a dimension, hierarchy or level rather than a member.
    #[async_recursion]
    async fn metadata_element(
        &self,
        expression: &Expr,
        context: &[EvalMember],
    ) -> Result<Option<Element>> {
        let is = |name: &str, expected: &str| name.eq_ignore_ascii_case(expected);
        let member = match expression {
            Expr::Identifier(identifier) => return Ok(self.named_element(identifier)),
            Expr::Function { name, args } if is(name, "Dimensions") && args.len() == 1 => {
                return self.dimensions_element(&args[0]);
            }
            Expr::Property { expression, name }
                if is(name, "Level") || is(name, "Hierarchy") || is(name, "Dimension") =>
            {
                self.contextual_member(expression, context).await?
            }
            Expr::Method {
                expression,
                name,
                args,
            } if is(name, "Levels") && args.len() == 1 => {
                let depth = scalar_usize(&args[0])?;
                let named = match expression.as_ref() {
                    Expr::Identifier(identifier) => self.named_element(identifier),
                    _ => None,
                };
                let (dimension, hierarchy) = match named {
                    Some(Element::Dimension(dimension)) => (dimension.clone(), dimension),
                    Some(Element::Hierarchy {
                        dimension,
                        hierarchy,
                    }) => (dimension, hierarchy),
                    _ => {
                        let member = self.contextual_member(expression, context).await?;
                        (member.dimension, member.hierarchy)
                    }
                };
                return self
                    .level_names(&dimension, &hierarchy)
                    .into_iter()
                    .nth(depth)
                    .map(|level| {
                        Some(Element::Level {
                            dimension,
                            hierarchy,
                            level,
                            depth,
                        })
                    })
                    .ok_or_else(|| Error::Validation("level ordinal is outside hierarchy".into()));
            }
            _ => return Ok(None),
        };
        let Expr::Property { name, .. } = expression else {
            return Ok(None);
        };
        Ok(Some(if is(name, "Dimension") {
            Element::Dimension(member.dimension)
        } else if is(name, "Hierarchy") {
            Element::Hierarchy {
                dimension: member.dimension,
                hierarchy: member.hierarchy,
            }
        } else if member.is_null {
            // The null member of a hierarchy stands at its top level.
            match self
                .level_names(&member.dimension, &member.hierarchy)
                .into_iter()
                .next()
            {
                Some(level) => Element::Level {
                    dimension: member.dimension,
                    hierarchy: member.hierarchy,
                    level,
                    depth: 0,
                },
                None => Element::Null,
            }
        } else {
            let depth = self.member_depth(&member);
            Element::Level {
                dimension: member.dimension,
                hierarchy: member.hierarchy,
                level: member.public.level,
                depth,
            }
        }))
    }

    /// Answers `left IS right` for dimensions, hierarchies, levels, members and tuples; `None`
    /// when the operands are none of these.
    async fn same_object(
        &self,
        left: &Expr,
        right: &Expr,
        context: &[EvalMember],
    ) -> Result<Option<bool>> {
        for side in [left, right] {
            if let Expr::Literal(value) = side {
                let kind = match value {
                    ScalarValue::String(_) => "<String>",
                    _ => "<Numeric Expression>",
                };
                return Err(Error::Validation(format!(
                    "No function matches signature '{kind} IS {kind}'"
                )));
            }
        }
        // A bare dimension name is a member when the other operand is one.
        let is_metadata = |element: &Option<Element>, expression: &Expr| match element {
            Some(Element::Dimension(_)) => !matches!(expression, Expr::Identifier(_)),
            Some(_) => true,
            None => false,
        };
        let left_element = self.metadata_element(left, context).await.ok().flatten();
        let right_element = self.metadata_element(right, context).await.ok().flatten();
        if is_metadata(&left_element, left) || is_metadata(&right_element, right) {
            return Ok(Some(
                left_element.is_some() && left_element == right_element,
            ));
        }
        let (Ok(left), Ok(right)) = (
            self.eval_tuple_in_context(left, context).await,
            self.eval_tuple_in_context(right, context).await,
        ) else {
            return Ok(None);
        };
        // Tuples are the same when they hold the same members, in whatever order.
        let identity = |tuple: &[EvalMember]| {
            let mut members = tuple
                .iter()
                .map(|member| {
                    (
                        hierarchy_key(member),
                        member.is_null,
                        member.public.unique_name.clone(),
                    )
                })
                .collect::<Vec<_>>();
            members.sort();
            members
        };
        Ok(Some(identity(&left) == identity(&right)))
    }

    /// The hierarchy that `Dimensions` selects by its position in the cube or by its name.
    fn dimensions_element(&self, argument: &Expr) -> Result<Option<Element>> {
        match argument {
            Expr::Literal(ScalarValue::String(name)) => {
                Ok(match mondrian_mdx::parse_expression(name) {
                    Ok(Expr::Identifier(identifier)) => self.named_element(&identifier),
                    _ => self.named_element(&Identifier::new(name)),
                })
            }
            Expr::Literal(ScalarValue::Number(index)) => {
                let index = index
                    .to_string()
                    .parse::<usize>()
                    .map_err(|_| Error::Validation("Dimensions index must be an integer".into()))?;
                let measures = std::iter::once(("Measures".to_owned(), "Measures".to_owned()));
                let hierarchies = self.cube.dimensions.iter().flat_map(|dimension| {
                    let name = match dimension {
                        mondrian_schema::CubeDimension::Shared { name, .. } => name,
                        mondrian_schema::CubeDimension::Private(dimension) => &dimension.name,
                    };
                    self.connection
                        .schema
                        .resolve_dimension(self.cube, name)
                        .into_iter()
                        .flat_map(|(dimension, _)| {
                            dimension.hierarchies.iter().map(|hierarchy| {
                                (
                                    dimension.name.clone(),
                                    hierarchy.display_name(&dimension.name),
                                )
                            })
                        })
                        .collect::<Vec<_>>()
                });
                measures
                    .chain(hierarchies)
                    .nth(index)
                    .map(|(dimension, hierarchy)| {
                        Some(Element::Hierarchy {
                            dimension,
                            hierarchy,
                        })
                    })
                    .ok_or_else(|| {
                        Error::Validation(format!("dimension index {index} is outside cube"))
                    })
            }
            _ => Ok(None),
        }
    }

    /// Interprets an identifier as a dimension, level or hierarchy. A level wins over a
    /// hierarchy that shares its name, as in Java `DimensionBase.lookupChild`.
    fn named_element(&self, identifier: &Identifier) -> Option<Element> {
        let (first, rest) = identifier.segments.split_first()?;
        if first.name.eq_ignore_ascii_case("Measures") {
            return rest
                .is_empty()
                .then(|| Element::Dimension("Measures".into()));
        }
        let level_element = |dimension: &Dimension, hierarchy: &Hierarchy, index: usize| {
            Some(Element::Level {
                dimension: dimension.name.clone(),
                hierarchy: hierarchy.display_name(&dimension.name),
                level: hierarchy.levels[index].name.clone(),
                depth: index + usize::from(hierarchy.has_all),
            })
        };
        let Some((dimension, _)) = self
            .connection
            .schema
            .resolve_dimension(self.cube, &first.name)
        else {
            let (dimension, _, hierarchy, index) =
                self.find_level(&first.name).filter(|_| rest.is_empty())?;
            return level_element(dimension, hierarchy, index);
        };
        let named_hierarchy = |segment: &Segment| {
            dimension.hierarchies.iter().find(|hierarchy| {
                hierarchy
                    .display_name(&dimension.name)
                    .eq_ignore_ascii_case(&segment.name)
            })
        };
        match rest {
            [] => Some(Element::Dimension(dimension.name.clone())),
            [segment] => {
                let default = dimension.hierarchies.first()?;
                if let Some(index) = level_position(default, segment) {
                    return level_element(dimension, default, index);
                }
                named_hierarchy(segment).map(|hierarchy| Element::Hierarchy {
                    dimension: dimension.name.clone(),
                    hierarchy: hierarchy.display_name(&dimension.name),
                })
            }
            [hierarchy, level] => {
                let hierarchy = named_hierarchy(hierarchy)?;
                level_element(dimension, hierarchy, level_position(hierarchy, level)?)
            }
            _ => None,
        }
    }

    /// Level names of a hierarchy from the top, including the all level.
    fn level_names(&self, dimension_name: &str, hierarchy_name: &str) -> Vec<String> {
        if dimension_name == "Measures" {
            return vec![MEASURES_LEVEL.to_owned()];
        }
        self.connection
            .schema
            .resolve_dimension(self.cube, dimension_name)
            .and_then(|(dimension, _)| {
                dimension
                    .hierarchies
                    .iter()
                    .find(|hierarchy| hierarchy.display_name(&dimension.name) == hierarchy_name)
                    .or_else(|| dimension.hierarchies.first())
            })
            .map(|hierarchy| {
                let all = hierarchy.has_all.then(|| ALL_LEVEL.to_owned());
                let levels = hierarchy.levels.iter().map(|level| level.name.clone());
                all.into_iter().chain(levels).collect()
            })
            .unwrap_or_default()
    }

    /// Values of an expression, or of the current cell, for every tuple; nulls are left out.
    #[async_recursion]
    async fn set_values(
        &self,
        set: Vec<Vec<EvalMember>>,
        expression: Option<&Expr>,
        context: &[EvalMember],
        depth: usize,
    ) -> Result<Vec<ScalarValue>> {
        let mut values = Vec::new();
        for member_tuple in set {
            let scoped = merge_context(context, &member_tuple);
            let value = match expression {
                Some(expression) => self.eval_scalar(expression, &scoped, depth + 1).await?,
                None => self.load_cell(0, &scoped, depth + 1).await?.value,
            };
            if !value.is_null() {
                values.push(numeric_value(value)?);
            }
        }
        Ok(values)
    }

    /// Evaluates `Aggregate(set[, expression])`.
    ///
    /// Like Java `AggregateFunDef`, it computes the measure over the facts of all tuples at once.
    /// That is the only way to roll up a distinct count, and overlapping members count once.
    #[async_recursion]
    async fn aggregate(
        &self,
        set: &Expr,
        expression: Option<&Expr>,
        context: &[EvalMember],
        depth: usize,
    ) -> Result<ScalarValue> {
        let mut set = self.eval_set(set, context).await?;
        set.retain(|tuple| tuple.iter().all(|member| !member.is_null));
        if set.is_empty() {
            return Ok(ScalarValue::Null);
        }
        let mut scoped = context.to_vec();
        if let Some(expression) = expression {
            let measure = match expression {
                Expr::Identifier(_) => Some(self.contextual_member(expression, context).await?),
                _ => None,
            };
            match measure.filter(|member| member.measure.is_some()) {
                Some(measure) => scoped = merge_context(&scoped, &[measure]),
                // Java sums any expression other than a stored measure.
                None => {
                    let values = self
                        .set_values(set, Some(expression), context, depth)
                        .await?;
                    return aggregate_values("SUM", &values);
                }
            }
        }
        if scoped
            .iter()
            .any(|member| member.dimension == "Measures" && member.measure.is_none())
        {
            return Err(Error::Unsupported(
                "Aggregate over a calculated measure: it has no aggregator".into(),
            ));
        }
        if set
            .iter()
            .flatten()
            .any(|member| member.calculation.is_some() || member.dimension == "Measures")
        {
            return Err(Error::Unsupported(
                "Aggregate over a set with calculated members or measures".into(),
            ));
        }
        scoped.retain(|current| {
            !set.iter()
                .flatten()
                .any(|member| member.dimension == current.dimension)
        });
        scoped.push(EvalMember::union(set));
        Ok(self.load_cell(0, &scoped, depth + 1).await?.value)
    }

    #[async_recursion]
    async fn eval_scalar(
        &self,
        expression: &Expr,
        tuple: &[EvalMember],
        depth: usize,
    ) -> Result<ScalarValue> {
        if depth > 64 {
            return Err(Error::Validation(
                "calculated member recursion limit exceeded".into(),
            ));
        }
        match expression {
            Expr::Literal(value) => Ok(value.clone()),
            Expr::Tuple(expressions) => {
                if expressions.len() == 1 {
                    return self.eval_scalar(&expressions[0], tuple, depth + 1).await;
                }
                let mut scoped = tuple.to_vec();
                for expression in expressions {
                    let member = self.contextual_member(expression, tuple).await?;
                    scoped.retain(|current| current.dimension != member.dimension);
                    scoped.push(member);
                }
                Ok(self.load_cell(0, &scoped, depth + 1).await?.value)
            }
            Expr::Property { expression, name }
                if ["NAME", "CAPTION", "UNIQUENAME", "ORDINAL"]
                    .iter()
                    .any(|property| name.eq_ignore_ascii_case(property)) =>
            {
                if let Some(element) = self.metadata_element(expression, tuple).await? {
                    return element.property(name).ok_or_else(|| {
                        Error::Unsupported(format!("property {name} of {expression}"))
                    });
                }
                let member = self.contextual_member(expression, tuple).await?;
                Ok(
                    if name.eq_ignore_ascii_case("Name") || name.eq_ignore_ascii_case("Caption") {
                        ScalarValue::String(member.public.caption)
                    } else if name.eq_ignore_ascii_case("UniqueName") {
                        ScalarValue::String(member.public.unique_name)
                    } else {
                        ScalarValue::Integer(
                            member.level_index.map(|index| index + 1).unwrap_or(0) as i64
                        )
                    },
                )
            }
            Expr::Identifier(_) | Expr::Property { .. } => {
                let member_expression = match expression {
                    Expr::Property { expression, name } if name.eq_ignore_ascii_case("Value") => {
                        expression.as_ref()
                    }
                    _ => expression,
                };
                let member = self.contextual_member(member_expression, tuple).await?;
                let mut scoped = tuple.to_vec();
                scoped.retain(|current| current.dimension != member.dimension);
                scoped.push(member);
                Ok(self.load_cell(0, &scoped, depth + 1).await?.value)
            }
            Expr::Unary {
                operator,
                expression,
            } => {
                let value = self.eval_scalar(expression, tuple, depth + 1).await?;
                match operator {
                    UnaryOperator::Plus => Ok(value),
                    UnaryOperator::Minus => negate(value),
                    UnaryOperator::Not => Ok(match boolean_value(&value)? {
                        Some(value) => ScalarValue::Boolean(!value),
                        None => ScalarValue::Null,
                    }),
                    UnaryOperator::IsNull | UnaryOperator::IsEmpty => {
                        Ok(ScalarValue::Boolean(value.is_null()))
                    }
                    UnaryOperator::Existing => Ok(value),
                }
            }
            Expr::Binary {
                left,
                operator,
                right,
            } => {
                if *operator == BinaryOperator::Is {
                    if let Some(same) = self.same_object(left, right, tuple).await? {
                        return Ok(ScalarValue::Boolean(same));
                    }
                }
                let left = self.eval_scalar(left, tuple, depth + 1).await?;
                let right = self.eval_scalar(right, tuple, depth + 1).await?;
                eval_binary(left, *operator, right)
            }
            Expr::Case {
                operand,
                branches,
                else_expression,
            } => {
                let operand = match operand {
                    Some(expression) => Some(self.eval_scalar(expression, tuple, depth + 1).await?),
                    None => None,
                };
                for (when, then) in branches {
                    let condition = self.eval_scalar(when, tuple, depth + 1).await?;
                    let matches = if let Some(operand) = &operand {
                        scalar_equal(operand, &condition)
                    } else {
                        boolean_value(&condition)?.unwrap_or(false)
                    };
                    if matches {
                        return self.eval_scalar(then, tuple, depth + 1).await;
                    }
                }
                match else_expression {
                    Some(expression) => self.eval_scalar(expression, tuple, depth + 1).await,
                    None => Ok(ScalarValue::Null),
                }
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("Correlation") && args.len() == 3 =>
            {
                let set = self.eval_set(&args[0], tuple).await?;
                let mut pairs = Vec::new();
                for member_tuple in set {
                    let scoped = merge_context(tuple, &member_tuple);
                    let y = self.eval_scalar(&args[1], &scoped, depth + 1).await?;
                    let x = self.eval_scalar(&args[2], &scoped, depth + 1).await?;
                    if let (Some(y), Some(x)) = (y.as_f64(), x.as_f64()) {
                        pairs.push((x, y));
                    }
                }
                if pairs.is_empty() {
                    return Ok(ScalarValue::Null);
                }
                let count = pairs.len() as f64;
                let mean_x = pairs.iter().map(|(x, _)| x).sum::<f64>() / count;
                let mean_y = pairs.iter().map(|(_, y)| y).sum::<f64>() / count;
                let mut covariance = 0.0;
                let mut variance_x = 0.0;
                let mut variance_y = 0.0;
                for (x, y) in pairs {
                    let x = x - mean_x;
                    let y = y - mean_y;
                    covariance += x * y;
                    variance_x += x * x;
                    variance_y += y * y;
                }
                let denominator = (variance_x * variance_y).sqrt();
                if denominator == 0.0 {
                    return Ok(ScalarValue::Null);
                }
                let correlation = Decimal::from_f64_retain(covariance / denominator)
                    .ok_or_else(|| Error::Validation("correlation is not finite".into()))?;
                Ok(ScalarValue::Number(correlation))
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("AGGREGATE") && (1..=2).contains(&args.len()) =>
            {
                self.aggregate(&args[0], args.get(1), tuple, depth).await
            }
            Expr::Function { name, args }
                if [
                    "SUM",
                    "AVG",
                    "COUNT",
                    "MIN",
                    "MAX",
                    "MEDIAN",
                    "VARIANCE",
                    "VARIANCEP",
                    "STDDEV",
                    "STDDEVP",
                ]
                .iter()
                .any(|function| name.eq_ignore_ascii_case(function))
                    && !args.is_empty() =>
            {
                let set = self.eval_set(&args[0], tuple).await?;
                let is_count = name.eq_ignore_ascii_case("Count");
                let exclude_empty = is_count
                    && args
                        .get(1)
                        .map(expression_flag)
                        .transpose()?
                        .is_some_and(|flag| flag == "EXCLUDEEMPTY");
                if is_count && !exclude_empty {
                    return Ok(ScalarValue::Integer(set.len() as i64));
                }
                let value_expression = args.get(1).filter(|_| !is_count);
                let values = self.set_values(set, value_expression, tuple, depth).await?;
                if is_count {
                    return Ok(ScalarValue::Integer(values.len() as i64));
                }
                aggregate_values(name, &values)
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("IIF") && args.len() == 3 =>
            {
                let condition = self.eval_scalar(&args[0], tuple, depth + 1).await?;
                if boolean_value(&condition)?.unwrap_or(false) {
                    self.eval_scalar(&args[1], tuple, depth + 1).await
                } else {
                    self.eval_scalar(&args[2], tuple, depth + 1).await
                }
            }
            Expr::Function { name, args } if name.eq_ignore_ascii_case("COALESCEEMPTY") => {
                for argument in args {
                    let value = self.eval_scalar(argument, tuple, depth + 1).await?;
                    if !value.is_null() {
                        return Ok(value);
                    }
                }
                Ok(ScalarValue::Null)
            }
            Expr::Function { name, args }
                if name.eq_ignore_ascii_case("ISEMPTY") && args.len() == 1 =>
            {
                Ok(ScalarValue::Boolean(
                    self.eval_scalar(&args[0], tuple, depth + 1)
                        .await?
                        .is_null(),
                ))
            }
            _ => Err(Error::Unsupported(format!(
                "scalar expression {expression}"
            ))),
        }
    }

    async fn text_rows(&self, sql: &str) -> Result<Vec<Vec<Option<String>>>> {
        tokio::select! {
            result = self.connection.database.text_rows(sql) => result,
            () = self.cancellation.cancelled() => Err(Error::Canceled),
        }
    }

    fn check_cancellation(&self) -> Result<()> {
        if self.cancellation.is_cancelled() {
            Err(Error::Canceled)
        } else {
            Ok(())
        }
    }
}

fn make_cell(ordinal: usize, value: ScalarValue, format: Option<&str>) -> Cell {
    let formatted_value = format_value(&value, format);
    let mut properties = BTreeMap::new();
    properties.insert("VALUE".into(), value.clone());
    properties.insert(
        "FORMATTED_VALUE".into(),
        ScalarValue::String(formatted_value.clone()),
    );
    Cell {
        ordinal,
        value,
        formatted_value,
        properties,
    }
}

fn decimal_value(value: &ScalarValue) -> Result<Option<Decimal>> {
    match value {
        ScalarValue::Null => Ok(None),
        ScalarValue::Boolean(value) => Ok(Some(Decimal::from(u8::from(*value)))),
        ScalarValue::Integer(value) => Ok(Some(Decimal::from(*value))),
        ScalarValue::Number(value) => Ok(Some(*value)),
        ScalarValue::NonFinite(value) => {
            Err(Error::Validation(format!("{value} is not a finite number")))
        }
        ScalarValue::String(value) => Decimal::from_str(value)
            .map(Some)
            .map_err(|_| Error::Validation(format!("'{value}' is not numeric"))),
    }
}

fn boolean_value(value: &ScalarValue) -> Result<Option<bool>> {
    match value {
        ScalarValue::Null => Ok(None),
        ScalarValue::Boolean(value) => Ok(Some(*value)),
        ScalarValue::Integer(value) => Ok(Some(*value != 0)),
        ScalarValue::Number(value) => Ok(Some(!value.is_zero())),
        ScalarValue::NonFinite(_) => Ok(Some(true)),
        ScalarValue::String(value) if value.eq_ignore_ascii_case("true") => Ok(Some(true)),
        ScalarValue::String(value) if value.eq_ignore_ascii_case("false") => Ok(Some(false)),
        ScalarValue::String(value) => Err(Error::Validation(format!("'{value}' is not boolean"))),
    }
}

fn eval_binary(
    left: ScalarValue,
    operator: BinaryOperator,
    right: ScalarValue,
) -> Result<ScalarValue> {
    if matches!(
        operator,
        BinaryOperator::And | BinaryOperator::Or | BinaryOperator::Xor
    ) {
        let left = boolean_value(&left)?;
        let right = boolean_value(&right)?;
        return Ok(match operator {
            BinaryOperator::And => match (left, right) {
                (Some(false), _) | (_, Some(false)) => ScalarValue::Boolean(false),
                (Some(true), Some(true)) => ScalarValue::Boolean(true),
                _ => ScalarValue::Null,
            },
            BinaryOperator::Or => match (left, right) {
                (Some(true), _) | (_, Some(true)) => ScalarValue::Boolean(true),
                (Some(false), Some(false)) => ScalarValue::Boolean(false),
                _ => ScalarValue::Null,
            },
            BinaryOperator::Xor => match (left, right) {
                (Some(left), Some(right)) => ScalarValue::Boolean(left ^ right),
                _ => ScalarValue::Null,
            },
            _ => unreachable!(),
        });
    }
    if matches!(
        operator,
        BinaryOperator::Equal | BinaryOperator::NotEqual | BinaryOperator::Is
    ) {
        if left.is_null() || right.is_null() {
            return Ok(ScalarValue::Null);
        }
        let equal = scalar_equal(&left, &right);
        return Ok(ScalarValue::Boolean(
            if operator == BinaryOperator::NotEqual {
                !equal
            } else {
                equal
            },
        ));
    }
    if matches!(
        operator,
        BinaryOperator::Less
            | BinaryOperator::LessEqual
            | BinaryOperator::Greater
            | BinaryOperator::GreaterEqual
    ) {
        let (left, right) = (numeric_value(left)?, numeric_value(right)?);
        if left.is_null() || right.is_null() {
            return Ok(ScalarValue::Null);
        }
        let ordering = if is_nan(&left) || is_nan(&right) {
            None
        } else {
            Some(compare_scalar(&left, &right))
        };
        return Ok(ScalarValue::Boolean(ordering.is_some_and(
            |ordering| match operator {
                BinaryOperator::Less => ordering.is_lt(),
                BinaryOperator::LessEqual => ordering.is_le(),
                BinaryOperator::Greater => ordering.is_gt(),
                BinaryOperator::GreaterEqual => ordering.is_ge(),
                _ => unreachable!(),
            },
        )));
    }
    eval_arithmetic(numeric_value(left)?, operator, numeric_value(right)?)
}

fn eval_arithmetic(
    left: ScalarValue,
    operator: BinaryOperator,
    right: ScalarValue,
) -> Result<ScalarValue> {
    if left.is_null() || right.is_null() {
        return Ok(match operator {
            // Mondrian treats a null operand of + and - as zero unless both are null.
            BinaryOperator::Add if left.is_null() => right,
            BinaryOperator::Subtract if left.is_null() => return negate(right),
            BinaryOperator::Add | BinaryOperator::Subtract => left,
            // Java returns positive infinity for a null denominator whatever the sign.
            BinaryOperator::Divide if !left.is_null() => {
                ScalarValue::NonFinite(NonFinite::Infinity)
            }
            _ => ScalarValue::Null,
        });
    }
    if let (ScalarValue::Number(left), ScalarValue::Number(right)) = (&left, &right) {
        let value = match operator {
            BinaryOperator::Add => left.checked_add(*right),
            BinaryOperator::Subtract => left.checked_sub(*right),
            BinaryOperator::Multiply => left.checked_mul(*right),
            BinaryOperator::Divide if right.is_zero() => {
                let value = match left.cmp(&Decimal::ZERO) {
                    std::cmp::Ordering::Less => NonFinite::NegativeInfinity,
                    std::cmp::Ordering::Equal => NonFinite::NaN,
                    std::cmp::Ordering::Greater => NonFinite::Infinity,
                };
                return Ok(ScalarValue::NonFinite(value));
            }
            BinaryOperator::Divide => left.checked_div(*right),
            _ => return Err(unsupported_operator(operator)),
        };
        return value
            .map(ScalarValue::Number)
            .ok_or_else(|| Error::Validation("numeric overflow".into()));
    }
    let (Some(left), Some(right)) = (left.as_f64(), right.as_f64()) else {
        return Ok(ScalarValue::Null);
    };
    from_f64(match operator {
        BinaryOperator::Add => left + right,
        BinaryOperator::Subtract => left - right,
        BinaryOperator::Multiply => left * right,
        BinaryOperator::Divide => left / right,
        _ => return Err(unsupported_operator(operator)),
    })
}

fn unsupported_operator(operator: BinaryOperator) -> Error {
    Error::Unsupported(format!("scalar operator {}", operator.text()))
}

/// Reduces a value to null, a decimal or a non-finite number.
fn numeric_value(value: ScalarValue) -> Result<ScalarValue> {
    if matches!(value, ScalarValue::NonFinite(_)) {
        return Ok(value);
    }
    Ok(decimal_value(&value)?.map_or(ScalarValue::Null, ScalarValue::Number))
}

fn from_f64(value: f64) -> Result<ScalarValue> {
    if let Some(value) = NonFinite::from_f64(value) {
        return Ok(ScalarValue::NonFinite(value));
    }
    Decimal::from_f64_retain(value)
        .map(ScalarValue::Number)
        .ok_or_else(|| Error::Validation("numeric overflow".into()))
}

fn negate(value: ScalarValue) -> Result<ScalarValue> {
    match numeric_value(value)? {
        ScalarValue::Number(value) => Ok(ScalarValue::Number(-value)),
        ScalarValue::NonFinite(value) => from_f64(-value.as_f64()),
        value => Ok(value),
    }
}

fn is_nan(value: &ScalarValue) -> bool {
    matches!(value, ScalarValue::NonFinite(NonFinite::NaN))
}

fn sum_values(mut values: impl Iterator<Item = Result<ScalarValue>>) -> Result<ScalarValue> {
    values.try_fold(ScalarValue::Number(Decimal::ZERO), |sum, value| {
        eval_arithmetic(sum, BinaryOperator::Add, value?)
    })
}

/// Computes a numeric set function over values that are neither null nor text.
fn aggregate_values(function: &str, values: &[ScalarValue]) -> Result<ScalarValue> {
    let is = |expected: &str| function.eq_ignore_ascii_case(expected);
    if values.is_empty() {
        return Ok(ScalarValue::Null);
    }
    if is("MIN") {
        let minimum = values
            .iter()
            .min_by(|left, right| compare_scalar(left, right));
        return Ok(minimum.cloned().unwrap_or(ScalarValue::Null));
    }
    if is("MAX") {
        let maximum = values
            .iter()
            .max_by(|left, right| compare_scalar(left, right));
        return Ok(maximum.cloned().unwrap_or(ScalarValue::Null));
    }
    let count = ScalarValue::Number(Decimal::from(values.len()));
    if is("MEDIAN") {
        let mut sorted = values.to_vec();
        sorted.sort_by(compare_scalar);
        let middle = sorted.len() / 2;
        if sorted.len() % 2 == 1 {
            return Ok(sorted.swap_remove(middle));
        }
        let sum = eval_arithmetic(
            sorted[middle - 1].clone(),
            BinaryOperator::Add,
            sorted[middle].clone(),
        )?;
        let two = ScalarValue::Number(Decimal::TWO);
        return eval_arithmetic(sum, BinaryOperator::Divide, two);
    }
    let total = sum_values(values.iter().cloned().map(Ok))?;
    if is("SUM") {
        return Ok(total);
    }
    let mean = eval_arithmetic(total, BinaryOperator::Divide, count)?;
    if is("AVG") {
        return Ok(mean);
    }
    let population = is("VARIANCEP") || is("STDDEVP");
    let divisor = if population {
        values.len()
    } else {
        values.len() - 1
    };
    if divisor == 0 {
        return Ok(ScalarValue::Null);
    }
    let squares = sum_values(values.iter().map(|value| {
        let difference = eval_arithmetic(value.clone(), BinaryOperator::Subtract, mean.clone())?;
        eval_arithmetic(difference.clone(), BinaryOperator::Multiply, difference)
    }))?;
    let divisor = ScalarValue::Number(Decimal::from(divisor));
    let variance = eval_arithmetic(squares, BinaryOperator::Divide, divisor)?;
    if is("STDDEV") || is("STDDEVP") {
        return from_f64(variance.as_f64().unwrap_or(f64::NAN).sqrt());
    }
    Ok(variance)
}

/// Compares values; an integer equals a decimal of the same magnitude.
fn scalar_equal(left: &ScalarValue, right: &ScalarValue) -> bool {
    match (left, right) {
        (ScalarValue::Integer(integer), ScalarValue::Number(number))
        | (ScalarValue::Number(number), ScalarValue::Integer(integer)) => {
            Decimal::from(*integer) == *number
        }
        (ScalarValue::NonFinite(NonFinite::NaN), _) => false,
        _ => left == right,
    }
}

/// Identifies the hierarchy of a member; names of hierarchies are case-insensitive.
fn hierarchy_key(member: &EvalMember) -> (String, String) {
    (
        member.dimension.to_lowercase(),
        member.hierarchy.to_lowercase(),
    )
}

/// The hierarchy of a member as error messages name it.
fn hierarchy_label(member: &EvalMember) -> String {
    if member.hierarchy == member.dimension {
        format!("[{}]", escape(&member.dimension))
    } else {
        format!(
            "[{}].[{}]",
            escape(&member.dimension),
            escape(&member.hierarchy)
        )
    }
}

/// A tuple holds at most one member of a hierarchy.
fn check_tuple(tuple: &[EvalMember]) -> Result<()> {
    let mut seen = HashSet::new();
    for member in tuple.iter().filter(|member| member.union.is_none()) {
        if !seen.insert(hierarchy_key(member)) {
            return Err(Error::Validation(format!(
                "Tuple contains more than one member of hierarchy '{}'.",
                hierarchy_label(member)
            )));
        }
    }
    Ok(())
}

/// Pairs every tuple of `left` with every tuple of `right`.
fn cross_join(
    left: Vec<Vec<EvalMember>>,
    right: &[Vec<EvalMember>],
) -> Result<Vec<Vec<EvalMember>>> {
    // The tuples of a set share their hierarchies, so the first pair speaks for all.
    if let (Some(first), Some(second)) = (left.first(), right.first()) {
        let mut tuple = first.clone();
        tuple.extend(second.iter().cloned());
        check_tuple(&tuple)?;
    }
    let mut result = Vec::with_capacity(left.len() * right.len());
    for left_tuple in left {
        for right_tuple in right {
            let mut tuple = left_tuple.clone();
            tuple.extend(right_tuple.iter().cloned());
            result.push(tuple);
        }
    }
    Ok(result)
}

fn merge_context(context: &[EvalMember], replacement: &[EvalMember]) -> Vec<EvalMember> {
    let mut result = context.to_vec();
    for member in replacement {
        result.retain(|current| current.dimension != member.dimension);
        result.push(member.clone());
    }
    result
}

fn expression_flag(expression: &Expr) -> Result<String> {
    match expression {
        Expr::Identifier(identifier) => identifier
            .last()
            .map(|value| value.to_ascii_uppercase())
            .ok_or_else(|| Error::Validation("empty flag".into())),
        Expr::Literal(ScalarValue::String(value)) => Ok(value.to_ascii_uppercase()),
        _ => Err(Error::Validation(
            "expected ASC/DESC/BASC/BDESC or function flag".into(),
        )),
    }
}

fn tuple_key(tuple: &[EvalMember]) -> String {
    tuple
        .iter()
        .map(|member| member.public.unique_name.as_str())
        .collect::<Vec<_>>()
        .join("\0")
}

/// Orders values like Java `FunUtil.compareValues`: null is less than any other value, and NaN is
/// greater than any number but positive infinity.
fn compare_scalar(left: &ScalarValue, right: &ScalarValue) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let rank = |value: &ScalarValue| match value {
        ScalarValue::Null => 0,
        ScalarValue::NonFinite(NonFinite::NegativeInfinity) => 1,
        ScalarValue::NonFinite(NonFinite::NaN) => 3,
        ScalarValue::NonFinite(NonFinite::Infinity) => 4,
        _ => 2,
    };
    match rank(left).cmp(&rank(right)) {
        Ordering::Equal if rank(left) == 2 => match (decimal_value(left), decimal_value(right)) {
            (Ok(Some(left)), Ok(Some(right))) => left.cmp(&right),
            _ => left.to_string().cmp(&right.to_string()),
        },
        ordering => ordering,
    }
}

fn identifier_eq(left: &Identifier, right: &Identifier) -> bool {
    left.segments.len() == right.segments.len()
        && left
            .segments
            .iter()
            .zip(&right.segments)
            .all(|(left, right)| left.name.eq_ignore_ascii_case(&right.name))
}

fn is_set_expression(expression: &Expr) -> bool {
    match expression {
        Expr::Set(_) => true,
        Expr::Binary {
            operator: BinaryOperator::Range | BinaryOperator::Multiply,
            ..
        } => true,
        Expr::Property { name, .. } => ["MEMBERS", "ALLMEMBERS", "CHILDREN"]
            .iter()
            .any(|property| name.eq_ignore_ascii_case(property)),
        Expr::Method { name, .. } => name.eq_ignore_ascii_case("Children"),
        Expr::Function { name, .. } => [
            "CROSSJOIN",
            "HIERARCHIZE",
            "HEAD",
            "TAIL",
            "FILTER",
            "ORDER",
            "UNION",
            "INTERSECT",
            "EXCEPT",
            "DISTINCT",
            "SUBSET",
            "TOPCOUNT",
            "BOTTOMCOUNT",
            "TOPSUM",
            "BOTTOMSUM",
            "TOPPERCENT",
            "BOTTOMPERCENT",
            "GENERATE",
            "DESCENDANTS",
            "DRILLDOWNLEVEL",
            "PERIODSTODATE",
            "YTD",
            "QTD",
            "MTD",
        ]
        .iter()
        .any(|function| name.eq_ignore_ascii_case(function)),
        _ => false,
    }
}

/// Whether the expression is plainly a member, a tuple or a value, and so no set.
fn is_not_set(expression: &Expr) -> bool {
    match expression {
        Expr::Literal(_) | Expr::Unary { .. } | Expr::Identifier(_) => true,
        Expr::Tuple(items) => items.len() != 1 || is_not_set(&items[0]),
        Expr::Property { name, .. } => [
            "CURRENTMEMBER",
            "DEFAULTMEMBER",
            "PARENT",
            "PREVMEMBER",
            "NEXTMEMBER",
            "FIRSTCHILD",
            "LASTCHILD",
            "FIRSTSIBLING",
            "LASTSIBLING",
        ]
        .iter()
        .any(|property| name.eq_ignore_ascii_case(property)),
        _ => false,
    }
}

fn is_numeric_literal(expression: &Expr) -> bool {
    match expression {
        Expr::Literal(ScalarValue::Integer(_) | ScalarValue::Number(_)) => true,
        Expr::Unary {
            operator: UnaryOperator::Minus,
            expression,
        } => is_numeric_literal(expression),
        _ => false,
    }
}

fn scalar_isize(expression: &Expr) -> Result<isize> {
    match expression {
        Expr::Literal(ScalarValue::Integer(value)) => Ok(*value as isize),
        Expr::Literal(ScalarValue::Number(value)) => value
            .to_string()
            .parse()
            .map_err(|_| Error::Validation("expected integer".into())),
        Expr::Unary {
            operator: UnaryOperator::Minus,
            expression,
        } => Ok(-scalar_isize(expression)?),
        _ => Err(Error::Validation("expected integer".into())),
    }
}

fn scalar_usize(expression: &Expr) -> Result<usize> {
    match expression {
        Expr::Literal(ScalarValue::Integer(value)) if *value >= 0 => Ok(*value as usize),
        Expr::Literal(ScalarValue::Number(value)) => value
            .to_string()
            .parse()
            .map_err(|_| Error::Validation("expected non-negative integer".into())),
        _ => Err(Error::Validation("expected non-negative integer".into())),
    }
}

fn public_position(members: Vec<EvalMember>) -> Position {
    Position {
        members: members.into_iter().map(|member| member.public).collect(),
    }
}

fn coordinates(mut ordinal: usize, lengths: &[usize]) -> Vec<usize> {
    let mut coordinates = vec![0; lengths.len()];
    for index in 0..lengths.len() {
        if lengths[index] > 0 {
            coordinates[index] = ordinal % lengths[index];
            ordinal /= lengths[index];
        }
    }
    coordinates
}

fn ordinal(coordinates: &[usize], lengths: &[usize]) -> usize {
    coordinates
        .iter()
        .zip(lengths)
        .rev()
        .fold(0usize, |ordinal, (coordinate, length)| {
            ordinal * length + coordinate
        })
}

fn prune_nonempty(
    axes: Vec<(bool, Vec<Vec<EvalMember>>)>,
    cells: Vec<Cell>,
    nonempty: &[bool],
) -> Result<(EvaluatedAxes, Vec<Cell>)> {
    if !nonempty.iter().any(|value| *value) {
        return Ok((axes, cells));
    }
    let lengths = axes.iter().map(|axis| axis.1.len()).collect::<Vec<_>>();
    let mut keep = lengths
        .iter()
        .map(|length| vec![true; *length])
        .collect::<Vec<_>>();
    for (axis, _) in nonempty
        .iter()
        .enumerate()
        .filter(|(_, nonempty)| **nonempty)
    {
        keep[axis].fill(false);
    }
    for cell in &cells {
        if cell.value.is_null() {
            continue;
        }
        let coordinates = coordinates(cell.ordinal, &lengths);
        for axis in 0..axes.len() {
            if nonempty[axis] {
                keep[axis][coordinates[axis]] = true;
            }
        }
    }
    let mappings = keep
        .iter()
        .map(|positions| {
            positions
                .iter()
                .enumerate()
                .filter(|(_, keep)| **keep)
                .map(|(index, _)| index)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let new_axes = axes
        .into_iter()
        .enumerate()
        .map(|(index, (nonempty, positions))| {
            let positions: Vec<_> = mappings[index]
                .iter()
                .map(|old| positions[*old].clone())
                .collect();
            (nonempty, positions)
        })
        .collect::<Vec<_>>();
    let new_lengths = new_axes.iter().map(|axis| axis.1.len()).collect::<Vec<_>>();
    let count = new_lengths.iter().product();
    let mut new_cells = Vec::with_capacity(count);
    for new_ordinal in 0..count {
        let new_coordinates = coordinates(new_ordinal, &new_lengths);
        let old_coordinates = new_coordinates
            .iter()
            .enumerate()
            .map(|(axis, coordinate)| mappings[axis][*coordinate])
            .collect::<Vec<_>>();
        let old_ordinal = ordinal(&old_coordinates, &lengths);
        let mut cell = cells[old_ordinal].clone();
        cell.ordinal = new_ordinal;
        new_cells.push(cell);
    }
    Ok((new_axes, new_cells))
}

#[cfg(test)]
mod semantics_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn coordinates_are_axis_zero_major() {
        assert_eq!(coordinates(5, &[2, 3]), vec![1, 2]);
        assert_eq!(ordinal(&[1, 2], &[2, 3]), 5);
        assert_eq!(coordinates(1, &[6, 2]), vec![1, 0]);
        assert_eq!(coordinates(6, &[6, 2]), vec![0, 1]);
    }

    #[test]
    fn parses_all_legacy_query_fixtures() {
        let fixtures = mondrian_test_support::load_query_fixtures().unwrap();
        let errors = fixtures
            .iter()
            .filter_map(|fixture| {
                mondrian_mdx::parse_query(&fixture.mdx_query)
                    .err()
                    .map(|error| format!("{}: {error}", fixture.path.as_ref().unwrap().display()))
            })
            .collect::<Vec<_>>();
        assert!(
            errors.is_empty(),
            "{} fixtures failed:\n{}",
            errors.len(),
            errors.join("\n")
        );
    }

    #[tokio::test]
    #[ignore = "requires a loaded FoodMart MySQL database in MONDRIAN_TEST_MYSQL_URL"]
    async fn executes_real_foodmart_query() {
        let url = std::env::var("MONDRIAN_TEST_MYSQL_URL").expect("MONDRIAN_TEST_MYSQL_URL");
        let catalog = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/FoodMart.xml");
        let connection = Connection::connect(ConnectionConfig::new(url.clone(), catalog.clone()))
            .await
            .unwrap();
        let result = connection
            .execute("SELECT {[Measures].[Unit Sales]} ON COLUMNS, [Time].[1997].Children ON ROWS FROM [Sales]")
            .await
            .unwrap();
        assert_eq!(result.axes[0].positions.len(), 1);
        assert_eq!(result.axes[1].positions.len(), 4);
        assert_eq!(result.cells.len(), 4);
        assert!(result.cells.iter().all(|cell| !cell.value.is_null()));

        let profit = connection
            .execute("SELECT {[Measures].[Profit]} ON COLUMNS, [Time].[1997].Children ON ROWS FROM [Sales]")
            .await
            .unwrap();
        assert!(profit.cells.iter().all(|cell| !cell.value.is_null()));
        let custom = connection
            .execute("WITH MEMBER [Measures].[Double Units] AS [Measures].[Unit Sales] * 2 SELECT {[Measures].[Double Units]} ON COLUMNS, [Time].[1997].Children ON ROWS FROM [Sales]")
            .await
            .unwrap();
        let first_units = decimal_value(&result.cells[0].value).unwrap().unwrap();
        assert_eq!(
            decimal_value(&custom.cells[0].value).unwrap().unwrap(),
            first_units * Decimal::from(2)
        );

        let previous = connection
            .execute("WITH MEMBER [Measures].[Prev Units] AS ([Measures].[Unit Sales], [Time].CurrentMember.PrevMember) SELECT {[Measures].[Prev Units]} ON COLUMNS, [Time].[1997].Children ON ROWS FROM [Sales]")
            .await
            .unwrap();
        assert!(previous.cells[0].value.is_null());
        assert_eq!(previous.cells[1].value, result.cells[0].value);

        let top = connection
            .execute("SELECT {[Measures].[Unit Sales]} ON COLUMNS, TopCount([Time].[1997].Children, 2, [Measures].[Unit Sales]) ON ROWS FROM [Sales]")
            .await
            .unwrap();
        assert_eq!(top.axes[1].positions.len(), 2);
        let ytd = connection
            .execute("SELECT {[Measures].[Unit Sales]} ON COLUMNS, YTD([Time].[1997].[Q4]) ON ROWS FROM [Sales]")
            .await
            .unwrap();
        assert_eq!(ytd.axes[1].positions.len(), 4);

        let repeated = connection
            .execute("SELECT {[Measures].[Unit Sales]} ON COLUMNS, [Time].[1997].Children ON ROWS FROM [Sales]")
            .await
            .unwrap();
        assert_eq!(repeated, result);
        let members = connection
            .members("Sales", "Time", None, Some("Quarter"))
            .await
            .unwrap();
        assert!(members.len() >= 4);
        assert!(
            members
                .iter()
                .any(|member| member.unique_name == "[Time].[1997].[Q1]")
        );

        let statement = connection.statement();
        statement.cancel();
        assert!(matches!(
            statement
                .execute("SELECT {[Measures].[Unit Sales]} ON COLUMNS FROM [Sales]")
                .await,
            Err(Error::Canceled)
        ));

        let no_hr = Connection::connect(
            ConnectionConfig::new(url.clone(), catalog.clone()).with_role("No HR Cube"),
        )
        .await
        .unwrap();
        assert!(
            !no_hr
                .visible_cubes()
                .unwrap()
                .iter()
                .any(|cube| cube == "HR")
        );
        assert!(
            no_hr
                .execute("SELECT {[Measures].[Unit Sales]} ON COLUMNS FROM [HR]")
                .await
                .is_err()
        );
        let california = Connection::connect(
            ConnectionConfig::new(url, catalog).with_role("California manager"),
        )
        .await
        .unwrap();
        assert!(matches!(
            california
                .execute("SELECT {[Measures].[Unit Sales]} ON COLUMNS FROM [Sales]")
                .await,
            Err(Error::Unsupported(_))
        ));
    }
}
