//! What List methods share: paging with `page_size` and `page_token`, sorting
//! with `order_by` ([AIP-132](https://aip.dev/132)), and a `filter` of
//! equalities joined by `AND`, a small subset of [AIP-160](https://aip.dev/160).

use rusqlite::{Connection, Row, params_from_iter, types::Value};

use crate::data::{Error, Result};

/// The page size when a request doesn't give one.
pub const DEFAULT_PAGE_SIZE: usize = 50;

/// The largest page size. Larger requests get pages this size.
pub const MAX_PAGE_SIZE: usize = 1000;

/// A List method's request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListRequest {
    /// How many items to return at most, or 0 for [`DEFAULT_PAGE_SIZE`].
    pub page_size: i32,
    /// The `next_page_token` of the previous page, or empty for the first.
    pub page_token: String,
    /// Fields to sort by, such as `gpa desc, name`, or empty for the default.
    pub order_by: String,
    /// Equalities joined by `AND`, such as `subject = "subjects/266"`.
    pub filter: String,
}

/// A page of a List method's items.
#[derive(Clone, Debug, PartialEq)]
pub struct Page<T> {
    /// The page's items.
    pub items: Vec<T>,
    /// The token for the next page, or `None` on the last page.
    pub next_page_token: Option<String>,
}

/// A field a list can be filtered by.
pub(crate) struct FilterField {
    /// The field's name in the filter.
    pub name: &'static str,
    /// An SQL condition with one `?` for the value.
    pub condition: &'static str,
    /// Parses the filter's value into the SQL value, or `None` if it isn't
    /// valid.
    pub parse: fn(&str) -> Option<Value>,
}

/// A filter value that's a resource name, such as `subjects/266`, as its ID.
pub(crate) fn resource_id(collection: &'static str, value: &str) -> Option<String> {
    value
        .strip_prefix(collection)
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|id| !id.is_empty() && !id.contains('/'))
        .map(str::to_owned)
}

/// A filter value as text.
#[allow(clippy::unnecessary_wraps)] // It's a `FilterField::parse`.
pub(crate) fn text(value: &str) -> Option<Value> {
    Some(Value::Text(value.to_owned()))
}

/// A list's query: its `WHERE` and `ORDER BY` clauses, their parameters, and
/// the page it asks for.
pub(crate) struct Plan {
    conditions: Vec<String>,
    params: Vec<Value>,
    order: String,
    limit: usize,
    offset: usize,
}

impl Plan {
    /// Plans `request`, which may sort by `order` fields, each a name and its
    /// SQL, and filter by `filters`. Without an `order_by`, items are sorted by
    /// `default_order`, and always last by `id`, so pages are stable.
    pub fn new(
        request: &ListRequest,
        order: &[(&str, &str)],
        filters: &[FilterField],
        default_order: &str,
        id: &str,
    ) -> Result<Self> {
        let limit = match usize::try_from(request.page_size) {
            Ok(0) => DEFAULT_PAGE_SIZE,
            Ok(size) => size.min(MAX_PAGE_SIZE),
            Err(_) => return Err(invalid("page_size can't be negative.")),
        };
        let offset = if request.page_token.is_empty() {
            0
        } else {
            request
                .page_token
                .parse()
                .map_err(|_| invalid("page_token isn't a token this API returned."))?
        };
        let mut plan = Self {
            conditions: Vec::new(),
            params: Vec::new(),
            order: order_by(&request.order_by, order, default_order, id)?,
            limit,
            offset,
        };
        for (name, value) in parse_filter(&request.filter)? {
            let field = filters.iter().find(|f| f.name == name).ok_or_else(|| {
                invalid(format!(
                    "filter can't have {name:?}; it can have {}.",
                    names(filters.iter().map(|f| f.name))
                ))
            })?;
            let value = (field.parse)(&value)
                .ok_or_else(|| invalid(format!("filter's {name} can't be {value:?}.")))?;
            plan = plan.and(field.condition, value);
        }
        Ok(plan)
    }

    /// Adds a condition with one `?` for `value`.
    pub fn and(mut self, condition: &str, value: impl Into<Value>) -> Self {
        self.conditions.push(condition.to_owned());
        self.params.push(value.into());
        self
    }

    /// Runs `select`, a query to which the plan adds its `WHERE`, `ORDER BY`,
    /// `LIMIT` and `OFFSET`, reading each row with `item`.
    pub fn page<T>(
        self,
        conn: &Connection,
        select: &str,
        item: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Page<T>> {
        let condition = if self.conditions.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", self.conditions.join(" AND "))
        };
        let sql = format!(
            "{select}{condition} ORDER BY {} LIMIT ? OFFSET ?",
            self.order
        );
        let limit = self.limit;
        let offset = self.offset;
        let mut params = self.params;
        // One more than the page shows whether there's a next page.
        params.push(Value::Integer(to_i64(limit + 1)));
        params.push(Value::Integer(to_i64(offset)));
        let mut items = conn
            .prepare_cached(&sql)?
            .query_map(params_from_iter(params), item)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let next_page_token = (items.len() > limit).then(|| (offset + limit).to_string());
        items.truncate(limit);
        Ok(Page {
            items,
            next_page_token,
        })
    }
}

