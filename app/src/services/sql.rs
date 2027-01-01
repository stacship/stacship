//! Runs SQL that customers wrote, from their files or the dashboard.
//!
//! Postgres runs each statement through `EXECUTE`, which refuses `COMMIT` and `ROLLBACK`. Whatever the SQL does, it
//! stays inside our transaction, so a plan can be undone and a failure leaves nothing behind.

use laravel::db::{DatabaseError, Transaction};
use serde::{Deserialize, Serialize};

use super::project_database::Caller;
use crate::errors::{ApiError, ErrorCode};

/// Postgres's code for a lock that wasn't free in time.
const LOCKED: &str = "55P03";
/// And for a connection that a superuser ended.
pub(super) const STOPPED: &str = "57P01";

const RUN: &str = "DO $stacship$ BEGIN EXECUTE current_setting('stacship.sql'); END $stacship$";

/// Like `RUN`, but keeps the first rows. All rows are read, because reading them can have effects.
const RUN_AND_KEEP_ROWS: &str = r"
DO $stacship$
DECLARE found record; names json; cells json; kept json[] := '{}'; size int := 0; total bigint := 0;
BEGIN
  BEGIN
    FOR found IN EXECUTE current_setting('stacship.sql') LOOP
      total := total + 1;
      IF total <= 200 AND size < 1000000 THEN
        SELECT json_agg(c.key ORDER BY c.at), json_agg(left(c.value, 2000) ORDER BY c.at) INTO names, cells
          FROM json_each_text(to_json(found)) WITH ORDINALITY AS c(key, value, at);
        size := size + length(cells::text);
        kept := kept || cells;
      END IF;
    END LOOP;
    PERFORM set_config('stacship.result', json_build_object(
        'columns', coalesce(names, '[]'), 'rows', array_to_json(kept), 'total', total)::text, true);
  EXCEPTION WHEN invalid_cursor_definition THEN
    -- The statement returns no rows, and hasn't run yet.
    EXECUTE current_setting('stacship.sql');
    GET DIAGNOSTICS total = ROW_COUNT;
    PERFORM set_config('stacship.result', json_build_object('affected', total)::text, true);
  END;
END $stacship$";

/// What one statement did.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Output {
    Rows {
        columns: Vec<String>,
        /// The first ones, with long values cut off.
        rows: Vec<Vec<Option<String>>>,
        total: u64,
    },
    Done {
        affected: u64,
    },
}

/// A mistake in the customer's SQL.
#[derive(Debug, thiserror::Error)]
#[error("line {line}: {message}")]
pub struct SqlError {
    /// Where the failed statement starts.
    pub line: usize,
    pub message: String,
    /// Postgres's code for it.
    pub state: String,
}

impl SqlError {
    /// Nothing is wrong with the SQL. Another query was in its way.
    pub fn is_locked(&self) -> bool {
        self.state == LOCKED
    }
}

/// Run all statements in `sql`.
pub async fn run(tx: &mut Transaction<'_>, sql: &str) -> laravel::Result<()> {
    for statement in split(sql) {
        execute(tx, &statement, RUN).await?;
    }

    Ok(())
}

/// Run all statements in `sql` and return what each one did.
pub async fn run_and_keep_rows(tx: &mut Transaction<'_>, sql: &str) -> laravel::Result<Vec<Output>> {
    let mut outputs = Vec::new();
    for statement in split(sql) {
        execute(tx, &statement, RUN_AND_KEEP_ROWS).await?;
        let output = tx
            .query("SELECT current_setting('stacship.result')")
            .scalar::<String>()
            .await?
            .unwrap_or_default();
        outputs.push(serde_json::from_str(&output)?);
    }

    Ok(outputs)
}

async fn execute(tx: &mut Transaction<'_>, statement: &Statement<'_>, runner: &'static str) -> laravel::Result<()> {
    tx.query("SELECT set_config('stacship.sql', $1, true) IS NULL")
        .bind(statement.text)
        .select_one()
        .await?;

    match tx.query(runner).unprepared().await {
        Ok(_) => Ok(()),
        Err(error) => Err(match explain(&error) {
            Some(message) => SqlError {
                line: statement.line,
                message,
                state: state(&error).unwrap_or_default(),
            }
            .into(),
            None => error,
        }),
    }
}

