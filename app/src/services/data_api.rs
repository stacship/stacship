//! Reads and writes a project's own tables, whose names and columns are only known at run time.
//!
//! Every name in a request is looked up in the project's schema and quoted. Every value is bound. Rows travel as the
//! JSON text that Postgres reads and writes, so numbers keep all their digits.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use laravel::db::{AssertSqlSafe, DatabaseError, Transaction};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::errors::{ApiError, ErrorCode};

pub const MAX_ROWS: u32 = 1000;
const DEFAULT_ROWS: u32 = 100;
/// The most JSON one answer may hold, because all of it is in our memory at once.
const MAX_BYTES: u32 = 10_000_000;
/// The same for people who watch, because many of them do that at once.
const MAX_WATCHED: u32 = 2_000_000;

/// A mistake in the caller's request.
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum RequestError {
    #[error("There is no table `{0}` that this key can use.")]
    UnknownTable(String),
    #[error("Table `{table}` has no column `{column}`.")]
    UnknownColumn {
        table: String,
        column: String,
        columns: String,
    },
    #[error("There is nothing to write.")]
    EmptyRow,
    #[error("The body isn't JSON with columns and values: {0}.")]
    Body(String),
    #[error("Row {0} doesn't have the same columns as row 1.")]
    UnevenRows(usize),
    #[error("This would reach every row of the table, because it has no filter.")]
    NoFilter,
    #[error("`limit` can be {MAX_ROWS} at most.")]
    Limit,
    #[error("The answer would be larger than 10 MB.")]
    TooLarge,
    #[error("The rows to watch are larger than 2 MB.")]
    TooMuchToWatch,
    #[error("{problem}")]
    Query { problem: String, fix: String },
}

impl RequestError {
    fn code(&self) -> ErrorCode {
        match self {
            Self::UnknownTable(_) => ErrorCode::TableNotFound,
            Self::UnknownColumn { .. } => ErrorCode::ColumnNotFound,
            Self::EmptyRow | Self::Body(_) | Self::UnevenRows(_) => ErrorCode::InvalidBody,
            Self::NoFilter => ErrorCode::FilterRequired,
            Self::Limit | Self::Query { .. } => ErrorCode::InvalidQuery,
            Self::TooLarge | Self::TooMuchToWatch => ErrorCode::AnswerTooLarge,
        }
    }

