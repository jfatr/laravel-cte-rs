//! Model queries with common table expressions, on in-memory SQLite: PHP's `EloquentTest`.

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db::{self, col};
use laravel::model::ModelList;
use laravel_cte_rs::{Assignments, Expression, WithExpressions};

fn tree() -> Expression {
    Expression::union_all(
        User::query().filter(User::parent_id.eq(None::<i64>)),
        // `to_sql` compiles a model query's columns as `*`, which a join widens: select the
        // model's own columns with a table query.
        db::table("users")
            .select(["users.*"])
            .join("tree", col("tree.id").eq(col("users.parent_id"))),
    )
}

#[laravel::test(app = sqlite)]
async fn with_expression_on_a_model_query() -> laravel::Result<()> {
    let users: Vec<User> = User::query()
        .filter(User::id.is_in(db::table("u").select(["id"])))
        .order_by(User::id)
        .with_expression("u", db::table("users").filter(col("followers").gt(10)))
        .get()
        .await?;

    assert_eq!(
        users.iter().map(|user| user.id).collect::<Vec<_>>(),
        [2, 3, 4]
    );
    assert_eq!(users[0].name, "Bob");
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn with_recursive_expression_reads_models() -> laravel::Result<()> {
    let users: Vec<User> = db::table("tree")
        .order_by("id")
        .with_recursive_expression("tree", tree())
        .get()
        .await?;

    assert_eq!(
        users.iter().map(|user| user.id).collect::<Vec<_>>(),
        [1, 2, 3, 4]
    );
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn a_model_query_joins_the_expression_and_keeps_its_eager_loads() -> laravel::Result<()> {
    let descendants = db::table("tree").select(["id"]).with_recursive_expression(
        "tree",
        Expression::union_all(
            User::query().filter(User::id.eq(2)),
            db::table("users")
                .select(["users.*"])
                .join("tree", col("tree.id").eq(col("users.parent_id"))),
        ),
    );
    let posts = Post::query()
        .join(
            descendants.into_source("tree")?,
            col("tree.id").eq(Post::user_id),
        )
        .with(Post::user)
        .get()
        .await?;

    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].user.try_loaded().unwrap().name, "Bob");
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn model_update_and_delete() -> laravel::Result<()> {
    Post::query()
        .filter(Post::user_id.is_in(db::table("u").select(["id"])))
        .with_expression("u", User::query().filter(User::followers.ge(20)))
        .update(Assignments::new().set("views", 5))
        .await?;
    assert_eq!(
        Post::query()
            .order_by(Post::id)
            .pluck::<_, i64>(Post::views)
            .await?,
        [0, 5]
    );

    Post::query()
        .filter(Post::user_id.is_in(db::table("u").select(["id"])))
        .with_expression("u", User::query().filter(User::followers.ge(20)))
        .delete()
        .await?;
    assert_eq!(Post::query().count().await?, 1);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn models_read_with_expressions_load_their_relations() -> laravel::Result<()> {
    let mut posts: Vec<Post> = db::table("p")
        .order_by("id")
        .with_expression("p", db::table("posts"))
        .get()
        .await?;
    posts.load(Post::user).await?;

    assert!(!posts.is_empty());
    for post in &posts {
        assert_eq!(post.user.try_loaded().unwrap().id, post.user_id);
    }
    Ok(())
}
