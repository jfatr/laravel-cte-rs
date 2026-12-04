//! One common table expression: its name, query, columns and options.

use std::fmt;
use std::sync::Arc;

use laravel::db::{AnyConnection, Builder, Driver, Value, sqlx::AssertSqlSafe};

use crate::query::{CteQuery, compile_builder};
use crate::sql::{Fragment, quote};

type Compile = dyn Fn(&AnyConnection) -> laravel::Result<Fragment> + Send + Sync;

/// The query of a common table expression: a query builder, raw SQL, or the two halves of a
/// recursive union.
///
/// It converts from a [`db::Builder`](Builder) (any model), a [`CteQuery`] (which nests its own
/// expressions), and raw SQL as a `&str` or `String`.
/// A builder compiles for the statement's connection; one that names another connection fails. PHP's closure form is a builder here:
/// build the query and pass it.
///
/// ```no_run
/// use laravel::db::{self, col};
/// use laravel_cte_rs::Expression;
///
/// let from_builder: Expression = db::table("users").filter(col("active").eq(true)).into();
/// let from_sql: Expression = "select 1 union all select number + 1 from numbers where number < 10".into();
/// let with_values = Expression::raw("select ? as number", [5]);
/// let tree = Expression::union_all(
///     db::table("users").filter(col("parent_id").is_null()),
///     db::table("users").select(["users.*"]).join("tree", col("tree.id").eq(col("users.parent_id"))),
/// );
/// ```
#[derive(Clone)]
pub struct Expression(Arc<Compile>);

impl fmt::Debug for Expression {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Expression(..)")
    }
}

impl Expression {
    /// Raw SQL with the connection's placeholders (`?`, or `$1`, `$2`... on PostgreSQL, numbered
    /// from 1 within this SQL) and their values. Never build the SQL from user input.
    pub fn raw<V: Into<Value<'static>>>(
        sql: impl Into<String>,
        bindings: impl IntoIterator<Item = V>,
    ) -> Self {
        let sql = sql.into();
        let bindings: Vec<Value<'static>> = bindings.into_iter().map(Into::into).collect();
        Self(Arc::new(move |connection: &AnyConnection| {
            Fragment::compiled(connection.driver(), &sql, &bindings)
        }))
    }

    /// `anchor union all recursive`: the body of a recursive expression, where `recursive` reads
    /// the expression by its name.
    ///
    /// Use it instead of `db::union_all`, which parenthesizes each query (and on SQLite reads each
    /// one from a subquery), where the databases don't accept a recursive reference. Neither
    /// query may have its own ordering or limit, as in SQL.
    pub fn union_all(anchor: impl Into<Self>, recursive: impl Into<Self>) -> Self {
        Self::compound(anchor.into(), recursive.into(), " union all ")
    }

    /// `anchor union recursive`, which removes duplicate rows. See [`union_all`](Self::union_all).
    pub fn union(anchor: impl Into<Self>, recursive: impl Into<Self>) -> Self {
        Self::compound(anchor.into(), recursive.into(), " union ")
    }

    fn compound(anchor: Self, recursive: Self, operator: &'static str) -> Self {
        Self(Arc::new(move |connection: &AnyConnection| {
            let mut fragment = anchor.compile(connection)?;
            fragment
                .push_str(operator)
                .push(&recursive.compile(connection)?);
            Ok(fragment)
        }))
    }

    pub(crate) fn compile(&self, connection: &AnyConnection) -> laravel::Result<Fragment> {
        (self.0)(connection)
    }
}

impl<M: Send + Sync + 'static> From<Builder<M>> for Expression {
    fn from(query: Builder<M>) -> Self {
        let query = Arc::new(query);
        Self(Arc::new(move |connection: &AnyConnection| {
            compile_builder(connection, &query)
        }))
    }
}

impl<M: Send + Sync + 'static> From<CteQuery<M>> for Expression {
    fn from(query: CteQuery<M>) -> Self {
        let query = Arc::new(query);
        Self(Arc::new(move |connection: &AnyConnection| {
            query.compile_nested(connection)
        }))
    }
}

