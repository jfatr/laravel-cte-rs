//! A limited delete on a partitioned PostgreSQL table. It needs a server, as `tests/servers.rs`:
//!
//! ```sh
//! DATABASE_URL_PGSQL=postgres://root@127.0.0.1:5432/laravel_cte_test \
//!     cargo test --features database-postgres --test partitioned_writes -- --ignored --test-threads=1
//! ```

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db::{self, col, sqlx::AssertSqlSafe};
use laravel_cte_rs::WithExpressions;

async fn statement(sql: &str) -> laravel::Result<()> {
    db::default_connection()?
        .query(AssertSqlSafe(sql.to_owned()))
        .statement()
        .await?;
    Ok(())
}

#[laravel::test(app = pgsql)]
#[ignore = "needs a PostgreSQL server in DATABASE_URL_PGSQL"]
async fn pgsql_limited_delete_stays_in_its_partition() -> laravel::Result<()> {
    statement("drop table if exists events").await?;
    statement("create table events (id bigint, kind text) partition by list (kind)").await?;
    statement("create table events_a partition of events for values in ('a')").await?;
    statement("create table events_b partition of events for values in ('b')").await?;
    statement("insert into events (id, kind) values (1, 'a'), (2, 'b')").await?;

    let deleted = db::table("events")
        .filter(col("kind").eq("a"))
        .order_by("id")
        .limit(1)
        .with_expression("u", db::table("users"))
        .delete()
        .await;

    let remaining: Vec<i64> = db::table("events").order_by("id").pluck("id").await?;
    statement("drop table events").await?;
    assert_eq!(remaining, [2], "delete returned {deleted:?}");
    Ok(())
}
