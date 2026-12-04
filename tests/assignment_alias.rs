//! An update whose value holds the spelling of the alias the assignments are compiled with.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db;
use laravel_cte_rs::{Assignments, WithExpressions};

#[laravel::test(app = sqlite)]
async fn update_value_with_an_inner_alias_named_like_the_assignment_marker() -> laravel::Result<()>
{
    let updated = db::table("posts")
        .with_expression("u", db::table("users"))
        .update(Assignments::new().set("views", db::raw!("(select 7 as `laravel_cte_set_0`)")))
        .await?;

    assert_eq!(updated, 2);
    assert_eq!(
        db::table("posts")
            .order_by("id")
            .pluck::<i64>("views")
            .await?,
        [7, 7]
    );
    Ok(())
}