impl From<&str> for Expression {
    fn from(sql: &str) -> Self {
        Self::raw(sql, Vec::<Value<'static>>::new())
    }
}

impl From<String> for Expression {
    fn from(sql: String) -> Self {
        Self::raw(sql, Vec::<Value<'static>>::new())
    }
}

impl From<AssertSqlSafe<String>> for Expression {
    fn from(sql: AssertSqlSafe<String>) -> Self {
        Self::from(sql.0)
    }
}

/// Native cycle detection of a recursive expression, which
/// [`with_recursive_expression_and_cycle_detection`](crate::WithExpressions::with_recursive_expression_and_cycle_detection)
/// adds.
///
/// PostgreSQL compiles `cycle <columns> set <mark> using <path>`: the expression gains a
/// boolean `mark` column (default `is_cycle`) and an array `path` column (default `path`). MariaDB
/// compiles `cycle <columns> restrict` and ignores the mark and path. MySQL and SQLite have
/// no cycle detection, and the query fails before it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cycle {
    columns: Vec<String>,
    mark: String,
    path: String,
}

impl Cycle {
    /// Detect a cycle when a row repeats the values of `columns`.
    pub fn new<C: Into<String>>(columns: impl IntoIterator<Item = C>) -> Self {
        Self {
            columns: columns.into_iter().map(Into::into).collect(),
            mark: "is_cycle".to_owned(),
            path: "path".to_owned(),
        }
    }

    /// Name the column that shows whether the row closes a cycle (PostgreSQL).
    #[must_use]
    pub fn mark(mut self, column: impl Into<String>) -> Self {
        self.mark = column.into();
        self
    }

    /// Name the column that tracks the rows visited so far (PostgreSQL).
    #[must_use]
    pub fn path(mut self, column: impl Into<String>) -> Self {
        self.path = column.into();
        self
    }
}

/// The order PostgreSQL visits a recursive expression's rows in, as
/// `search depth|breadth first by <columns> set <column>`: the expression gains `column`, which
/// sorts its rows in that order. No other database has it, and the query fails before it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Search {
    breadth: bool,
    columns: Vec<String>,
    set: String,
}

impl Search {
    /// Visit each row's descendants before its siblings, by `columns`, and number the rows in
    /// that order in `set`.
    pub fn depth_first<C: Into<String>>(
        columns: impl IntoIterator<Item = C>,
        set: impl Into<String>,
    ) -> Self {
        Self {
            breadth: false,
            columns: columns.into_iter().map(Into::into).collect(),
            set: set.into(),
        }
    }

    /// Visit each level before the next one, by `columns`, and number the rows in that order in
    /// `set`.
    pub fn breadth_first<C: Into<String>>(
        columns: impl IntoIterator<Item = C>,
        set: impl Into<String>,
    ) -> Self {
        Self {
            breadth: true,
            ..Self::depth_first(columns, set)
        }
    }
}

/// One common table expression: `name [(columns)] as [not] [materialized] (query)`, with its
/// options. [`WithExpressions`](crate::WithExpressions) adds it to a query.
///
/// The `with_*_expression` methods cover PHP's methods; this type adds what they take as optional
/// arguments, such as the column list:
///
/// ```no_run
/// use laravel::db;
/// use laravel_cte_rs::{Cte, WithExpressions};
///
/// # async fn example() -> laravel::Result<()> {
/// #[derive(db::FromRow)]
/// struct Number {
///     number: i64,
/// }
///
/// let numbers: Vec<Number> = db::table("numbers")
///     .with_cte(
///         Cte::recursive("numbers", "select 1 union all select number + 1 from numbers where number < 10")
///             .columns(["number"]),
///     )
///     .get()
///     .await?;
/// # Ok(()) }
/// ```
#[derive(Clone, Debug)]
pub struct Cte {
    pub(crate) name: String,
    pub(crate) query: Expression,
    pub(crate) columns: Vec<String>,
    pub(crate) recursive: bool,
    pub(crate) materialized: Option<bool>,
    pub(crate) cycle: Option<Cycle>,
    pub(crate) search: Option<Search>,
}

impl Cte {
    /// An expression named `name` that runs `query`.
    pub fn new(name: impl Into<String>, query: impl Into<Expression>) -> Self {
        Self {
            name: name.into(),
            query: query.into(),
            columns: Vec::new(),
            recursive: false,
            materialized: None,
            cycle: None,
            search: None,
        }
    }

