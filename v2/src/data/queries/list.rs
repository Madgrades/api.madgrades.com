//! What List methods share: paging with `page_size` and `page_token`, sorting
//! with `order_by` ([AIP-132](https://aip.dev/132)), and a `filter` in a small
//! subset of [AIP-160](https://aip.dev/160): restrictions joined by `AND`, each
//! a field, `=`, `:` (has) or `>=`, and a value, or a parenthesized group of
//! one field's restrictions joined by `OR`.

pub(crate) mod page_token;

use sqlx::{FromRow, QueryBuilder, Sqlite, sqlite::SqliteRow};

use self::page_token::RequestKey;
use crate::data::{Database, Error, Result};

/// The page size of a List method when a request doesn't give one.
pub const DEFAULT_PAGE_SIZE: usize = 50;

/// The largest page size. Larger requests get pages this size.
pub const MAX_PAGE_SIZE: usize = 100;

/// The most restrictions a filter can have, counting each of a group's. Each
/// can add a subquery, and no page needs more than a few fields with a few
/// values each, so this bounds a filter's cost.
pub const MAX_RESTRICTIONS: usize = 10;

/// A List method's request, parsed from its wire fields by
/// [`ListRequest::parse`]. Its filter's and order's field names are checked
/// against the resource's when it's planned, since only the resource knows
/// them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListRequest {
    paging: Paging,
    order_by: Vec<OrderTerm>,
    filter: Vec<Restriction>,
}

impl Default for ListRequest {
    /// The first page of [`DEFAULT_PAGE_SIZE`] items, in the default order,
    /// unfiltered.
    fn default() -> Self {
        Self {
            paging: Paging {
                limit: DEFAULT_PAGE_SIZE,
                offset: 0,
                key: list_key("", "", ""),
            },
            order_by: Vec::new(),
            filter: Vec::new(),
        }
    }
}

impl ListRequest {
    /// Parses a List method's `parent`, empty for a top-level collection,
    /// its `page_size`, with 0 for [`DEFAULT_PAGE_SIZE`] and at most
    /// [`MAX_PAGE_SIZE`], its `page_token`, the previous page's
    /// `next_page_token` for the same parent, order and filter, or empty for
    /// the first, its `skip`, how many items to pass over after the token's
    /// offset, as [`Paging::new`] reads it, its `order_by`, fields to sort by such as `gpa desc, name`,
    /// or empty for the default, and its `filter`, at most
    /// [`MAX_RESTRICTIONS`] restrictions on different fields joined by `AND`,
    /// such as `subjects:"subjects/266"`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidArgument`] if any of them isn't valid.
    pub fn parse(
        parent: &str,
        page_size: i32,
        page_token: &str,
        skip: i32,
        order_by: &str,
        filter: &str,
    ) -> Result<Self> {
        let key = list_key(parent, order_by, filter);
        let paging = Paging::new(page_size, page_token, skip, DEFAULT_PAGE_SIZE, key)?;
        Self::with_paging(paging, order_by, filter)
    }

    /// Parses `order_by` and `filter` as [`ListRequest::parse`] does, for a
    /// request that's paged by `paging`, such as a search's.
    pub(crate) fn with_paging(paging: Paging, order_by: &str, filter: &str) -> Result<Self> {
        Ok(Self {
            paging,
            order_by: parse_order_by(order_by)?,
            filter: parse_filter(filter)?,
        })
    }

    /// A request a page method builds rather than parses: the page `limit`
    /// items from `offset`, at most [`page_token::MAX_OFFSET`], in the order
    /// `order_by` says, unfiltered until [`ListRequest::any_of`] and
    /// [`ListRequest::at_least`] add restrictions. They aren't limited to
    /// [`MAX_RESTRICTIONS`], since the server writes them.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidArgument`] if the offset is past the most a
    /// list pages to, or the order isn't valid.
    pub(crate) fn built(offset: usize, limit: usize, order_by: &str) -> Result<Self> {
        let skip = i32::try_from(offset).map_err(|_| invalid("The page is too deep."))?;
        let limit = i32::try_from(limit).map_err(|_| invalid("The page is too large."))?;
        let key = RequestKey::of(&["built", order_by]);
        let paging = Paging::new(limit, "", skip, DEFAULT_PAGE_SIZE, key)?;
        Self::with_paging(paging, order_by, "")
    }

