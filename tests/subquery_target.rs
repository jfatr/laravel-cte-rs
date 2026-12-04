//! A write whose table is an aliased subquery fails before it reaches the database.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db::{self, col};
use laravel_cte_rs::WithExpressions;

#[laravel::test(app = sqlite)]
async fn delete_from_an_aliased_subquery_is_refused() -> laravel::Result<()> {
    let error = db::table(db::sub(db::table("posts"), "p"))
        .filter(col("p.id").eq(1))
        .with_expression("u", db::table("users"))
        .delete()
        .await
        .unwrap_err();

    assert!(error.to_string().contains("isn't a plain table"), "{error}");
    assert_eq!(
        db::table("posts").order_by("id").pluck::<i64>("id").await?,
        [1, 2]
    );
    Ok(())
}
