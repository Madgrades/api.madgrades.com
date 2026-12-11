//! Parsing and planning List requests, and paging rows.

use googletest::prelude::*;

use super::*;
// googletest's prelude has a `Result` too.
use crate::data::Result;

/// A request with the given wire fields, which may not parse.
fn request(page_size: i32, page_token: &str, order_by: &str, filter: &str) -> Result<ListRequest> {
    ListRequest::parse("", page_size, page_token, 0, order_by, filter)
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
    assert_eq!(plan.paging.limit, DEFAULT_PAGE_SIZE);
    assert_eq!(plan.paging.offset, 0);
    assert_eq!(plan.order, "t.name DESC NULLS LAST, t.id");
    assert_eq!(plan.conditions, []);
}

#[test]
fn plans_pages() {
    let token = page_token::encode(30, list_key("", "", "")).unwrap();
    let paged = plan(&request(10, &token, "", "")).unwrap();
    assert_eq!(paged.paging.limit, 10);
    assert_eq!(paged.paging.offset, 30);
    let large = plan(&request(5000, "", "", "")).unwrap();
    assert_eq!(large.paging.limit, MAX_PAGE_SIZE);
    assert_eq!(
        error(&request(-1, "", "", "")),
        "page_size can't be negative."
    );
    for token in ["abc", "30", &usize::MAX.to_string()] {
        assert_eq!(
            error(&request(0, token, "", "")),
            "page_token isn't a token this API returned."
        );
    }
}

#[gtest]
fn binds_page_tokens_to_the_request() {
    let token = page_token::encode(30, list_key("", "gpa desc", "graded >= 10")).unwrap();
    expect_that!(
        request(5, &token, "gpa desc", "graded >= 10"),
        ok(anything())
    );
    for (parent, order_by, filter) in [
        ("", "gpa", "graded >= 10"),
        ("", "gpa desc", "graded >= 1"),
        ("courses/x", "gpa desc", "graded >= 10"),
    ] {
        let other = ListRequest::parse(parent, 5, &token, 0, order_by, filter);
        expect_that!(
            error(&other),
            eq(
                "page_token is for a request with other fields; only page_size can change between pages."
            ),
            "{parent} {order_by} {filter}"
        );
    }
}

#[gtest]
fn skips_from_the_page_token() {
    let paging = |page_token: &str, skip| {
        ListRequest::parse("", 10, page_token, skip, "", "").map(|request| request.paging)
    };
    expect_that!(paging("", 25).unwrap().offset, eq(25));
    let token = page_token::encode(30, list_key("", "", "")).unwrap();
    let skipped = paging(&token, 25).unwrap();
    expect_that!(skipped.offset, eq(55));
    // The next page's token is after the page skipped to.
    let next = skipped.page(vec![0; 11]).next_page_token.unwrap();
    expect_that!(paging(&next, 0).unwrap().offset, eq(65));

    expect_that!(
        error(&paging("", -1).map(|paging| ListRequest {
            paging,
            ..ListRequest::default()
        })),
        eq("skip can't be negative.")
    );
    let largest = i32::try_from(page_token::MAX_OFFSET).unwrap();
    expect_that!(
        paging("", largest).unwrap().offset,
        eq(page_token::MAX_OFFSET)
    );
    expect_that!(
        error(&paging(&token, largest).map(|paging| ListRequest {
            paging,
            ..ListRequest::default()
        })),
        eq("skip can be at most 999970 past the page_token's start.")
    );
}

#[gtest]
fn ends_a_list_at_the_largest_offset() {
    let last = page_token::encode(page_token::MAX_OFFSET, list_key("", "", "")).unwrap();
    let paging = request(i32::try_from(MAX_PAGE_SIZE).unwrap(), &last, "", "")
        .unwrap()
        .paging;
    let page = paging.page(vec![0; MAX_PAGE_SIZE + 1]);
    expect_that!(page.next_page_token, none());
    expect_that!(paging.end(), eq(page_token::MAX_OFFSET + MAX_PAGE_SIZE + 1));
}

#[gtest]
fn doesnt_repeat_the_id_it_sorts_by() {
    let by_id = |order_by| {
        let request = request(0, "", order_by, "").unwrap();
        Plan::new(
            &request,
            &[("name", "t.id"), ("gpa", "t.gpa")],
            &[],
            "",
            "t.id",
        )
        .unwrap()
        .order
    };
    expect_that!(by_id("name desc"), eq("t.id DESC NULLS LAST"));
    expect_that!(
        by_id("name, gpa"),
        eq("t.id ASC NULLS LAST, t.gpa ASC NULLS LAST, t.id")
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
            ("t.subject = ?", vec![Value::Text("266".into())]),
            ("t.number = ?", vec![Value::Text("300".into())]),
            ("t.term = ?", vec![Value::Integer(1252)]),
        ]
    );
}