fn to_i64(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn invalid(message: impl Into<String>) -> Error {
    Error::InvalidArgument(message.into())
}

fn names<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let names: Vec<_> = names.collect();
    if names.is_empty() {
        "no fields".to_owned()
    } else {
        names.join(", ")
    }
}

/// An `order_by` as SQL: comma-separated fields, each optionally followed by
/// `desc`.
fn order_by(order_by: &str, fields: &[(&str, &str)], default: &str, id: &str) -> Result<String> {
    let mut terms = Vec::new();
    for field in order_by.split(',').map(str::trim) {
        if field.is_empty() && order_by.trim().is_empty() {
            break;
        }
        let mut words = field.split_whitespace();
        let (Some(name), direction, None) = (words.next(), words.next(), words.next()) else {
            return Err(invalid(format!("order_by can't have {field:?}.")));
        };
        let direction = match direction {
            None => "ASC",
            Some("desc") => "DESC",
            Some(_) => return Err(invalid(format!("order_by can't have {field:?}."))),
        };
        let (_, sql) = fields.iter().find(|(n, _)| *n == name).ok_or_else(|| {
            invalid(format!(
                "order_by can't have {name:?}; it can have {}.",
                names(fields.iter().map(|(n, _)| *n))
            ))
        })?;
        terms.push(format!("{sql} {direction} NULLS LAST"));
    }
    if terms.is_empty() && !default.is_empty() {
        terms.push(default.to_owned());
    }
    terms.push(id.to_owned());
    Ok(terms.join(", "))
}

/// A filter's equalities, as field names and values.
fn parse_filter(filter: &str) -> Result<Vec<(String, String)>> {
    let mut restrictions = Vec::new();
    let mut rest = filter.trim();
    while !rest.is_empty() {
        if !restrictions.is_empty() {
            rest = rest
                .strip_prefix("AND")
                .filter(|r| r.starts_with(char::is_whitespace))
                .ok_or_else(|| invalid("filter's equalities must be joined by AND."))?
                .trim_start();
        }
        let end = rest
            .find(|c: char| c == '=' || c.is_whitespace())
            .unwrap_or(rest.len());
        let (name, after) = rest.split_at(end);
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
            return Err(invalid(format!(
                "filter has {rest:?} where a field should be."
            )));
        }
        let after = after
            .trim_start()
            .strip_prefix('=')
            .ok_or_else(|| invalid(format!("filter's {name} needs an = and a value.")))?
            .trim_start();
        let (value, after) = if let Some(quoted) = after.strip_prefix('"') {
            unquote(quoted)?
        } else {
            let end = after.find(char::is_whitespace).unwrap_or(after.len());
            (after[..end].to_owned(), &after[end..])
        };
        if value.is_empty() {
            return Err(invalid(format!("filter's {name} needs a value.")));
        }
        restrictions.push((name.to_owned(), value));
        rest = after.trim_start();
    }
    Ok(restrictions)
}

