//! A limited delete on SQLite, on a temporary table that declares its own `rowid` column and hides a
//! main table of the same name.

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

#[laravel::test(app = sqlite)]
async fn limited_delete_on_a_temporary_table_with_a_rowid_column() -> laravel::Result<()> {
    statement("create table logs (id integer primary key, note text)").await?;
    statement("create temp table logs (id integer primary key, rowid integer, note text)").await?;
    statement("insert into temp.logs (id, rowid, note) values (1, 5, 'a'), (2, 5, 'b')").await?;

    let deleted = db::table("logs")
        .filter(col("id").eq(1))
        .order_by("id")
        .limit(1)
        .with_expression("u", db::table("users"))
        .delete()
        .await;

    let remaining: Vec<i64> = db::table(db::raw!("temp.logs"))
        .order_by("id")
        .pluck("id")
        .await?;
    match deleted {
        Ok(_) => assert_eq!(remaining, [2]),
        Err(error) => assert_eq!(remaining, [1, 2], "{error}"),
    }
    Ok(())
}
