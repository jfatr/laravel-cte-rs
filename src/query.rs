//! A query with common table expressions, and the statements it runs.

use std::fmt;

use laravel::db::{
    self, AnyConnection, AnyQuery, Builder, Driver, Expr, FromRow, IntoExpr, Literal, Selection,
    Source, Value, sqlx::AssertSqlSafe,
};

use crate::cte::{Cte, Cycle, Expression, columnize};
use crate::sql::{Fragment, find_keyword, quote, quote_path, top_level};

/// Adds common table expressions to a [`db::Builder`](Builder), as PHP's `withExpression` and its
/// siblings do. Each method returns a [`CteQuery`], which runs the query with a `with` clause.
///
/// ```no_run
/// use laravel::db::{self, col};
/// use laravel_cte_rs::WithExpressions;
///
/// # async fn example() -> laravel::Result<()> {
/// #[derive(db::FromRow)]
/// struct Row {
///     id: i64,
///     name: String,
/// }
///
/// let rows: Vec<Row> = db::table("p")
///     .select(("p.id", "u.name"))
///     .join("u", col("u.id").eq(col("p.user_id")))
///     .with_expression("p", db::table("posts"))
///     .with_expression("u", db::table("users"))
///     .get()
///     .await?;
/// # Ok(()) }
/// ```
pub trait WithExpressions<M>: Sized {
    /// Add `cte`, with any of its options (columns, recursion, materialization, cycle detection).
    fn with_cte(self, cte: Cte) -> CteQuery<M>;

    /// Add the expression `name` that runs `query`.
    fn with_expression(self, name: impl Into<String>, query: impl Into<Expression>) -> CteQuery<M> {
        self.with_cte(Cte::new(name, query))
    }

    /// Add the recursive expression `name`: the clause becomes `with recursive`.
    fn with_recursive_expression(
        self,
        name: impl Into<String>,
        query: impl Into<Expression>,
    ) -> CteQuery<M> {
        self.with_cte(Cte::recursive(name, query))
    }

    /// Add the recursive expression `name` with native cycle detection. See [`Cycle`].
    fn with_recursive_expression_and_cycle_detection(
        self,
        name: impl Into<String>,
        query: impl Into<Expression>,
        cycle: Cycle,
    ) -> CteQuery<M> {
        self.with_cte(Cte::recursive(name, query).cycle(cycle))
    }

    /// Add the expression `name`, computed once (`as materialized`): PostgreSQL and SQLite only.
    fn with_materialized_expression(
        self,
        name: impl Into<String>,
        query: impl Into<Expression>,
    ) -> CteQuery<M> {
        self.with_cte(Cte::new(name, query).materialized())
    }

    /// Add the expression `name` as `not materialized`: PostgreSQL and SQLite only.
    fn with_non_materialized_expression(
        self,
        name: impl Into<String>,
        query: impl Into<Expression>,
    ) -> CteQuery<M> {
        self.with_cte(Cte::new(name, query).not_materialized())
    }
}

impl<M> WithExpressions<M> for Builder<M> {
    fn with_cte(self, cte: Cte) -> CteQuery<M> {
        CteQuery {
            query: self,
            expressions: vec![cte],
            recursion_limit: None,
            connection: None,
        }
    }
}

impl<M> WithExpressions<M> for CteQuery<M> {
    fn with_cte(mut self, cte: Cte) -> CteQuery<M> {
        self.expressions.push(cte);
        self
    }
}

