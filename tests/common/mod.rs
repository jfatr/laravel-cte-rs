#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::db;
use laravel::model::{BelongsTo, HasMany, model};

#[model]
pub struct User {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    pub followers: i64,
    #[has_many]
    pub posts: HasMany<Post>,
}

#[model]
pub struct Post {
    pub id: i64,
    pub user_id: i64,
    pub title: String,
    pub views: i64,
    #[belongs_to]
    pub user: BelongsTo<User>,
}

#[derive(Debug, PartialEq, db::FromRow)]
pub struct Id {
    pub id: i64,
}

#[derive(Debug, PartialEq, db::FromRow)]
pub struct Number {
    pub number: i64,
}

db::migrations!(fn migrations = "tests/migrations");

/// An application on an in-memory SQLite database with a tree of users (1 → 2 → 3, and 4 on its
/// own) and one post by each of users 1 and 2.
pub fn sqlite() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", "sqlite")
        .with_env("DATABASE_URL", "sqlite::memory:")
        .with_migrations(migrations())
        .refresh_database()
        .seed(seed)
        .create()
}

/// The same application on the server that `url` names, such as `DATABASE_URL_PGSQL`.
pub fn server(connection: &str, variable: &str) -> Application {
    let url = std::env::var(variable).unwrap_or_else(|_| panic!("set {variable} to run this test"));
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", connection)
        .with_env("DATABASE_URL", &url)
        .with_migrations(migrations())
        .refresh_database()
        .seed(seed)
        .create()
}

pub fn pgsql() -> Application {
    server("pgsql", "DATABASE_URL_PGSQL")
}

pub fn mysql() -> Application {
    server("mysql", "DATABASE_URL_MYSQL")
}

pub fn mariadb() -> Application {
    server("mariadb", "DATABASE_URL_MARIADB")
}

async fn seed() -> laravel::Result<()> {
    // Explicit keys, because a server's sequences keep counting across refreshed tests.
    let users = [
        (1, None, "Ann", 10),
        (2, Some(1), "Bob", 20),
        (3, Some(2), "Cid", 30),
        (4, None, "Dee", 40),
    ];
    for (id, parent_id, name, followers) in users {
        db::table("users")
            .insert(
                db::Values::new()
                    .set("id", id)
                    .set("parent_id", parent_id)
                    .set("name", name)
                    .set("followers", followers),
            )
            .await?;
    }
    for id in [1_i64, 2] {
        db::table("posts")
            .insert(
                db::Values::new()
                    .set("id", id)
                    .set("user_id", id)
                    .set("title", format!("Post by {id}"))
                    .set("views", 0),
            )
            .await?;
    }
    Ok(())
}

/// Record the SQL of every query from now on.
pub fn record_queries() -> Arc<Mutex<Vec<String>>> {
    let queries = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&queries);
    db::listen(move |query| recorded.lock().unwrap().push(query.sql.clone()));
    queries
}

/// The SQL recorded since the last call, emptying the record.
pub fn take(queries: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    std::mem::take(&mut *queries.lock().unwrap())
}

pub fn ids(rows: &[Id]) -> Vec<i64> {
    rows.iter().map(|row| row.id).collect()
}