/// Whether another query held on to a table for too long.
pub(super) fn is_locked(error: &laravel::Error) -> bool {
    state(error).as_deref() == Some(LOCKED)
}

fn state(error: &laravel::Error) -> Option<String> {
    error
        .downcast_ref::<DatabaseError>()?
        .as_server_error()?
        .code
        .as_deref()
        .map(str::to_owned)
}

/// Explain what went wrong to a program that sent SQL to run as `caller`.
pub fn answer(error: laravel::Error, caller: &Caller) -> laravel::Error {
    let Some(problem) = error.downcast_ref::<SqlError>() else {
        return error;
    };
    let (code, fix) = match problem.state.as_str() {
        LOCKED => (ErrorCode::TableLocked, "Try again in a moment."),
        "57014" => (
            ErrorCode::QueryTimeout,
            "Use a filter, fewer rows, or an index. SQL may take 10 seconds.",
        ),
        "25006" => (
            ErrorCode::ReadOnly,
            "To change rows, send `write: true` (`stacship sql --write`).",
        ),
        "42501" if *caller != Caller::Service => (
            ErrorCode::PermissionDenied,
            if *caller == Caller::Anonymous {
                "This is what a public key may do. To allow more, add a policy in the `policies` folder and run `stacship deploy`."
            } else {
                "This is what this user may do. To allow more, add a policy in the `policies` folder and run `stacship deploy`."
            },
        ),
        "42501" => (
            ErrorCode::PermissionDenied,
            "SQL only reads and changes rows. Change tables and policies in the project's files, and run `stacship deploy`.",
        ),
        _ => (ErrorCode::SqlFailed, "Correct the SQL and run it again."),
    };

    ApiError::build(code, format!("SQL {problem}. Nothing was changed."), fix)
}

/// The server's message when the SQL is to blame, and `None` when the connection or the server is.
pub(super) fn explain(error: &laravel::Error) -> Option<String> {
    let server = error.downcast_ref::<DatabaseError>()?.as_server_error()?;

    match server.code.as_deref().unwrap_or_default() {
        "0A000" if server.message.contains("transaction commands") => {
            Some("leave out BEGIN, COMMIT and ROLLBACK. Everything already runs in one transaction".into())
        }
        "55P03" => Some("another query is using this table. Try again in a moment".into()),
        "57014" => Some("this took too long and was stopped".into()),
        "53400" => {
            Some("this needs more than 1 GB for sorting or joining. Use a filter, fewer rows, or an index".into())
        }
        // Lost connections and a server that is shutting down or out of resources...
        code if code.starts_with("08") || code.starts_with("57") || code.starts_with("53") => None,
        _ => Some(server.message.clone()),
    }
}

#[derive(Debug, PartialEq)]
struct Statement<'a> {
    text: &'a str,
    line: usize,
}

/// Split SQL at the semicolons that end statements, the way `psql` does.
///
/// This only decides how errors and results are shown. Nothing depends on it for safety.
fn split(sql: &str) -> Vec<Statement<'_>> {
    let bytes = sql.as_bytes();
    let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80;
    let mut statements = Vec::new();
    let mut start = None;
    // A function's body between BEGIN ATOMIC and END has semicolons of its own...
    let (mut parentheses, mut blocks) = (0_usize, 0_usize);
    let mut words: Vec<String> = Vec::new();
    let mut at = 0;

    while at < bytes.len() {
        let rest = &sql[at..];
        if rest.starts_with("--") {
            at += rest.find('\n').unwrap_or(rest.len());
            continue;
        }
        if rest.starts_with("/*") {
            at += comment_length(rest);
            continue;
        }
        if bytes[at].is_ascii_whitespace() {
            at += 1;
            continue;
        }
        if bytes[at] == b';' && parentheses == 0 && blocks == 0 {
            if let Some(start) = start.take() {
                statements.push(statement(sql, start, at));
            }
            words.clear();
            at += 1;
            continue;
        }

        start.get_or_insert(at);
        match bytes[at] {
            b'\'' => at += quoted_length(rest, '\'', false),
            b'"' => at += quoted_length(rest, '"', false),
            b'$' => at += dollar_quoted_length(rest),
            b'(' => {
                parentheses += 1;
                at += 1;
            }
            b')' => {
                parentheses = parentheses.saturating_sub(1);
                at += 1;
            }
            byte if is_word(byte) => {
                let length = bytes[at..]
                    .iter()
                    .take_while(|&&byte| is_word(byte) || byte == b'$')
                    .count();
                let word = rest[..length].to_ascii_lowercase();
                at += length;
                if word == "e" && bytes.get(at) == Some(&b'\'') {
                    at += quoted_length(&sql[at..], '\'', true);
                    continue;
                }
                let makes_function = words.first().is_some_and(|word| word == "create")
                    && words
                        .iter()
                        .take(4)
                        .any(|word| word == "function" || word == "procedure");
                if word == "atomic" && makes_function && words.last().is_some_and(|word| word == "begin") {
                    blocks = 1;
                } else if blocks > 0 && word == "case" {
                    blocks += 1;
                } else if blocks > 0 && word == "end" {
                    blocks -= 1;
                }
                words.push(word);
            }
            _ => at += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    if let Some(start) = start {
        statements.push(statement(sql, start, sql.len()));
    }

    statements
}

fn statement(sql: &str, start: usize, end: usize) -> Statement<'_> {
    Statement {
        text: sql[start..end].trim_end(),
        line: sql[..start].matches('\n').count() + 1,
    }
}