/// A query builder with common table expressions, which runs as `with [recursive] ... <query>`.
///
/// laravel-rust 0.2 has no clause before `select`, so this type compiles the builder with
/// [`Builder::to_sql`], puts the `with` clause before it, and runs the statement as raw SQL on the
/// connection. Change the builder's clauses with [`scope`](Self::scope).
///
/// The statement runs on the connection that [`connection`](Self::connection) names, or the
/// default one (which `db::using_connection` and open transactions apply to). A model with
/// `#[model(connection = "..")]` needs `.connection("..")` here too.
///
/// Rows are read with [`FromRow`], which models implement. Eager loads (`with`, `with_count`) on
/// the builder don't run: see the README for a model query that keeps them.
#[must_use = "a query does nothing until it runs"]
pub struct CteQuery<M = ()> {
    query: Builder<M>,
    expressions: Vec<Cte>,
    recursion_limit: Option<u32>,
    connection: Option<String>,
}

impl<M> Clone for CteQuery<M> {
    fn clone(&self) -> Self {
        Self {
            query: self.query.clone(),
            expressions: self.expressions.clone(),
            recursion_limit: self.recursion_limit,
            connection: self.connection.clone(),
        }
    }
}

impl<M> fmt::Debug for CteQuery<M> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CteQuery")
            .field("query", &self.query)
            .field("expressions", &self.expressions)
            .field("recursion_limit", &self.recursion_limit)
            .field("connection", &self.connection)
            .finish()
    }
}

/// The SQL text of a statement, with the connection's placeholders, and its bound values in
/// placeholder order, which [`CteQuery::to_sql`] returns.
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledSql {
    text: String,
    bindings: Vec<Value<'static>>,
}

impl CompiledSql {
    /// The SQL text, with the connection's placeholders, such as `$1` on PostgreSQL.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The bound values, in placeholder order.
    #[must_use]
    pub fn bindings(&self) -> &[Value<'static>] {
        &self.bindings
    }
}

/// The columns an [`update`](CteQuery::update) sets and their new values, in order.
///
/// ```
/// use laravel::db;
/// use laravel_cte_rs::Assignments;
///
/// let values = Assignments::new()
///     .set("views", db::raw!("(select count(*) from u)"))
///     .set("title", "Updated");
/// ```
#[derive(Clone, Debug, Default)]
pub struct Assignments(Vec<(String, Expr)>);

impl Assignments {
    /// No assignments yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set `column` to `value`: a value, a column, or SQL. MySQL keeps a table before the column
    /// (`posts.views`, for joins); PostgreSQL and SQLite drop it, as Laravel does.
    #[must_use]
    pub fn set(mut self, column: impl Into<String>, value: impl IntoExpr) -> Self {
        self.0.push((column.into(), db::expr(value)));
        self
    }
}

impl<M> CteQuery<M> {
    /// Limit the recursion of the statement's recursive expressions to `depth` rows deep, as PHP's
    /// `recursionLimit`.
    ///
    /// MySQL compiles the `SET_VAR(cte_max_recursion_depth = depth)` hint, and the statement fails
    /// past it. MariaDB compiles `set statement max_recursive_iterations = depth for`, and stops
    /// recursing there. PostgreSQL and SQLite have no limit, and the statement fails before it
    /// runs. (PHP compiles SQL Server's `option (maxrecursion n)`; laravel-rust has no SQL Server.)
    pub fn recursion_limit(mut self, depth: u32) -> Self {
        self.recursion_limit = Some(depth);
        self
    }

    /// Run the statement on the connection `name`, and resolve the builder there too.
    pub fn connection(mut self, name: impl Into<String>) -> Self {
        let name = name.into();
        self.query = self.query.connection(name.clone());
        self.connection = Some(name);
        self
    }

    /// Change the builder's clauses, as [`Builder::scope`] does.
    ///
    /// ```no_run
    /// use laravel::db::{self, col};
    /// use laravel_cte_rs::WithExpressions;
    ///
    /// let query = db::table("u")
    ///     .with_expression("u", db::table("users"))
    ///     .scope(|query| query.filter(col("id").gt(1)).order_by("id"));
    /// ```
    pub fn scope(mut self, clauses: impl FnOnce(Builder<M>) -> Builder<M>) -> Self {
        self.query = clauses(self.query);
        self
    }