#[gtest]
fn plans_groups_joined_by_or() {
    let plan = plan(&request(
        0,
        "",
        "",
        r#"(subjects:"subjects/266" OR subjects:subjects/600) AND (number = 1)"#,
    ))
    .unwrap();
    expect_that!(
        plan.conditions,
        eq(&[
            (
                "t.subject = ?",
                vec![Value::Text("266".into()), Value::Text("600".into())]
            ),
            ("t.number = ?", vec![Value::Text("1".into())]),
        ])
    );
    for (filter, message) in [
        (
            "(number = 1 OR term = terms/1252)",
            "filter's OR must join restrictions on one field, with one operator.",
        ),
        (
            "(graded >= 1 OR graded = 2)",
            "filter's OR must join restrictions on one field, with one operator.",
        ),
        (
            "(number = 1 AND number = 2)",
            "filter's ( needs restrictions joined by OR, then ).",
        ),
        (
            "(number = 1",
            "filter's ( needs restrictions joined by OR, then ).",
        ),
        (
            "(number = 1) AND number = 2",
            "filter can have number only once.",
        ),
        ("()", "filter has \")\" where a field should be."),
    ] {
        expect_that!(error(&request(0, "", "", filter)), eq(message), "{filter}");
    }
}

#[gtest]
fn plans_at_least() {
    for (filter, value) in [("graded>=100", 100), ("graded >= \"0\"", 0)] {
        let plan = plan(&request(0, "", "", filter)).unwrap();
        expect_that!(
            plan.conditions,
            eq(&[(
                "COALESCE(grades.graded, 0) >= ?",
                vec![Value::Integer(value)]
            )]),
            "{filter}"
        );
    }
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

#[gtest]
fn limits_restrictions() {
    let ten = "(subjects:subjects/1 OR subjects:subjects/2 OR subjects:subjects/3 \
        OR subjects:subjects/4 OR subjects:subjects/5 OR subjects:subjects/6) \
        AND number = 1 AND term = terms/1252 AND graded >= 1 AND average_graded >= 1";
    expect_that!(parse_filter(ten), ok(len(eq(5))));
    expect_that!(
        error(&request(0, "", "", &format!("{ten} AND other = 1"))),
        eq("filter can have at most 10 restrictions.")
    );
    for filter in [
        "graded >= 1 AND graded >= 2",
        r#"subjects:"subjects/266" AND number = 1 AND subjects:"subjects/600""#,
    ] {
        let field = filter.split([' ', ':']).next().unwrap();
        expect_that!(
            error(&request(0, "", "", filter)),
            eq(&format!("filter can have {field} only once.")),
            "{filter}"
        );
    }
}

#[test]
fn unquotes_values() {
    assert_eq!(
        parse_filter(r#"name = "a \"b\" \\ c""#).unwrap(),
        [Restriction {
            field: "name".to_owned(),
            op: Op::Equals,
            values: vec![r#"a "b" \ c"#.to_owned()],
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
    let token = first.next_page_token.unwrap();
    assert_eq!(
        page_token::decode(&token, list_key("", "gpa desc", "")).unwrap(),
        2
    );
    assert_eq!(first.total_size, Some(3));
    let second = ids(&db, plan(&request(2, &token, "gpa desc", "")).unwrap()).await;
    assert_eq!(second.items, [2]);
    assert_eq!(second.next_page_token, None);
    let filtered = plan(&request(0, "", "", r#"subjects:"subjects/266""#))
        .unwrap()
        .and("t.id > ?", 1);
    let filtered = ids(&db, filtered).await;
    assert_eq!(filtered.items, [2]);
    assert_eq!(filtered.total_size, Some(1));
    // A group's values match any of them, and still with every other
    // condition.
    let any = plan(&request(
        0,
        "",
        "",
        r#"(subjects:"subjects/600" OR subjects:"subjects/266") AND number = 2"#,
    ))
    .unwrap();
    assert_eq!(ids(&db, any).await.items, [2]);
    let either = plan(&request(0, "", "", "(number = 1 OR number = 3)")).unwrap();
    assert_eq!(ids(&db, either).await.items, [3, 1]);
    // A value is bound, never spliced into the SQL.
    let quoted = plan(&request(0, "", "", r#"number = "1' OR '1' = '1""#)).unwrap();
    assert_eq!(ids(&db, quoted).await.items, Vec::<i64>::new());
}
