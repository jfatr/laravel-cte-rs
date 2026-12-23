//! Vector searches in a query with common table expressions. Given a text, laravel-rust embeds it
//! when its own query runs, and `Builder::to_sql` shows an empty string in its place: this crate
//! must refuse it, and take the embedding instead.
//!
//! The tests that only compile SQL need a driver with vectors, but no server. The others need
//! PostgreSQL with the pgvector extension, as `tests/servers.rs`. Their embeddings come from the
//! framework's fake: no test calls an AI provider.
//!
//! ```sh
//! DATABASE_URL_PGSQL=postgres://root@127.0.0.1:5432/laravel_cte_test \
//!     cargo test --features database-postgres,database-mysql --test vector_searches \
//!     -- --include-ignored --test-threads=1
//! ```

#![cfg(any(feature = "database-postgres", feature = "database-mysql"))]
#![allow(missing_docs)]

mod common;

use common::*;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Builder, Vector, col};
use laravel_cte_rs::{Assignments, CteQuery, Expression, WithExpressions};

const REFUSED: &str = "embed the text first";

/// Name the connection that compiles these queries, which is never opened.
fn on(url: &str, query: CteQuery) -> CteQuery {
    db::manager().add_connection("vectors", ConnectionConfig::new(url));
    query.connection("vectors")
}

fn search(text: &str) -> Builder {
    db::table("documents").similar_to("embedding", text, 0.5)
}

#[track_caller]
fn assert_refused<T: std::fmt::Debug>(result: laravel::Result<T>) {
    let error = result.unwrap_err().to_string();
    assert!(error.contains(REFUSED), "{error}");
}

/// A text is refused wherever a builder can hold it, before the connection opens.
async fn texts_are_refused(url: &str) {
    let users = || db::table("users");
    assert_refused(on(url, search("wine").with_expression("u", users())).to_sql());
    assert_refused(on(url, search("").with_expression("u", users())).to_sql());
    assert_refused(on(url, db::table("d").with_expression("d", search("wine"))).to_sql());
    let nested = db::table("d").with_expression("d", search("wine"));
    assert_refused(on(url, db::table("e").with_expression("e", nested)).to_sql());
    let union = Expression::union_all(db::table("documents"), search("wine"));
    assert_refused(on(url, db::table("d").with_expression("d", union)).to_sql());
    let distance = db::table("documents")
        .select([col("embedding").cosine_distance("wine").alias("distance")])
        .with_expression("u", users());
    assert_refused(on(url, distance).to_sql());

    let query = on(url, search("wine").with_expression("u", users()));
    assert_refused(query.into_query());
    assert_refused(query.get::<Id>().await);
    assert_refused(query.first::<Id>().await);
    assert_refused(query.count().await);
    assert_refused(query.to_inline_sql());
    assert_refused(query.into_source("d").map(|_| ()));
}

/// The writes, on a database that takes a `with` clause before them.
#[cfg(feature = "database-postgres")]
async fn texts_are_refused_in_writes(url: &str) {
    let users = || db::table("users");
    assert_refused(
        on(url, search("wine").with_expression("u", users()))
            .delete()
            .await,
    );
    let documents = || on(url, db::table("documents").with_expression("u", users()));
    assert_refused(
        documents()
            .update(Assignments::new().set("embedding", db::vector("wine")))
            .await,
    );
    assert_refused(
        documents()
            .insert_using(["id"], search("wine").select(["id"]))
            .await,
    );
}

/// An embedding is bound as before, next to the other values, even an empty text.
fn vectors_are_bound(url: &str, expected: &str) -> laravel::Result<()> {
    let query = on(
        url,
        db::table("documents")
            .select(["id"])
            .filter(col("title").ne(""))
            .similar_to("embedding", [0.5, 0.25], 0.5)
            .with_expression("u", db::table("users").filter(col("id").gt(1))),
    );
    let sql = query.to_sql()?;
    assert_eq!(sql.text(), expected);
    let text = |text: &'static str| db::Value::Text(Some(text.into()));
    assert_eq!(sql.bindings()[1..3], [text(""), text("[0.5,0.25]")]);
    assert_eq!(sql.bindings().last(), Some(&text("[0.5,0.25]")));
    Ok(())
}

#[cfg(feature = "database-postgres")]
#[laravel::test(app = sqlite)]
async fn postgres_refuses_texts_and_binds_vectors() -> laravel::Result<()> {
    const URL: &str = "postgres://nobody@127.0.0.1:1/none";
    texts_are_refused(URL).await;
    texts_are_refused_in_writes(URL).await;
    vectors_are_bound(
        URL,
        "with \"u\" as (select * from \"users\" where \"id\" > $1) select \"id\" from \"documents\" \
         where \"title\" <> $2 and (\"embedding\" <=> $3::vector) <= $4 \
         order by (\"embedding\" <=> $5::vector) asc nulls last",
    )
}

#[cfg(feature = "database-mysql")]
#[laravel::test(app = sqlite)]
async fn mariadb_refuses_texts_and_binds_vectors() -> laravel::Result<()> {
    const URL: &str = "mariadb://nobody@127.0.0.1:1/none";
    texts_are_refused(URL).await;
    vectors_are_bound(
        URL,
        "with `u` as (select * from `users` where `id` > ?) select `id` from `documents` \
         where `title` <> ? and vec_distance_cosine(`embedding`, vec_fromtext(?)) <= ? \
         order by vec_distance_cosine(`embedding`, vec_fromtext(?)) is null, \
         vec_distance_cosine(`embedding`, vec_fromtext(?)) asc",
    )
}

