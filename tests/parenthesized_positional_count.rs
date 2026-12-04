//! `count` on a query ordered by a parenthesized column position, which SQLite reads as a position.

#![allow(missing_docs)]

mod common;

use laravel::db;
use laravel_cte_rs::WithExpressions;

#[laravel::test(app = common::sqlite)]
async fn count_keeps_a_parenthesized_positional_ordering() -> laravel::Result<()> {
    let count = db::table("posts")
        .order_by(db::raw!("(2)"))
        .limit(1)
        .with_expression("u", db::table("users"))
        .count()
        .await?;

    assert_eq!(count, 1);
    Ok(())
}
