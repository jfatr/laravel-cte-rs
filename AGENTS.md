# Conventions for laravel-cte-rs

This crate is a package for [laravel-rust](https://docs.rs/laravel-rust), a port of
[`staudenmeir/laravel-cte`](https://github.com/staudenmeir/laravel-cte). It follows the conventions
of Spatie's laravel-rust packages (`spatie-laravel-query-builder`, `spatie-laravel-permission`) and of
the framework itself. Review every change against these rules.

## Rust API

1. Follow the [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/).
2. Every public type implements `Debug` (the `missing_debug_implementations` lint enforces it).
3. Every public item has documentation (`missing_docs`). A public function whose result fails documents
   its failures in an `# Errors` section (`clippy::missing_errors_doc`, part of `clippy::pedantic`).
4. Expected failures return `laravel::Error`, never panic. A panic is acceptable only for a broken
   invariant of this crate, with `unreachable!` and the reason.
5. No `unsafe` (`unsafe_code = "forbid"`).
6. Method names follow the PHP package in snake case (`withRecursiveExpression` →
   `with_recursive_expression`). PHP's optional arguments become builder methods on `Cte`.

## laravel-rust

7. Depend on `laravel-rust` with a caret requirement (`version = "0.5"`), never an exact pin (`=0.5.x`):
   an exact pin cannot be combined with applications on a newer patch.
8. Use the framework's public facade (`laravel::…`), never `laravel-rust-database` directly and never a
   `#[doc(hidden)]` item (`__name`).
9. The framework compiles every query. This crate reads it only from `Builder::to_sql` (and the select
   list of a throwaway query, for `update`'s assignments), through `src/sql.rs`, which keeps each
   placeholder's value with it. Never write a clause the framework can compile; add only what it
   can't: the `with` clause, and the statement around a select for `insert_using`, `update` and `delete`.
10. When the compiled SQL is a shape the crate can't rewrite exactly (a union, `group by`, a row
    lock, a subquery as the table), return an error. A refused statement costs a feature; a wrong
    rewrite changes rows it shouldn't.

## Behaviour

11. Behaviour follows the PHP package unless the README's comparison table says otherwise.
12. An option a database lacks (`materialized` on MySQL, cycle detection on SQLite, ...) fails before
    the statement runs, with an error that names the database and the option.

## Tests and docs

13. A bug fix comes with a regression test. Integration tests run a real laravel-rust application on
    in-memory SQLite (`tests/common`) and check rows, and the recorded SQL where its shape matters.
    `tests/servers.rs` covers PostgreSQL, MySQL and MariaDB; its tests are `#[ignore]` and need a
    server (see the file's header). So do `tests/lost_connection.rs` (PostgreSQL and MySQL) and
    `tests/vector_searches.rs` (PostgreSQL with pgvector).
14. A change to the public API updates the README examples and the comparison table with the PHP
    package.
15. `Cargo.lock` stays committed, including for this library, so CI and advisory checks are reproducible.
16. Nothing is pushed or published without the maintainer's say-so.
17. `scripts/check` must pass: formatting, clippy with `-D warnings`, tests, doctests, docs with
    `-D warnings`, and `cargo publish --dry-run`.
