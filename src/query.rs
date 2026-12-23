//! A query with common table expressions, and the statements it runs.

use std::fmt;

use laravel::db::{
    self, AssertSqlSafe, Builder, Connection, Driver, Expr, FromRow, IntoExpr, Literal, Query,
    Source, Value,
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
/// laravel-rust 0.5 has no clause before `select`, so this type compiles the builder with
/// [`Builder::to_sql`], puts the `with` clause before it, and runs the statement as raw SQL on the
/// connection. Change the builder's clauses with [`scope`](Self::scope).
///
/// The statement runs on the connection that [`connection`](Self::connection) names, or the
/// default one (which `db::using_connection` and open transactions apply to). Every builder,
/// expressions included, compiles for that connection, and an expression's builder that names
/// another connection fails. A builder that names its own connection
/// (`.connection(..)` before the first `with_*` call, or a model with
/// `#[model(connection = "..")]`) fails unless `.connection("..")` here names it again:
/// laravel-rust 0.5 doesn't tell this crate which connection a builder names.
///
/// Rows are read with [`FromRow`], which models implement. Eager loads (`with`, `with_count`) on
/// the builder don't run: load relations on the models read with `laravel::model::ModelList::load`,
/// or see the README for a model query that keeps them.
///
/// # Lost connections
///
/// laravel-rust runs a statement once more when its connection drops, except in a transaction.
/// The server may have committed the first run, so a write can apply twice, and the number of rows it
/// returns is the second run's. Run a write that must not repeat in `db::transaction`, or in
/// [`Connection::transaction`] for a query with its own [`connection`](Self::connection).
///
/// # Vector searches
///
/// A text given to `similar_to`, `cosine_distance` or `db::vector` fails before the statement runs:
/// laravel-rust embeds it only in its own queries. Embed it first and pass the vector.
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

    /// The connection the statement runs on: the one [`connection`](Self::connection) names, or
    /// the default one for a builder on the default connection.
    ///
    /// laravel-rust 0.5 has no accessor for the connection a builder names, so its `Debug`
    /// output tells: anything but `on: Default` (a named connection, a model's own, or an output
    /// this crate doesn't know) fails rather than run the statement on the wrong database.
    fn resolve(&self) -> laravel::Result<Connection> {
        match &self.connection {
            Some(name) => db::connection(name),
            None if runs_on(&self.query, None) => db::default_connection(),
            None => Err(laravel::Error::msg(
                "the query names its own connection, which laravel-cte-rs can't read: name it again with `CteQuery::connection(name)`",
            )),
        }
    }

    /// `with [recursive] a as (...), b as (...) `, or nothing without expressions.
    fn with_clause(&self, connection: &Connection) -> laravel::Result<Fragment> {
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
    fn body(&self, connection: &Connection) -> laravel::Result<Fragment> {
        compile_builder(connection, &self.query)
    }

    /// `with` + `statement`, whose first word is its keyword, with the recursion limit.
    fn statement(
        &self,
        connection: &Connection,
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

    /// The whole select, as a statement of its own, with the recursion limit.
    fn compile_on(&self, connection: &Connection) -> laravel::Result<Fragment> {
        self.statement(connection, &self.body(connection)?)
    }

    /// The select inside another statement, as [`Expression`] and [`into_source`](Self::into_source)
    /// nest it. A recursion limit applies to a whole statement (MySQL's hint and MariaDB's
    /// `set statement` are valid only on the outermost one), so a nested query can't take one.
    pub(crate) fn compile_nested(&self, connection: &Connection) -> laravel::Result<Fragment> {
        if self.recursion_limit.is_some() {
            return Err(laravel::Error::msg(
                "`recursion_limit` applies to a whole statement: set it on the outermost query, not on a query nested in an expression, a derived table or inline SQL",
            ));
        }
        let mut sql = self.with_clause(connection)?;
        sql.push(&self.body(connection)?);
        Ok(sql)
    }

    /// Compile the select with its `with` clause, for the connection it runs on.
    ///
    /// # Errors
    ///
    /// Fails when the connection can't be resolved, when the builder names its own connection
    /// and [`connection`](Self::connection) doesn't, when an expression's builder names another
    /// connection than the statement's, when a query searches vectors by a text, when a name (an
    /// expression, a column, a cycle or search column, an alias) holds U+E000, the character this
    /// crate reserves for placeholders, when a query can't compile, or when the database lacks an
    /// option the expressions use (see [`Cte`] and [`recursion_limit`](Self::recursion_limit)).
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
    pub fn into_query(&self) -> laravel::Result<Query<'static>> {
        let connection = self.resolve()?;
        let sql = self.compile_on(&connection)?;
        Ok(run(&connection, sql))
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

    /// Count the rows of the select, as `select count(*) from (<select>)`.
    ///
    /// # Errors
    ///
    /// Fails as [`get`](Self::get) does. On MySQL, which rejects a derived table with two columns
    /// of the same name, an ordered join of tables that share a column name needs a select list.
    pub async fn count(&self) -> laravel::Result<u64> {
        let connection = self.resolve()?;
        let driver = connection.driver();
        let mut body = self.body(&connection)?;
        // A builder without columns compiles `select *`, whose joined tables may share column
        // names, which a derived table rejects on MySQL: select `null` instead, as the framework's
        // own count does. An ordering may name a selected column (by position, or in an
        // aggregate), so an ordered select, like a select list the caller wrote, stays as it is.
        let text = body.as_str();
        let top = top_level(driver, text);
        if text.starts_with("select * from ")
            && find_keyword(text, &top, "union", 0).is_none()
            && find_keyword(text, &top, "order by", 0).is_none()
        {
            let mut nulls = Fragment::text("select null from ");
            nulls.push(&body.slice("select * from ".len(), text.len()));
            body = nulls;
        }
        let mut count = Fragment::text(format!(
            "select count(*) as {} from (",
            quote(driver, "aggregate")?
        ));
        count
            .push(&body)
            .push_str(") as ")
            .push_str(&quote(driver, "laravel_cte_count")?);
        let count: Option<i64> = run(&connection, self.statement(&connection, &count)?)
            .scalar()
            .await?;
        Ok(count.map_or(0, |count| u64::try_from(count).unwrap_or(0)))
    }

    /// The select with its values written as SQL literals, for SQL that can't take bindings,
    /// such as a subquery in `db::raw!`.
    ///
    /// # Errors
    ///
    /// Fails as [`to_sql`](Self::to_sql) does, with a [`recursion_limit`](Self::recursion_limit)
    /// (which applies only to a whole statement), and for a value with no literal form here: a
    /// date or time, a decimal, JSON or a vector, or a float that isn't finite.
    pub fn to_inline_sql(&self) -> laravel::Result<String> {
        let connection = self.resolve()?;
        inline(&connection, &self.compile_nested(&connection)?)
    }

    /// The select as a derived table named `alias`, `(with ... select ...) as alias`, for a join
    /// or `db::table`. Its values are inlined as [`to_inline_sql`](Self::to_inline_sql) does.
    ///
    /// A model query can't read from another table in laravel-rust 0.5, but it can join this one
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
    /// Fails as [`to_inline_sql`](Self::to_inline_sql) does, and when `alias` holds U+E000.
    pub fn into_source(&self, alias: &str) -> laravel::Result<Source> {
        let connection = self.resolve()?;
        let sql = inline(&connection, &self.compile_nested(&connection)?)?;
        let alias = quote(connection.driver(), alias)?;
        Ok(db::raw!(AssertSqlSafe(format!("({sql}) as {alias}"))).into())
    }

    /// Insert the rows of `query` into the builder's table, as PHP's `insertUsing`:
    /// `with ... insert into <table> (<columns>) <query>` (`insert into ... with ...` on MySQL and
    /// MariaDB). The builder must read from one table, as `db::table("posts")` does.
    ///
    /// After a [lost connection](Self#lost-connections) outside a transaction, the rows can be
    /// inserted twice.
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
                .push_str(&columnize(driver, &columns)?)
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
        Ok(run(&connection, sql).insert().await?.rows_affected())
    }

    /// Update the rows the builder matches, as `with ... update <table> set ... where ...`.
    ///
    /// On SQLite and PostgreSQL, a builder with joins, an ordering or a limit updates the rows
    /// whose `rowid` (`ctid`) the builder selects, as Laravel does. On MySQL, joins compile to a
    /// multi-table update. MariaDB has no `with` before `update` and fails before it runs.
    ///
    /// After a [lost connection](Self#lost-connections) outside a transaction, the update can
    /// apply twice: `views + 1` adds 2, and a limited update can reach the next rows.
    ///
    /// # Errors
    ///
    /// Fails as [`to_sql`](Self::to_sql) does, for a builder with `distinct`, `group by`, `having`, a
    /// union, a row lock or a source that isn't a plain table, on MariaDB, on MySQL with an offset
    /// or with joins and an ordering or a limit (which MySQL's `update` doesn't take), or when the
    /// update fails.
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
        target.check_mysql(driver, "update")?;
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
            push_row_filter(&mut update, &connection, &target).await?;
        }
        run(&connection, self.statement(&connection, &update.trim())?)
            .update()
            .await
    }

    /// Delete the rows the builder matches, as `with ... delete from <table> where ...`. Joins,
    /// orderings and limits work as for [`update`](Self::update).
    ///
    /// After a [lost connection](Self#lost-connections) outside a transaction, the delete can run
    /// twice: it can return 0 though it deleted the rows, and a limited delete can take the next
    /// rows too.
    ///
    /// # Errors
    ///
    /// Fails as [`update`](Self::update) does.
    pub async fn delete(&self) -> laravel::Result<u64> {
        let connection = self.resolve()?;
        let driver = connection.driver();
        refuse_mariadb(driver, "delete")?;
        let target = Target::parse(driver, &self.body(&connection)?, "delete")?;
        target.check_mysql(driver, "delete")?;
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
            push_row_filter(&mut delete, &connection, &target).await?;
        }
        run(&connection, self.statement(&connection, &delete.trim())?)
            .delete()
            .await
    }
}

