//! SQL text with its bound values, which this crate cuts and joins without miscounting the
//! placeholders.
//!
//! laravel-rust compiles a query to text with the driver's placeholders (`?`, or `$1` on
//! PostgreSQL) and the values in placeholder order. A [`Fragment`] stores each placeholder as one
//! private-use character instead, so a piece of a compiled query keeps exactly its own values, and
//! [`Fragment::render`] numbers the placeholders again for the whole statement.

use laravel::db::{Driver, Sql, Value};

/// Stands in for one placeholder. It never comes from a compiled query: [`Fragment::compiled`]
/// rejects text that holds it.
const MARK: char = '\u{E000}';

/// SQL text whose placeholders are [`MARK`]s, with one value per mark, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Fragment {
    text: String,
    bindings: Vec<Value<'static>>,
}

impl Fragment {
    /// Text without placeholders, such as a keyword or a quoted identifier.
    pub(crate) fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            bindings: Vec::new(),
        }
    }

    /// Read SQL with the driver's placeholders and its values in placeholder order. On PostgreSQL
    /// `$n` takes the `n`th value; elsewhere each `?` takes the next one.
    pub(crate) fn compiled(
        driver: Driver,
        sql: &str,
        bindings: &[Value<'static>],
    ) -> laravel::Result<Self> {
        if sql.contains(MARK) {
            return Err(laravel::Error::msg(
                "the SQL holds the character U+E000, which laravel-cte-rs reserves for placeholders",
            ));
        }
        let mut text = String::with_capacity(sql.len());
        let mut values = Vec::with_capacity(bindings.len());
        let mut copied = 0;
        let mut next = 0;
        for token in Lexer::new(driver, sql) {
            let Token::Placeholder { start, end, number } = token else {
                continue;
            };
            text.push_str(&sql[copied..start]);
            text.push(MARK);
            copied = end;
            let index = number.map_or_else(
                || {
                    next += 1;
                    next - 1
                },
                |number| number.checked_sub(1).unwrap_or(usize::MAX),
            );
            let value = bindings.get(index).ok_or_else(|| {
                laravel::Error::msg(format!(
                    "the SQL has a placeholder `{}` with no bound value among its {}: {sql}",
                    &sql[start..end],
                    bindings.len()
                ))
            })?;
            values.push(value.clone());
        }
        text.push_str(&sql[copied..]);
        if driver != Driver::Postgres && next != bindings.len() {
            return Err(laravel::Error::msg(format!(
                "the SQL has {next} placeholders for {} bound values: {sql}",
                bindings.len()
            )));
        }
        Ok(Self {
            text,
            bindings: values,
        })
    }

    /// Read a query that laravel-rust compiled.
    ///
    /// # Errors
    ///
    /// Fails as [`compiled`](Self::compiled) does, and when the query holds a text for a vector
    /// search. laravel-rust embeds it when its own query runs; until then the text is in a private
    /// field, and its value is an empty string, which is no vector.
    pub(crate) fn from_builder(driver: Driver, sql: &Sql) -> laravel::Result<Self> {
        let fragment = Self::compiled(driver, sql.text(), sql.bindings())?;
        if fragment.lacks_an_embedding(driver) {
            return Err(laravel::Error::msg(format!(
                "laravel-cte-rs can't run a vector search by text, which laravel-rust embeds only in its own queries: embed the text first, with `laravel::ai::embed`, and pass the vector: {}",
                sql.text()
            )));
        }
        Ok(fragment)
    }

    /// Whether an empty string is read as a vector: `$1::vector` on PostgreSQL,
    /// `vec_fromtext(?)` on MariaDB. The other databases have no vectors.
    fn lacks_an_embedding(&self, driver: Driver) -> bool {
        let mut parts = self.text.split(MARK);
        let mut before = parts.next().unwrap_or_default();
        self.bindings.iter().zip(parts).any(|(value, after)| {
            let vector = match driver {
                Driver::Postgres => after.starts_with("::vector"),
                Driver::MariaDb => before.ends_with("vec_fromtext("),
                _ => false,
            };
            before = after;
            vector && matches!(value, Value::Text(Some(text)) if text.is_empty())
        })
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.text
    }

    pub(crate) fn push_str(&mut self, text: &str) -> &mut Self {
        self.text.push_str(text);
        self
    }

    pub(crate) fn push(&mut self, other: &Self) -> &mut Self {
        self.text.push_str(&other.text);
        self.bindings.extend(other.bindings.iter().cloned());
        self
    }

    /// The bytes `start..end` of the text, with the values of the placeholders they hold.
    pub(crate) fn slice(&self, start: usize, end: usize) -> Self {
        let skipped = self.text[..start].matches(MARK).count();
        let text = &self.text[start..end];
        let taken = text.matches(MARK).count();
        Self {
            text: text.to_owned(),
            bindings: self.bindings[skipped..skipped + taken].to_vec(),
        }
    }

    pub(crate) fn trim(&self) -> Self {
        let start = self.text.len() - self.text.trim_start().len();
        let end = self.text.trim_end().len();
        self.slice(start, end.max(start))
    }

    /// The text with the driver's placeholders, numbered from `$1` on PostgreSQL, and the values.
    pub(crate) fn render(self, driver: Driver) -> (String, Vec<Value<'static>>) {
        use std::fmt::Write as _;
        if self.bindings.is_empty() {
            return (self.text, self.bindings);
        }
        let mut text = String::with_capacity(self.text.len() + self.bindings.len() * 2);
        for (index, part) in self.text.split(MARK).enumerate() {
            if index != 0 {
                if driver == Driver::Postgres {
                    write!(text, "${index}")
                        .unwrap_or_else(|_| unreachable!("writing to a String cannot fail"));
                } else {
                    text.push('?');
                }
            }
            text.push_str(part);
        }
        (text, self.bindings)
    }

    #[cfg(test)]
    pub(crate) fn bindings(&self) -> &[Value<'static>] {
        &self.bindings
    }

    /// The text with each placeholder replaced by `literal(value)`.
    pub(crate) fn inline(
        &self,
        mut literal: impl FnMut(&Value<'static>) -> laravel::Result<String>,
    ) -> laravel::Result<String> {
        let mut text = String::with_capacity(self.text.len());
        let mut values = self.bindings.iter();
        for (index, part) in self.text.split(MARK).enumerate() {
            if index != 0 {
                let value = values
                    .next()
                    .unwrap_or_else(|| unreachable!("a fragment has one value per mark"));
                text.push_str(&literal(value)?);
            }
            text.push_str(part);
        }
        Ok(text)
    }
}

/// Quote `identifier` as one name for `driver`, doubling the quote character inside it.
///
/// # Errors
///
/// Fails when the name holds U+E000, which stands in for placeholders.
pub(crate) fn quote(driver: Driver, identifier: &str) -> laravel::Result<String> {
    if identifier.contains(MARK) {
        return Err(laravel::Error::msg(format!(
            "the name {identifier:?} holds the character U+E000, which laravel-cte-rs reserves for placeholders"
        )));
    }
    let quote = if driver == Driver::Postgres { '"' } else { '`' };
    let mut quoted = String::with_capacity(identifier.len() + 2);
    quoted.push(quote);
    for character in identifier.chars() {
        if character == quote {
            quoted.push(quote);
        }
        quoted.push(character);
    }
    quoted.push(quote);
    Ok(quoted)
}

/// Quote each dot-separated part of `path`, such as `posts.views`. A `*` part stays bare.
pub(crate) fn quote_path(driver: Driver, path: &str) -> laravel::Result<String> {
    Ok(path
        .split('.')
        .map(|part| {
            if part == "*" {
                Ok(part.to_owned())
            } else {
                quote(driver, part)
            }
        })
        .collect::<laravel::Result<Vec<_>>>()?
        .join("."))
}

/// What the lexer reports: a placeholder, or code outside literals, identifiers and comments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token {
    /// A placeholder, with its number on PostgreSQL.
    Placeholder {
        start: usize,
        end: usize,
        number: Option<usize>,
    },
    /// One character of code, at `depth` parentheses.
    Code { at: usize, depth: usize },
}

