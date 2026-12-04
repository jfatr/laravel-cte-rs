//! An expression name holding U+E000, the character the crate keeps for placeholders.

#![allow(missing_docs)]
// `#[laravel::test]` takes async functions, also those that only compile SQL.
#![allow(clippy::unused_async)]

mod common;

use common::*;
use laravel::db;
use laravel_cte_rs::WithExpressions;

#[laravel::test(app = sqlite)]
async fn expression_name_with_the_placeholder_character_fails_without_a_panic()
-> laravel::Result<()> {
    let name = "u\u{E000}";
    let error = db::table("users")
        .with_expression(name, db::table("users"))
        .to_inline_sql()
        .unwrap_err();
    assert!(error.to_string().contains("U+E000"), "{error}");
    Ok(())
}
