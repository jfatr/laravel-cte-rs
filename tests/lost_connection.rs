//! laravel-rust 0.5 runs a statement again when its connection drops, and this crate's statements
//! too. These tests drop it at the worst moment: the server has run the statement and committed it,
//! and its reply is lost. They need a server, as `tests/servers.rs`; SQLite has no connection to
//! lose.
//!
//! ```sh
//! DATABASE_URL_PGSQL=postgres://root@127.0.0.1:5432/laravel_cte_test \
//!     cargo test --features database-postgres --test lost_connection pgsql -- --ignored --test-threads=1
//! DATABASE_URL_MYSQL=mysql://root@127.0.0.1:3306/laravel_cte_test \
//!     cargo test --features database-mysql --test lost_connection mysql -- --ignored --test-threads=1
//! ```

#![allow(missing_docs)]

mod common;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use common::{Id, ids};
use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Connection, col};
use laravel_cte_rs::{Assignments, CteQuery, WithExpressions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// An application without `refresh_database`, which runs a test in a transaction on every
/// connection, where the framework repeats nothing.
fn application() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", "sqlite")
        .with_env("DATABASE_URL", "sqlite::memory:")
        .create()
}

/// A proxy in front of the database server that can lose a reply.
#[derive(Clone, Default)]
struct Proxy(Arc<Mutex<Fault>>);

#[derive(Default)]
struct Fault {
    /// Text of the statement whose reply is lost, until it's prepared.
    statement: Option<&'static str>,
    lost: usize,
}

impl Proxy {
    fn fault(&self) -> MutexGuard<'_, Fault> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lose the reply to the next statement that contains `statement`.
    fn lose_reply_to(&self, statement: &'static str) -> laravel::Result<()> {
        // A new connection has no prepared statements, so the statement's text goes by again.
        connection()?.disconnect();
        self.fault().statement = Some(statement);
        Ok(())
    }

    fn lost(&self) -> usize {
        self.fault().lost
    }

    /// Whether `sent` prepares the statement whose reply is lost. Its second run goes through.
    fn prepares(&self, sent: &[u8]) -> bool {
        let mut fault = self.fault();
        let found = fault.statement.is_some_and(|statement| {
            sent.windows(statement.len())
                .any(|window| window == statement.as_bytes())
        });
        if found {
            fault.statement = None;
        }
        found
    }

    async fn serve(self, mut client: TcpStream, server: String) -> std::io::Result<()> {
        let mut server = TcpStream::connect(server).await?;
        let (mut from_client, mut from_server) = (vec![0; 65536], vec![0; 65536]);
        // Both drivers prepare a statement in one round trip and run it in the next.
        let mut prepared = false;
        loop {
            tokio::select! {
                read = client.read(&mut from_client) => {
                    let sent = &from_client[..read?];
                    if sent.is_empty() {
                        return Ok(());
                    }
                    server.write_all(sent).await?;
                    if prepared {
                        // The server replies once it has run the statement and committed it.
                        if server.read(&mut from_server).await? > 0 {
                            self.fault().lost += 1;
                        }
                        return Ok(());
                    }
                    prepared = self.prepares(sent);
                }
                read = server.read(&mut from_server) => {
                    let replied = &from_server[..read?];
                    if replied.is_empty() {
                        return Ok(());
                    }
                    client.write_all(replied).await?;
                }
            }
        }
    }
}

/// `url` pointed at `port` on this machine, without the TLS that would hide the statements from the
/// proxy, and the server it named.
fn through(url: &str, port: u16) -> (String, String) {
    let mysql = url.starts_with("mysql");
    let start = url.find("://").expect("a URL") + 3;
    let end = url[start..].find('/').map_or(url.len(), |at| start + at);
    let host = url[start..end]
        .rfind('@')
        .map_or(start, |at| start + at + 1);
    let mut server = url[host..end].to_owned();
    if !server.contains(':') {
        server.push_str(if mysql { ":3306" } else { ":5432" });
    }
    let path = url[end..].split('?').next().unwrap_or_default();
    let plain = if mysql {
        "ssl-mode=disabled"
    } else {
        "sslmode=disable"
    };
    (
        format!("{}127.0.0.1:{port}{path}?{plain}", &url[..host]),
        server,
    )
}

fn connection() -> laravel::Result<Connection> {
    db::connection("proxied")
}

/// The `proxied` connection to the server that `variable` names, with a table of three counters
/// at 0.
async fn proxied(variable: &str) -> laravel::Result<Proxy> {
    let url = std::env::var(variable).unwrap_or_else(|_| panic!("set {variable} to run this test"));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let (url, server) = through(&url, listener.local_addr()?.port());
    let proxy = Proxy::default();
    let serving = proxy.clone();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            tokio::spawn(serving.clone().serve(client, server.clone()));
        }
    });

    db::manager().add_connection("proxied", ConnectionConfig::new(url));
    for sql in [
        "drop table if exists cte_counters",
        "create table cte_counters (id bigint not null, total bigint not null)",
        "insert into cte_counters (id, total) values (1, 0), (2, 0), (3, 0)",
    ] {
        connection()?.query(sql).unprepared().await?;
    }
    Ok(proxy)
}