    /// The request, restricted to items whose `field` has any of `values`,
    /// resource names such as `subjects/266`; without values, unchanged.
    pub(crate) fn any_of(mut self, field: &str, values: &[String]) -> Self {
        if !values.is_empty() {
            self.filter.push(Restriction {
                field: field.to_owned(),
                op: Op::Has,
                values: values.to_vec(),
            });
        }
        self
    }

    /// The request, restricted to items whose `field` is `value`.
    pub(crate) fn equal_to(mut self, field: &str, value: &str) -> Self {
        self.filter.push(Restriction {
            field: field.to_owned(),
            op: Op::Equals,
            values: vec![value.to_owned()],
        });
        self
    }

    /// The request, restricted to items whose `field` is at least `value`;
    /// for 0, unchanged.
    pub(crate) fn at_least(mut self, field: &str, value: u32) -> Self {
        if value > 0 {
            self.filter.push(Restriction {
                field: field.to_owned(),
                op: Op::AtLeast,
                values: vec![value.to_string()],
            });
        }
        self
    }

    /// The page the request asks for.
    pub(crate) fn paging(&self) -> Paging {
        self.paging
    }

    /// Whether the request has an `order_by`.
    pub(crate) fn is_ordered(&self) -> bool {
        !self.order_by.is_empty()
    }
}

/// The key a List's page tokens are bound to.
fn list_key(parent: &str, order_by: &str, filter: &str) -> RequestKey {
    RequestKey::of(&["list", parent, order_by, filter])
}

/// A field to sort by, and which way.
#[derive(Clone, Debug, PartialEq, Eq)]
struct OrderTerm {
    field: String,
    direction: Direction,
}

/// Which way an `order_by` field sorts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Ascending,
    Descending,
}

/// One of a filter's restrictions: a field, an operator and a value, or the
/// values a group joins by `OR`, any of which matches.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Restriction {
    field: String,
    op: Op,
    values: Vec<String>,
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
    /// `>=`, at least, for counts.
    AtLeast,
}