/// Comments can contain comments.
fn comment_length(text: &str) -> usize {
    let (mut depth, mut at) = (0, 0);
    while at < text.len() {
        let rest = &text.as_bytes()[at..];
        if rest.starts_with(b"/*") {
            depth += 1;
            at += 2;
        } else if rest.starts_with(b"*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else {
            at += 1;
        }
    }

    text.len()
}

/// A doubled quote stays inside. It looks like one text ending and another starting, which splits the same.
fn quoted_length(text: &str, quote: char, backslashes: bool) -> usize {
    let mut escaped = false;
    for (index, character) in text.char_indices().skip(1) {
        if escaped {
            escaped = false;
        } else if backslashes && character == '\\' {
            escaped = true;
        } else if character == quote {
            if backslashes && text[index + 1..].starts_with(quote) {
                escaped = true;
                continue;
            }
            return index + 1;
        }
    }

    text.len()
}

fn dollar_quoted_length(text: &str) -> usize {
    let Some(end) = text[1..].find('$').map(|index| index + 2) else {
        return 1;
    };
    let tag = &text[..end];
    let name = &tag[1..end - 1];
    if name.starts_with(|first: char| first.is_ascii_digit())
        || !name
            .chars()
            .all(|character| character.is_alphanumeric() || character == '_')
    {
        return 1;
    }

    text[end..]
        .find(tag)
        .map_or(text.len(), |index| end + index + tag.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(sql: &str) -> Vec<&str> {
        split(sql).into_iter().map(|statement| statement.text).collect()
    }

    #[test]
    fn statements_end_at_semicolons_and_know_their_line() {
        let statements = split("-- first; not a statement\n\nSELECT 1;\n/* a; /* b; */ */ SELECT\n 2 ;;\n -- end;");
        let expected = [
            Statement {
                text: "SELECT 1",
                line: 3,
            },
            Statement {
                text: "SELECT\n 2",
                line: 4,
            },
        ];
        assert_eq!(statements, expected);
    }

    #[test]
    fn semicolons_inside_quotes_and_bodies_are_kept() {
        for one in [
            "SELECT 'a;b', 'it''s;', \"odd;name\"",
            r"SELECT E'a\';b', E'c'';d'",
            "SELECT 'é;ü', $1, a$b",
            "DO $$ BEGIN PERFORM 1; END $$",
            "CREATE FUNCTION f() RETURNS int LANGUAGE sql AS $body$ SELECT $$;$$; SELECT 1; $body$",
            "CREATE OR REPLACE FUNCTION f() RETURNS int BEGIN ATOMIC SELECT CASE WHEN true THEN 1 END; SELECT 2; END",
            "CREATE RULE r AS ON INSERT TO t DO (SELECT 1; SELECT 2)",
        ] {
            assert_eq!(texts(&format!("{one}; SELECT 1;")), [one, "SELECT 1"]);
        }
    }

    #[test]
    fn unfinished_sql_is_passed_on_for_postgres_to_refuse() {
        for text in ["SELECT 'a; b", "SELECT $x$ a; b", "SELECT (1; 2", "/* a; b", ""] {
            assert!(texts(text).len() <= 1, "{text}");
        }
    }
}
