//! `count` on PostgreSQL for a query whose ordering holds an aggregate, which groups its rows into
//! one. It needs a server, as `tests/servers.rs`:
//!
//! ```sh
//! DATABASE_URL_PGSQL=postgres://root@127.0.0.1:5432/laravel_cte_test \
//!     cargo test --features database-postgres --test aggregate_order_count -- --ignored --test-threads=1
//! ```

#![allow(missing_docs)]

mod common;

use laravel::db;
use laravel_cte_rs::WithExpressions;

#[derive(db::FromRow)]
struct One {
    #[allow(dead_code)]
    one: i32,
}

#[laravel::test(app = common::pgsql)]
#[ignore = "needs a PostgreSQL server in DATABASE_URL_PGSQL"]
async fn pgsql_count_matches_the_rows_of_an_aggregate_ordering() -> laravel::Result<()> {
    let query = db::table("posts")
        .select([db::raw!("1").alias("one")])
        .order_by(db::raw!("count(*)"))
        .with_expression("u", db::table("users"));

    let rows: Vec<One> = query.get().await?;
    assert_eq!(query.count().await?, rows.len() as u64);
    Ok(())
}