/// ` where q.rowid in (select q.rowid from ...)` on SQLite, with the first of `rowid`, `_rowid_`
/// and `oid` that no column of the table shadows, and
/// ` where (q.tableoid, q.ctid) in (select q.tableoid, q.ctid from ...)` on PostgreSQL, where a
/// `ctid` is unique only within one partition of a table.
async fn push_row_filter(
    statement: &mut Fragment,
    connection: &Connection,
    target: &Target,
) -> laravel::Result<()> {
    let qualifier = &target.qualifier;
    let key = if connection.driver() == Driver::Postgres {
        format!("({qualifier}.tableoid, {qualifier}.ctid)")
    } else {
        let columns = sqlite_columns(connection, target).await?;
        let Some(key) = ["rowid", "_rowid_", "oid"].into_iter().find(|key| {
            !columns
                .iter()
                .any(|column| column.name.eq_ignore_ascii_case(key))
        }) else {
            return Err(laravel::Error::msg(format!(
                "the table `{}` has columns named `rowid`, `_rowid_` and `oid`, so laravel-cte-rs can't tell its rows apart for an update or delete with joins, an ordering or a limit",
                target.name
            )));
        };
        format!("{qualifier}.{key}")
    };
    let columns = key.trim_start_matches('(').trim_end_matches(')');
    let mut select = Fragment::text(format!("select {columns} from "));
    select.push(&target.from).push_str(" ").push(&target.rest);
    statement
        .push_str(&format!(" where {key} in ("))
        .push(&select.trim())
        .push_str(")");
    Ok(())
}