async fn clean_up() -> laravel::Result<()> {
    connection()?
        .query("drop table cte_counters")
        .unprepared()
        .await?;
    Ok(())
}

async fn stored(column: &str) -> laravel::Result<Vec<i64>> {
    connection()?
        .table("cte_counters")
        .order_by("id")
        .pluck(column)
        .await
}

/// Counters 1 and 2, as `few`.
fn few(query: db::Builder) -> CteQuery {
    query
        .with_expression("few", db::table("cte_counters").filter(col("id").lt(3)))
        .connection("proxied")
}

fn few_counters() -> CteQuery {
    few(db::table("cte_counters").filter(col("id").is_in(db::table("few").select(["id"]))))
}

fn one_more() -> Assignments {
    Assignments::new().set("total", db::raw!("total + 1"))
}

async fn copy_few() -> laravel::Result<u64> {
    few(db::table("cte_counters"))
        .insert_using(["id", "total"], db::table("few").select(["id", "total"]))
        .await
}

/// Reads repeat without a trace; writes apply twice, and report only their second run.
async fn statements_run_again(variable: &str) -> laravel::Result<()> {
    let proxy = proxied(variable).await?;

    proxy.lose_reply_to("with ")?;
    let rows: Vec<Id> = few(db::table("few").select(["id"]).order_by("id"))
        .get()
        .await?;
    assert_eq!(ids(&rows), [1, 2]);
    assert_eq!(proxy.lost(), 1);

    proxy.lose_reply_to("update ")?;
    assert_eq!(few_counters().update(one_more()).await?, 2);
    assert_eq!(proxy.lost(), 2);
    assert_eq!(stored("total").await?, [2, 2, 0], "added twice");

    // Setting a value is safe to repeat.
    proxy.lose_reply_to("update ")?;
    few_counters()
        .update(Assignments::new().set("total", 7))
        .await?;
    assert_eq!(proxy.lost(), 3);
    assert_eq!(stored("total").await?, [7, 7, 0]);

    // The second run finds nothing left to delete.
    proxy.lose_reply_to("delete ")?;
    assert_eq!(few_counters().delete().await?, 0);
    assert_eq!(proxy.lost(), 4);
    assert_eq!(stored("id").await?, [3], "deleted, though it reports 0");

    // With a limit, the second run takes the next row.
    connection()?
        .query("insert into cte_counters (id, total) values (1, 0), (2, 0)")
        .unprepared()
        .await?;
    proxy.lose_reply_to("delete ")?;
    let deleted = few(db::table("cte_counters").order_by("id").limit(1))
        .delete()
        .await?;
    assert_eq!(deleted, 1);
    assert_eq!(proxy.lost(), 5);
    assert_eq!(
        stored("id").await?,
        [3],
        "two rows deleted for a limit of 1"
    );

    // The second run copies the first one's copies too.
    connection()?
        .query("insert into cte_counters (id, total) values (1, 0)")
        .unprepared()
        .await?;
    proxy.lose_reply_to("insert ")?;
    assert_eq!(copy_few().await?, 2);
    assert_eq!(proxy.lost(), 6);
    assert_eq!(stored("id").await?, [1, 1, 1, 1, 3], "copied twice");
    clean_up().await
}

/// In a transaction, the statement fails, runs once at most, and the server rolls it back.
async fn a_transaction_repeats_nothing(variable: &str) -> laravel::Result<()> {
    let proxy = proxied(variable).await?;
    for (lost, statement) in ["insert ", "update ", "delete "].into_iter().enumerate() {
        proxy.lose_reply_to(statement)?;
        let failed = connection()?
            .transaction(async |_tx| match statement {
                "insert " => copy_few().await,
                "update " => few_counters().update(one_more()).await,
                _ => few_counters().delete().await,
            })
            .await;
        let error = failed.unwrap_err();
        assert!(db::is_lost_connection(&error), "{statement}: {error}");
        assert_eq!(proxy.lost(), lost + 1);
        assert_eq!(stored("id").await?, [1, 2, 3], "{statement}");
        assert_eq!(stored("total").await?, [0, 0, 0], "{statement}");
    }
    clean_up().await
}

#[laravel::test(app = application)]
#[ignore = "needs a PostgreSQL server in DATABASE_URL_PGSQL"]
async fn pgsql_statements_run_again() -> laravel::Result<()> {
    statements_run_again("DATABASE_URL_PGSQL").await
}

#[laravel::test(app = application)]
#[ignore = "needs a PostgreSQL server in DATABASE_URL_PGSQL"]
async fn pgsql_transactions_repeat_nothing() -> laravel::Result<()> {
    a_transaction_repeats_nothing("DATABASE_URL_PGSQL").await
}

#[laravel::test(app = application)]
#[ignore = "needs a MySQL server in DATABASE_URL_MYSQL"]
async fn mysql_statements_run_again() -> laravel::Result<()> {
    statements_run_again("DATABASE_URL_MYSQL").await
}

#[laravel::test(app = application)]
#[ignore = "needs a MySQL server in DATABASE_URL_MYSQL"]
async fn mysql_transactions_repeat_nothing() -> laravel::Result<()> {
    a_transaction_repeats_nothing("DATABASE_URL_MYSQL").await
}