    /// A recursive expression: the statement's `with` becomes `with recursive`.
    pub fn recursive(name: impl Into<String>, query: impl Into<Expression>) -> Self {
        Self {
            recursive: true,
            ..Self::new(name, query)
        }
    }

    /// Name the expression's columns, as `name (columns) as (...)`.
    #[must_use]
    pub fn columns<C: Into<String>>(mut self, columns: impl IntoIterator<Item = C>) -> Self {
        self.columns = columns.into_iter().map(Into::into).collect();
        self
    }

    /// Compute the expression once (`as materialized`), on PostgreSQL and SQLite 3.35+.
    /// MySQL and MariaDB have no such option, and the query fails before it runs.
    #[must_use]
    pub fn materialized(mut self) -> Self {
        self.materialized = Some(true);
        self
    }

    /// Let the database fold the expression into the query (`as not materialized`), on
    /// PostgreSQL and SQLite 3.35+. MySQL and MariaDB fail as for [`materialized`](Self::materialized).
    #[must_use]
    pub fn not_materialized(mut self) -> Self {
        self.materialized = Some(false);
        self
    }

    /// Detect cycles natively. See [`Cycle`]. It makes the expression recursive.
    #[must_use]
    pub fn cycle(mut self, cycle: Cycle) -> Self {
        self.cycle = Some(cycle);
        self.recursive = true;
        self
    }

    /// Set the order PostgreSQL visits the rows in. See [`Search`]. It makes the expression
    /// recursive.
    #[must_use]
    pub fn search(mut self, search: Search) -> Self {
        self.search = Some(search);
        self.recursive = true;
        self
    }

    /// `name [(columns)] as [materialized] (query) [search ...] [cycle ...]` for `connection`.
    pub(crate) fn compile(&self, connection: &AnyConnection) -> laravel::Result<Fragment> {
        let driver = connection.driver();
        let mut sql = Fragment::text(quote(driver, &self.name)?);
        if !self.columns.is_empty() {
            sql.push_str(" (")
                .push_str(&columnize(driver, &self.columns)?)
                .push_str(")");
        }
        sql.push_str(" as ");
        if let Some(materialized) = self.materialized {
            if !matches!(driver, Driver::Postgres | Driver::Sqlite) {
                return Err(unsupported(driver, "materialized expressions", &self.name));
            }
            sql.push_str(if materialized {
                "materialized "
            } else {
                "not materialized "
            });
        }
        sql.push_str("(")
            .push(&self.query.compile(connection)?)
            .push_str(")");
        if let Some(search) = &self.search {
            if driver != Driver::Postgres {
                return Err(unsupported(driver, "`search` clauses", &self.name));
            }
            sql.push_str(if search.breadth {
                " search breadth first by "
            } else {
                " search depth first by "
            })
            .push_str(&columnize(driver, &search.columns)?)
            .push_str(" set ")
            .push_str(&quote(driver, &search.set)?);
        }
        if let Some(cycle) = &self.cycle {
            match driver {
                Driver::Postgres => {
                    sql.push_str(" cycle ")
                        .push_str(&columnize(driver, &cycle.columns)?)
                        .push_str(" set ")
                        .push_str(&quote(driver, &cycle.mark)?)
                        .push_str(" using ")
                        .push_str(&quote(driver, &cycle.path)?);
                }
                Driver::MariaDb => {
                    sql.push_str(" cycle ")
                        .push_str(&columnize(driver, &cycle.columns)?)
                        .push_str(" restrict");
                }
                _ => return Err(unsupported(driver, "cycle detection", &self.name)),
            }
        }
        Ok(sql)
    }
}

pub(crate) fn columnize(driver: Driver, columns: &[String]) -> laravel::Result<String> {
    Ok(columns
        .iter()
        .map(|column| quote(driver, column))
        .collect::<laravel::Result<Vec<_>>>()?
        .join(", "))
}

fn unsupported(driver: Driver, feature: &str, name: &str) -> laravel::Error {
    laravel::Error::msg(format!(
        "{driver} doesn't support {feature} (common table expression `{name}`)"
    ))
}
