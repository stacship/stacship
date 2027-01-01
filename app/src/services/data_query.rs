//! Reads the query string of a Data API request, such as `select=id,title&price=gte.10&order=price.desc&limit=20`.
//!
//! The syntax is the one PostgREST and Supabase use, because people and coding agents know it. Quotes make anything a
//! name: `"order"=eq.1` filters on a column called `order`, and `select="a,b"` asks for one column.

use serde_json::Value;

use super::data_api::{Direction, Filter, Operator, RequestError, Select};

#[derive(Debug, Default, PartialEq)]
pub struct DataQuery {
    /// Empty for all columns.
    pub columns: Option<Vec<String>>,
    pub filters: Vec<Filter>,
    pub order: Option<Vec<(String, Direction)>>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
    pub count: Option<bool>,
}

impl DataQuery {
    pub fn parse(query: &str) -> Result<Self, RequestError> {
        let mut parsed = Self::default();
        for (name, value) in form_urlencoded::parse(query.as_bytes()) {
            let once = match &*name {
                "select" => parsed.columns.replace(names(&value)?).is_none(),
                "order" => parsed.order.replace(order(&value)?).is_none(),
                "limit" => parsed.limit.replace(number("limit", &value)?).is_none(),
                "offset" => parsed.offset.replace(number("offset", &value)?).is_none(),
                "count" => parsed.count.replace(yes_or_no(&value)?).is_none(),
                _ => {
                    parsed.filters.push(filter(&name, &value)?);
                    true
                }
            };
            if !once {
                return Err(mistake(format!("`{name}` is given more than once."), "Give it once."));
            }
        }

        Ok(parsed)
    }

    pub fn into_select(self, table: String) -> Select {
        Select {
            table,
            columns: self.columns.unwrap_or_default(),
            filters: self.filters,
            order: self.order.unwrap_or_default(),
            limit: self.limit,
            offset: self.offset.unwrap_or_default(),
            count: self.count.unwrap_or_default(),
        }
    }

    /// Refuse what only makes sense for reading. Ignoring it could change more rows than the caller expects.
    pub fn for_change(self) -> Result<Self, RequestError> {
        let given = [
            ("order", self.order.is_some()),
            ("limit", self.limit.is_some()),
            ("offset", self.offset.is_some()),
            ("count", self.count.is_some()),
        ];
        match given.iter().find(|(_, given)| *given) {
            Some((name, _)) => Err(mistake(
                format!("`{name}` only works when reading."),
                format!("Leave it out. To filter on a column with that name, use `\"{name}\"=eq.5`."),
            )),
            None => Ok(self),
        }
    }

    pub fn for_insert(self) -> Result<Self, RequestError> {
        let query = self.for_change()?;
        match query.filters.first() {
            Some(Filter(name, ..)) => Err(mistake(
                format!("An insert can't have the filter `{name}`."),
                "Put the values in the body.",
            )),
            None => Ok(query),
        }
    }
}

fn mistake(problem: String, fix: impl Into<String>) -> RequestError {
    RequestError::Query {
        problem,
        fix: fix.into(),
    }
}

fn filter(name: &str, value: &str) -> Result<Filter, RequestError> {
    let column = match items(name)?.as_slice() {
        [item] if item.quoted && item.rest.is_empty() => item.text.clone(),
        _ => name.to_owned(),
    };
    let (negated, condition) = match value.strip_prefix("not.") {
        Some(condition) => (true, condition),
        None => (false, value),
    };
    let unknown = || {
        mistake(
            format!("The filter `{name}={value}` doesn't start with an operator."),
            format!(
                "Write it like `{name}=eq.5`. The operators are eq, neq, gt, gte, lt, lte, like, ilike, in and is, \
                 with `not.` before them for the opposite."
            ),
        )
    };
    let (operator, operand) = condition.split_once('.').ok_or_else(unknown)?;

    let (operator, opposite) = match operator {
        "eq" => (Operator::Eq, Operator::Neq),
        "neq" => (Operator::Neq, Operator::Eq),
        "gt" => (Operator::Gt, Operator::Lte),
        "gte" => (Operator::Gte, Operator::Lt),
        "lt" => (Operator::Lt, Operator::Gte),
        "lte" => (Operator::Lte, Operator::Gt),
        "like" => (Operator::Like, Operator::NotLike),
        "ilike" => (Operator::Ilike, Operator::NotIlike),
        "in" => (Operator::In, Operator::NotIn),
        "is" => (Operator::Is, Operator::IsNot),
        _ => return Err(unknown()),
    };
    let operand = match operator {
        Operator::In => list(name, operand)?,
        Operator::Is => match operand {
            "null" => Value::Null,
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => {
                return Err(mistake(
                    format!("`{name}=is.{operand}` doesn't exist."),
                    "Use `is.null`, `is.true` or `is.false`.",
                ));
            }
        },
        _ => Value::String(operand.to_owned()),
    };

    Ok(Filter(column, if negated { opposite } else { operator }, operand))
}

