//! What the columns of a project's tables hold, for programs that write types from it.

use laravel::db::Transaction;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Serialize)]
pub struct Table {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment: Option<String>,
    /// Whether it's a view, whose columns never say that they can't be empty.
    view: bool,
    /// Whether rows can be added. Policies and triggers may still refuse it, and a view may not take changes of rows.
    writable: bool,
    primary_key: Vec<String>,
    columns: Vec<Column>,
}

#[derive(Debug, Serialize)]
pub struct Column {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment: Option<String>,
    /// The type in SQL.
    #[serde(rename = "type")]
    data_type: String,
    /// What a value is in JSON, or each one of a list.
    kind: String,
    list: bool,
    /// The type's name and values, for `enum`.
    #[serde(rename = "enum", skip_serializing_if = "Option::is_none")]
    choices: Option<Choices>,
    nullable: bool,
    /// Whether a new row can leave it out although it can't be empty.
    has_default: bool,
    /// Whether Postgres always fills it itself.
    read_only: bool,
}

#[derive(Debug, Serialize)]
struct Choices {
    name: String,
    values: Vec<String>,
}

/// The tables and views in `public` that the current role can read, by name, with those of their columns.
///
/// `plain` follows a domain to the type below it. The kinds are what `to_json` makes of a type: everything it doesn't
/// know becomes a text. A list of lists is `json`, because Postgres doesn't check how deep one is. A view is `writable`
/// when rows can be added (8), by Postgres itself or by a trigger of the view (`true`).
const COLUMNS: &str = "
    WITH RECURSIVE below AS (
        SELECT oid AS domain, typbasetype AS type, typnotnull AS filled, typdefault IS NOT NULL AS has_default
        FROM pg_type WHERE typtype = 'd'
        UNION ALL
        SELECT b.domain, t.typbasetype, b.filled OR t.typnotnull, b.has_default OR t.typdefault IS NOT NULL
        FROM below b JOIN pg_type t ON t.oid = b.type AND t.typtype = 'd'
    ), plain AS (
        SELECT b.* FROM below b JOIN pg_type t ON t.oid = b.type AND t.typtype <> 'd'
    ), columns AS (
        SELECT c.oid AS table_id, c.relname, c.relkind, a.attnum, a.attname, a.attndims,
            format_type(a.atttypid, a.atttypmod) AS data_type,
            a.attnotnull OR coalesce(p.filled, false) AS filled,
            a.atthasdef OR a.attidentity <> '' OR coalesce(p.has_default, false) AS has_default,
            a.attgenerated <> '' OR a.attidentity = 'a' AS read_only,
            coalesce(p.type, a.atttypid) AS type
        FROM pg_class c
        JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
        LEFT JOIN plain p ON p.domain = a.atttypid
        WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p', 'v', 'm')
          AND has_column_privilege(c.oid, a.attnum, 'SELECT')
    ), typed AS (
        SELECT c.*, t.typcategory = 'A' AND t.typelem <> 0 AS list,
            CASE WHEN t.typcategory = 'A' AND t.typelem <> 0 THEN coalesce(p.type, t.typelem) ELSE c.type END AS item
        FROM columns c
        JOIN pg_type t ON t.oid = c.type
        LEFT JOIN plain p ON p.domain = t.typelem
    )
    SELECT c.relname::text AS table_name, c.relkind IN ('v', 'm') AS is_view,
        pg_relation_is_updatable(c.table_id, true) & 8 = 8 AS writable,
        obj_description(c.table_id, 'pg_class') AS table_comment,
        array_position(i.indkey::int2[], c.attnum) AS key,
        c.attname::text AS name, c.data_type, col_description(c.table_id, c.attnum) AS comment,
        c.list AND c.attndims < 2 AS list, NOT c.filled AS nullable, c.has_default, c.read_only,
        CASE
            WHEN c.list AND c.attndims > 1 THEN 'json'
            WHEN t.typtype = 'e' THEN 'enum'
            WHEN t.oid = 'bool'::regtype THEN 'boolean'
            WHEN t.oid IN ('int2'::regtype, 'int4'::regtype) THEN 'integer'
            WHEN t.oid = 'int8'::regtype THEN 'bigint'
            WHEN t.oid = 'numeric'::regtype THEN 'numeric'
            WHEN t.oid IN ('float4'::regtype, 'float8'::regtype) THEN 'float'
            WHEN t.oid = 'timestamptz'::regtype THEN 'timestamptz'
            WHEN t.oid IN ('json'::regtype, 'jsonb'::regtype) OR t.typtype = 'c' OR EXISTS (
                SELECT 1 FROM pg_cast WHERE castsource = t.oid AND casttarget = 'json'::regtype AND castmethod = 'f'
            ) THEN 'json'
            ELSE 'text'
        END AS kind,
        t.typname::text AS type_name,
        (SELECT json_agg(e.enumlabel ORDER BY e.enumsortorder) FROM pg_enum e WHERE e.enumtypid = t.oid) AS choices
    FROM typed c
    JOIN pg_type t ON t.oid = c.item
    LEFT JOIN pg_index i ON i.indrelid = c.table_id AND i.indisprimary
    ORDER BY c.relname, c.attnum";

pub async fn list(tx: &mut Transaction<'_>) -> laravel::Result<Vec<Table>> {
    let mut tables: Vec<Table> = Vec::new();
    let mut key: Vec<(i32, String)> = Vec::new();
    for row in &tx.query(COLUMNS).select().await? {
        let name: String = row.try_get("table_name")?;
        if tables.last().is_none_or(|table| table.name != name) {
            key.clear();
            tables.push(Table {
                name,
                comment: row.try_get("table_comment")?,
                view: row.try_get("is_view")?,
                writable: row.try_get("writable")?,
                primary_key: Vec::new(),
                columns: Vec::new(),
            });
        }
        let kind: String = row.try_get("kind")?;
        let choices = (kind == "enum")
            .then(|| {
                Ok::<_, laravel::Error>(Choices {
                    name: row.try_get("type_name")?,
                    values: row
                        .try_get::<Option<Value>>("choices")?
                        .map(serde_json::from_value)
                        .transpose()?
                        .unwrap_or_default(),
                })
            })
            .transpose()?;
        let column = Column {
            name: row.try_get("name")?,
            comment: row.try_get("comment")?,
            data_type: row.try_get("data_type")?,
            kind,
            list: row.try_get("list")?,
            choices,
            nullable: row.try_get("nullable")?,
            has_default: row.try_get("has_default")?,
            read_only: row.try_get("read_only")?,
        };
        let table = tables.last_mut().expect("a table was just added");
        if let Some(place) = row.try_get::<Option<i32>>("key")? {
            key.push((place, column.name.clone()));
            key.sort();
            table.primary_key = key.iter().map(|(_, name)| name.clone()).collect();
        }
        table.columns.push(column);
    }

    Ok(tables)
}