/// Walks SQL text, skipping string literals, quoted identifiers, comments and dollar-quoted
/// strings, and reports placeholders and the code around them.
struct Lexer<'a> {
    driver: Driver,
    sql: &'a str,
    bytes: &'a [u8],
    at: usize,
    depth: usize,
}

impl<'a> Lexer<'a> {
    fn new(driver: Driver, sql: &'a str) -> Self {
        Self {
            driver,
            sql,
            bytes: sql.as_bytes(),
            at: 0,
            depth: 0,
        }
    }

    /// Skip past the closing `quote`, which a doubled quote (and on MySQL and MariaDB, or in a
    /// PostgreSQL `E'..'` string, a backslash) escapes.
    fn skip_quoted(&mut self, quote: u8, backslash: bool) {
        self.at += 1;
        while self.at < self.bytes.len() {
            let byte = self.bytes[self.at];
            if backslash && byte == b'\\' {
                self.at += 2;
            } else if byte == quote {
                if self.bytes.get(self.at + 1) == Some(&quote) {
                    self.at += 2;
                } else {
                    self.at += 1;
                    return;
                }
            } else {
                self.at += 1;
            }
        }
    }

    /// Skip a block comment from its `/*`. PostgreSQL nests block comments; the others end at the
    /// first `*/`.
    fn skip_block_comment(&mut self) {
        let nested = self.driver == Driver::Postgres;
        let mut depth = 0usize;
        while self.at < self.bytes.len() {
            match (self.bytes[self.at], self.bytes.get(self.at + 1).copied()) {
                (b'/', Some(b'*')) if depth == 0 || nested => {
                    depth += 1;
                    self.at += 2;
                }
                (b'*', Some(b'/')) => {
                    self.at += 2;
                    depth -= 1;
                    if depth == 0 {
                        return;
                    }
                }
                _ => self.at += 1,
            }
        }
    }