    pub fn fix(&self) -> Cow<'static, str> {
        match self {
            Self::UnknownTable(_) => "Check the name. New tables come from a migration and `stacship deploy`.".into(),
            Self::UnknownColumn { columns, .. } => format!("Use one of its columns: {columns}.").into(),
            Self::EmptyRow => "Send at least one column with a value.".into(),
            Self::Body(_) => {
                "Send an object such as `{\"title\": \"Lunch\"}`. An insert also takes a list of them.".into()
            }
            Self::UnevenRows(_) => "Use null for a missing value, or send that row in a request of its own.".into(),
            Self::NoFilter => {
                "Add a filter such as `id=eq.5`. If you mean every row, use one that matches them all, such as \
                 `id=not.is.null`."
                    .into()
            }
            Self::Limit => "Use `offset` to get the rows after that.".into(),
            Self::TooLarge | Self::TooMuchToWatch => "Select fewer columns or rows.".into(),
            Self::Query { fix, .. } => fix.clone().into(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct Select {
    pub table: String,
    /// All columns when empty.
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub filters: Vec<Filter>,
    /// The primary key always comes last, so that pages don't repeat or skip rows.
    #[serde(default)]
    pub order: Vec<(String, Direction)>,
    pub limit: Option<u32>,
    #[serde(default)]
    pub offset: u32,
    /// Also count all rows that match, which takes longer.
    #[serde(default)]
    pub count: bool,
}

/// Column, operator and value, such as `["age", "gte", 18]`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Filter(pub String, pub Operator, pub Value);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operator {
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    /// `*` matches any text.
    Like,
    NotLike,
    /// Like `Like`, but upper and lower case are the same.
    Ilike,
    NotIlike,
    /// The value is a list.
    In,
    NotIn,
    /// The value is null, true or false.
    Is,
    IsNot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Nulls come last, unlike in `AscNullsFirst`.
    Asc,
    AscNullsFirst,
    /// Nulls come first, unlike in `DescNullsLast`.
    Desc,
    DescNullsLast,
}

/// Rows that were read.
#[derive(Debug, Serialize)]
pub struct Rows {
    pub data: Box<RawValue>,
    pub has_more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<i64>,
}

/// What a write did.
#[derive(Debug, Serialize)]
pub struct Changes {
    pub affected: u64,
    /// The rows as they are now, or as they were before they were deleted. Only when asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Box<RawValue>>,
}

/// Rows to write, as JSON text. Postgres turns the values into each column's type.
#[derive(Debug)]
pub struct NewRows {
    json: String,
    columns: BTreeSet<String>,
}

impl NewRows {
    /// One object, for an update.
    pub fn one(json: &[u8]) -> Result<Self, RequestError> {
        let row: BTreeMap<String, IgnoredAny> = parse(json)?;

        Self::new(json, row)
    }

    /// One object or a list of them, for an insert.
    pub fn many(json: &[u8]) -> Result<Self, RequestError> {
        if json.trim_ascii_start().first() != Some(&b'[') {
            let mut rows = Self::one(json)?;
            rows.json = format!("[{}]", rows.json);

            return Ok(rows);
        }
        let mut rows = parse::<Vec<BTreeMap<String, IgnoredAny>>>(json)?.into_iter();
        let first = rows.next().ok_or(RequestError::EmptyRow)?;
        for (index, row) in rows.enumerate() {
            if !row.keys().eq(first.keys()) {
                return Err(RequestError::UnevenRows(index + 2));
            }
        }

        Self::new(json, first)
    }

    fn new(json: &[u8], row: BTreeMap<String, IgnoredAny>) -> Result<Self, RequestError> {
        if row.is_empty() {
            return Err(RequestError::EmptyRow);
        }

        Ok(Self {
            // Valid JSON is always UTF-8...
            json: String::from_utf8_lossy(json).into_owned(),
            columns: row.into_keys().collect(),
        })
    }
}

fn parse<'a, T: Deserialize<'a>>(json: &'a [u8]) -> Result<T, RequestError> {
    serde_json::from_slice(json).map_err(|error| RequestError::Body(error.to_string()))
}

pub async fn select(tx: &mut Transaction<'_>, request: &Select) -> laravel::Result<Rows> {
    let limit = request.limit.unwrap_or(DEFAULT_ROWS);
    if limit > MAX_ROWS {
        return Err(RequestError::Limit.into());
    }
    let table = Table::find(tx, &request.table).await?;
    let mut bindings = Bindings::default();
    let columns = table.list(&request.columns)?;
    let conditions = table.conditions(&request.filters, &mut bindings)?;
    let counted = bindings.clone();

    let order = table.order(&request.order)?;

    // One more than asked for, to know whether there are more...
    let sql = format!(
        "SELECT {columns} FROM {name} AS t{conditions}{order} LIMIT {}::bigint OFFSET {}::bigint",
        bindings.add(Some((limit + 1).to_string())),
        bindings.add(Some(request.offset.to_string())),
        name = table.name,
    );
    let (data, found) = collect(tx, "", &sql, limit, bindings).await?;

    let total = if request.count {
        let sql = format!("SELECT count(*) FROM {} AS t{conditions}", table.name);
        counted.query(tx, sql).scalar().await?
    } else {
        None
    };

    Ok(Rows {
        data,
        has_more: found > i64::from(limit),
        total,
    })
}

/// Rows for someone who watches them.
#[derive(Debug)]
pub struct Watched {
    /// The columns of the key.
    pub key: Vec<String>,
    pub rows: Vec<WatchedRow>,
    pub has_more: bool,
}

#[derive(Debug)]
pub struct WatchedRow {
    /// The key's values as a JSON list. Triggers write it the same way, so the texts are equal.
    pub key: String,
    pub json: String,
}

/// The rows that match, or only those of them with the keys `changed`, wherever they are in the order.
pub async fn watch(tx: &mut Transaction<'_>, request: &Select, changed: Option<&[String]>) -> laravel::Result<Watched> {
    let limit = request.limit.unwrap_or(DEFAULT_ROWS);
    if limit > MAX_ROWS {
        return Err(RequestError::Limit.into());
    }
    let table = Table::find(tx, &request.table).await?;
    if table.key.is_empty() || !table.reads_key {
        return Err(RequestError::Query {
            problem: format!(
                "The key of `{}` can't be read, so nobody can tell its rows apart.",
                request.table
            ),
            fix: "Let this caller read the columns of the table's primary key.".into(),
        }
        .into());
    }
    if let Some(column) = table
        .key
        .iter()
        .find(|column| !request.columns.is_empty() && !request.columns.contains(column))
    {
        return Err(RequestError::Query {
            problem: format!("`select` leaves out `{column}`, which tells the rows apart."),
            fix: format!("Add `{column}` to `select`, or leave `select` out."),
        }
        .into());
    }

    let mut bindings = Bindings::default();
    let columns = table.list(&request.columns)?;
    let mut conditions = table.conditions(&request.filters, &mut bindings)?;
    let mut rest = String::new();
    if let Some(keys) = changed {
        let keys = bindings.add(Some(format!("[{}]", keys.join(","))));
        for (place, name) in table.key.iter().enumerate() {
            // Not joined with the list, because Postgres would then read the whole table for each person who watches...
            conditions.push_str(&format!(
                "{} t.{} = ANY (ARRAY(SELECT (k ->> {place})::{} FROM json_array_elements({keys}::json) k))",
                if conditions.is_empty() { " WHERE" } else { " AND" },
                quote(name),
                table.column(name)?.plain_type,
            ));
        }
    } else {
        rest = format!(
            "{} LIMIT {}::bigint",
            table.order(&request.order)?,
            bindings.add(Some((limit + 1).to_string()))
        );
    }
    let key = table
        .key
        .iter()
        .map(|column| format!("to_json(t.{})", quote(column)))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT to_jsonb(ARRAY[{key}])::text AS key, (SELECT row_to_json(r.*) FROM (SELECT {columns}) r)::text AS line
         FROM {} AS t{conditions}{rest}",
        table.name,
    );
    let (rows, has_more) = keyed(tx, &sql, changed.is_none().then_some(limit), bindings).await?;

    Ok(Watched {
        key: table.key,
        rows,
        has_more,
    })
}

/// Files for someone who watches those whose path starts with `prefix`, like [`watch`].
pub async fn watch_files(
    tx: &mut Transaction<'_>,
    bucket: &str,
    prefix: &str,
    limit: u32,
    changed: Option<&[String]>,
) -> laravel::Result<Watched> {
    let mut bindings = Bindings::default();
    let bucket = bindings.add(Some(bucket.into()));
    let prefix = bindings.add(Some(prefix.into()));
    let rest = match changed {
        Some(keys) => format!(
            "AND id = ANY (ARRAY(SELECT (k ->> 0)::uuid FROM json_array_elements({}::json) k))",
            bindings.add(Some(format!("[{}]", keys.join(","))))
        ),
        None => format!(
            "ORDER BY path LIMIT {}::bigint",
            bindings.add(Some((limit + 1).to_string()))
        ),
    };
    let sql = format!(
        "SELECT to_jsonb(ARRAY[to_json(id)])::text AS key, json_build_object('id', id, 'path', path, 'owner', owner,
             'size', size, 'type', type, 'created_at', created_at, 'updated_at', updated_at)::text AS line
         FROM storage.files WHERE bucket = {bucket} AND path >= {prefix} AND starts_with(path, {prefix}) {rest}"
    );
    let (rows, has_more) = keyed(tx, &sql, changed.is_none().then_some(limit), bindings).await?;