    /// The builder of the query after the `with` clause.
    #[must_use]
    pub fn builder(&self) -> &Builder<M> {
        &self.query
    }

    /// The builder without its expressions.
    pub fn into_builder(self) -> Builder<M> {
        self.query
    }

    /// The connection the statement runs on.
    fn resolve(&self) -> laravel::Result<AnyConnection> {
        match &self.connection {
            Some(name) => db::connection(name),
            None => db::default_connection(),
        }
    }

    /// `with [recursive] a as (...), b as (...) `, or nothing without expressions.
    fn with_clause(&self, connection: &AnyConnection) -> laravel::Result<Fragment> {
        let mut sql = Fragment::default();
        if self.expressions.is_empty() {
            return Ok(sql);
        }
        sql.push_str("with ");
        if self.expressions.iter().any(|cte| cte.recursive) {
            sql.push_str("recursive ");
        }
        for (index, cte) in self.expressions.iter().enumerate() {
            if index > 0 {
                sql.push_str(", ");
            }
            sql.push(&cte.compile(connection)?);
        }
        sql.push_str(" ");
        Ok(sql)
    }

    /// The builder's select.
    fn body(&self, connection: &AnyConnection) -> laravel::Result<Fragment> {
        let sql = self.query.to_sql()?;
        Fragment::compiled(connection.driver(), sql.text(), sql.bindings())
    }

    /// `with` + `statement`, whose first word is its keyword, with the recursion limit.
    fn statement(
        &self,
        connection: &AnyConnection,
        statement: &Fragment,
    ) -> laravel::Result<Fragment> {
        let with = self.with_clause(connection)?;
        let mut sql = Fragment::default();
        match (self.recursion_limit, connection.driver()) {
            (None, _) => {
                sql.push(&with).push(statement);
            }
            (Some(depth), Driver::MySql) => {
                sql.push(&with).push(&hinted(statement, depth)?);
            }
            (Some(depth), Driver::MariaDb) => {
                sql.push_str(&format!(
                    "set statement max_recursive_iterations = {depth} for "
                ))
                .push(&with)
                .push(statement);
            }
            (Some(_), driver) => return Err(no_recursion_limit(driver)),
        }
        Ok(sql)
    }

    /// The whole select, as [`Expression`] nests it.
    pub(crate) fn compile_on(&self, connection: &AnyConnection) -> laravel::Result<Fragment> {
        self.statement(connection, &self.body(connection)?)
    }

    /// Compile the select with its `with` clause, for the connection it runs on.
    ///
    /// # Errors
    ///
    /// Fails when the connection can't be resolved, a query can't compile, or the database
    /// lacks an option the expressions use (see [`Cte`] and [`recursion_limit`](Self::recursion_limit)).
    pub fn to_sql(&self) -> laravel::Result<CompiledSql> {
        let connection = self.resolve()?;
        let (text, bindings) = self.compile_on(&connection)?.render(connection.driver());
        Ok(CompiledSql { text, bindings })
    }