#[cfg(feature = "database-postgres")]
mod pgvector {
    use super::*;
    use laravel::ai::{self, EmbeddingsFake};

    const WINE: &str = "Napa Valley wineries";
    const RUST: &str = "Rust web framework";
    const DIMENSIONS: usize = 8;

    /// The embedding of `text`: the same for the same text, and far from another one's.
    fn embedding(text: &str) -> Vector {
        Vector::from(ai::fake_embedding_for(text, DIMENSIONS).to_vec())
    }

    /// Two documents by users 1 and 2, embedded from `WINE` and `RUST`, and the fake that embeds
    /// the texts of the searches.
    async fn documents() -> laravel::Result<EmbeddingsFake> {
        let connection = db::default_connection()?;
        for sql in [
            "create extension if not exists vector",
            "create table documents \
             (id bigint primary key, user_id bigint not null, embedding vector(8) not null)",
        ] {
            connection.query(sql).unprepared().await?;
        }
        for (id, text) in [(1_i64, WINE), (2, RUST)] {
            db::table("documents")
                .insert(
                    db::Values::new()
                        .set("id", id)
                        .set("user_id", id)
                        .set("embedding", db::vector(embedding(text))),
                )
                .await?;
        }
        Ok(ai::fake_embeddings().reply_with(|request| {
            request
                .texts()
                .into_iter()
                .map(|text| ai::fake_embedding_for(text, DIMENSIONS))
                .collect::<Vec<_>>()
        }))
    }

    async fn stored(column: &str) -> laravel::Result<Vec<i64>> {
        db::table("documents").order_by("id").pluck(column).await
    }

    #[laravel::test(app = pgsql)]
    #[ignore = "needs a PostgreSQL server with pgvector in DATABASE_URL_PGSQL"]
    async fn pgsql_searches_by_an_embedding() -> laravel::Result<()> {
        let _fake = documents().await?;
        // As the README shows: embed the text, then search with its vector.
        let wine = ai::embed(WINE).for_query().await?.embedding;

        // In the query, in an expression, and in the count.
        let query = db::table("documents")
            .select(["documents.id"])
            .join("u", col("u.id").eq(col("documents.user_id")))
            .similar_to("documents.embedding", &*wine, 0.9)
            .with_expression("u", db::table("users").filter(col("followers").lt(30)));
        assert_eq!(ids(&query.get().await?), [1]);
        assert_eq!(query.count().await?, 1);
        let rows: Vec<Id> = db::table("found")
            .select(["id"])
            .with_expression(
                "found",
                db::table("documents").similar_to("embedding", &*wine, 0.9),
            )
            .get()
            .await?;
        assert_eq!(ids(&rows), [1]);

        // In the writes.
        let updated = db::table("documents")
            .filter(col("id").eq(2))
            .with_expression("u", db::table("users"))
            .update(Assignments::new().set("embedding", db::vector(&*wine)))
            .await?;
        assert_eq!(updated, 1);
        assert_eq!(query.count().await?, 2);
        let deleted = db::table("documents")
            .similar_to("embedding", &*wine, 0.9)
            .limit(1)
            .with_expression("u", db::table("users"))
            .delete()
            .await?;
        assert_eq!(deleted, 1);
        assert_eq!(stored("id").await?.len(), 1);
        Ok(())
    }

    #[laravel::test(app = pgsql)]
    #[ignore = "needs a PostgreSQL server with pgvector in DATABASE_URL_PGSQL"]
    async fn pgsql_refuses_a_text_and_runs_nothing() -> laravel::Result<()> {
        let fake = documents().await?;
        let queries = record_queries();
        assert_refused(
            search(WINE)
                .with_expression("u", db::table("users"))
                .delete()
                .await,
        );
        assert_eq!(take(&queries), Vec::<String>::new());
        fake.assert_nothing_generated();
        assert_eq!(stored("id").await?, [1, 2]);
        Ok(())
    }

    /// The framework runs this query, with the expression as a derived table: it embeds the text.
    #[laravel::test(app = pgsql)]
    #[ignore = "needs a PostgreSQL server with pgvector in DATABASE_URL_PGSQL"]
    async fn pgsql_searches_by_a_text_joined_to_an_expression() -> laravel::Result<()> {
        let fake = documents().await?;
        let popular = db::table("u")
            .select(["id"])
            .with_expression("u", db::table("users").filter(col("followers").ge(20)));
        let search = |text: &str| -> laravel::Result<Builder> {
            Ok(db::table("documents")
                .join(
                    popular.into_source("popular")?,
                    col("popular.id").eq(col("documents.user_id")),
                )
                .similar_to("documents.embedding", text, 0.9))
        };
        assert_eq!(
            search(RUST)?.pluck::<i64>("documents.id").await?,
            [2],
            "by user 2, who has 20 followers"
        );
        assert_eq!(
            search(WINE)?.pluck::<i64>("documents.id").await?,
            Vec::<i64>::new()
        );
        fake.assert_generated_times(2);
        Ok(())
    }
}