    Ok(Watched {
        key: vec!["id".into()],
        rows,
        has_more,
    })
}

/// Get the lines of `sql` with their keys, at most `limit` of them, and whether there are more.
async fn keyed(
    tx: &mut Transaction<'_>,
    sql: &str,
    limit: Option<u32>,
    bindings: Bindings,
) -> laravel::Result<(Vec<WatchedRow>, bool)> {
    // What's too large isn't sent to us at all...
    let sql = format!(
        "SELECT CASE WHEN size <= {MAX_WATCHED} THEN key END AS key, CASE WHEN size <= {MAX_WATCHED} THEN line END AS line
         FROM (SELECT key, line, sum(octet_length(line)) OVER (ROWS UNBOUNDED PRECEDING) AS size FROM ({sql}) l) sized"
    );
    let found = bindings.query(tx, sql).select().await?;
    let mut rows = Vec::with_capacity(found.len());
    for row in &found {
        let (Some(key), Some(json)) = (row.try_get("key")?, row.try_get("line")?) else {
            return Err(RequestError::TooMuchToWatch.into());
        };
        rows.push(WatchedRow { key, json });
    }
    let found = rows.len();
    if let Some(limit) = limit {
        rows.truncate(usize::try_from(limit)?);
    }
    let has_more = rows.len() < found;

    Ok((rows, has_more))
}