impl Op {
    fn symbol(self) -> &'static str {
        match self {
            Self::Equals => "=",
            Self::Has => ":",
            Self::AtLeast => ">=",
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

/// A filter value that's an instructor's resource name, as their ID.
pub(crate) fn instructor(value: &str) -> Option<Value> {
    resource_id("instructors", value).map(Value::Text)
}

/// A filter value that's a term's resource name, as its code.
pub(crate) fn term(value: &str) -> Option<Value> {
    resource_id("terms", value)
        .and_then(|code| code.parse().ok())
        .map(Value::Integer)
}

/// A filter value that's a count: a whole number, 0 or more, that fits a
/// `u32`, since no count of grades comes near one.
pub(crate) fn count(value: &str) -> Option<Value> {
    value.parse::<u32>().ok().map(|n| Value::Integer(n.into()))
}

/// The `graded` filter, at least this many A to F grades in all, for a list
/// whose query joins its resource's grade totals as `grades`.
pub(crate) const GRADED: FilterField = FilterField {
    name: "graded",
    op: Op::AtLeast,
    condition: "COALESCE(grades.graded, 0) >= ?",
    parse: count,
};

/// The `average_graded` filter, at least this many A to F grades per grade
/// report on average, for a list whose query joins its resource's grade
/// totals as `grades`. course-db has no average, so it's the totals' quotient:
/// integer division rounds down, which for a whole-number bound keeps the
/// same rows as the exact average, and dividing by no reports is `NULL`, so
/// the resource counts as 0.
pub(crate) const AVERAGE_GRADED: FilterField = FilterField {
    name: "average_graded",
    op: Op::AtLeast,
    condition: "COALESCE(grades.graded / grades.grade_reports, 0) >= ?",
    parse: count,
};

/// The `average_graded` order, by A to F grades per grade report on average,
/// for a list whose query joins its resource's grade totals as `grades`. Unlike
/// the filter's, it's the exact quotient, so resources whose averages round
/// down to the same number still sort apart; with no reports it's 0.
pub(crate) const AVERAGE_GRADED_ORDER: (&str, &str) = (
    "average_graded",
    "COALESCE(grades.graded * 1.0 / grades.grade_reports, 0)",
);

/// A filter value as text.
#[allow(clippy::unnecessary_wraps)] // It's a `FilterField::parse`.
pub(crate) fn text(value: &str) -> Option<Value> {
    Some(Value::Text(value.to_owned()))
}

/// The page a request asks for: how many items, after how many, and the
/// key of the request its tokens are bound to. The offset is at most
/// [`page_token::MAX_OFFSET`] and the limit at most [`MAX_PAGE_SIZE`], so
/// sums of them can't overflow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Paging {
    pub limit: usize,
    pub offset: usize,
    key: RequestKey,
}

impl Paging {
    /// Reads `page_size`, with `default` for 0 and at most
    /// [`MAX_PAGE_SIZE`], `page_token`, which must be one made for a request
    /// with `key`, and `skip`, how many items to pass over after the token's
    /// offset ([AIP-158](https://aip.dev/158)). Skipping lets a client jump to
    /// a deep page in one call instead of walking every page before it. The
    /// token's offset plus `skip` is at most [`page_token::MAX_OFFSET`].
    pub fn new(
        page_size: i32,
        page_token: &str,
        skip: i32,
        default: usize,
        key: RequestKey,
    ) -> Result<Self> {
        let limit = match usize::try_from(page_size) {
            Ok(0) => default,
            Ok(size) => size.min(MAX_PAGE_SIZE),
            Err(_) => return Err(invalid("page_size can't be negative.")),
        };
        let skip = usize::try_from(skip).map_err(|_| invalid("skip can't be negative."))?;
        let start = if page_token.is_empty() {
            0
        } else {
            page_token::decode(page_token, key)?
        };
        let offset = start
            .checked_add(skip)
            .filter(|&offset| offset <= page_token::MAX_OFFSET)
            .ok_or_else(|| {
                invalid(format!(
                    "skip can be at most {} past the page_token's start.",
                    page_token::MAX_OFFSET - start
                ))
            })?;
        Ok(Self { limit, offset, key })
    }

    /// How many items from the start this page needs: up to its end, and one
    /// more to tell whether there's a next page.
    pub fn end(self) -> usize {
        self.offset.saturating_add(self.limit).saturating_add(1)
    }

