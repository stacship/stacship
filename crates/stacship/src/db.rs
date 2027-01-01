use std::future::Future;
use std::pin::Pin;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Error, Result, rt};

/// The most rows that one request can read.
const MAX_ROWS: u32 = 1000;

/// The project's database, with the permissions of whoever started the run.
#[derive(Clone, Copy, Debug)]
pub struct Db(pub(crate) ());

impl Db {
    pub fn table(self, name: impl Into<String>) -> Table {
        Table {
            table: name.into(),
            columns: Vec::new(),
            filters: Vec::new(),
            order: Vec::new(),
            limit: None,
            offset: 0,
            count: false,
        }
    }
}

/// Rows of a table: all of them, or those that match every filter.
///
/// ```no_run
/// # use stacship::prelude::*;
/// # async fn example(run: &Run) -> Result<()> {
/// let open = run.db().table("orders").eq("status", "open");
/// let orders: Vec<Value> = run.step("load", open.clone().order_desc("created_at").all()).await?;
/// let closed: u64 = run.step("close", open.update(&json!({ "status": "closed" }))).await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Serialize)]
#[must_use = "it does nothing until it's given to `run.step`"]
pub struct Table {
    table: String,
    columns: Vec<String>,
    filters: Vec<(String, &'static str, Value)>,
    order: Vec<(String, &'static str)>,
    limit: Option<u32>,
    offset: u32,
    count: bool,
}

#[derive(Deserialize)]
struct Rows {
    data: Vec<Value>,
    has_more: bool,
    total: Option<u64>,
}

#[derive(Deserialize)]
struct Changes {
    affected: u64,
    data: Option<Vec<Value>>,
}

impl Table {
    /// Only read these columns, instead of all of them.
    pub fn select(mut self, columns: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.columns = columns.into_iter().map(Into::into).collect();
        self
    }

    pub fn eq(self, column: impl Into<String>, value: impl Serialize) -> Self {
        self.filter(column, "eq", value)
    }

    pub fn neq(self, column: impl Into<String>, value: impl Serialize) -> Self {
        self.filter(column, "neq", value)
    }

    pub fn lt(self, column: impl Into<String>, value: impl Serialize) -> Self {
        self.filter(column, "lt", value)
    }

    pub fn lte(self, column: impl Into<String>, value: impl Serialize) -> Self {
        self.filter(column, "lte", value)
    }

    pub fn gt(self, column: impl Into<String>, value: impl Serialize) -> Self {
        self.filter(column, "gt", value)
    }

    pub fn gte(self, column: impl Into<String>, value: impl Serialize) -> Self {
        self.filter(column, "gte", value)
    }

    /// `*` in `pattern` matches any text.
    pub fn like(self, column: impl Into<String>, pattern: impl Into<String>) -> Self {
        self.filter(column, "like", pattern.into())
    }

    /// Like [`like`](Self::like), but upper and lower case are the same.
    pub fn ilike(self, column: impl Into<String>, pattern: impl Into<String>) -> Self {
        self.filter(column, "ilike", pattern.into())
    }

    pub fn is_in(self, column: impl Into<String>, values: impl IntoIterator<Item = impl Serialize>) -> Self {
        let values: Vec<_> = values.into_iter().collect();
        self.filter(column, "in", values)
    }

    pub fn is_not_in(self, column: impl Into<String>, values: impl IntoIterator<Item = impl Serialize>) -> Self {
        let values: Vec<_> = values.into_iter().collect();
        self.filter(column, "not_in", values)
    }

    pub fn is_null(self, column: impl Into<String>) -> Self {
        self.filter(column, "is", Value::Null)
    }

    pub fn is_not_null(self, column: impl Into<String>) -> Self {
        self.filter(column, "is_not", Value::Null)
    }

    #[track_caller]
    fn filter(mut self, column: impl Into<String>, operator: &'static str, value: impl Serialize) -> Self {
        self.filters.push((column.into(), operator, to_json(value)));
        self
    }

    /// Smallest first. Call it again for rows that are equal so far.
    pub fn order(mut self, column: impl Into<String>) -> Self {
        self.order.push((column.into(), "asc"));
        self
    }

    /// Largest first, and rows without a value last.
    pub fn order_desc(mut self, column: impl Into<String>) -> Self {
        self.order.push((column.into(), "desc_nulls_last"));
        self
    }

    /// Read `rows` at most, up to 1000.
    pub fn limit(mut self, rows: u32) -> Self {
        self.limit = Some(rows);
        self
    }

    /// Skip this many rows.
    pub fn offset(mut self, rows: u32) -> Self {
        self.offset = rows;
        self
    }

    /// Read the rows.
    ///
    /// Without a [`limit`](Self::limit), more than 1000 matching rows are an error and never a list that's cut off.
    pub async fn all<T: DeserializeOwned>(mut self) -> Result<Vec<T>> {
        let limited = self.limit.is_some();
        self.limit.get_or_insert(MAX_ROWS);
        let table = self.table.clone();
        let rows = self.read().await?;
        if rows.has_more && !limited {
            return Err(Error::new(format!(
                "more than {MAX_ROWS} rows of `{table}` match. Read them in parts with `order`, `limit` and `offset`"
            )));
        }

        parse(&table, rows.data)
    }

    /// Read the only row that matches. None or several of them are an error.
    pub async fn one<T: DeserializeOwned>(mut self) -> Result<T> {
        self.limit = Some(2);
        let table = self.table.clone();
        let mut rows = parse(&table, self.read().await?.data)?;

        match (rows.pop(), rows.is_empty()) {
            (Some(row), true) => Ok(row),
            (Some(_), false) => Err(Error::new(format!(
                "more than one row of `{table}` matches. Use `first` or `all` if that's right"
            ))),
            (None, _) => Err(Error::new(format!(
                "no row of `{table}` matches, or this run may not read it"
            ))),
        }
    }

    /// Read the first row that matches, if there is one.
    pub async fn first<T: DeserializeOwned>(mut self) -> Result<Option<T>> {
        self.limit = Some(1);
        let table = self.table.clone();

        Ok(parse(&table, self.read().await?.data)?.pop())
    }

    /// Count the rows that match.
    pub async fn count(mut self) -> Result<u64> {
        self.limit = Some(1);
        self.count = true;

        self.read()
            .await?
            .total
            .ok_or_else(|| Error::new("the platform didn't count the rows"))
    }

    /// Add one row, or a list of rows that all have the same columns.
    #[track_caller]
    pub fn insert(self, rows: impl Serialize) -> Write {
        let problem = (!self.filters.is_empty() || self.is_part())
            .then(|| Error::new("filters, `order`, `limit` and `offset` have no meaning for an insert"));

        Write {
            function: "db.insert",
            args: json!({ "table": self.table, "rows": to_json(rows) }),
            table: self,
            problem,
        }
    }

    /// Change all rows that match. At least one filter is needed.
    #[track_caller]
    pub fn update(self, row: impl Serialize) -> Write {
        let row = to_json(row);

        self.change("db.update", json!({ "row": row }))
    }

    /// Delete all rows that match. At least one filter is needed.
    pub fn delete(self) -> Write {
        self.change("db.delete", json!({}))
    }

    fn change(self, function: &'static str, mut args: Value) -> Write {
        let problem = if self.filters.is_empty() {
            Some(format!(
                "this would change every row of `{}`. Add a filter such as `eq`",
                self.table
            ))
        } else if self.is_part() {
            Some("`order`, `limit` and `offset` don't work here. Pick the rows to change with filters".into())
        } else {
            None
        };
        args["table"] = json!(self.table);
        args["filters"] = json!(self.filters);

        Write {
            function,
            args,
            table: self,
            problem: problem.map(Error::new),
        }
    }

    fn is_part(&self) -> bool {
        !self.order.is_empty() || self.limit.is_some() || self.offset > 0
    }

    async fn read(self) -> Result<Rows> {
        rt::function("db.select", to_json(self)).await
    }
}

/// A change to a table. Awaiting it returns how many rows it changed.
///
/// That can be 0: rows that whoever started the run may not change are skipped without an error.
#[derive(Clone, Debug)]
#[must_use = "it does nothing until it's given to `run.step`"]
pub struct Write {
    function: &'static str,
    args: Value,
    table: Table,
    problem: Option<Error>,
}

impl Write {
    /// Also get the rows as they are now, or as they were before they were deleted. This needs a policy that lets
    /// whoever started the run read them.
    pub async fn returning<T: DeserializeOwned>(mut self) -> Result<Vec<T>> {
        self.args["returning"] = json!(self.table.columns);
        let name = self.table.table.clone();

        parse(&name, self.run().await?.data.unwrap_or_default())
    }

    async fn run(self) -> Result<Changes> {
        match self.problem {
            Some(problem) => Err(problem),
            None => rt::function(self.function, self.args).await,
        }
    }
}

impl IntoFuture for Write {
    type Output = Result<u64>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output>>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move { Ok(self.run().await?.affected) })
    }
}