fn list(name: &str, text: &str) -> Result<Value, RequestError> {
    let example = || {
        mistake(
            format!("`{name}=in.{text}` isn't a list."),
            format!("Write it like `{name}=in.(1,2,3)`."),
        )
    };
    let inside = text
        .strip_prefix('(')
        .and_then(|text| text.strip_suffix(')'))
        .ok_or_else(example)?;
    if inside.is_empty() {
        return Ok(Value::Array(Vec::new()));
    }

    items(inside)?
        .into_iter()
        .map(|item| {
            if item.rest.is_empty() {
                Ok(Value::String(item.text))
            } else {
                Err(example())
            }
        })
        .collect()
}

fn names(text: &str) -> Result<Vec<String>, RequestError> {
    if matches!(text.trim(), "*" | "") {
        return Ok(Vec::new());
    }

    items(text)?
        .into_iter()
        .map(|item| {
            if item.rest.is_empty() {
                Ok(item.name())
            } else {
                Err(mistake(
                    format!("`select={text}` isn't a list of columns."),
                    "Write it like `select=id,title`.",
                ))
            }
        })
        .collect()
}

fn order(text: &str) -> Result<Vec<(String, Direction)>, RequestError> {
    items(text)?
        .into_iter()
        .map(|item| {
            let name = item.name();
            // The direction is after the quotes, or after the first dot when there are none...
            let (column, direction) = if item.quoted {
                (name, item.rest.trim().trim_start_matches('.').to_owned())
            } else {
                match name.split_once('.') {
                    Some((column, direction)) => (column.to_owned(), direction.to_owned()),
                    None => (name, String::new()),
                }
            };
            let direction = match direction.as_str() {
                "" | "asc" | "asc.nullslast" | "nullslast" => Direction::Asc,
                "asc.nullsfirst" | "nullsfirst" => Direction::AscNullsFirst,
                "desc" | "desc.nullsfirst" => Direction::Desc,
                "desc.nullslast" => Direction::DescNullsLast,
                _ => {
                    return Err(mistake(
                        format!("`order={text}` has an unknown direction."),
                        "Write it like `order=price.desc,id.asc`, with `.nullsfirst` or `.nullslast` if needed.",
                    ));
                }
            };

            Ok((column, direction))
        })
        .collect()
}

fn number(name: &str, text: &str) -> Result<u32, RequestError> {
    text.parse().map_err(|_| {
        mistake(
            format!("`{name}={text}` isn't a number of rows."),
            "Use a whole number from 0.",
        )
    })
}

fn yes_or_no(text: &str) -> Result<bool, RequestError> {
    text.parse().map_err(|_| {
        mistake(
            format!("`count={text}` doesn't exist."),
            "Use `count=true` or `count=false`.",
        )
    })
}

/// A part of a list with commas.
struct Item {
    text: String,
    quoted: bool,
    /// What comes after the quotes.
    rest: String,
}

impl Item {
    fn name(&self) -> String {
        if self.quoted {
            self.text.clone()
        } else {
            self.text.trim().to_owned()
        }
    }
}