/// A quoted string's value, from after its opening quote, and what follows it.
fn unquote(quoted: &str) -> Result<(String, &str)> {
    let mut value = String::new();
    let mut chars = quoted.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Ok((value, &quoted[i + 1..])),
            '\\' => match chars.next() {
                Some((_, escaped)) => value.push(escaped),
                None => break,
            },
            _ => value.push(c),
        }
    }
    Err(invalid("filter has a string without its closing quote."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(page_size: i32, page_token: &str, order_by: &str, filter: &str) -> ListRequest {
        ListRequest {
            page_size,
            page_token: page_token.to_owned(),
            order_by: order_by.to_owned(),
            filter: filter.to_owned(),
        }
    }

    const ORDER: &[(&str, &str)] = &[("name", "t.name"), ("gpa", "t.gpa")];

    const FILTERS: &[FilterField] = &[
        FilterField {
            name: "subject",
            condition: "t.subject = ?",
            parse: |v| resource_id("subjects", v).map(Value::Text),
        },
        FilterField {
            name: "number",
            condition: "t.number = ?",
            parse: text,
        },
    ];

    fn plan(request: &ListRequest) -> Result<Plan> {
        Plan::new(request, ORDER, FILTERS, "t.number", "t.id")
    }

    fn error(request: &ListRequest) -> String {
        match plan(request) {
            Err(Error::InvalidArgument(message)) => message,
            Err(other) => panic!("unexpected error {other}"),
            Ok(_) => panic!("planned {request:?}"),
        }
    }

    #[test]
    fn plans_defaults() {
        let plan = plan(&ListRequest::default()).unwrap();
        assert_eq!(plan.limit, DEFAULT_PAGE_SIZE);
        assert_eq!(plan.offset, 0);
        assert_eq!(plan.order, "t.number, t.id");
        assert_eq!(plan.conditions.len(), 0);
    }

    #[test]
    fn plans_pages() {
        let paged = plan(&request(10, "30", "", "")).unwrap();
        assert_eq!((paged.limit, paged.offset), (10, 30));
        let large = plan(&request(5000, "", "", "")).unwrap();
        assert_eq!(large.limit, MAX_PAGE_SIZE);
        assert_eq!(
            error(&request(-1, "", "", "")),
            "page_size can't be negative."
        );
        assert_eq!(
            error(&request(0, "abc", "", "")),
            "page_token isn't a token this API returned."
        );
    }

    #[test]
    fn plans_order() {
        let plan = plan(&request(0, "", " gpa desc,name ", "")).unwrap();
        assert_eq!(
            plan.order,
            "t.gpa DESC NULLS LAST, t.name ASC NULLS LAST, t.id"
        );
        assert_eq!(
            error(&request(0, "", "title", "")),
            "order_by can't have \"title\"; it can have name, gpa."
        );
        assert_eq!(
            error(&request(0, "", "gpa asc", "")),
            "order_by can't have \"gpa asc\"."
        );
        assert_eq!(
            error(&request(0, "", "gpa desc x", "")),
            "order_by can't have \"gpa desc x\"."
        );
        assert_eq!(
            error(&request(0, "", "gpa,", "")),
            "order_by can't have \"\"."
        );
    }

    #[test]
    fn plans_filters() {
        let plan = plan(&request(
            0,
            "",
            "",
            r#"subject = "subjects/266" AND number=300"#,
        ))
        .unwrap();
        assert_eq!(plan.conditions, ["t.subject = ?", "t.number = ?"]);
        assert_eq!(
            plan.params,
            [Value::Text("266".into()), Value::Text("300".into())]
        );
    }

    #[test]
    fn unquotes_values() {
        assert_eq!(
            parse_filter(r#"name = "a \"b\" \\ c""#).unwrap(),
            [("name".to_owned(), r#"a "b" \ c"#.to_owned())]
        );
    }

    #[test]
    fn rejects_invalid_filters() {
        assert_eq!(
            error(&request(0, "", "", "title = x")),
            "filter can't have \"title\"; it can have subject, number."
        );
        assert_eq!(
            error(&request(0, "", "", "subject = 266")),
            "filter's subject can't be \"266\"."
        );
        assert_eq!(
            error(&request(0, "", "", "number = 1 OR number = 2")),
            "filter's equalities must be joined by AND."
        );
        assert_eq!(
            error(&request(0, "", "", "number = 1 ANDnumber = 2")),
            "filter's equalities must be joined by AND."
        );
        assert_eq!(
            error(&request(0, "", "", "Number = 1")),
            "filter has \"Number = 1\" where a field should be."
        );
        assert_eq!(
            error(&request(0, "", "", "number 1")),
            "filter's number needs an = and a value."
        );
        assert_eq!(
            error(&request(0, "", "", "number = \"\"")),
            "filter's number needs a value."
        );
        assert_eq!(
            error(&request(0, "", "", "number = \"1")),
            "filter has a string without its closing quote."
        );
        assert_eq!(
            error(&request(0, "", "", "number = \"1\\")),
            "filter has a string without its closing quote."
        );
    }

    #[test]
    fn names_no_fields() {
        let plan = Plan::new(&request(0, "", "", "x = 1"), &[], &[], "", "id");
        assert!(
            matches!(plan, Err(Error::InvalidArgument(m)) if m == "filter can't have \"x\"; it can have no fields.")
        );
    }

    #[test]
    fn reads_resource_ids() {
        assert_eq!(resource_id("terms", "terms/1252"), Some("1252".into()));
        assert_eq!(resource_id("terms", "terms/"), None);
        assert_eq!(resource_id("terms", "terms/1/2"), None);
        assert_eq!(resource_id("terms", "termsx/1"), None);
        assert_eq!(resource_id("terms", "1252"), None);
    }

    #[test]
    fn pages_rows() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE t (id INTEGER, name TEXT, gpa REAL, number TEXT, subject TEXT);
             INSERT INTO t VALUES (1, 'a', 3.0, '1', '266'), (2, 'b', NULL, '2', '266'),
               (3, 'c', 4.0, '3', '600');",
        )
        .unwrap();
        let select = "SELECT id FROM t";
        let first = plan(&request(2, "", "gpa desc", ""))
            .unwrap()
            .page(&conn, select, |row| row.get::<_, i64>(0))
            .unwrap();
        assert_eq!(first.items, [3, 1]);
        assert_eq!(first.next_page_token.as_deref(), Some("2"));
        let second = plan(&request(2, "2", "gpa desc", ""))
            .unwrap()
            .page(&conn, select, |row| row.get::<_, i64>(0))
            .unwrap();
        assert_eq!(second.items, [2]);
        assert_eq!(second.next_page_token, None);
        let filtered = plan(&request(0, "", "", r#"subject = "subjects/266""#))
            .unwrap()
            .and("t.id > ?", 1)
            .page(&conn, select, |row| row.get::<_, i64>(0))
            .unwrap();
        assert_eq!(filtered.items, [2]);
    }
}
