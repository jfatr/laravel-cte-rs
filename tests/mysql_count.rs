//! `count` on MySQL for a join whose tables share column names. It needs a server, as
//! `tests/servers.rs`:
//!
//! ```sh
//! DATABASE_URL_MYSQL=mysql://root@127.0.0.1:3306/laravel_cte_test \
//!     cargo test --features database-mysql --test mysql_count -- --ignored --test-threads=1
//! ```

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db::{self, col};
use laravel_cte_rs::WithExpressions;

#[laravel::test(app = mysql)]
#[ignore = "needs a MySQL server in DATABASE_URL_MYSQL"]
async fn mysql_count_of_a_join_with_shared_column_names() -> laravel::Result<()> {
    let count = db::table("posts")
        .join("u", col("u.id").eq(col("posts.user_id")))
        .with_expression("u", db::table("users"))
        .count()
        .await?;

    assert_eq!(count, 2);
    Ok(())
}