/// The columns of the table an SQLite statement writes to, resolved as SQLite resolves the name:
/// a schema-qualified one as written, an unqualified one in `temp` before `main`. A table found in
/// neither (in an attached database, say) fails rather than read another table's columns.
async fn sqlite_columns(
    connection: &Connection,
    target: &Target,
) -> laravel::Result<Vec<db::schema::Column>> {
    let candidates = if target.name.contains('.') {
        vec![target.name.clone()]
    } else {
        vec![
            format!("temp.{}", target.name),
            format!("main.{}", target.name),
        ]
    };
    for table in candidates {
        let columns = connection.schema().columns(table).await?;
        if !columns.is_empty() {
            return Ok(columns);
        }
    }
    Err(laravel::Error::msg(format!(
        "laravel-cte-rs can't find the columns of `{}` in SQLite's `temp` or `main` schema, so it can't tell its rows apart for an update or delete with joins, an ordering or a limit",
        target.name
    )))
}

/// A builder's select, cut at its `from` for an insert, update or delete.
struct Target {
    /// Everything between `from` and the first top-level clause, joins included.
    from: Fragment,
    /// The table before the first join, with its alias.
    table: Fragment,
    /// The table's alias, or its quoted name.
    qualifier: String,
    /// The table's unquoted name, after its schema when it has one (`main.posts`).
    name: String,
    /// `where ...` and the clauses after it.
    rest: Fragment,
    joins: bool,
    /// Whether the select has an ordering, a limit or an offset.
    ordered: bool,
    /// Whether the select has an offset.
    offset: bool,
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
        let offset = clause("offset").is_some();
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
        let Some((path, alias)) = plain_table(driver, table.as_str()) else {
            return refuse("a source that isn't a plain table");
        };
        let qualifier = match alias {
            Some(alias) => quote(driver, &alias)?,
            None => table.as_str().to_owned(),
        };
        Ok(Self {
            from: select.slice(start, end).trim(),
            table,
            qualifier,
            name: path.join("."),
            rest: select.slice(end, sql.len()).trim(),
            joins: join.is_some(),
            ordered,
            offset,
        })
    }

    /// MySQL's `update` and `delete` take no offset, and with joins no ordering or limit.
    fn check_mysql(&self, driver: Driver, statement: &str) -> laravel::Result<()> {
        if driver != Driver::MySql {
            return Ok(());
        }
        if self.offset {
            return Err(laravel::Error::msg(format!(
                "MySQL doesn't support an offset in `{statement}`"
            )));
        }
        if self.joins && self.ordered {
            return Err(laravel::Error::msg(format!(
                "MySQL doesn't support an ordering or a limit in `{statement}` with joins"
            )));
        }
        Ok(())
    }
}

