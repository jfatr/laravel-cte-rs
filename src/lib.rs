//! Common table expressions (`with`, `with recursive`) for [laravel-rust](https://docs.rs/laravel-rust)
//! queries, ported from [`staudenmeir/laravel-cte`](https://github.com/staudenmeir/laravel-cte).
//!
//! [`WithExpressions`] adds `with_expression`, `with_recursive_expression` and their siblings to
//! any `db::Builder`. Each returns a [`CteQuery`], which runs selects, inserts, updates and
//! deletes with a `with` clause on SQLite, PostgreSQL, MySQL 8 and MariaDB.
//!
//! ```no_run
//! use laravel::db::{self, col};
//! use laravel_cte_rs::{Expression, WithExpressions};
//!
//! # async fn example() -> laravel::Result<()> {
//! #[derive(db::FromRow)]
//! struct User {
//!     id: i64,
//!     parent_id: Option<i64>,
//! }
//!
//! // Every user under user 1, at any depth.
//! let tree: Vec<User> = db::table("tree")
//!     .with_recursive_expression(
//!         "tree",
//!         Expression::union_all(
//!             db::table("users").filter(col("id").eq(1)),
//!             db::table("users")
//!                 .select(["users.*"])
//!                 .join("tree", col("tree.id").eq(col("users.parent_id"))),
//!         ),
//!     )
//!     .get()
//!     .await?;
//! # Ok(()) }
//! ```

mod cte;
mod query;
mod sql;

pub use cte::{Cte, Cycle, Expression, Search};
pub use query::{Assignments, CompiledSql, CteQuery, WithExpressions};