    /// The select as raw SQL on its connection, to read rows or run it another way.
    ///
    /// # Errors
    ///
    /// Fails as [`to_sql`](Self::to_sql) does.
    pub fn into_query(&self) -> laravel::Result<AnyQuery<'static>> {
        let connection = self.resolve()?;
        let sql = self.compile_on(&connection)?;
        Ok(run(&connection, &sql))
    }

    /// Fetch every row, read into `T`: a `#[derive(db::FromRow)]` struct or a model.
    ///
    /// # Errors
    ///
    /// Fails as [`to_sql`](Self::to_sql) does, or when the query fails or a row can't be read.
    pub async fn get<T: FromRow>(&self) -> laravel::Result<Vec<T>> {
        self.into_query()?.select_as().await
    }

    /// Fetch the first row, read into `T`. Like PHP's `first`, it limits the query to one row.
    ///
    /// # Errors
    ///
    /// Fails as [`get`](Self::get) does.
    pub async fn first<T: FromRow>(&self) -> laravel::Result<Option<T>> {
        self.clone()
            .scope(|query| query.limit(1))
            .into_query()?
            .select_one_as()
            .await
    }

    /// Count the rows of the select.
    ///
    /// # Errors
    ///
    /// Fails as [`get`](Self::get) does.
    pub async fn count(&self) -> laravel::Result<u64> {
        let connection = self.resolve()?;
        let driver = connection.driver();
        let mut count = Fragment::text(format!(
            "select count(*) as {} from (",
            quote(driver, "aggregate")
        ));
        count
            .push(&self.body(&connection)?)
            .push_str(") as ")
            .push_str(&quote(driver, "laravel_cte_count"));
        let count: Option<i64> = run(&connection, &self.statement(&connection, &count)?)
            .scalar()
            .await?;
        Ok(count.map_or(0, |count| u64::try_from(count).unwrap_or(0)))
    }

    /// The select with its values written as SQL literals, for SQL that can't take bindings,
    /// such as a subquery in `db::raw!`.
    ///
    /// # Errors
    ///
    /// Fails as [`to_sql`](Self::to_sql) does, and for a value with no literal form here: a
    /// date or time, a decimal, JSON or a vector, or a float that isn't finite.
    pub fn to_inline_sql(&self) -> laravel::Result<String> {
        let connection = self.resolve()?;
        inline(&connection, &self.compile_on(&connection)?)
    }

    /// The select as a derived table named `alias`, `(with ... select ...) as alias`, for a join
    /// or `db::table`. Its values are inlined as [`to_inline_sql`](Self::to_inline_sql) does.
    ///
    /// A model query can't read from another table in laravel-rust 0.2, but it can join this one
    /// and keep its eager loads:
    ///
    /// ```no_run
    /// # use laravel::model::model;
    /// # #[model] pub struct User { pub id: i64, pub parent_id: Option<i64> }
    /// use laravel::db::{self, col};
    /// use laravel_cte_rs::{Expression, WithExpressions};
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let tree = db::table("tree")
    ///     .select(["id"])
    ///     .with_recursive_expression(
    ///         "tree",
    ///         Expression::union_all(
    ///             db::table("users").filter(col("id").eq(1)),
    ///             db::table("users").select(["users.*"]).join("tree", col("tree.parent_id").eq(col("users.id"))),
    ///         ),
    ///     );
    /// let ancestors = User::query()
    ///     .join(tree.into_source("tree")?, col("tree.id").eq(User::id))
    ///     .get()
    ///     .await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Fails as [`to_inline_sql`](Self::to_inline_sql) does.
    pub fn into_source(&self, alias: &str) -> laravel::Result<Source> {
        let connection = self.resolve()?;
        let sql = inline(&connection, &self.compile_on(&connection)?)?;
        let alias = quote(connection.driver(), alias);
        Ok(db::raw!(AssertSqlSafe(format!("({sql}) as {alias}"))).into())
    }

    /// Insert the rows of `query` into the builder's table, as PHP's `insertUsing`:
    /// `with ... insert into <table> (<columns>) <query>` (`insert into ... with ...` on MySQL and
    /// MariaDB). The builder must read from one table, as `db::table("posts")` does.
    ///
    /// # Errors
    ///
    /// Fails as [`to_sql`](Self::to_sql) does, when the builder doesn't read from one plain
    /// table, or when the insert fails.
    pub async fn insert_using<C: Into<String>>(
        &self,
        columns: impl IntoIterator<Item = C>,
        query: impl Into<Expression>,
    ) -> laravel::Result<u64> {
        let connection = self.resolve()?;
        let driver = connection.driver();
        let target = Target::parse(driver, &self.body(&connection)?, "insert into")?;
        if target.joins || !target.rest.as_str().trim().is_empty() || target.table != target.from {
            return Err(laravel::Error::msg(
                "`insert_using` needs a builder that reads from one table, such as `db::table(\"posts\")`",
            ));
        }
        let columns: Vec<String> = columns.into_iter().map(Into::into).collect();
        let mut insert = Fragment::text("insert into ");
        insert.push(&target.table);
        if !columns.is_empty() {
            insert
                .push_str(" (")
                .push_str(&columnize(driver, &columns))
                .push_str(")");
        }
        insert.push_str(" ");
        let select = query.into().compile(&connection)?;
        let sql = if matches!(driver, Driver::MySql | Driver::MariaDb) {
            let mut statement = insert;
            statement
                .push(&self.with_clause(&connection)?)
                .push(&select);
            match (self.recursion_limit, driver) {
                (None, _) => statement,
                (Some(depth), Driver::MySql) => hinted(&statement, depth)?,
                (Some(depth), _) => {
                    let mut limited = Fragment::text(format!(
                        "set statement max_recursive_iterations = {depth} for "
                    ));
                    limited.push(&statement);
                    limited
                }
            }
        } else {
            insert.push(&select);
            self.statement(&connection, &insert)?
        };
        Ok(run(&connection, &sql).insert().await?.rows_affected())
    }

    /// Update the rows the builder matches, as `with ... update <table> set ... where ...`.
    ///
    /// On SQLite and PostgreSQL, a builder with joins, an ordering or a limit updates the rows
    /// whose `rowid` (`ctid`) the builder selects, as Laravel does. On MySQL, joins compile to a
    /// multi-table update. MariaDB has no `with` before `update` and fails before it runs.
    ///
    /// # Errors
    ///
    /// Fails as [`to_sql`](Self::to_sql) does, for a builder with `distinct`, `group by`, `having`, a
    /// union or a row lock, on MariaDB, or when the update fails.
    pub async fn update(&self, values: Assignments) -> laravel::Result<u64> {
        let connection = self.resolve()?;
        let driver = connection.driver();
        if values.0.is_empty() {
            return Err(laravel::Error::msg(
                "an update needs at least one column to set",
            ));
        }
        refuse_mariadb(driver, "update")?;
        let target = Target::parse(driver, &self.body(&connection)?, "update")?;
        let set = assignments(&connection, &values)?;
        let mut update = Fragment::text("update ");
        if driver == Driver::MySql || !target.joins && !target.ordered {
            update
                .push(&target.from)
                .push_str(" set ")
                .push(&set)
                .push_str(" ")
                .push(&target.rest);
        } else {
            update.push(&target.table).push_str(" set ").push(&set);
            push_row_filter(&mut update, driver, &target);
        }
        run(&connection, &self.statement(&connection, &update.trim())?)
            .update()
            .await
    }

    /// Delete the rows the builder matches, as `with ... delete from <table> where ...`. Joins,
    /// orderings and limits work as for [`update`](Self::update).
    ///
    /// # Errors
    ///
    /// Fails as [`update`](Self::update) does.
    pub async fn delete(&self) -> laravel::Result<u64> {
        let connection = self.resolve()?;
        let driver = connection.driver();
        refuse_mariadb(driver, "delete")?;
        let target = Target::parse(driver, &self.body(&connection)?, "delete")?;
        let mut delete = Fragment::text("delete ");
        if driver == Driver::MySql && target.joins {
            delete
                .push_str(&target.qualifier)
                .push_str(" from ")
                .push(&target.from);
            delete.push_str(" ").push(&target.rest);
        } else if driver == Driver::MySql || !target.joins && !target.ordered {
            delete
                .push_str("from ")
                .push(&target.from)
                .push_str(" ")
                .push(&target.rest);
        } else {
            delete.push_str("from ").push(&target.table);
            push_row_filter(&mut delete, driver, &target);
        }
        run(&connection, &self.statement(&connection, &delete.trim())?)
            .delete()
            .await
    }
}

