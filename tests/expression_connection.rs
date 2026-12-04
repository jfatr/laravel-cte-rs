//! An expression whose builder names a connection the statement doesn't run on.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db::{self, col};
use laravel_cte_rs::WithExpressions;

#[laravel::test(app = sqlite)]
async fn expression_naming_another_connection_fails() -> laravel::Result<()> {
    let result = db::table("u")
        .select(["id"])
        .with_expression(
            "u",
            db::table("users")
                .connection("reporting")
                .filter(col("id").gt(2)),
        )
        .get::<Id>()
        .await;

    let error = result.map(|rows| ids(&rows)).unwrap_err();
    assert!(error.to_string().contains("connection"), "{error}");
    Ok(())
}
