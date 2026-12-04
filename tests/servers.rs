//! The grammar differences on PostgreSQL, MySQL and MariaDB. These tests need a server, so they're
//! ignored by default. Point a variable at an empty database and run them one at a time:
//!
//! ```sh
//! DATABASE_URL_PGSQL=postgres://root@127.0.0.1:5432/laravel_cte_test \
//!     cargo test --features database-postgres --test servers pgsql -- --ignored --test-threads=1
//! DATABASE_URL_MYSQL=mysql://root@127.0.0.1:3306/laravel_cte_test \
//!     cargo test --features database-mysql --test servers mysql -- --ignored --test-threads=1
//! DATABASE_URL_MARIADB=mariadb://root@127.0.0.1:3307/laravel_cte_test \
//!     cargo test --features database-mysql --test servers mariadb -- --ignored --test-threads=1
//! ```

#![allow(missing_docs)]

mod common;

use common::*;
use laravel::db::{self, col};
use laravel_cte_rs::{Assignments, Cte, Cycle, Expression, Search, WithExpressions};

#[derive(Debug, PartialEq, db::FromRow)]
struct Visit {
    number: i64,
    is_cycle: bool,
}

#[derive(Debug, PartialEq, db::FromRow)]
struct Ordered {
    id: i64,
    ord: i64,
}

fn descendants_of_ann() -> Expression {
    Expression::union_all(
        db::table("users").filter(col("id").eq(1)),
        db::table("users")
            .select(["users.*"])
            .join("tree", col("tree.id").eq(col("users.parent_id"))),
    )
}

async fn post_column(column: &str) -> laravel::Result<Vec<i64>> {
    db::table("posts").order_by("id").pluck(column).await
}

/// Selects, inserts, updates and deletes that every server runs the same way.
async fn shared_behaviour() -> laravel::Result<()> {
    let rows: Vec<Id> = db::table("tree")
        .order_by("id")
        .with_recursive_expression("tree", descendants_of_ann())
        .get()
        .await?;
    assert_eq!(ids(&rows), [1, 2, 3]);

    let rows: Vec<Number> = db::table("numbers")
        .filter(col("number").gt(1))
        .with_cte(
            Cte::recursive(
                "numbers",
                "select 1 union all select number + 1 from numbers where number < 3",
            )
            .columns(["number"]),
        )
        .get()
        .await?;
    assert_eq!(rows, [Number { number: 2 }, Number { number: 3 }]);

    db::table("posts")
        .with_expression("u", db::table("users").filter(col("id").gt(1)))
        .update(Assignments::new().set("views", db::raw!("(select count(*) from u)")))
        .await?;
    assert_eq!(post_column("views").await?, [3, 3]);

    db::table("profiles")
        .with_expression(
            "u",
            db::table("users")
                .select(["id", "name"])
                .filter(col("id").gt(2)),
        )
        .insert_using(["user_id", "name"], db::table("u").select(["id", "name"]))
        .await?;
    assert_eq!(
        db::table("profiles")
            .order_by("user_id")
            .pluck::<i64>("user_id")
            .await?,
        [3, 4]
    );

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

/// Updates and deletes with joins, which MariaDB doesn't run with a `with` clause.
async fn joined_writes() -> laravel::Result<()> {
    db::table("posts")
        .join("u", col("u.id").eq(col("posts.user_id")))
        .with_expression("u", db::table("users").filter(col("id").gt(1)))
        .update(Assignments::new().set("posts.views", 1))
        .await?;
    assert_eq!(post_column("views").await?, [0, 1]);

    db::table("posts")
        .join("users", col("users.id").eq(col("posts.user_id")))
        .filter(col("user_id").is_in(db::table("u").select(["id"])))
        .with_expression("u", db::table("users").filter(col("id").gt(1)))
        .delete()
        .await?;
    assert_eq!(post_column("user_id").await?, [1]);
    Ok(())
}

#[laravel::test(app = pgsql)]
#[ignore = "needs a PostgreSQL server in DATABASE_URL_PGSQL"]
async fn pgsql_shared_behaviour() -> laravel::Result<()> {
    shared_behaviour().await
}

#[laravel::test(app = pgsql)]
#[ignore = "needs a PostgreSQL server in DATABASE_URL_PGSQL"]
async fn pgsql_joined_writes() -> laravel::Result<()> {
    joined_writes().await
}

#[laravel::test(app = pgsql)]
#[ignore = "needs a PostgreSQL server in DATABASE_URL_PGSQL"]
async fn pgsql_placeholders_are_renumbered() -> laravel::Result<()> {
    let query = db::table("u")
        .filter(col("id").ne(3))
        .with_expression("u", db::table("users").filter(col("followers").ge(20)))
        .with_expression("raw", Expression::raw("select $1::bigint as number", [7]));
    assert_eq!(
        query.to_sql()?.text(),
        "with \"u\" as (select * from \"users\" where \"followers\" >= $1), \"raw\" as (select $2::bigint as number) \
         select * from \"u\" where \"id\" <> $3"
    );
    assert_eq!(
        ids(&query.scope(|query| query.order_by("id")).get().await?),
        [2, 4]
    );
    Ok(())
}

#[laravel::test(app = pgsql)]
#[ignore = "needs a PostgreSQL server in DATABASE_URL_PGSQL"]
async fn pgsql_cycle_detection() -> laravel::Result<()> {
    let rows: Vec<Visit> = db::table("numbers")
        .select(["number", "is_cycle"])
        .with_cte(
            Cte::recursive(
                "numbers",
                "select 1::bigint, 1::bigint union all select number + 1, (number + 1) % 5 from numbers",
            )
            .columns(["number", "modulo"])
            .cycle(Cycle::new(["modulo"]).mark("is_cycle").path("path")),
        )
        .get()
        .await?;

    assert_eq!(
        rows.iter().map(|row| row.number).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 6]
    );
    assert!(!rows[0].is_cycle);
    assert!(rows[5].is_cycle);
    Ok(())
}