/// ` where <qualifier>.rowid in (select <qualifier>.rowid from ...)`, `ctid` on PostgreSQL.
fn push_row_filter(statement: &mut Fragment, driver: Driver, target: &Target) {
    let key = if driver == Driver::Postgres {
        "ctid"
    } else {
        "rowid"
    };
    let mut select = Fragment::text(format!("select {}.{key} from ", target.qualifier));
    select.push(&target.from).push_str(" ").push(&target.rest);
    statement
        .push_str(&format!(" where {}.{key} in (", target.qualifier))
        .push(&select.trim())
        .push_str(")");
}

/// A builder's select, cut at its `from` for an insert, update or delete.
struct Target {
    /// Everything between `from` and the first top-level clause, joins included.
    from: Fragment,
    /// The table before the first join, with its alias.
    table: Fragment,
    /// The table's alias, or its quoted name.
    qualifier: String,
    /// `where ...` and the clauses after it.
    rest: Fragment,
    joins: bool,
    /// Whether the select has an ordering, a limit or an offset.
    ordered: bool,
}

impl Target {
    fn parse(driver: Driver, select: &Fragment, statement: &str) -> laravel::Result<Self> {
        let sql = select.as_str();
        let top = top_level(driver, sql);
        let refuse = |what: &str| {
            Err(laravel::Error::msg(format!(
                "laravel-cte-rs can't compile `{statement}` from a query with {what}: {sql}"
            )))
        };
        if !sql.starts_with("select ") {
            return refuse("a union");
        }
        if sql["select ".len()..].starts_with("distinct ") {
            return refuse("`distinct`");
        }
        let Some(from) = find_keyword(sql, &top, "from", 0) else {
            return refuse("no table");
        };
        let start = from + "from ".len();
        for (keyword, what) in [
            ("group by", "`group by`"),
            ("having", "`having`"),
            ("union", "a union"),
            ("for update", "a row lock"),
            ("for share", "a row lock"),
            ("lock in share mode", "a row lock"),
        ] {
            if find_keyword(sql, &top, keyword, start).is_some() {
                return refuse(what);
            }
        }
        let clause = |keyword| find_keyword(sql, &top, keyword, start);
        let end = ["where", "order by", "limit", "offset"]
            .into_iter()
            .filter_map(clause)
            .min()
            .unwrap_or(sql.len());
        let ordered = ["order by", "limit", "offset"]
            .into_iter()
            .any(|keyword| clause(keyword).is_some());
        let join = [
            "inner join",
            "left join",
            "right join",
            "cross join",
            "join",
        ]
        .into_iter()
        .filter_map(clause)
        .filter(|at| *at < end)
        .min();
        let table = select.slice(start, join.unwrap_or(end)).trim();
        let qualifier = {
            let text = table.as_str();
            let top = top_level(driver, text);
            match find_keyword(text, &top, "as", 0) {
                Some(at) => text[at + "as".len()..].trim().to_owned(),
                None => text.to_owned(),
            }
        };
        if qualifier.is_empty() || qualifier.starts_with('(') || !table.bindings().is_empty() {
            return refuse("a table that isn't a plain table");
        }
        Ok(Self {
            from: select.slice(start, end).trim(),
            table,
            qualifier,
            rest: select.slice(end, sql.len()).trim(),
            joins: join.is_some(),
            ordered,
        })
    }
}

