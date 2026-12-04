//! Inserts, updates and deletes with common table expressions, on in-memory SQLite.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db::{self, col};
use laravel_cte_rs::{Assignments, WithExpressions};

async fn post_column(column: &str) -> laravel::Result<Vec<i64>> {
    db::table("posts").order_by("id").pluck(column).await
}

#[laravel::test(app = sqlite)]
async fn insert_using() -> laravel::Result<()> {
    let source = db::table("users")
        .select([
            db::raw!("(select max(id) from posts) + id").alias("id"),
            col("id").alias("user_id"),
            db::raw!("'Copied'").alias("title"),
            db::raw!("1").alias("views"),
        ])
        .filter(col("id").gt(2));

    let inserted = db::table("posts")
        .with_expression("u", source)
        .insert_using(["id", "user_id", "title", "views"], db::table("u"))
        .await?;

    assert_eq!(inserted, 2);
    assert_eq!(
        db::table("posts")
            .order_by("user_id")
            .pluck::<i64>("user_id")
            .await?,
        [1, 2, 3, 4]
    );
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn insert_using_needs_one_table() -> laravel::Result<()> {
    let error = db::table("posts")
        .filter(col("id").eq(1))
        .with_expression("u", db::table("users"))
        .insert_using(["id"], db::table("u").select(["id"]))
        .await
        .unwrap_err();

    assert!(
        error.to_string().contains("reads from one table"),
        "{error}"
    );
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn update() -> laravel::Result<()> {
    let queries = record_queries();
    let updated = db::table("posts")
        .with_expression("u", db::table("users").filter(col("id").gt(1)))
        .update(
            Assignments::new()
                .set("views", db::raw!("(select count(*) from u)"))
                .set("title", "Counted"),
        )
        .await?;

    assert_eq!(updated, 2);
    assert_eq!(
        take(&queries),
        [
            "with `u` as (select * from `users` where `id` > ?) update `posts` set `views` = (select count(*) from u), `title` = ?"
        ]
    );
    assert_eq!(post_column("views").await?, [3, 3]);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn update_with_join() -> laravel::Result<()> {
    db::table("posts")
        .join("u", col("u.id").eq(col("posts.user_id")))
        .with_expression("u", db::table("users").filter(col("id").gt(1)))
        .update(Assignments::new().set("views", 1))
        .await?;

    assert_eq!(post_column("views").await?, [0, 1]);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn update_with_limit() -> laravel::Result<()> {
    db::table("posts")
        .filter(col("user_id").is_in(db::table("u").select(["id"])))
        .order_by("id")
        .limit(1)
        .with_expression("u", db::table("users").filter(col("id").gt(0)))
        .update(Assignments::new().set("views", 1))
        .await?;

    assert_eq!(post_column("views").await?, [1, 0]);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn delete() -> laravel::Result<()> {
    let deleted = db::table("posts")
        .filter(col("user_id").is_in(db::table("u").select(["id"])))
        .with_expression("u", db::table("users").filter(col("id").gt(1)))
        .delete()
        .await?;

    assert_eq!(deleted, 1);
    assert_eq!(post_column("user_id").await?, [1]);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn delete_with_join() -> laravel::Result<()> {
    db::table("posts")
        .join("users", col("users.id").eq(col("posts.user_id")))
        .filter(col("user_id").is_in(db::table("u").select(["id"])))
        .with_expression("u", db::table("users").filter(col("id").gt(1)))
        .delete()
        .await?;

    assert_eq!(post_column("user_id").await?, [1]);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn delete_with_limit() -> laravel::Result<()> {
    db::table("posts")
        .filter(col("user_id").is_in(db::table("u").select(["id"])))
        .order_by("id")
        .limit(1)
        .with_expression("u", db::table("users").filter(col("id").gt(0)))
        .delete()
        .await?;

    assert_eq!(post_column("user_id").await?, [2]);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn grouped_queries_are_refused() -> laravel::Result<()> {
    let error = db::table("posts")
        .group_by(["user_id"])
        .with_expression("u", db::table("users"))
        .delete()
        .await
        .unwrap_err();

    assert!(error.to_string().contains("`group by`"), "{error}");
    assert_eq!(post_column("id").await?, [1, 2]);
    Ok(())
}