#[laravel::test(app = pgsql)]
#[ignore = "needs a PostgreSQL server in DATABASE_URL_PGSQL"]
async fn pgsql_search_and_materialized() -> laravel::Result<()> {
    let rows: Vec<Ordered> = db::table("tree")
        .select((
            "id",
            db::raw!("row_number() over (order by ord)").alias("ord"),
        ))
        .order_by("ord")
        .with_cte(
            Cte::recursive("tree", descendants_of_ann())
                .search(Search::breadth_first(["id"], "ord")),
        )
        .get()
        .await?;
    assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), [1, 2, 3]);

    let rows: Vec<Id> = db::table("u")
        .select(["u.id"])
        .order_by("u.id")
        .with_materialized_expression("u", db::table("users"))
        .with_non_materialized_expression("p", db::table("posts"))
        .get()
        .await?;
    assert_eq!(ids(&rows), [1, 2, 3, 4]);
    Ok(())
}

#[laravel::test(app = mysql)]
#[ignore = "needs a MySQL 8 server in DATABASE_URL_MYSQL"]
async fn mysql_shared_behaviour() -> laravel::Result<()> {
    shared_behaviour().await
}

#[laravel::test(app = mysql)]
#[ignore = "needs a MySQL 8 server in DATABASE_URL_MYSQL"]
async fn mysql_joined_writes() -> laravel::Result<()> {
    joined_writes().await
}

#[laravel::test(app = mysql)]
#[ignore = "needs a MySQL 8 server in DATABASE_URL_MYSQL"]
async fn mysql_recursion_limit() -> laravel::Result<()> {
    let numbers = || {
        db::table("numbers").with_cte(
            Cte::recursive(
                "numbers",
                "select 1 union all select number + 1 from numbers where number < 102",
            )
            .columns(["number"]),
        )
    };
    assert_eq!(
        numbers().recursion_limit(101).get::<Number>().await?.len(),
        102
    );
    assert!(numbers().recursion_limit(50).get::<Number>().await.is_err());

    let error = numbers()
        .scope(|query| query)
        .with_materialized_expression("u", db::table("users"))
        .to_sql();
    assert!(error.unwrap_err().to_string().contains("materialized"));
    Ok(())
}

#[laravel::test(app = mariadb)]
#[ignore = "needs a MariaDB 10.5.2+ server in DATABASE_URL_MARIADB"]
async fn mariadb_cycle_detection_and_recursion_limit() -> laravel::Result<()> {
    let rows: Vec<Number> = db::table("numbers")
        .select(["number"])
        .with_cte(
            Cte::recursive(
                "numbers",
                "select 1, 1 union all select number + 1, (number + 1) % 5 from numbers",
            )
            .columns(["number", "modulo"])
            .cycle(Cycle::new(["modulo"])),
        )
        .get()
        .await?;
    assert_eq!(
        rows.iter().map(|row| row.number).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5]
    );

    let rows: Vec<Number> = db::table("numbers")
        .with_cte(
            Cte::recursive(
                "numbers",
                "select 1 union all select number + 1 from numbers",
            )
            .columns(["number"]),
        )
        .recursion_limit(10)
        .get()
        .await?;
    assert_eq!(rows.len(), 11);

    let error = db::table("posts")
        .with_expression("u", db::table("users"))
        .delete()
        .await
        .unwrap_err();
    assert!(error.to_string().contains("MariaDB"), "{error}");
    Ok(())
}