    fn skip_until(&mut self, end: &str) {
        self.at = self.sql[self.at..]
            .find(end)
            .map_or(self.bytes.len(), |offset| self.at + offset + end.len());
    }
}

impl Iterator for Lexer<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        loop {
            let byte = *self.bytes.get(self.at)?;
            let next = self.bytes.get(self.at + 1).copied();
            let mysql = matches!(self.driver, Driver::MySql | Driver::MariaDb);
            match byte {
                b'\'' => {
                    let escape = mysql
                        || (self.driver == Driver::Postgres
                            && self.at > 0
                            && matches!(self.bytes[self.at - 1], b'e' | b'E')
                            && !self
                                .bytes
                                .get(self.at.wrapping_sub(2))
                                .is_some_and(u8::is_ascii_alphanumeric));
                    self.skip_quoted(b'\'', escape);
                }
                b'"' => self.skip_quoted(b'"', mysql),
                b'`' if self.driver != Driver::Postgres => self.skip_quoted(b'`', false),
                // MySQL and MariaDB start a `--` comment only before whitespace or a control
                // character (`10--1` is arithmetic), and also take `#` comments.
                b'-' if next == Some(b'-')
                    && (!mysql
                        || self.bytes.get(self.at + 2).is_none_or(|byte| {
                            byte.is_ascii_whitespace() || byte.is_ascii_control()
                        })) =>
                {
                    self.skip_until("\n");
                }
                b'#' if mysql => self.skip_until("\n"),
                b'/' if next == Some(b'*') => self.skip_block_comment(),
                b'?' if self.driver != Driver::Postgres => {
                    let start = self.at;
                    self.at += 1;
                    return Some(Token::Placeholder {
                        start,
                        end: self.at,
                        number: None,
                    });
                }
                b'$' if self.driver == Driver::Postgres => {
                    let start = self.at;
                    let digits = self.bytes[start + 1..]
                        .iter()
                        .take_while(|byte| byte.is_ascii_digit())
                        .count();
                    let identifier = start > 0
                        && (self.bytes[start - 1].is_ascii_alphanumeric()
                            || self.bytes[start - 1] == b'_');
                    if digits > 0 && !identifier {
                        self.at = start + 1 + digits;
                        // Digits past `usize` name no bound value, as `$0` doesn't.
                        let number = self.sql[start + 1..self.at].parse().unwrap_or(usize::MAX);
                        return Some(Token::Placeholder {
                            start,
                            end: self.at,
                            number: Some(number),
                        });
                    }
                    let tag = self.bytes[start + 1..]
                        .iter()
                        .take_while(|byte| byte.is_ascii_alphanumeric() || **byte == b'_')
                        .count();
                    if !identifier && self.bytes.get(start + 1 + tag) == Some(&b'$') {
                        let tag = &self.sql[start..start + tag + 2];
                        self.at = start + tag.len();
                        self.skip_until(tag);
                    } else {
                        self.at += 1;
                        return Some(Token::Code {
                            at: start,
                            depth: self.depth,
                        });
                    }
                }
                _ => {
                    let at = self.at;
                    let depth = self.depth;
                    match byte {
                        b'(' => self.depth += 1,
                        b')' => self.depth = self.depth.saturating_sub(1),
                        _ => {}
                    }
                    self.at += 1;
                    return Some(Token::Code { at, depth });
                }
            }
        }
    }
}