/// A quoted table path with an optional alias, `"schema"."table" as "alias"`, unquoted; `None`
/// for anything else, such as a subquery or raw SQL.
fn plain_table(driver: Driver, text: &str) -> Option<(Vec<String>, Option<String>)> {
    let quote = if driver == Driver::Postgres { '"' } else { '`' };
    let identifier = |text: &str| -> Option<(String, usize)> {
        let mut characters = text.char_indices();
        if characters.next()?.1 != quote {
            return None;
        }
        let mut name = String::new();
        let mut characters = characters.peekable();
        while let Some((at, character)) = characters.next() {
            if character == quote {
                if characters.peek().map(|(_, next)| *next) == Some(quote) {
                    characters.next();
                    name.push(quote);
                } else {
                    return Some((name, at + character.len_utf8()));
                }
            } else {
                name.push(character);
            }
        }
        None
    };
    let mut path = Vec::new();
    let mut rest = text;
    loop {
        let (name, end) = identifier(rest)?;
        path.push(name);
        rest = &rest[end..];
        match rest.strip_prefix('.') {
            Some(after) => rest = after,
            None => break,
        }
    }
    if rest.is_empty() {
        return Some((path, None));
    }
    let lower = rest.to_ascii_lowercase();
    if !lower.starts_with(" as ") {
        return None;
    }
    let (alias, end) = identifier(&rest[" as ".len()..])?;
    (end == rest.len() - " as ".len()).then_some((path, Some(alias)))
}

