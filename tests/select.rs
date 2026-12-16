//! Selects with common table expressions, on in-memory SQLite: PHP's `QueryTest` and more.

#![allow(missing_docs)]
// `#[laravel::test]` takes async functions, also those that only compile SQL.
#![allow(clippy::unused_async)]

mod common;

use common::*;
use laravel::db::{self, AssertSqlSafe, col};
use laravel_cte_rs::{Cte, Cycle, Expression, Search, WithExpressions};

#[laravel::test(app = sqlite)]
async fn with_expression() -> laravel::Result<()> {
    let rows: Vec<Id> = db::table("u")
        .select(["u.id"])
        .join("p", col("p.user_id").eq(col("u.id")))
        .order_by("u.id")
        .with_expression("u", db::table("users"))
        .with_expression("p", db::table("posts"))
        .get()
        .await?;

    assert_eq!(ids(&rows), [1, 2]);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn with_recursive_expression_from_sql_with_columns() -> laravel::Result<()> {
    let rows: Vec<Number> = db::table("numbers")
        .with_cte(
            Cte::recursive(
                "numbers",
                "select 1 union all select number + 1 from numbers where number < 3",
            )
            .columns(["number"]),
        )
        .get()
        .await?;

    assert_eq!(
        rows,
        [
            Number { number: 1 },
            Number { number: 2 },
            Number { number: 3 }
        ]
    );
    Ok(())
}

fn descendants_of_ann() -> Expression {
    Expression::union_all(
        db::table("users").filter(col("id").eq(1)),
        db::table("users")
            .select(["users.*"])
            .join("tree", col("tree.id").eq(col("users.parent_id"))),
    )
}

#[laravel::test(app = sqlite)]
async fn with_recursive_expression_from_builders() -> laravel::Result<()> {
    let queries = record_queries();
    let rows: Vec<Id> = db::table("tree")
        .order_by("id")
        .with_recursive_expression("tree", descendants_of_ann())
        .get()
        .await?;

    assert_eq!(ids(&rows), [1, 2, 3]);
    assert_eq!(
        take(&queries),
        [
            "with recursive `tree` as (select * from `users` where `id` = ? union all select `users`.* from `users` \
          inner join `tree` on `tree`.`id` = `users`.`parent_id`) select * from `tree` order by `id` asc"
        ]
    );
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn recursive_keyword_covers_every_expression() -> laravel::Result<()> {
    let sql = db::table("tree")
        .with_expression(
            "roots",
            db::table("users").filter(col("parent_id").is_null()),
        )
        .with_recursive_expression("tree", descendants_of_ann())
        .to_sql()?;

    assert!(sql.text().starts_with(
        "with recursive `roots` as (select * from `users` where `parent_id` is null), `tree` as ("
    ));
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn with_materialized_expression() -> laravel::Result<()> {
    let query = db::table("u")
        .select(["u.id"])
        .with_materialized_expression("u", db::table("users"));

    assert!(
        query
            .to_sql()?
            .text()
            .starts_with("with `u` as materialized (select")
    );
    assert_eq!(ids(&query.get().await?), [1, 2, 3, 4]);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn with_non_materialized_expression() -> laravel::Result<()> {
    let query = db::table("u")
        .select(["u.id"])
        .with_non_materialized_expression("u", db::table("users"));

    assert!(
        query
            .to_sql()?
            .text()
            .starts_with("with `u` as not materialized (select")
    );
    assert_eq!(ids(&query.get().await?), [1, 2, 3, 4]);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn sqlite_refuses_cycle_detection_search_and_recursion_limits() -> laravel::Result<()> {
    let cycle = db::table("tree").with_recursive_expression_and_cycle_detection(
        "tree",
        descendants_of_ann(),
        Cycle::new(["id"]),
    );
    let error = cycle.get::<Id>().await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("doesn't support cycle detection"),
        "{error}"
    );

    let search = db::table("tree").with_cte(
        Cte::recursive("tree", descendants_of_ann()).search(Search::depth_first(["id"], "ord")),
    );
    assert!(
        search
            .to_sql()
            .unwrap_err()
            .to_string()
            .contains("`search` clauses")
    );

    let limited = db::table("tree")
        .with_recursive_expression("tree", descendants_of_ann())
        .recursion_limit(10);
    assert!(
        limited
            .to_sql()
            .unwrap_err()
            .to_string()
            .contains("no recursion limit")
    );
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn outer_union() -> laravel::Result<()> {
    let rows: Vec<Id> = db::union_all([
        db::table("u").select(["id"]).filter(col("id").eq(1)),
        db::table("u").select(["id"]).filter(col("id").eq(2)),
    ])
    .order_by("id")
    .with_expression("u", db::table("users"))
    .get()
    .await?;

    assert_eq!(ids(&rows), [1, 2]);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn values_bind_in_order_across_expressions_and_the_query() -> laravel::Result<()> {
    let rows: Vec<Id> = db::table("u")
        .filter(col("id").ne(3))
        .order_by("id")
        .with_expression("u", db::table("users").filter(col("followers").ge(20)))
        .with_expression("raw", Expression::raw("select ? as number", [7]))
        .scope(|query| query.filter(col("id").lt(db::table("raw").select(["number"]))))
        .get()
        .await?;

    assert_eq!(ids(&rows), [2, 4]);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn a_cte_query_nests_as_an_expression() -> laravel::Result<()> {
    let inner = db::table("a").with_expression("a", db::table("users").filter(col("id").gt(2)));
    let rows: Vec<Id> = db::table("b")
        .order_by("id")
        .with_expression("b", inner)
        .get()
        .await?;

    assert_eq!(ids(&rows), [3, 4]);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn first_and_count() -> laravel::Result<()> {
    let query = db::table("tree")
        .order_by(col("id").desc())
        .with_recursive_expression("tree", descendants_of_ann());

    assert_eq!(query.first::<Id>().await?, Some(Id { id: 3 }));
    assert_eq!(query.count().await?, 3);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn into_query_reads_raw_rows() -> laravel::Result<()> {
    let total: Option<i64> = db::table("u")
        .select([db::raw!("sum(followers)").alias("total")])
        .with_expression("u", db::table("users"))
        .into_query()?
        .scalar()
        .await?;

    assert_eq!(total, Some(100));
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn inline_sql_writes_values_as_literals() -> laravel::Result<()> {
    let sql = db::table("u")
        .filter(col("name").eq("O'Neil"))
        .with_expression("u", db::table("users").filter(col("id").gt(1)))
        .to_inline_sql()?;

    assert_eq!(
        sql,
        "with `u` as (select * from `users` where `id` > 1) select * from `u` where `name` = 'O''Neil'"
    );
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn a_builder_with_its_own_connection_needs_it_named_again() -> laravel::Result<()> {
    let query = || {
        db::table("u")
            .connection("sqlite")
            .with_expression("u", db::table("users"))
    };
    let error = query().get::<Id>().await.unwrap_err();
    assert!(
        error.to_string().contains("CteQuery::connection"),
        "{error}"
    );

    assert_eq!(query().connection("sqlite").get::<Id>().await?.len(), 4);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn builders_compile_for_the_statement_connection() -> laravel::Result<()> {
    // The query names a connection that doesn't exist: `connection` names the statement's again,
    // and the expression names the same one.
    let rows: Vec<Id> = db::table("u")
        .connection("missing")
        .select(["id"])
        .with_expression(
            "u",
            db::table("users")
                .connection("sqlite")
                .filter(col("id").gt(2)),
        )
        .connection("sqlite")
        .get()
        .await?;
    assert_eq!(ids(&rows), [3, 4]);
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn a_nested_query_takes_no_recursion_limit() -> laravel::Result<()> {
    let inner = || {
        db::table("u")
            .with_expression("u", db::table("users"))
            .recursion_limit(10)
    };
    let error = db::table("v")
        .with_expression("v", inner())
        .to_sql()
        .unwrap_err();
    assert!(error.to_string().contains("whole statement"), "{error}");
    let error = inner().into_source("t").unwrap_err();
    assert!(error.to_string().contains("whole statement"), "{error}");
    let error = inner().to_inline_sql().unwrap_err();
    assert!(error.to_string().contains("whole statement"), "{error}");
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn count_of_a_join_selects_no_columns() -> laravel::Result<()> {
    let queries = record_queries();
    let count = db::table("posts")
        .join("u", col("u.id").eq(col("posts.user_id")))
        .with_expression("u", db::table("users"))
        .count()
        .await?;
    assert_eq!(count, 2);
    let recorded = take(&queries);
    assert!(
        recorded
            .iter()
            .any(|sql| sql.contains("from (select null from \"posts\"")
                || sql.contains("from (select null from `posts`")),
        "{recorded:?}"
    );
    Ok(())
}

#[laravel::test(app = sqlite)]
async fn inline_ulids_follow_the_framework_binding_format() -> laravel::Result<()> {
    let id: laravel::str::Ulid = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
    db::table("users")
        .insert(
            db::Values::new()
                .set("id", 5)
                .set("name", id.to_string())
                .set("followers", 50),
        )
        .await?;
    let query = db::table("u")
        .select(["u.id"])
        .filter(col("name").eq(id))
        .with_expression("u", db::table("users"));
    let compiled = query.to_sql()?;
    assert_eq!(compiled.bindings(), &[db::Value::Ulid(Some(id))]);
    let inline = query.to_inline_sql()?;
    assert!(inline.ends_with(&format!("= '{id}'")), "{inline}");

    let bound: Vec<Id> = query.get().await?;
    let inlined: Vec<Id> = db::default_connection()?
        .query(AssertSqlSafe(inline))
        .select_as()
        .await?;
    assert_eq!(ids(&bound), [5]);
    assert_eq!(ids(&inlined), [5]);
    Ok(())
}