/// `col = expr, ...`, compiled by the framework as the select list of a throwaway query.
fn assignments(connection: &AnyConnection, values: &Assignments) -> laravel::Result<Fragment> {
    let driver = connection.driver();
    let alias = |index: usize| format!("laravel_cte_set_{index}");
    let selections: Vec<Selection> = values
        .0
        .iter()
        .enumerate()
        .map(|(index, (_, value))| value.clone().alias(alias(index)))
        .collect();
    let sql = connection
        .table("laravel_cte_rs")
        .select(selections)
        .to_sql()?;
    let select = Fragment::compiled(driver, sql.text(), sql.bindings())?;
    let text = select.as_str();
    let mut set = Fragment::default();
    let mut at = "select ".len();
    for (index, (column, _)) in values.0.iter().enumerate() {
        let marker = format!(" as {}", quote(driver, &alias(index)));
        let Some(offset) = text[at..].find(&marker) else {
            unreachable!("the compiled select list holds every alias: {text}")
        };
        if index > 0 {
            set.push_str(", ");
        }
        // PostgreSQL and SQLite name the updated table once: `set posts.views` is MySQL's.
        let column = match driver {
            Driver::MySql | Driver::MariaDb => quote_path(driver, column),
            _ => quote(driver, column.rsplit('.').next().unwrap_or(column)),
        };
        set.push_str(&column)
            .push_str(" = ")
            .push(&select.slice(at, at + offset));
        at += offset + marker.len() + ", ".len();
    }
    Ok(set)
}