/// Split at commas that aren't in quotes. In quotes, a backslash keeps the character after it.
fn items(text: &str) -> Result<Vec<Item>, RequestError> {
    let mut items = Vec::new();
    let mut characters = text.chars().peekable();
    loop {
        let mut item = Item {
            text: String::new(),
            quoted: characters.next_if_eq(&'"').is_some(),
            rest: String::new(),
        };
        if item.quoted {
            loop {
                match characters.next() {
                    Some('"') => break,
                    Some('\\') => item.text.extend(characters.next()),
                    Some(character) => item.text.push(character),
                    None => {
                        return Err(mistake(
                            format!("`{text}` has a quote that never ends."),
                            "Close it, or put a backslash before it.",
                        ));
                    }
                }
            }
        }
        let rest = if item.quoted { &mut item.rest } else { &mut item.text };
        while let Some(character) = characters.next_if(|character| *character != ',') {
            rest.push(character);
        }
        items.push(item);
        if characters.next().is_none() {
            return Ok(items);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn filters(query: &str) -> Vec<Filter> {
        DataQuery::parse(query).unwrap().filters
    }

    fn problem(query: &str) -> String {
        let error = DataQuery::parse(query).unwrap_err();
        format!("{error} {}", error.fix())
    }

    #[test]
    fn a_whole_query() {
        let query =
            "select=id,%20title&price=gte.10&price=lt.20&order=price.desc.nullslast,id&limit=20&offset=40&count=true";
        let expected = DataQuery {
            columns: Some(vec!["id".into(), "title".into()]),
            filters: vec![
                Filter("price".into(), Operator::Gte, json!("10")),
                Filter("price".into(), Operator::Lt, json!("20")),
            ],
            order: Some(vec![
                ("price".into(), Direction::DescNullsLast),
                ("id".into(), Direction::Asc),
            ]),
            limit: Some(20),
            offset: Some(40),
            count: Some(true),
        };
        assert_eq!(DataQuery::parse(query), Ok(expected));
        assert_eq!(DataQuery::parse(""), Ok(DataQuery::default()));
        assert_eq!(DataQuery::parse("select=*").unwrap().columns, Some(vec![]));
    }

    #[test]
    fn values_are_kept_exactly() {
        for (query, operator, value) in [
            ("a=eq.", Operator::Eq, json!("")),
            ("a=eq.%20x.y,(z)%20", Operator::Eq, json!(" x.y,(z) ")),
            ("a=eq.not.eq.1", Operator::Eq, json!("not.eq.1")),
            ("a=eq.%22q%22", Operator::Eq, json!("\"q\"")),
            ("a=not.gt.1.5", Operator::Lte, json!("1.5")),
            ("a=not.is.null", Operator::IsNot, json!(null)),
            ("a=in.()", Operator::In, json!([])),
            (
                r#"a=not.in.(1, b,"c,\"d)",)"#,
                Operator::NotIn,
                json!(["1", " b", "c,\"d)", ""]),
            ),
        ] {
            assert_eq!(filters(query), [Filter("a".into(), operator, value)], "{query}");
        }
    }

    #[test]
    fn quotes_make_anything_a_name() {
        let query = DataQuery::parse(r#""order"=eq.1&select="a,b","c\"d"&order="x.desc".desc,"y""#).unwrap();
        assert_eq!(query.filters, [Filter("order".into(), Operator::Eq, json!("1"))]);
        assert_eq!(query.columns, Some(vec!["a,b".into(), "c\"d".into()]));
        let order = vec![("x.desc".into(), Direction::Desc), ("y".into(), Direction::Asc)];
        assert_eq!(query.order, Some(order));
    }

    #[test]
    fn mistakes_are_explained() {
        for (query, expected) in [
            ("price=10", "like `price=eq.5`"),
            ("price=equals.10", "The operators are eq"),
            ("id=in.1,2", "like `id=in.(1,2,3)`"),
            ("id=in.(\"a\"b)", "like `id=in.(1,2,3)`"),
            ("id=is.5", "Use `is.null`"),
            ("limit=-1", "whole number"),
            ("limit=1&limit=2", "more than once"),
            ("order=price.down", "price.desc,id.asc"),
            ("select=\"a", "never ends"),
            ("count=exact", "count=true"),
        ] {
            assert!(problem(query).contains(expected), "{query}: {}", problem(query));
        }

        let change = |query| DataQuery::parse(query).unwrap().for_change().unwrap_err().to_string();
        assert!(change("id=eq.1&limit=1").contains("`limit` only works when reading"));
        let insert = DataQuery::parse("id=eq.1").unwrap().for_insert().unwrap_err();
        assert!(insert.to_string().contains("can't have the filter `id`"));
    }
}
