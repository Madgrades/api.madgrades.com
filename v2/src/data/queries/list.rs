//! What List methods share: paging with `page_size` and `page_token`, sorting
//! with `order_by` ([AIP-132](https://aip.dev/132)), and a `filter` in a small
//! subset of [AIP-160](https://aip.dev/160): restrictions joined by `AND`, each
//! a field, `=` or `:` (has), and a value.

use sqlx::{FromRow, QueryBuilder, Sqlite, sqlite::SqliteRow};

use crate::data::{Database, Error, Result};

/// The page size of a List method when a request doesn't give one.
pub const DEFAULT_PAGE_SIZE: usize = 50;

/// The largest page size. Larger requests get pages this size.
pub const MAX_PAGE_SIZE: usize = 100;

/// A List method's request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListRequest {
    /// How many items to return at most, or 0 for [`DEFAULT_PAGE_SIZE`].
    pub page_size: i32,
    /// The `next_page_token` of the previous page, or empty for the first.
    pub page_token: String,
    /// Fields to sort by, such as `gpa desc, name`, or empty for the default.
    pub order_by: String,
    /// Restrictions joined by `AND`, such as `subjects:"subjects/266"`.
    pub filter: String,
}

/// A page of a List or Search method's items.
#[derive(Clone, Debug, PartialEq)]
pub struct Page<T> {
    /// The page's items.
    pub items: Vec<T>,
    /// The token for the next page, or `None` on the last page.
    pub next_page_token: Option<String>,
    /// How many items match across all pages, for List methods.
    pub total_size: Option<i64>,
}

impl<T> Page<T> {
    /// The page with each item made a `U`.
    pub fn map<U>(self, item: impl FnMut(T) -> U) -> Page<U> {
        Page {
            items: self.items.into_iter().map(item).collect(),
            next_page_token: self.next_page_token,
            total_size: self.total_size,
        }
    }
}

/// A filter's operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    /// `=`, equality.
    Equals,
    /// `:`, has, for repeated fields.
    Has,
}

impl Op {
    fn symbol(self) -> char {
        match self {
            Self::Equals => '=',
            Self::Has => ':',
        }
    }
}

/// A filter's value, as it's bound to its condition's parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Value {
    /// A text value.
    Text(String),
    /// An integer value.
    Integer(i64),
}

impl From<String> for Value {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<i64> for Value {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

/// A field a list can be filtered by.
pub(crate) struct FilterField {
    /// The field's name in the filter.
    pub name: &'static str,
    /// The operator the field takes.
    pub op: Op,
    /// An SQL condition with one `?` where the value is bound.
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

/// A filter value that's a subject's resource name, as its code.
pub(crate) fn subject(value: &str) -> Option<Value> {
    resource_id("subjects", value).map(Value::Text)
}

/// A filter value that's a term's resource name, as its code.
pub(crate) fn term(value: &str) -> Option<Value> {
    resource_id("terms", value)
        .and_then(|code| code.parse().ok())
        .map(Value::Integer)
}

/// A filter value as text.
#[allow(clippy::unnecessary_wraps)] // It's a `FilterField::parse`.
pub(crate) fn text(value: &str) -> Option<Value> {
    Some(Value::Text(value.to_owned()))
}

/// The page a request asks for: how many items, after how many.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Paging {
    pub limit: usize,
    pub offset: usize,
}

impl Paging {
    /// Reads `page_size`, with `default` for 0 and at most
    /// [`MAX_PAGE_SIZE`], and `page_token`, an offset.
    pub fn new(page_size: i32, page_token: &str, default: usize) -> Result<Self> {
        let limit = match usize::try_from(page_size) {
            Ok(0) => default,
            Ok(size) => size.min(MAX_PAGE_SIZE),
            Err(_) => return Err(invalid("page_size can't be negative.")),
        };
        let offset = if page_token.is_empty() {
            0
        } else {
            page_token
                .parse()
                .map_err(|_| invalid("page_token isn't a token this API returned."))?
        };
        Ok(Self { limit, offset })
    }