/// The recursion-limit hint after the statement's first word, for MySQL.
fn hinted(statement: &Fragment, depth: u32) -> laravel::Result<Fragment> {
    let text = statement.as_str();
    let word = text
        .find(|character: char| !character.is_ascii_alphabetic())
        .unwrap_or(text.len());
    if !matches!(
        &*text[..word].to_ascii_lowercase(),
        "select" | "insert" | "update" | "delete"
    ) {
        return Err(laravel::Error::msg(
            "MySQL takes a recursion limit only on a statement that starts with `select`, not on a union",
        ));
    }
    let mut hinted = statement.slice(0, word);
    hinted
        .push_str(&format!(
            " /*+ SET_VAR(cte_max_recursion_depth = {depth}) */"
        ))
        .push(&statement.slice(word, text.len()));
    Ok(hinted)
}

fn refuse_mariadb(driver: Driver, statement: &str) -> laravel::Result<()> {
    if driver == Driver::MariaDb {
        return Err(laravel::Error::msg(format!(
            "MariaDB doesn't accept common table expressions before `{statement}`"
        )));
    }
    Ok(())
}

fn no_recursion_limit(driver: Driver) -> laravel::Error {
    laravel::Error::msg(format!(
        "{driver} has no recursion limit for common table expressions; `recursion_limit` works on MySQL and MariaDB"
    ))
}

/// `sql` as a raw query on `connection`, with its values bound.
fn run(connection: &AnyConnection, sql: &Fragment) -> AnyQuery<'static> {
    let (text, bindings) = sql.render(connection.driver());
    bindings
        .into_iter()
        .fold(connection.query(AssertSqlSafe(text)), AnyQuery::bind)
}

/// `sql` with each value written as a literal of `connection`'s dialect.
fn inline(connection: &AnyConnection, sql: &Fragment) -> laravel::Result<String> {
    sql.inline(|value| {
        let literal = match value {
            Value::Boolean(value) => Literal::from(*value),
            Value::SmallInteger(value) => Literal::from(*value),
            Value::Integer(value) => Literal::from(*value),
            Value::BigInteger(value) => Literal::from(*value),
            Value::UnsignedInteger(value) => Literal::from(*value),
            Value::Real(value) => Literal::from(*value),
            Value::Double(value) => Literal::from(*value),
            Value::Text(value) => Literal::from(value.as_ref().map(ToString::to_string)),
            Value::Binary(value) => Literal::from(value.as_ref().map(|bytes| bytes.to_vec())),
            Value::Uuid(value) => Literal::from(value.map(|value| value.to_string())),
            Value::Ulid(value) => Literal::from(value.map(|value| value.to_string())),
            other => {
                return Err(laravel::Error::msg(format!(
                    "laravel-cte-rs can't write this value as a SQL literal; bind it with `get` instead: {other:?}"
                )));
            }
        };
        Ok(connection.escape(literal)?.as_str().to_owned())
    })
}