/// Add rows. `returning` lists the columns to get back, or all of them when it's empty.
pub async fn insert(
    tx: &mut Transaction<'_>,
    table: &str,
    rows: &NewRows,
    returning: Option<&[String]>,
) -> laravel::Result<Changes> {
    let table = Table::find(tx, table).await?;
    let mut bindings = Bindings::default();
    let json = bindings.add(Some(rows.json.clone()));
    let (names, types) = table.new_values(rows)?;
    let sql = format!(
        "INSERT INTO {} AS t ({}) SELECT {} FROM json_to_recordset({json}::json) AS n({types})",
        table.name,
        names.join(", "),
        names
            .iter()
            .map(|name| format!("n.{name}"))
            .collect::<Vec<_>>()
            .join(", "),
    );

    change(tx, &table, sql, bindings, returning).await
}

/// Change all rows that match `filters`, which can't be empty.
pub async fn update(
    tx: &mut Transaction<'_>,
    table: &str,
    filters: &[Filter],
    row: &NewRows,
    returning: Option<&[String]>,
) -> laravel::Result<Changes> {
    if filters.is_empty() {
        return Err(RequestError::NoFilter.into());
    }
    let table = Table::find(tx, table).await?;
    let mut bindings = Bindings::default();
    let json = bindings.add(Some(row.json.clone()));
    let (names, types) = table.new_values(row)?;
    let sql = format!(
        "UPDATE {} AS t SET {} FROM json_to_record({json}::json) AS n({types}){}",
        table.name,
        names
            .iter()
            .map(|name| format!("{name} = n.{name}"))
            .collect::<Vec<_>>()
            .join(", "),
        table.conditions(filters, &mut bindings)?,
    );

    change(tx, &table, sql, bindings, returning).await
}

/// Delete all rows that match `filters`, which can't be empty.
pub async fn delete(
    tx: &mut Transaction<'_>,
    table: &str,
    filters: &[Filter],
    returning: Option<&[String]>,
) -> laravel::Result<Changes> {
    if filters.is_empty() {
        return Err(RequestError::NoFilter.into());
    }
    let table = Table::find(tx, table).await?;
    let mut bindings = Bindings::default();
    let sql = format!(
        "DELETE FROM {} AS t{}",
        table.name,
        table.conditions(filters, &mut bindings)?
    );

    change(tx, &table, sql, bindings, returning).await
}