    /// The page of `items`, which are this page's and, to tell whether there's
    /// a next page, at least one more if there is.
    pub fn page<T>(self, mut items: Vec<T>) -> Page<T> {
        let next_page_token =
            (items.len() > self.limit).then(|| (self.offset + self.limit).to_string());
        items.truncate(self.limit);
        Page {
            items,
            next_page_token,
            total_size: None,
        }
    }
}

/// A list's query: its `WHERE` conditions with their values, its `ORDER BY`
/// clause, and the page it asks for.
pub(crate) struct Plan {
    conditions: Vec<(&'static str, Value)>,
    order: String,
    paging: Paging,
}

impl Plan {
    /// Plans `request`, which may sort by `order` fields, each a name and its
    /// SQL, and filter by `filters`. Without an `order_by`, items are sorted by
    /// `default_order`, an `order_by`, and always last by `id`, so pages are
    /// stable.
    pub fn new(
        request: &ListRequest,
        order: &[(&str, &str)],
        filters: &[FilterField],
        default_order: &str,
        id: &str,
    ) -> Result<Self> {
        let order_by = if request.order_by.trim().is_empty() {
            default_order
        } else {
            &request.order_by
        };
        let mut plan = Self {
            conditions: Vec::new(),
            order: order_sql(order_by, order, id)?,
            paging: Paging::new(request.page_size, &request.page_token, DEFAULT_PAGE_SIZE)?,
        };
        for (name, op, value) in parse_filter(&request.filter)? {
            let field = filters.iter().find(|f| f.name == name).ok_or_else(|| {
                invalid(format!(
                    "filter can't have {name:?}; it can have {}.",
                    names(filters.iter().map(|f| f.name))
                ))
            })?;
            if field.op != op {
                return Err(invalid(format!(
                    "filter's {name} takes {}, not {}.",
                    field.op.symbol(),
                    op.symbol()
                )));
            }
            let value = (field.parse)(&value)
                .ok_or_else(|| invalid(format!("filter's {name} can't be {value:?}.")))?;
            plan = plan.and(field.condition, value);
        }
        Ok(plan)
    }

    /// Adds a condition with one `?` where `value` is bound.
    pub fn and(mut self, condition: &'static str, value: impl Into<Value>) -> Self {
        self.conditions.push((condition, value.into()));
        self
    }

    /// Runs `select`, a query to which the plan adds its `WHERE`, `ORDER BY`,
    /// `LIMIT` and `OFFSET`, reading each row as a `T`, and counts the rows
    /// that match. The SQL is `select`, the plan's conditions and its order,
    /// all fixed strings; every value from the request is a bound parameter.
    pub async fn page<T>(self, db: &Database, select: &'static str) -> Result<Page<T>>
    where
        T: for<'r> FromRow<'r, SqliteRow> + Send + Unpin,
    {
        let mut count = QueryBuilder::<Sqlite>::new("SELECT count(*) FROM (");
        count.push(select);
        self.push_where(&mut count);
        count.push(")");
        let total_size: i64 = count.build_query_scalar().fetch_one(db.pool()).await?;

        let Paging { limit, offset } = self.paging;
        let mut query = QueryBuilder::<Sqlite>::new(select);
        self.push_where(&mut query);
        // One more than the page shows whether there's a next page.
        query
            .push(" ORDER BY ")
            .push(&self.order)
            .push(" LIMIT ")
            .push_bind(to_i64(limit + 1))
            .push(" OFFSET ")
            .push_bind(to_i64(offset));
        let items = query.build_query_as::<T>().fetch_all(db.pool()).await?;
        Ok(Page {
            total_size: Some(total_size),
            ..self.paging.page(items)
        })
    }

    /// Adds the conditions to `query` as a `WHERE` clause, binding each
    /// value where its condition has `?`.
    fn push_where(&self, query: &mut QueryBuilder<Sqlite>) {
        for (i, (condition, value)) in self.conditions.iter().enumerate() {
            query.push(if i == 0 { " WHERE " } else { " AND " });
            let (before, after) = condition.split_once('?').unwrap_or((condition, ""));
            query.push(before);
            match value {
                Value::Text(text) => query.push_bind(text.clone()),
                Value::Integer(integer) => query.push_bind(*integer),
            };
            query.push(after);
        }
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
/// `desc`, and then `id`.
fn order_sql(order_by: &str, fields: &[(&str, &str)], id: &str) -> Result<String> {
    let mut terms = Vec::new();
    if !order_by.trim().is_empty() {
        for field in order_by.split(',').map(str::trim) {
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
    }
    terms.push(id.to_owned());
    Ok(terms.join(", "))
}

/// A filter's restrictions, as field names, operators and values.
fn parse_filter(filter: &str) -> Result<Vec<(String, Op, String)>> {
    let mut restrictions = Vec::new();
    let mut rest = filter.trim();
    while !rest.is_empty() {
        if !restrictions.is_empty() {
            rest = rest
                .strip_prefix("AND")
                .filter(|r| r.starts_with(char::is_whitespace))
                .ok_or_else(|| invalid("filter's restrictions must be joined by AND."))?
                .trim_start();
        }
        let end = rest
            .find(|c: char| c == '=' || c == ':' || c.is_whitespace())
            .unwrap_or(rest.len());
        let (name, after) = rest.split_at(end);
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
            return Err(invalid(format!(
                "filter has {rest:?} where a field should be."
            )));
        }
        let after = after.trim_start();
        let (op, after) = if let Some(after) = after.strip_prefix('=') {
            (Op::Equals, after)
        } else if let Some(after) = after.strip_prefix(':') {
            (Op::Has, after)
        } else {
            return Err(invalid(format!(
                "filter's {name} needs = or : and a value."
            )));
        };
        let after = after.trim_start();
        let (value, after) = if let Some(quoted) = after.strip_prefix('"') {
            unquote(quoted)?
        } else {
            let end = after.find(char::is_whitespace).unwrap_or(after.len());
            (after[..end].to_owned(), &after[end..])
        };
        if value.is_empty() {
            return Err(invalid(format!("filter's {name} needs a value.")));
        }
        restrictions.push((name.to_owned(), op, value));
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
            name: "subjects",
            op: Op::Has,
            condition: "t.subject = ?",
            parse: subject,
        },
        FilterField {
            name: "number",
            op: Op::Equals,
            condition: "t.number = ?",
            parse: text,
        },
        FilterField {
            name: "term",
            op: Op::Equals,
            condition: "t.term = ?",
            parse: term,
        },
    ];

    fn plan(request: &ListRequest) -> Result<Plan> {
        Plan::new(request, ORDER, FILTERS, "name desc", "t.id")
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
        assert_eq!(
            plan.paging,
            Paging {
                limit: DEFAULT_PAGE_SIZE,
                offset: 0
            }
        );
        assert_eq!(plan.order, "t.name DESC NULLS LAST, t.id");
        assert_eq!(plan.conditions, []);
    }

    #[test]
    fn plans_pages() {
        let paged = plan(&request(10, "30", "", "")).unwrap();
        assert_eq!(
            paged.paging,
            Paging {
                limit: 10,
                offset: 30
            }
        );
        let large = plan(&request(5000, "", "", "")).unwrap();
        assert_eq!(large.paging.limit, MAX_PAGE_SIZE);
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
            r#"subjects:"subjects/266" AND number=300 AND term = terms/1252"#,
        ))
        .unwrap();
        assert_eq!(
            plan.conditions,
            [
                ("t.subject = ?", Value::Text("266".into())),
                ("t.number = ?", Value::Text("300".into())),
                ("t.term = ?", Value::Integer(1252)),
            ]
        );
    }

