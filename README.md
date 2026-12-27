# laravel-cte-rs

Common table expressions (`with`, `with recursive`) for [laravel-rust](https://docs.rs/laravel-rust)
queries, ported from [`staudenmeir/laravel-cte`](https://github.com/staudenmeir/laravel-cte).

`with_expression`, `with_recursive_expression` and their siblings work on any `db::Builder`, table or
model query, and run selects, inserts, updates and deletes with a `with` clause on SQLite 3.35+,
PostgreSQL 14+, MySQL 8 and MariaDB 10.5.2+.

```toml
[dependencies]
laravel = { package = "laravel-rust", version = "0.7", features = ["database-sqlite"] }
laravel-cte-rs = "0.5"
```

For Laravel Rust 0.5 applications, keep `laravel-cte-rs` on the 0.4.x series.

Requires Rust 1.99 and laravel-rust 0.7. The dependency on laravel-rust is a caret requirement, so
it combines with any 0.7.x application. An application still on laravel-rust 0.4 uses
`laravel-cte-rs = "0.3"` (0.3.0), and one on laravel-rust 0.3 uses `laravel-cte-rs = "0.2"` (0.2.1).
The crate's `database-sqlite` (default), `database-postgres` and `database-mysql` features only matter
when it is built on its own; an application already picks its driver on its own `laravel` dependency.

## Usage

### Select queries

Bring `WithExpressions` into scope and pass a query builder or SQL. PHP's closure form is a builder
here: build the query and pass it.

```rust,ignore
use laravel::db::{self, col};
use laravel_cte_rs::WithExpressions;

#[derive(db::FromRow)]
struct Row {
    id: i64,
    name: String,
}

let rows: Vec<Row> = db::table("p")
    .select(("p.id", "u.name"))
    .join("u", col("u.id").eq(col("p.user_id")))
    .with_expression("p", db::table("posts"))
    .with_expression("u", db::table("users").filter(col("active").eq(true)))
    .get()
    .await?;
```

`with_expression` returns a `CteQuery`, which runs the statement: `get::<T>()`, `first::<T>()`,
`count()`, `insert_using`, `update`, `delete`, and `to_sql()` / `into_query()` for anything else. On
MySQL, `count()` of an ordered join of tables that share a column name needs a select list. Add
the builder's clauses before the first `with_*` call, or afterwards with `.scope(|query| ...)`.

### Recursive expressions

```rust,ignore
use laravel_cte_rs::{Expression, WithExpressions};

let tree: Vec<User> = db::table("tree")
    .with_recursive_expression(
        "tree",
        Expression::union_all(
            db::table("users").filter(col("parent_id").is_null()),
            db::table("users")
                .select(["users.*"])
                .join("tree", col("tree.id").eq(col("users.parent_id"))),
        ),
    )
    .get()
    .await?;
```

`Expression::union_all(anchor, recursive)` (or `Expression::union`) joins the two halves as SQL
expects. PHP writes `$anchor->unionAll($recursive)`; laravel-rust's `db::union_all` parenthesizes
each query (and on SQLite reads each one from a subquery), where no database accepts a recursive
reference.

### Materialized expressions

```rust,ignore
db::table("p")
    .with_materialized_expression("p", db::table("posts"))
    .with_non_materialized_expression("u", db::table("users"))
```

PostgreSQL and SQLite only; MySQL and MariaDB fail before the query runs.

### Custom columns, and every option at once

PHP's optional arguments are methods of `Cte`, which `with_cte` adds:

```rust,ignore
use laravel_cte_rs::{Cte, Cycle, Search};

let numbers: Vec<Number> = db::table("numbers")
    .with_cte(
        Cte::recursive("numbers", "select 1 union all select number + 1 from numbers where number < 10")
            .columns(["number"]),
    )
    .get()
    .await?;
```

`Cte::new(name, query)` / `Cte::recursive(name, query)` take `.columns([...])`, `.materialized()`,
`.not_materialized()`, `.cycle(Cycle)` and `.search(Search)`.

Raw SQL with values takes the connection's placeholders: `?`, or `$1`, `$2`... numbered from 1
within the expression on PostgreSQL, as in `Expression::raw("select * from users where votes > $1", [100])`.

### Cycle detection

```rust,ignore
db::table("tree").with_recursive_expression_and_cycle_detection(
    "tree",
    query,
    Cycle::new(["id"]).mark("is_cycle").path("path"), // mark and path: PostgreSQL only
)
```

PostgreSQL compiles `cycle "id" set "is_cycle" using "path"`, MariaDB `cycle id restrict`.
MySQL and SQLite have no cycle detection and fail before the query runs.

PostgreSQL also orders a recursive expression's rows with
`Cte::recursive(..).search(Search::depth_first(["id"], "ord"))` (or `breadth_first`), which the PHP
package doesn't offer.

### Recursion limit

```rust,ignore
db::table("numbers").with_recursive_expression("numbers", query).recursion_limit(1000)
```

MySQL compiles the hint `/*+ SET_VAR(cte_max_recursion_depth = 1000) */` and fails past it; MariaDB
compiles `set statement max_recursive_iterations = 1000 for ...` and stops there. PostgreSQL and SQLite
have no limit and fail before the query runs. The limit applies to a whole statement, so a query
nested in an expression, `into_source` or `to_inline_sql` can't take one. (PHP compiles only SQL Server's
`option (maxrecursion n)`.)

### Insert, update and delete queries

```rust,ignore
use laravel_cte_rs::{Assignments, WithExpressions};

db::table("profiles")
    .with_expression("u", db::table("users").select(["id", "name"]))
    .insert_using(["user_id", "name"], db::table("u"))
    .await?;

db::table("posts")
    .with_expression("u", db::table("users").filter(col("id").gt(1)))
    .update(Assignments::new().set("views", db::raw!("(select count(*) from u)")))
    .await?;

db::table("profiles")
    .filter(col("user_id").is_in(db::table("u").select(["id"])))
    .with_expression("u", db::table("users").filter(col("active").eq(false)))
    .delete()
    .await?;
```

- An update or delete with joins, an ordering or a limit updates the rows whose `rowid` (SQLite;
  `_rowid_` or `oid` when a column shadows it) or `tableoid` and `ctid` (PostgreSQL, where a `ctid`
  repeats across partitions) the query selects, as Laravel does. MySQL compiles joins as a
  multi-table update or delete, which takes no ordering or limit, and no MySQL update or delete
  takes an offset: those fail before the statement runs.
- MariaDB has no `with` before `update` or `delete`, and fails before the statement runs (the PHP
  package skips those tests on MariaDB).
- `insert_using` compiles `with ... insert into ...` on PostgreSQL and SQLite and
  `insert into ... with ...` on MySQL and MariaDB.

### Lost connections

Since 0.5, laravel-rust runs a query once more when its connection drops, and that covers every
statement of this crate, writes included. The server may have committed the first run before its reply was
lost, so outside a transaction:

- `insert_using` can insert its rows twice, unless a unique index stops the second run, which then fails.
- `update` can apply a relative value twice (`views + 1`). Setting a fixed value is safe to repeat.
- `update` and `delete` with a limit can take the next rows too: `limit(1)` can delete two.
- The count returned is the second run's: `delete` can return 0 though it deleted the rows.

Run a write that must not repeat in a transaction. Nothing is repeated there: the statement fails
(`db::is_lost_connection` recognizes the error) and the server rolls it back.

```rust,ignore
db::transaction(async |_tx| {
    db::table("jobs")
        .order_by("id")
        .limit(1)
        .with_expression("u", db::table("users"))
        .delete()
        .await
})
.await?;
```

For a query with `.connection(name)`, open it on that connection: `db::connection(name)?.transaction(..)`.
If the connection drops during the commit itself, the transaction still fails, and only the database can
tell whether it was committed.

### Vector searches

Pass an embedding to `similar_to`, `cosine_distance` or `db::vector`, not a text. laravel-rust 0.5 embeds a
text only when its own query runs, and `Builder::to_sql` leaves it out, so this crate fails before the
statement runs rather than search for nothing. Embed the text first, with laravel-rust's `ai` feature:

```rust,ignore
let wine = laravel::ai::embed("wineries in Napa").for_query().await?.embedding;

let rows: Vec<Document> = db::table("documents")
    .similar_to("embedding", &*wine, 0.4)
    .with_expression("u", db::table("users").filter(col("active").eq(true)))
    .get()
    .await?;
```

A query that joins the expression with `into_source` (see [Eloquent](#eloquent)) runs in the framework, and
takes a text.

### Eloquent

Model queries take the same methods, and `get::<User>()` reads the rows into models:

```rust,ignore
let users: Vec<User> = User::query()
    .filter(User::id.is_in(db::table("u").select(["id"])))
    .with_expression("u", db::table("users").filter(col("followers").gt(10)))
    .get()
    .await?;
```

The statement runs as raw SQL, so the builder's eager loads (`with`, `with_count`) don't run. Load
the relations on the models you read with `load` (or `load_missing`, `load_count`...) from
`laravel::model::ModelList`, which queries each model's own connection:

```rust,ignore
use laravel::model::ModelList;

let mut posts: Vec<Post> = db::table("p")
    .with_expression("p", db::table("posts"))
    .get()
    .await?;
posts.load(Post::user).await?;
```

Or join the expression to the model query as a derived table, so its own eager loads run;
`into_source` writes the expression's values as literals:

```rust,ignore
let tree = db::table("tree").select(["id"]).with_recursive_expression("tree", query);

let posts = Post::query()
    .join(tree.into_source("tree")?, col("tree.id").eq(Post::user_id))
    .with(Post::user)
    .get()
    .await?;
```

A model query compiles its columns as `*` through `to_sql`, so inside a join (such as the recursive
half of a tree) select the table's own columns with `db::table("users").select(["users.*"])`.

## How it works

laravel-rust 0.5 has no clause before `select` and no way to extend its compiler, so the crate
compiles the builder with the public `Builder::to_sql`, writes the `with` clause before it, and runs
the statement with `Connection::query` on the connection that `CteQuery::connection(name)` names,
or the default one (`db::using_connection` and open transactions apply). Every builder, expressions
included, is compiled for that connection. laravel-rust can't tell the crate which connection a
builder names, so a builder with its own connection (`db::table(..).connection(name)`, or a model
with `#[model(connection = ..)]`) fails unless `CteQuery::connection(name)` names it again, and an
expression whose builder names another connection than the statement's fails. The placeholders of each expression
and of the query are numbered again for the whole statement (`$1`, `$2`... on PostgreSQL).

For `update` and `delete`, laravel-rust can't compile those statements to text, so the crate cuts the
query's compiled select at its `from` and `where` (outside literals, quoted names and parentheses)
and refuses anything it can't rewrite exactly: `distinct`, `group by`, `having`, a union, a row lock,
or a source that isn't a plain table. The assignments are compiled as the select list of a throwaway query.

## Compared with laravel-cte (PHP)

| Feature | PHP | This crate |
| --- | --- | --- |
| `withExpression` | ✓ | ✓ `with_expression` |
| `withRecursiveExpression` | ✓ | ✓ `with_recursive_expression` |
| `withMaterializedExpression` / `withNonMaterializedExpression` | ✓ (compiled on every database) | ✓ (PostgreSQL and SQLite; an error on MySQL and MariaDB) |
| `withRecursiveExpressionAndCycleDetection` | ✓ PostgreSQL, MariaDB | ✓ PostgreSQL, MariaDB (`Cycle`); an error elsewhere |
| Custom columns (third argument) | ✓ | ✓ `Cte::columns` |
| Query as a builder, a closure or SQL | ✓ | builder, `CteQuery` (nested `with`) or SQL; no closure (pass the builder) |
| Values in raw SQL | via the builder | `Expression::raw(sql, values)` |
| Recursive union of two builders | `$anchor->unionAll($recursive)` | `Expression::union_all(anchor, recursive)` |
| `search depth/breadth first` | — | ✓ PostgreSQL (`Search`) |
| `recursionLimit` | SQL Server only | MySQL (`SET_VAR` hint) and MariaDB (`max_recursive_iterations`); an error on PostgreSQL and SQLite |
| Expressions on a union (`unionExpressions`) | ✓ | ✓ (`db::union_all([...]).with_expression(..)`) |
| `insertUsing` | ✓ | ✓ `insert_using` |
| `update` | ✓ | ✓ `update(Assignments)` |
| `update` / `delete` with joins or a limit | ✓ | ✓ (`rowid` / `ctid` on SQLite and PostgreSQL; MySQL multi-table) |
| Repeating a statement after a lost connection, outside transactions | ✓ | ✓ (see [Lost connections](#lost-connections)) |
| `updateFrom` (PostgreSQL) | ✓ | — (an update with joins uses `ctid` instead) |
| `delete` | ✓ | ✓ `delete` |
| Eloquent: rows read into models | ✓ | ✓ `get::<Model>()` (`FromRow`) |
| Eloquent: eager loads on a query with expressions | ✓ | `load` on the models read, or join the expression with `into_source` (see above) |
| `Model::from('tree')` | ✓ | — (laravel-rust models can't change their table; use `db::table("tree")` and read models) |
| Relation macros, `paginate`, `chunk`, `cursor` on the query | ✓ | — (`get`, `first`, `count`, `into_query`; `into_query` streams with `cursor`) |
| SQL Server, Oracle, SingleStore | ✓ | — (laravel-rust has no such driver) |
| Lumen | ✓ | — |

## What laravel-rust is missing

These would let the crate drop its SQL rewriting and keep the builder's own eager loads. Each is a framework API, not
something this crate can add:

- **The connection a builder names** (`Builder::connection_name`), so a builder's own connection
  could run the statement instead of failing.
- **A `with` clause on `db::Builder`** (or a hook to prefix a compiled statement), so model queries
  could run through their own `get`, `paginate` and eager loads.
- **A source for model queries** (`Builder<M>::from(source)`, Laravel's `Model::from('tree')`).
- **`to_sql` for `update`, `delete` and `insert_using`**, so the crate wouldn't cut the select apart.
- **The texts of a vector search in `db::Sql`** (today they're in a private field), so the crate could
  embed them instead of refusing them.
- **A runtime `Raw` with bound values** (`db::raw!` takes run-time SQL only without bindings), so
  `into_source` could bind instead of writing literals. Dates, decimals and JSON can't be written as
  literals today and fail there.

## Development

`scripts/check` runs every check a change must pass: formatting, clippy with `-D warnings`, the unit
and integration tests (in-memory SQLite), doctests, docs and `cargo publish --dry-run`. The ignored tests
(`tests/servers.rs`, `tests/lost_connection.rs`, `tests/vector_searches.rs` and others) need a PostgreSQL,
MySQL or MariaDB server; each file's header shows how to run them. See [`AGENTS.md`](AGENTS.md) for the
conventions.