    /// The page of `items`, which are this page's and, to tell whether there's
    /// a next page, at least one more if there is. A list longer than
    /// [`page_token::MAX_OFFSET`] ends there.
    pub fn page<T>(self, mut items: Vec<T>) -> Page<T> {
        let next_page_token = (items.len() > self.limit)
            .then(|| self.offset.checked_add(self.limit))
            .flatten()
            .and_then(|next| page_token::encode(next, self.key));
        items.truncate(self.limit);
        Page {
            items,
            next_page_token,
            total_size: None,
        }
    }
}

/// A list's query: its `WHERE` conditions, each with the values any of which
/// matches, its `ORDER BY` clause, and the page it asks for.
#[derive(Clone)]
pub(crate) struct Plan {
    conditions: Vec<(&'static str, Vec<Value>)>,
    count_select: Option<&'static str>,
    /// An order term with one `?`, sorted largest first before `order`.
    lead: Option<(&'static str, Value)>,
    order: String,
    id: String,
    by_id: bool,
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
        let order_by = if request.order_by.is_empty() {
            &parse_order_by(default_order)?
        } else {
            &request.order_by
        };
        let mut plan = Self {
            conditions: Vec::new(),
            count_select: None,
            lead: None,
            order: order_sql(order_by, order, id)?,
            id: id.to_owned(),
            by_id: true,
            paging: request.paging,
        };
        for Restriction { field, op, values } in &request.filter {
            let name = field;
            let field = filters.iter().find(|f| f.name == name).ok_or_else(|| {
                invalid(format!(
                    "filter can't have {name:?}; it can have {}.",
                    names(filters.iter().map(|f| f.name))
                ))
            })?;
            if field.op != *op {
                return Err(invalid(format!(
                    "filter's {name} takes {}, not {}.",
                    field.op.symbol(),
                    op.symbol()
                )));
            }
            let values = values
                .iter()
                .map(|value| {
                    (field.parse)(value)
                        .ok_or_else(|| invalid(format!("filter's {name} can't be {value:?}.")))
                })
                .collect::<Result<_>>()?;
            plan.conditions.push((field.condition, values));
        }
        Ok(plan)
    }

    /// Adds a condition with one `?` where `value` is bound.
    pub fn and(self, condition: &'static str, value: impl Into<Value>) -> Self {
        self.and_any(condition, vec![value.into()])
    }

    /// Adds a condition with one `?`, met when it is for any of `values`.
    pub fn and_any(mut self, condition: &'static str, values: Vec<Value>) -> Self {
        self.conditions.push((condition, values));
        self
    }

    /// Counts the matching rows with `select` in place of the page's, one
    /// that reads less but matches the same rows under the plan's conditions.
    pub fn counting_from(mut self, select: &'static str) -> Self {
        self.count_select = Some(select);
        self
    }

    /// Whether the plan counts with a select of its own ([`Plan::counting_from`]).
    pub fn counts_apart(&self) -> bool {
        self.count_select.is_some()
    }

    /// Sorts by `sql`, with one `?` where `value` is bound, largest first,
    /// ahead of the plan's order: for an order that depends on the request,
    /// such as a course's grades in the term it names.
    pub fn ordered_first_by(mut self, sql: &'static str, value: impl Into<Value>) -> Self {
        self.lead = Some((sql, value.into()));
        self
    }

    /// Whether the plan has any `WHERE` conditions.
    pub fn has_conditions(&self) -> bool {
        !self.conditions.is_empty()
    }

    /// Reads the page in one query, its rows with their `LIMIT` and `OFFSET`,
    /// instead of finding the page's IDs first: for rows that are only their
    /// IDs, and for a search, whose order ranks its matches, which only the
    /// query that matches them can.
    pub fn in_one_query(mut self) -> Self {
        self.by_id = false;
        self
    }

    /// Runs `select`, a query `SELECT columns FROM tables` to which the plan
    /// adds its `WHERE`, `ORDER BY`, `LIMIT` and `OFFSET`, reading each row
    /// as a `T`, and counts the rows that match. The SQL is `select`, the
    /// plan's conditions, ID and order, all fixed strings; every value from
    /// the request is a bound parameter.
    pub async fn page<T>(&self, db: &Database, select: &'static str) -> Result<Page<T>>
    where
        T: for<'r> FromRow<'r, SqliteRow> + Send + Unpin,
    {
        let total_size = self.count(db, select).await?;
        let items = self.rows(db, select).await?;
        Ok(Page {
            total_size: Some(total_size),
            ..self.paging.page(items)
        })
    }

    /// Counts the rows of `select` that match, as [`Plan::page`] does.
    pub async fn count(&self, db: &Database, select: &'static str) -> Result<i64> {
        let mut count = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM (");
        count.push(self.count_select.unwrap_or(select));
        self.push_where(&mut count);
        count.push(")");
        Ok(count.build_query_scalar().fetch_one(db.pool()).await?)
    }

    /// The plan with its page `limit` rows from `offset`, in place of the
    /// request's. [`Plan::rows`] reads one more, as for any page.
    pub fn with_page(mut self, offset: usize, limit: usize) -> Self {
        self.paging.offset = offset;
        self.paging.limit = limit;
        self
    }

    /// Reads the page's rows of `select`, as [`Plan::page`] does, and one
    /// more if there is one.
    pub async fn rows<T>(&self, db: &Database, select: &'static str) -> Result<Vec<T>>
    where
        T: for<'r> FromRow<'r, SqliteRow> + Send + Unpin,
    {
        let mut query = QueryBuilder::<Sqlite>::new(select);
        match select.split_once(" FROM ").filter(|_| self.by_id) {
            // The page's IDs first, from a query that reads only what its
            // conditions and order need, then the page's rows by ID. Reading
            // every column of each row the OFFSET passes over made a deep
            // page cost as much as the whole list.
            Some((_, from)) => {
                query.push(" WHERE ").push(&self.id).push(" IN (SELECT ");
                query.push(&self.id).push(" FROM ").push(from);
                self.push_page(&mut query);
                query.push(")");
                self.push_order(&mut query);
            }
            None => self.push_page(&mut query),
        }
        Ok(query.build_query_as::<T>().fetch_all(db.pool()).await?)
    }

    /// Adds the plan's `WHERE`, `ORDER BY`, `LIMIT` and `OFFSET` to `query`.
    fn push_page(&self, query: &mut QueryBuilder<Sqlite>) {
        let Paging { limit, offset, .. } = self.paging;
        self.push_where(query);
        self.push_order(query);
        // One more than the page shows whether there's a next page.
        query
            .push(" LIMIT ")
            .push_bind(to_i64(limit.saturating_add(1)))
            .push(" OFFSET ")
            .push_bind(to_i64(offset));
    }

    /// Adds the plan's `ORDER BY` to `query`.
    fn push_order(&self, query: &mut QueryBuilder<Sqlite>) {
        query.push(" ORDER BY ");
        if let Some((sql, value)) = &self.lead {
            let (before, after) = sql.split_once('?').unwrap_or((sql, ""));
            query.push(before);
            push_value(query, value);
            query.push(after).push(" DESC, ");
        }
        query.push(&self.order);
    }

    /// Adds the conditions to `query` as a `WHERE` clause, binding each
    /// value where its condition has `?`, and joining a condition's values
    /// by `OR`.
    fn push_where(&self, query: &mut QueryBuilder<Sqlite>) {
        for (i, (condition, values)) in self.conditions.iter().enumerate() {
            query.push(if i == 0 { " WHERE (" } else { " AND (" });
            let (before, after) = condition.split_once('?').unwrap_or((condition, ""));
            for (j, value) in values.iter().enumerate() {
                if j > 0 {
                    query.push(" OR ");
                }
                query.push(before);
                push_value(query, value);
                query.push(after);
            }
            query.push(")");
        }
    }
}

fn push_value(query: &mut QueryBuilder<Sqlite>, value: &Value) {
    match value {
        Value::Text(text) => query.push_bind(text.clone()),
        Value::Integer(integer) => query.push_bind(*integer),
    };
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

/// An `order_by`'s fields: comma-separated, each optionally followed by
/// `desc`.
fn parse_order_by(order_by: &str) -> Result<Vec<OrderTerm>> {
    if order_by.trim().is_empty() {
        return Ok(Vec::new());
    }
    order_by
        .split(',')
        .map(str::trim)
        .map(|term| {
            let mut words = term.split_whitespace();
            let (Some(field), direction, None) = (words.next(), words.next(), words.next()) else {
                return Err(invalid(format!("order_by can't have {term:?}.")));
            };
            let direction = match direction {
                None => Direction::Ascending,
                Some("desc") => Direction::Descending,
                Some(_) => return Err(invalid(format!("order_by can't have {term:?}."))),
            };
            Ok(OrderTerm {
                field: field.to_owned(),
                direction,
            })
        })
        .collect()
}

/// An `order_by`'s fields as SQL, from `fields`' names and SQL, and then
/// `id`.
fn order_sql(order_by: &[OrderTerm], fields: &[(&str, &str)], id: &str) -> Result<String> {
    let mut terms = Vec::with_capacity(order_by.len() + 1);
    let mut last = None;
    for OrderTerm { field, direction } in order_by {
        let (_, sql) = fields.iter().find(|(n, _)| n == field).ok_or_else(|| {
            invalid(format!(
                "order_by can't have {field:?}; it can have {}.",
                names(fields.iter().map(|(n, _)| *n))
            ))
        })?;
        let direction = match direction {
            Direction::Ascending => "ASC",
            Direction::Descending => "DESC",
        };
        terms.push(format!("{sql} {direction} NULLS LAST"));
        last = Some(*sql);
    }
    // Sorting by the ID already breaks every tie, and repeating it would keep
    // SQLite from reading the order from the ID's index.
    if last != Some(id) {
        terms.push(id.to_owned());
    }
    Ok(terms.join(", "))
}

/// A filter's restrictions: at most [`MAX_RESTRICTIONS`], each on a
/// different field, or a parenthesized group of one field's restrictions
/// joined by `OR`, such as `(subjects:"subjects/266" OR subjects:"subjects/600")`.
fn parse_filter(filter: &str) -> Result<Vec<Restriction>> {
    let mut restrictions: Vec<Restriction> = Vec::new();
    let mut count = 0;
    let mut rest = filter.trim();
    while !rest.is_empty() {
        if !restrictions.is_empty() {
            rest = strip_word(rest, "AND")
                .ok_or_else(|| invalid("filter's restrictions must be joined by AND."))?;
        }
        let (restriction, after) = match rest.strip_prefix('(') {
            Some(group) => parse_group(group)?,
            None => parse_restriction(rest)?,
        };
        let name = &restriction.field;
        if restrictions.iter().any(|r| r.field == *name) {
            return Err(invalid(format!("filter can have {name} only once.")));
        }
        count += restriction.values.len();
        if count > MAX_RESTRICTIONS {
            return Err(invalid(format!(
                "filter can have at most {MAX_RESTRICTIONS} restrictions."
            )));
        }
        restrictions.push(restriction);
        rest = after.trim_start();
    }
    Ok(restrictions)
}

/// A group's restrictions, from after its opening parenthesis, as one
/// restriction with each of their values, and what follows the group.
fn parse_group(group: &str) -> Result<(Restriction, &str)> {
    let (mut joined, mut rest) = parse_restriction(group.trim_start())?;
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix(')') {
            return Ok((joined, after));
        }
        rest = strip_word(rest, "OR")
            .ok_or_else(|| invalid("filter's ( needs restrictions joined by OR, then )."))?;
        let (next, after) = parse_restriction(rest)?;
        if next.field != joined.field || next.op != joined.op {
            return Err(invalid(
                "filter's OR must join restrictions on one field, with one operator.",
            ));
        }
        joined.values.extend(next.values);
        rest = after;
    }
}

/// `rest` after `word` and the whitespace that must follow it, or `None` if
/// it doesn't start with them.
fn strip_word<'a>(rest: &'a str, word: &str) -> Option<&'a str> {
    rest.strip_prefix(word)
        .filter(|r| r.starts_with(char::is_whitespace))
        .map(str::trim_start)
}

/// One restriction, a field, an operator and a value, from the start of
/// `rest`, and what follows it.
fn parse_restriction(rest: &str) -> Result<(Restriction, &str)> {
    let end = rest
        .find(|c: char| matches!(c, '=' | ':' | '>') || c.is_whitespace())
        .unwrap_or(rest.len());
    let (name, after) = rest.split_at(end);
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
        return Err(invalid(format!(
            "filter has {rest:?} where a field should be."
        )));
    }
    let after = after.trim_start();
    let Some((op, after)) = [Op::Equals, Op::Has, Op::AtLeast]
        .into_iter()
        .find_map(|op| after.strip_prefix(op.symbol()).map(|after| (op, after)))
    else {
        return Err(invalid(format!(
            "filter's {name} needs =, : or >= and a value."
        )));
    };
    let after = after.trim_start();
    let (value, after) = if let Some(quoted) = after.strip_prefix('"') {
        unquote(quoted)?
    } else {
        // A group's closing parenthesis ends an unquoted value too.
        let end = after
            .find(|c: char| c.is_whitespace() || c == ')')
            .unwrap_or(after.len());
        (after[..end].to_owned(), &after[end..])
    };
    if value.is_empty() {
        return Err(invalid(format!("filter's {name} needs a value.")));
    }
    let restriction = Restriction {
        field: name.to_owned(),
        op,
        values: vec![value],
    };
    Ok((restriction, after))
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
mod tests;