    #[test]
    fn unquotes_values() {
        assert_eq!(
            parse_filter(r#"name = "a \"b\" \\ c""#).unwrap(),
            [("name".to_owned(), Op::Equals, r#"a "b" \ c"#.to_owned())]
        );
    }

    #[test]
    fn rejects_invalid_filters() {
        for (filter, message) in [
            (
                "title = x",
                "filter can't have \"title\"; it can have subjects, number, term.",
            ),
            ("subjects:266", "filter's subjects can't be \"266\"."),
            (
                "term = terms/fall",
                "filter's term can't be \"terms/fall\".",
            ),
            (
                "subjects = subjects/266",
                "filter's subjects takes :, not =.",
            ),
            ("number:300", "filter's number takes =, not :."),
            (
                "number = 1 OR number = 2",
                "filter's restrictions must be joined by AND.",
            ),
            (
                "number = 1 ANDnumber = 2",
                "filter's restrictions must be joined by AND.",
            ),
            (
                "Number = 1",
                "filter has \"Number = 1\" where a field should be.",
            ),
            ("number 1", "filter's number needs = or : and a value."),
            ("number = \"\"", "filter's number needs a value."),
            (
                "number = \"1",
                "filter has a string without its closing quote.",
            ),
            (
                "number = \"1\\",
                "filter has a string without its closing quote.",
            ),
        ] {
            assert_eq!(error(&request(0, "", "", filter)), message, "{filter}");
        }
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

    #[derive(FromRow)]
    struct Id {
        id: i64,
    }

    async fn ids(db: &Database, plan: Plan) -> Page<i64> {
        let page = plan.page::<Id>(db, "SELECT id FROM t").await.unwrap();
        page.map(|row| row.id)
    }

    #[tokio::test]
    async fn pages_rows() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        sqlx::raw_sql(
            "CREATE TABLE t (id INTEGER, name TEXT, gpa REAL, number TEXT, subject TEXT, term INT);
             INSERT INTO t VALUES (1, 'a', 3.0, '1', '266', 1), (2, 'b', NULL, '2', '266', 1),
               (3, 'c', 4.0, '3', '600', 1);",
        )
        .execute(&pool)
        .await
        .unwrap();
        let db = Database::with_pool("t.sqlite".into(), "v", pool);
        let first = ids(&db, plan(&request(2, "", "gpa desc", "")).unwrap()).await;
        assert_eq!(first.items, [3, 1]);
        assert_eq!(first.next_page_token.as_deref(), Some("2"));
        assert_eq!(first.total_size, Some(3));
        let second = ids(&db, plan(&request(2, "2", "gpa desc", "")).unwrap()).await;
        assert_eq!(second.items, [2]);
        assert_eq!(second.next_page_token, None);
        let filtered = plan(&request(0, "", "", r#"subjects:"subjects/266""#))
            .unwrap()
            .and("t.id > ?", 1);
        let filtered = ids(&db, filtered).await;
        assert_eq!(filtered.items, [2]);
        assert_eq!(filtered.total_size, Some(1));
        // A value is bound, never spliced into the SQL.
        let quoted = plan(&request(0, "", "", r#"number = "1' OR '1' = '1""#)).unwrap();
        assert_eq!(ids(&db, quoted).await.items, Vec::<i64>::new());
    }
}