/// Turn a caller's mistake into an answer that says what to fix. Our own problems stay as they are.
pub fn answer(error: laravel::Error) -> laravel::Error {
    if let Some(problem) = error.downcast_ref::<RequestError>() {
        return ApiError::build(problem.code(), problem.to_string(), problem.fix());
    }
    let Some(server) = error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error)
    else {
        return error;
    };

    let (code, fix) = match server.code.as_deref().unwrap_or_default() {
        "53400" => {
            return ApiError::build(
                ErrorCode::RefusedByDatabase,
                "The query needs more memory or space for sorting than a project gets.",
                "Add a filter, lower the limit, or add an index for the columns it filters and sorts by.",
            );
        }
        "57014" => {
            return ApiError::build(
                ErrorCode::QueryTimeout,
                "The query took too long and was stopped.",
                "Add a filter, lower the limit, or add an index for the columns it filters and sorts by.",
            );
        }
        "55P03" => {
            return ApiError::build(
                ErrorCode::TableLocked,
                "This table is being changed.",
                "Try again in a moment.",
            );
        }
        "40001" | "40P01" => {
            return ApiError::build(
                ErrorCode::WriteConflict,
                "Another request changed the same rows at the same time.",
                "Send the request again.",
            );
        }
        // Not allowed by a permission or a policy...
        "42501" => (
            ErrorCode::PermissionDenied,
            "Allow it with a policy in the project's `policies` folder, or use a secret key on a server.",
        ),
        "23505" | "23P01" => (
            ErrorCode::AlreadyExists,
            "Use another value, or change the row that has it with PATCH.",
        ),
        "23503" => (
            ErrorCode::ReferenceConflict,
            "Add the row that this one points to first. Before deleting a row, delete those that point to it.",
        ),
        code if code.starts_with("22") || code.starts_with("23") => (
            ErrorCode::InvalidValue,
            "Send values that fit the type and rules of their columns.",
        ),
        "42P17" => (
            ErrorCode::RefusedByDatabase,
            "Its policies look into a table whose policies look back. Let only one of them look into the other, and check \
             the rest in a trigger.",
        ),
        // SQL in the project's own views, policies and triggers, and what can't be written to...
        code if ["42", "P0", "0A", "55", "44", "25"].contains(&code.get(..2).unwrap_or_default()) => (
            ErrorCode::RefusedByDatabase,
            "Look at how the table is defined, with its views, policies and triggers.",
        ),
        _ => return error,
    };

    ApiError::build(code, format!("Postgres refused this: {}.", server.message), fix)
}

/// Quote a name for use in SQL.
pub fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

struct Table {
    requested: String,
    name: String,
    columns: Vec<Column>,
    /// The primary key's columns, when they may be read.
    key: Vec<String>,
    /// Whether that's all of them.
    reads_key: bool,
}

struct Column {
    name: String,
    /// As SQL, with limits such as the length of a text.
    data_type: String,
    /// Without limits. Converting to a type with limits would cut a text off instead of refusing it.
    plain_type: String,
    readable: bool,
}

impl Table {
    /// Look up a table in `public` that the current role has some permission on.
    async fn find(tx: &mut Transaction<'_>, name: &str) -> laravel::Result<Self> {
        let rows = tx
            .query(
                "SELECT a.attname::text AS name, format_type(a.atttypid, a.atttypmod) AS data_type,
                     format_type(a.atttypid, -1) AS plain_type,
                     has_column_privilege(c.oid, a.attnum, 'SELECT') AS readable,
                     array_position(i.indkey::int2[], a.attnum) AS key
                 FROM pg_class c
                 JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
                 LEFT JOIN pg_index i ON i.indrelid = c.oid AND i.indisprimary
                 WHERE c.relnamespace = 'public'::regnamespace AND c.relname = $1 AND c.relkind IN ('r', 'p', 'v', 'm')
                   AND (has_table_privilege(c.oid, 'SELECT, INSERT, UPDATE, DELETE')
                        OR has_any_column_privilege(c.oid, 'SELECT, INSERT, UPDATE'))
                 ORDER BY a.attnum",
            )
            .bind(name)
            .select()
            .await?;
        let (mut columns, mut key, mut reads_key) = (Vec::new(), Vec::new(), true);
        for row in &rows {
            let column = Column {
                name: row.try_get("name")?,
                data_type: row.try_get("data_type")?,
                plain_type: row.try_get("plain_type")?,
                readable: row.try_get("readable")?,
            };
            if let Some(place) = row.try_get::<Option<i32>>("key")? {
                if column.readable {
                    key.push((place, column.name.clone()));
                } else {
                    reads_key = false;
                }
            }
            columns.push(column);
        }
        if columns.is_empty() {
            return Err(RequestError::UnknownTable(name.into()).into());
        }
        key.sort();

        Ok(Self {
            requested: name.into(),
            name: format!("public.{}", quote(name)),
            columns,
            key: key.into_iter().map(|(_, column)| column).collect(),
            reads_key,
        })
    }