/// `col = expr, ...`, each value compiled by the framework as the select list of a throwaway
/// query, `select <value> as "laravel_cte_set" from "laravel_cte_rs"`.
fn assignments(connection: &Connection, values: &Assignments) -> laravel::Result<Fragment> {
    const ALIAS: &str = "laravel_cte_set";
    const TABLE: &str = "laravel_cte_rs";
    let driver = connection.driver();
    let suffix = format!(
        " as {} from {}",
        quote(driver, ALIAS)?,
        quote(driver, TABLE)?
    );
    let mut set = Fragment::default();
    for (index, (column, value)) in values.0.iter().enumerate() {
        let sql = connection
            .table(TABLE)
            .select(vec![value.clone().alias(ALIAS)])
            .to_sql()?;
        let select = Fragment::from_builder(driver, &sql)?;
        let Some(value) = select
            .as_str()
            .strip_prefix("select ")
            .and_then(|rest| rest.strip_suffix(&suffix))
        else {
            return Err(laravel::Error::msg(format!(
                "laravel-cte-rs can't read the value of `{column}` from {}",
                sql.text()
            )));
        };
        let value = select.slice("select ".len(), "select ".len() + value.len());
        if index > 0 {
            set.push_str(", ");
        }
        // PostgreSQL and SQLite name the updated table once: `set posts.views` is MySQL's.
        let column = match driver {
            Driver::MySql | Driver::MariaDb => quote_path(driver, column)?,
            _ => quote(driver, column.rsplit('.').next().unwrap_or(column))?,
        };
        set.push_str(&column).push_str(" = ").push(&value);
    }
    Ok(set)
}

/// Whether `builder` runs on the default connection, or on `connection` by its name.
///
/// laravel-rust 0.5 has no accessor for the connection a builder names (the README asks for
/// one), so its `Debug` output tells. It fails closed: a bound connection, another name or a
/// `Debug` format this crate doesn't know count as another connection, so a statement never runs
/// on a database its builders didn't name.
fn runs_on<M>(builder: &Builder<M>, connection: Option<&Connection>) -> bool {
    let debug = format!("{builder:?}");
    debug.starts_with("Builder { on: Default,")
        || connection.is_some_and(|connection| {
            debug.starts_with(&format!("Builder {{ on: Named({:?}),", connection.name()))
        })
}

/// `builder`'s select, compiled on `connection` so its dialect is the statement's: the framework
/// compiles `select * from (<select>) as <alias>`, and the select is cut out of it.
///
/// # Errors
///
/// Fails when the builder names another connection than the statement's: an expression always
/// runs on the statement's connection.
pub(crate) fn compile_builder<M>(
    connection: &Connection,
    builder: &Builder<M>,
) -> laravel::Result<Fragment> {
    const ALIAS: &str = "laravel_cte_rs";
    const PREFIX: &str = "select * from (";
    if !runs_on(builder, Some(connection)) {
        return Err(laravel::Error::msg(format!(
            "a query of the statement names another connection than the statement's `{}`: drop its `.connection(..)`, or name `{}`",
            connection.name(),
            connection.name()
        )));
    }
    let driver = connection.driver();
    let sql = connection.table(db::sub(builder.clone(), ALIAS)).to_sql()?;
    let wrapped = Fragment::from_builder(driver, &sql)?;
    let suffix = format!(") as {}", quote(driver, ALIAS)?);
    let Some(select) = wrapped
        .as_str()
        .strip_prefix(PREFIX)
        .and_then(|rest| rest.strip_suffix(&suffix))
    else {
        return Err(laravel::Error::msg(format!(
            "laravel-cte-rs can't read a query's select from {}",
            sql.text()
        )));
    };
    Ok(wrapped.slice(PREFIX.len(), PREFIX.len() + select.len()))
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
fn run(connection: &Connection, sql: Fragment) -> Query<'static> {
    let (text, bindings) = sql.render(connection.driver());
    bindings
        .into_iter()
        .fold(connection.query(AssertSqlSafe(text)), Query::bind)
}

/// `sql` with each value written as a literal of `connection`'s dialect.
fn inline(connection: &Connection, sql: &Fragment) -> laravel::Result<String> {
    sql.inline(|value| {
        let literal = match value {
            Value::Boolean(value) => Literal::from(*value),
            Value::SmallInteger(value) => Literal::from(*value),
            Value::Integer(value) => Literal::from(*value),
            Value::BigInteger(value) => Literal::from(*value),
            Value::UnsignedInteger(value) => Literal::from(*value),
            Value::Real(value) => Literal::from(*value),
            Value::Double(value) => Literal::from(*value),
            Value::Text(value) => Literal::from(value.as_deref()),
            Value::Binary(value) => Literal::from(value.as_deref()),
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
