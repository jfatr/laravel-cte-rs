//! A limited delete on SQLite, on a table that declares its own `rowid` column.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db::{self, col, sqlx::AssertSqlSafe};
use laravel_cte_rs::WithExpressions;

#[laravel::test(app = sqlite)]
async fn limited_delete_on_a_table_with_a_rowid_column_deletes_only_the_selected_row()
-> laravel::Result<()> {
    db::default_connection()?
        .query(AssertSqlSafe(
            "create table logs (id integer primary key, rowid integer, note text)".to_owned(),
        ))
        .statement()
        .await?;
    db::default_connection()?
        .query(AssertSqlSafe(
            "insert into logs (id, rowid, note) values (1, 5, 'a'), (2, 5, 'b')".to_owned(),
        ))
        .statement()
        .await?;

    let deleted = db::table("logs")
        .filter(col("id").eq(1))
        .order_by("id")
        .limit(1)
        .with_expression("u", db::table("users"))
        .delete()
        .await;

    let remaining: Vec<i64> = db::table("logs").order_by("id").pluck("id").await?;
    assert_eq!(remaining, [2], "delete returned {deleted:?}");
    Ok(())
}
