//! Parsing and planning List requests, and paging rows.

use googletest::prelude::*;

use super::*;
// googletest's prelude has a `Result` too.
use crate::data::Result;

/// A request with the given wire fields, which may not parse.
fn request(page_size: i32, page_token: &str, order_by: &str, filter: &str) -> Result<ListRequest> {
    ListRequest::parse(page_size, page_token, order_by, filter)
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
    GRADED,
];

fn plan(request: &Result<ListRequest>) -> Result<Plan> {
    match request {
        Ok(request) => Plan::new(request, ORDER, FILTERS, "name desc", "t.id"),
        Err(Error::InvalidArgument(message)) => Err(invalid(message.clone())),
        Err(other) => panic!("unexpected error {other}"),
    }
}

fn error(request: &Result<ListRequest>) -> String {
    match plan(request) {
        Err(Error::InvalidArgument(message)) => message,
        Err(other) => panic!("unexpected error {other}"),
        Ok(_) => panic!("planned {request:?}"),
    }
}

#[test]
fn plans_defaults() {
    let plan = plan(&Ok(ListRequest::default())).unwrap();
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

#[gtest]
fn plans_at_least() {
    let plan = plan(&request(0, "", "", "graded>=100 AND graded >= \"0\"")).unwrap();
    expect_that!(
        plan.conditions,
        eq(&[
            ("coalesce(g.graded, 0) >= ?", Value::Integer(100)),
            ("coalesce(g.graded, 0) >= ?", Value::Integer(0)),
        ])
    );
    for (filter, message) in [
        ("graded >= 1.5", "filter's graded can't be \"1.5\"."),
        ("graded >= -1", "filter's graded can't be \"-1\"."),
        ("graded >= many", "filter's graded can't be \"many\"."),
        (
            "graded >= 4294967296",
            "filter's graded can't be \"4294967296\".",
        ),
        ("graded = 100", "filter's graded takes >=, not =."),
        ("number >= 300", "filter's number takes =, not >=."),
    ] {
        expect_that!(error(&request(0, "", "", filter)), eq(message), "{filter}");
    }
}

#[test]
fn unquotes_values() {
    assert_eq!(
        parse_filter(r#"name = "a \"b\" \\ c""#).unwrap(),
        [Restriction {
            field: "name".to_owned(),
            op: Op::Equals,
            value: r#"a "b" \ c"#.to_owned(),
        }]
    );
}

#[test]
fn rejects_invalid_filters() {
    for (filter, message) in [
        (
            "title = x",
            "filter can't have \"title\"; it can have subjects, number, term, graded.",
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
        ("number 1", "filter's number needs =, : or >= and a value."),
        (
            "graded > 1",
            "filter's graded needs =, : or >= and a value.",
        ),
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
    let plan = Plan::new(&request(0, "", "", "x = 1").unwrap(), &[], &[], "", "id");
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
