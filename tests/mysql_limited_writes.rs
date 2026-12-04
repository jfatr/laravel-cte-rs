//! MySQL writes with a limit or an offset that its `update` and `delete` grammar lacks. They need a
//! server, as `tests/servers.rs`:
//!
//! ```sh
//! DATABASE_URL_MYSQL=mysql://root@127.0.0.1:3306/laravel_cte_test \
//!     cargo test --features database-mysql --test mysql_limited_writes -- --ignored --test-threads=1
//! ```

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db::{self, col};
use laravel_cte_rs::{Assignments, WithExpressions};

/// The crate refuses the write with `message` before it reaches MySQL, and no post changed.
async fn assert_refused(result: laravel::Result<u64>, message: &str) -> laravel::Result<()> {
    let error = result.unwrap_err().to_string();
    assert!(error.contains(message), "{error}");
    assert!(!error.contains("SQL: "), "{error}");
    assert_eq!(
        db::table("posts")
            .order_by("id")
            .pluck::<i64>("views")
            .await?,
        [0, 0]
    );
    assert_eq!(
        db::table("posts").order_by("id").pluck::<i64>("id").await?,
        [1, 2]
    );
    Ok(())
}

#[laravel::test(app = mysql)]
#[ignore = "needs a MySQL server in DATABASE_URL_MYSQL"]
async fn mysql_joined_update_with_a_limit() -> laravel::Result<()> {
    let result = db::table("posts")
        .join("users", col("users.id").eq(col("posts.user_id")))
        .limit(1)
        .with_expression("u", db::table("users"))
        .update(Assignments::new().set("posts.views", 1))
        .await;
    assert_refused(
        result,
        "MySQL doesn't support an ordering or a limit in `update` with joins",
    )
    .await
}

#[laravel::test(app = mysql)]
#[ignore = "needs a MySQL server in DATABASE_URL_MYSQL"]
async fn mysql_delete_with_an_offset() -> laravel::Result<()> {
    let result = db::table("posts")
        .order_by("id")
        .offset(1)
        .with_expression("u", db::table("users"))
        .delete()
        .await;
    assert_refused(result, "MySQL doesn't support an offset in `delete`").await
}