fn parse<T: DeserializeOwned>(table: &str, rows: Vec<Value>) -> Result<Vec<T>> {
    rows.into_iter()
        .map(|row| {
            serde_json::from_value(row)
                .map_err(|error| Error::new(format!("a row of `{table}` isn't what this agent expects: {error}")))
        })
        .collect()
}

#[track_caller]
fn to_json(value: impl Serialize) -> Value {
    match serde_json::to_value(value) {
        Ok(value) => value,
        Err(error) => panic!("this value can't be written as JSON: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_what_the_data_api_takes() {
        let table = Db(()).table("menus").select(["id"]).eq("id", 1).is_null("deleted_at");
        assert_eq!(
            to_json(table.is_in("kind", ["a", "b"]).order_desc("id").limit(5)),
            json!({
                "table": "menus",
                "columns": ["id"],
                "filters": [["id", "eq", 1], ["deleted_at", "is", null], ["kind", "in", ["a", "b"]]],
                "order": [["id", "desc_nulls_last"]],
                "limit": 5,
                "offset": 0,
                "count": false,
            })
        );
    }

    #[test]
    fn a_change_that_says_something_else_than_it_does_is_refused() {
        let menus = || Db(()).table("menus");
        let refused = |write: Write| write.problem.is_some();

        assert!(refused(menus().delete()));
        assert!(refused(menus().eq("id", 1).limit(1).delete()));
        assert!(refused(menus().order("id").eq("id", 1).update(json!({}))));
        assert!(refused(menus().eq("id", 1).insert(json!({}))));
        assert!(!refused(menus().eq("id", 1).delete()));
        assert!(!refused(menus().insert(json!({}))));
    }
}
