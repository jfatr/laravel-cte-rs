//! `count` on a query ordered by the position of a column after the first.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db;
use laravel_cte_rs::WithExpressions;

#[laravel::test(app = sqlite)]
async fn count_keeps_a_positional_ordering() -> laravel::Result<()> {
    let count = db::table("posts")
        .order_by(db::raw!("2"))
        .limit(1)
        .with_expression("u", db::table("users"))
        .count()
        .await?;

    assert_eq!(count, 1);
    Ok(())
}