/// For each byte of `sql`, whether it's code outside parentheses (a placeholder counts as code).
pub(crate) fn top_level(driver: Driver, sql: &str) -> Vec<bool> {
    let mut top = vec![false; sql.len()];
    for token in Lexer::new(driver, sql) {
        match token {
            Token::Code { at, depth: 0 } if sql.as_bytes()[at] != b'(' => top[at] = true,
            Token::Placeholder { start, end, .. } => top[start..end].fill(true),
            Token::Code { .. } => {}
        }
    }
    top
}

/// The byte where `keyword` (lowercase words separated by single spaces) starts outside
/// parentheses, literals and comments, at or after `from`, as a whole word in any case.
pub(crate) fn find_keyword(sql: &str, top: &[bool], keyword: &str, from: usize) -> Option<usize> {
    let lower = sql.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut search = from;
    while let Some(offset) = lower.get(search..)?.find(keyword) {
        let start = search + offset;
        let end = start + keyword.len();
        let before = start == 0 || !is_word(bytes[start - 1]);
        let after = end == bytes.len() || !is_word(bytes[end]);
        if before && after && top[start..end].iter().all(|top| *top) {
            return Some(start);
        }
        search = start + 1;
    }
    None
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' || byte == b'`' || byte == b'"'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(values: &[i64]) -> Vec<Value<'static>> {
        values
            .iter()
            .map(|value: &i64| Value::BigInteger(Some(*value)))
            .collect()
    }

    #[test]
    fn question_marks_take_the_values_in_order() {
        let fragment = Fragment::compiled(
            Driver::Sqlite,
            "select '?', `a?`, \"b?\" from t where a = ? and b = ? -- ?\n",
            &values(&[1, 2]),
        )
        .unwrap();
        assert_eq!(fragment.bindings(), values(&[1, 2]).as_slice());
        assert_eq!(
            fragment.render(Driver::Sqlite).0,
            "select '?', `a?`, \"b?\" from t where a = ? and b = ? -- ?\n"
        );
    }

    #[test]
    fn postgres_placeholders_are_renumbered_across_fragments() {
        let first =
            Fragment::compiled(Driver::Postgres, "select $1, $2", &values(&[1, 2])).unwrap();
        let second = Fragment::compiled(
            Driver::Postgres,
            "where a = $1 and b = 'x$1' and c = $$y $1$$",
            &values(&[3]),
        )
        .unwrap();
        let mut whole = first;
        whole.push_str(" ").push(&second);
        let (text, bindings) = whole.render(Driver::Postgres);
        assert_eq!(
            text,
            "select $1, $2 where a = $3 and b = 'x$1' and c = $$y $1$$"
        );
        assert_eq!(bindings, values(&[1, 2, 3]));
    }

    #[test]
    fn rendering_moves_bindings_and_preserves_unicode_and_repeated_parameters() {
        let fragment = Fragment::compiled(
            Driver::Postgres,
            "$2 || 'Málaga 東京' || $1 || $2",
            &values(&[7, 9]),
        )
        .unwrap();
        let storage = fragment.bindings().as_ptr();
        let (sql, params) = fragment.render(Driver::Postgres);
        assert_eq!(sql, "$1 || 'Málaga 東京' || $2 || $3");
        assert_eq!(params, values(&[9, 7, 9]));
        assert_eq!(storage, params.as_ptr());
    }

    #[test]
    fn a_count_mismatch_fails() {
        assert!(Fragment::compiled(Driver::Sqlite, "select ?", &[]).is_err());
        assert!(Fragment::compiled(Driver::MySql, "select 1", &values(&[1])).is_err());
    }

    #[test]
    fn an_empty_text_read_as_a_vector_lacks_its_embedding() {
        let lacks = |driver, sql, texts: &[&'static str]| {
            let values: Vec<Value<'static>> = texts
                .iter()
                .map(|text| Value::Text(Some((*text).into())))
                .collect();
            Fragment::compiled(driver, sql, &values)
                .unwrap()
                .lacks_an_embedding(driver)
        };
        let postgres = "select $1 where (a <=> $2::vector) <= $3";
        assert!(lacks(Driver::Postgres, postgres, &["", "", "x"]));
        assert!(!lacks(Driver::Postgres, postgres, &["", "[1]", ""]));
        let mariadb = "select ? where vec_distance_cosine(a, vec_fromtext(?)) <= ?";
        assert!(lacks(Driver::MariaDb, mariadb, &["", "", "x"]));
        assert!(!lacks(Driver::MariaDb, mariadb, &["", "[1]", ""]));
    }

    #[test]
    fn mysql_strings_escape_with_backslashes() {
        let fragment =
            Fragment::compiled(Driver::MySql, r"select 'a\'?' , ?", &values(&[1])).unwrap();
        assert_eq!(fragment.bindings().len(), 1);
    }

    #[test]
    fn slices_keep_their_own_values() {
        let fragment = Fragment::compiled(
            Driver::Sqlite,
            "select ? from t where a = ?",
            &values(&[1, 2]),
        )
        .unwrap();
        let start = fragment.as_str().find(" where").unwrap();
        let slice = fragment.slice(start, fragment.as_str().len());
        assert_eq!(slice.bindings(), values(&[2]).as_slice());
        assert_eq!(slice.trim().as_str().matches(MARK).count(), 1);
    }

    #[test]
    fn keywords_are_found_at_the_top_level_only() {
        let sql = "select a from (select b from c where d) as e WHERE f = 'where' order by g";
        let top = top_level(Driver::Sqlite, sql);
        let at = find_keyword(sql, &top, "where", 0).unwrap();
        assert_eq!(&sql[at..at + 7], "WHERE f");
        assert_eq!(find_keyword(sql, &top, "from", 0), Some(9));
        assert!(find_keyword(sql, &top, "order by", 0).is_some());
        assert!(find_keyword(sql, &top, "limit", 0).is_none());
    }

    #[test]
    fn identifiers_are_quoted_per_driver() {
        assert_eq!(quote(Driver::Postgres, "a\"b").unwrap(), "\"a\"\"b\"");
        assert_eq!(quote(Driver::Sqlite, "a`b").unwrap(), "`a``b`");
        assert_eq!(
            quote_path(Driver::MySql, "posts.views").unwrap(),
            "`posts`.`views`"
        );
        assert!(quote(Driver::Sqlite, "a\u{E000}").is_err());
    }

    #[test]
    fn malformed_postgres_placeholders_fail() {
        assert!(Fragment::compiled(Driver::Postgres, "select $0", &values(&[1])).is_err());
        assert!(
            Fragment::compiled(
                Driver::Postgres,
                "select $99999999999999999999999",
                &values(&[1])
            )
            .is_err()
        );
    }

    #[test]
    fn mysql_double_dash_needs_a_space_to_start_a_comment() {
        let fragment =
            Fragment::compiled(Driver::MySql, "select 10--? as n", &values(&[1])).unwrap();
        assert_eq!(fragment.bindings().len(), 1);
        let fragment =
            Fragment::compiled(Driver::MySql, "select ? -- ?\n# ?\n", &values(&[1])).unwrap();
        assert_eq!(fragment.bindings().len(), 1);
    }

    #[test]
    fn postgres_block_comments_nest() {
        let fragment = Fragment::compiled(
            Driver::Postgres,
            "select /* outer /* inner */ $2 */ $1::bigint",
            &values(&[1]),
        )
        .unwrap();
        assert_eq!(fragment.bindings(), values(&[1]).as_slice());
        let fragment =
            Fragment::compiled(Driver::Sqlite, "select /* a /* b */ ?", &values(&[1])).unwrap();
        assert_eq!(fragment.bindings().len(), 1);
    }
}