    /// An `ORDER BY` with the key last, or nothing for a table without one.
    fn order(&self, wanted: &[(String, Direction)]) -> Result<String, RequestError> {
        let mut order = Vec::new();
        for (column, direction) in wanted {
            let direction = match direction {
                Direction::Asc => "ASC",
                Direction::AscNullsFirst => "ASC NULLS FIRST",
                Direction::Desc => "DESC",
                Direction::DescNullsLast => "DESC NULLS LAST",
            };
            order.push(format!("t.{} {direction}", quote(&self.column(column)?.name)));
        }
        order.extend(self.key.iter().map(|column| format!("t.{}", quote(column))));

        Ok(if order.is_empty() {
            String::new()
        } else {
            format!(" ORDER BY {}", order.join(", "))
        })
    }

    fn column(&self, name: &str) -> Result<&Column, RequestError> {
        self.columns
            .iter()
            .find(|column| column.name == name)
            .ok_or_else(|| RequestError::UnknownColumn {
                table: self.requested.clone(),
                column: name.into(),
                columns: self
                    .columns
                    .iter()
                    .map(|column| column.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            })
    }

    /// The columns to answer with, as SQL. All that may be read when `names` is empty.
    fn list(&self, names: &[String]) -> Result<String, RequestError> {
        let mut columns: Vec<String> = Vec::new();
        if names.is_empty() {
            columns.extend(
                self.columns
                    .iter()
                    .filter(|column| column.readable)
                    .map(|column| format!("t.{}", quote(&column.name))),
            );
        }
        for name in names {
            let column = format!("t.{}", quote(&self.column(name)?.name));
            // A name can only be in a JSON object once...
            if !columns.contains(&column) {
                columns.push(column);
            }
        }

        Ok(columns.join(", "))
    }

    /// The names of the columns to write, and the same names with their types.
    fn new_values(&self, rows: &NewRows) -> Result<(Vec<String>, String), RequestError> {
        let (mut names, mut types) = (Vec::new(), Vec::new());
        for name in &rows.columns {
            let column = self.column(name)?;
            types.push(format!("{} {}", quote(name), column.data_type));
            names.push(quote(name));
        }

        Ok((names, types.join(", ")))
    }

    /// A `WHERE` that all `filters` must match, or nothing when there are none.
    fn conditions(&self, filters: &[Filter], bindings: &mut Bindings) -> Result<String, RequestError> {
        let mut conditions = Vec::new();
        for Filter(name, operator, value) in filters {
            let column = self.column(name)?;
            let mut typed = |value: &Value| format!("{}::{}", bindings.add(as_text(value)), column.plain_type);
            let column = format!("t.{}", quote(name));

            conditions.push(match operator {
                Operator::Eq if value.is_null() => format!("{column} IS NULL"),
                Operator::Neq if value.is_null() => format!("{column} IS NOT NULL"),
                Operator::Eq => format!("{column} = {}", typed(value)),
                Operator::Neq => format!("{column} <> {}", typed(value)),
                Operator::Lt => format!("{column} < {}", typed(value)),
                Operator::Lte => format!("{column} <= {}", typed(value)),
                Operator::Gt => format!("{column} > {}", typed(value)),
                Operator::Gte => format!("{column} >= {}", typed(value)),
                Operator::In | Operator::NotIn => {
                    let Value::Array(values) = value else {
                        return Err(RequestError::Query {
                            problem: format!("`{name}` has no list of values for `in`."),
                            fix: "Send a list such as [1, 2, 3].".into(),
                        });
                    };
                    let is_in = *operator == Operator::In;
                    if values.is_empty() {
                        (!is_in).to_string()
                    } else {
                        let values: Vec<_> = values.iter().map(typed).collect();
                        format!(
                            "{column} {} ({})",
                            if is_in { "IN" } else { "NOT IN" },
                            values.join(", ")
                        )
                    }
                }
                Operator::Is | Operator::IsNot => {
                    let value = match value {
                        Value::Null => "NULL",
                        Value::Bool(true) => "TRUE",
                        Value::Bool(false) => "FALSE",
                        _ => {
                            return Err(RequestError::Query {
                                problem: format!("`{name}` is compared to something else than null, true or false."),
                                fix: "Use `eq` for other values.".into(),
                            });
                        }
                    };
                    format!(
                        "{column} IS {}{value}",
                        if *operator == Operator::Is { "" } else { "NOT " }
                    )
                }
                Operator::Like | Operator::NotLike | Operator::Ilike | Operator::NotIlike => {
                    let operator = match operator {
                        Operator::Like => "LIKE",
                        Operator::NotLike => "NOT LIKE",
                        Operator::Ilike => "ILIKE",
                        _ => "NOT ILIKE",
                    };
                    let pattern = as_text(value).map(|text| text.replace('*', "%"));
                    format!("{column}::text {operator} {}", bindings.add(pattern))
                }
            });
        }
        if conditions.is_empty() {
            return Ok(String::new());
        }

        Ok(format!(" WHERE {}", conditions.join(" AND ")))
    }
}

/// Values that travel as text. Postgres converts them to the type the SQL asks for.
#[derive(Clone, Default)]
struct Bindings(Vec<Option<String>>);

impl Bindings {
    /// The value's place in the SQL.
    fn add(&mut self, value: Option<String>) -> String {
        self.0.push(value);

        format!("${}::text", self.0.len())
    }

