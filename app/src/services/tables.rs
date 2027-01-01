//! Shows people what is in a project's tables. Changing something is left to the SQL editor and migrations.

use laravel::db::{AssertSqlSafe, Transaction};
use serde::Serialize;
use serde_json::Value;

use super::data_api::quote;

pub const PAGE_SIZE: u32 = 50;

#[derive(Debug, Serialize)]
pub struct TableSummary {
    pub name: String,
    pub secured: bool,
    pub policies: i64,
}

#[derive(Debug, Serialize)]
pub struct Column {
    pub name: String,
    pub data_type: String,
}

#[derive(Debug, Serialize)]
pub struct Rows {
    pub columns: Vec<Column>,
    /// Every value as text, with long ones cut off.
    pub rows: Vec<Vec<Option<String>>>,
    pub page: u32,
    pub has_more: bool,
}

/// The tables in `public`, by name.
pub async fn list(tx: &mut Transaction<'_>) -> laravel::Result<Vec<TableSummary>> {
    tx.query(
        "SELECT c.relname::text AS name, c.relrowsecurity AS secured,
             (SELECT count(*) FROM pg_policy p WHERE p.polrelid = c.oid) AS policies
         FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p') ORDER BY 1",
    )
    .select()
    .await?
    .iter()
    .map(|row| {
        Ok(TableSummary {
            name: row.try_get("name")?,
            secured: row.try_get("secured")?,
            policies: row.try_get("policies")?,
        })
    })
    .collect()
}

/// One page of a table's rows, or `None` when there's no such table.
pub async fn rows(tx: &mut Transaction<'_>, table: &str, page: u32) -> laravel::Result<Option<Rows>> {
    let found = tx
        .query(
            "SELECT a.attname::text AS name, format_type(a.atttypid, a.atttypmod) AS data_type,
                 coalesce(a.attnum = ANY(i.indkey), false) AS is_key
             FROM pg_class c
             JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
             LEFT JOIN pg_index i ON i.indrelid = c.oid AND i.indisprimary
             WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p') AND c.relname = $1
             ORDER BY a.attnum",
        )
        .bind(table)
        .select()
        .await?;
    if found.is_empty() {
        return Ok(None);
    }
    let (mut columns, mut keys, mut cells) = (Vec::new(), Vec::new(), Vec::new());
    for row in &found {
        let name: String = row.try_get("name")?;
        cells.push(format!("left(t.{}::text, 300)", quote(&name)));
        if row.try_get("is_key")? {
            keys.push(format!("t.{}", quote(&name)));
        }
        columns.push(Column {
            name,
            data_type: row.try_get("data_type")?,
        });
    }

    // Without an order, pages could repeat or skip rows...
    let order = if keys.is_empty() {
        "t.ctid".to_owned()
    } else {
        keys.join(", ")
    };
    let page = page.clamp(1, 1_000_000);
    let found = tx
        .query(AssertSqlSafe(format!(
            "SELECT to_json(ARRAY[{}]) FROM public.{} t ORDER BY {order} LIMIT {} OFFSET {}",
            cells.join(", "),
            quote(table),
            PAGE_SIZE + 1,
            u64::from(page - 1) * u64::from(PAGE_SIZE),
        )))
        .select()
        .await?;
    let has_more = found.len() > PAGE_SIZE as usize;
    let rows = found
        .iter()
        .take(PAGE_SIZE as usize)
        .map(|row| Ok(serde_json::from_value(row.try_get::<Value>(0)?)?))
        .collect::<laravel::Result<_>>()?;

    Ok(Some(Rows {
        columns,
        rows,
        page,
        has_more,
    }))
}