    fn query<'a>(self, tx: &'a mut Transaction<'_>, sql: String) -> laravel::db::Query<'a> {
        self.0
            .into_iter()
            .fold(tx.query(AssertSqlSafe(sql)), |query, value| query.bind(value))
    }
}

async fn change(
    tx: &mut Transaction<'_>,
    table: &Table,
    sql: String,
    bindings: Bindings,
    returning: Option<&[String]>,
) -> laravel::Result<Changes> {
    // Getting rows back needs permission to read them, so only ask for them when the caller does...
    let Some(columns) = returning else {
        let result = bindings.query(tx, sql).statement().await?;

        return Ok(Changes {
            affected: result.rows_affected(),
            data: None,
        });
    };
    let changed = format!("WITH changed AS ({sql} RETURNING {}) ", table.list(columns)?);
    let (data, affected) = collect(tx, &changed, "SELECT * FROM changed", u32::MAX, bindings).await?;

    Ok(Changes {
        affected: affected.unsigned_abs(),
        data: Some(data),
    })
}

/// Get the first `limit` rows of `sql` as a JSON list, and how many it has.
async fn collect(
    tx: &mut Transaction<'_>,
    with: &str,
    sql: &str,
    limit: u32,
    bindings: Bindings,
) -> laravel::Result<(Box<RawValue>, i64)> {
    // Written as `r.*`, because a table can have a column called `r`...
    let sql = format!(
        "{with}SELECT '[' || coalesce(string_agg(line, ',' ORDER BY n) FILTER (WHERE n <= {limit} AND size <= {MAX_BYTES}), '')
             || ']' AS data, count(*) AS found, coalesce(max(size) FILTER (WHERE n <= {limit}), 0) > {MAX_BYTES} AS too_large
         FROM (SELECT line, row_number() OVER (ROWS UNBOUNDED PRECEDING) AS n,
                   sum(octet_length(line)) OVER (ROWS UNBOUNDED PRECEDING) AS size
               FROM (SELECT row_to_json(r.*)::text AS line FROM ({sql}) r) lines) sized"
    );
    let row = bindings
        .query(tx, sql)
        .select_one()
        .await?
        .ok_or_else(|| laravel::Error::msg("collecting rows gave no answer"))?;
    if row.try_get("too_large")? {
        return Err(RequestError::TooLarge.into());
    }

    Ok((RawValue::from_string(row.try_get("data")?)?, row.try_get("found")?))
}

/// Postgres converts text to the column's type, so every value travels the same way.
fn as_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}
