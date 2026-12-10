//! Tests that a release with a section of 3 students whose grades aren't
//! redacted, in its grade row and every total, is served as if the
//! registrar had redacted it: every method and MCP tool answers as for the
//! release with the section redacted, so no response shows its grades or a
//! total that includes them.

use madgrades_api::accounts::site_key::{self, Origin};
use reqwest::{StatusCode, header};
use serde_json::{Value, json};

use crate::api::Server;

const SITE: &str = "https://madgrades.com";
const PROTOCOL_VERSION: &str = "2025-06-18";

/// SPANISH 102, its Spring 2025 offering, its subject, and the instructors
/// of its section 001 there, the section the tests make small.
const COURSE: &str = "0ccc7cf0-048e-35a3-8dd3-001dcf3334f7";
const OFFERING: &str = "385d7cdb-589f-35ba-a54b-db7ea3518cc2";
const SUBJECT: &str = "912";
const INSTRUCTORS: [&str; 2] = ["0000760431", "0006664312"];

/// The section's grade row.
const SECTION: &str = "(SELECT g.rowid FROM grades g WHERE g.course_offering_id = \
     '385d7cdb-589f-35ba-a54b-db7ea3518cc2' AND g.section = '001')";

/// The section with 3 students, all As, whose counts aren't redacted.
fn leaky() -> String {
    format!(
        "UPDATE grades SET num_grades = 3, a_count = 3, ab_count = 0, b_count = 0, \
         bc_count = 0, c_count = 0, d_count = 0, f_count = 0, s_count = 0, u_count = 0, \
         cr_count = 0, n_count = 0, p_count = 0, i_count = 0, nw_count = 0, nr_count = 0, \
         other_count = 0 WHERE rowid = {SECTION}"
    )
}

/// The section with 3 students, redacted as the registrar redacts one.
fn redacted() -> String {
    let grades = [
        "a", "ab", "b", "bc", "c", "d", "f", "s", "u", "cr", "n", "p", "i", "nw", "nr", "other",
    ];
    let cleared: Vec<String> = grades
        .iter()
        .flat_map(|g| [format!("{g}_count = NULL"), format!("{g}_pct = NULL")])
        .collect();
    format!(
        "UPDATE grades SET num_grades = 3, redacted = 1, ave_gpa = NULL, {} WHERE rowid = {SECTION}",
        cleared.join(", ")
    )
}

/// How a method is called: with an API token, or as the site.
#[derive(Clone, Copy)]
enum Caller {
    Token,
    Site,
}

/// A server and the credentials to call it with.
struct Client {
    server: Server,
    token: String,
    site_key: String,
}

impl Client {
    async fn start(sql: &str) -> Self {
        let server = Server::start_with_grades(sql).await;
        let token = server
            .state
            .accounts()
            .create_test_token()
            .await
            .unwrap()
            .as_str()
            .to_owned();
        let site_key =
            site_key::create(server.state.accounts().db(), &Origin::parse(SITE).unwrap())
                .await
                .unwrap()
                .as_str()
                .to_owned();
        Self {
            server,
            token,
            site_key,
        }
    }

    /// Calls `method` with `body` as JSON over Connect.
    async fn call(&self, caller: Caller, method: &str, body: &Value) -> Value {
        let mut request = reqwest::Client::new()
            .post(self.server.url(&format!("/madgrades.v2.{method}")))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string());
        request = match caller {
            Caller::Token => request.bearer_auth(&self.token),
            Caller::Site => request
                .bearer_auth(&self.site_key)
                .header(header::ORIGIN, SITE),
        };
        let response = request.send().await.unwrap();
        let status = response.status();
        let json: Value = response.json().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{method} {body}: {json}");
        json
    }

    /// Calls the MCP tool `name` with `arguments`, returning its result or
    /// error.
    async fn tool(&self, name: &str, arguments: &Value) -> Value {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        });
        let response = reqwest::Client::new()
            .post(self.server.url("/mcp"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header("mcp-protocol-version", PROTOCOL_VERSION)
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let payload: Value = response.json().await.unwrap();
        // A tool error, such as an instructor without grades in a term, is
        // a result too.
        payload["result"].clone()
    }
}

/// Every method that reads grades, with requests that reach the section
/// directly and through its course, offering, subject, instructors and term
/// and their lists, searches and pages.
#[expect(
    clippy::too_many_lines,
    reason = "one table of calls reads best as one list"
)]
fn calls() -> Vec<(Caller, &'static str, Value)> {
    use Caller::{Site, Token};
    let course = format!("courses/{COURSE}");
    let offering = format!("{course}/offerings/{OFFERING}");
    let mut calls = vec![
        (Token, "CourseService/GetCourse", json!({"name": course})),
        (Token, "CourseService/ListCourses", json!({"page_size": 50})),
        (
            Token,
            "CourseService/ListCourses",
            json!({"page_size": 50, "order_by": "gpa desc"}),
        ),
        (
            Token,
            "CourseService/ResolveCourseListing",
            json!({"listing": "SPANISH 102"}),
        ),
        (
            Token,
            "CourseService/SearchCourses",
            json!({"query": "spanish"}),
        ),
        (
            Token,
            "CourseService/GetCourseGrades",
            json!({"name": format!("{course}/grades")}),
        ),
        (
            Token,
            "CourseService/GetCourseOffering",
            json!({"name": offering}),
        ),
        (
            Token,
            "CourseService/ListCourseOfferings",
            json!({"parent": course}),
        ),
        (
            Token,
            "CourseService/GetCourseOfferingGrades",
            json!({"name": format!("{offering}/grades")}),
        ),
        (
            Token,
            "SubjectService/GetSubject",
            json!({"name": format!("subjects/{SUBJECT}")}),
        ),
        (Token, "SubjectService/ListSubjects", json!({})),
        (
            Token,
            "SubjectService/SearchSubjects",
            json!({"query": "spanish"}),
        ),
        (
            Token,
            "InstructorService/ListInstructors",
            json!({"page_size": 100}),
        ),
        (
            Token,
            "InstructorService/BatchGetInstructors",
            json!({"names": INSTRUCTORS.map(|i| format!("instructors/{i}"))}),
        ),
        (
            Token,
            "InstructorService/SearchInstructors",
            json!({"query": "fondow"}),
        ),
        (Token, "TermService/GetTerm", json!({"name": "terms/1252"})),
        (Token, "TermService/ListTerms", json!({})),
        (
            Token,
            "TermService/GetTermGrades",
            json!({"name": "terms/1252/grades"}),
        ),
        (
            Site,
            "CoursePageService/ShowCoursePage",
            json!({"name": course}),
        ),
        (
            Site,
            "SubjectPageService/ShowSubjectPage",
            json!({"name": format!("subjects/{SUBJECT}")}),
        ),
        (
            Site,
            "SearchPageService/ShowSearchPage",
            json!({"query": "spanish"}),
        ),
        (
            Site,
            "SearchPageService/Suggest",
            json!({"query": "spanish"}),
        ),
    ];
    for instructor in INSTRUCTORS {
        let name = format!("instructors/{instructor}");
        calls.extend([
            (
                Token,
                "InstructorService/GetInstructor",
                json!({"name": name}),
            ),
            (
                Token,
                "InstructorService/GetInstructorGrades",
                json!({"name": format!("{name}/grades")}),
            ),
            (
                Site,
                "InstructorPageService/ShowInstructorPage",
                json!({"name": name}),
            ),
            (
                Site,
                "CoursePageService/ShowCoursePage",
                json!({"name": course, "selection": {"instructor": name}}),
            ),
            (
                Site,
                "SearchPageService/ShowSearchPage",
                json!({"instructors": [name]}),
            ),
        ]);
    }
    for entity in ["EXPLORE_ENTITY_COURSES", "EXPLORE_ENTITY_INSTRUCTORS"] {
        for sort in ["EXPLORE_SORT_UNSPECIFIED", "EXPLORE_SORT_GPA"] {
            calls.push((
                Site,
                "ExplorePageService/ShowExplorePage",
                json!({"entity": entity, "sort": sort}),
            ));
        }
    }
    calls
}

/// Every MCP tool, called about the section's course, subject and
/// instructors.
fn tool_calls() -> Vec<(&'static str, Value)> {
    let mut calls = vec![
        ("search_courses", json!({"query": "spanish 102"})),
        ("search_courses", json!({"query": "", "subject": "SPANISH"})),
        ("get_course", json!({"course": "SPANISH 102"})),
        ("get_course_grades", json!({"course": "SPANISH 102"})),
        (
            "get_course_grades",
            json!({"course": "SPANISH 102", "term": "1252"}),
        ),
        ("search_instructors", json!({"query": "fondow"})),
        ("list_subjects", json!({"query": "spanish"})),
        ("get_subject", json!({"subject": "SPANISH"})),
        (
            "compare_courses",
            json!({"courses": ["SPANISH 102", "MATH 221"]}),
        ),
    ];
    for instructor in INSTRUCTORS {
        calls.extend([
            ("get_instructor", json!({"instructor": instructor})),
            (
                "get_course_grades",
                json!({"course": "SPANISH 102", "instructor": instructor}),
            ),
            (
                "get_course_grades",
                json!({"course": "SPANISH 102", "term": "1252", "instructor": instructor}),
            ),
        ]);
    }
    calls
}

#[tokio::test]
async fn serves_a_small_section_as_redacted_everywhere() {
    let leaky = Client::start(&leaky()).await;
    let redacted = Client::start(&redacted()).await;

    for (caller, method, body) in calls() {
        assert_eq!(
            leaky.call(caller, method, &body).await,
            redacted.call(caller, method, &body).await,
            "{method} {body}"
        );
    }
    for (name, arguments) in tool_calls() {
        assert_eq!(
            leaky.tool(name, &arguments).await,
            redacted.tool(name, &arguments).await,
            "{name} {arguments}"
        );
    }

    // The section has no distribution, and its offering's totals are its
    // other sections'.
    let grades = leaky
        .call(
            Caller::Token,
            "CourseService/GetCourseOfferingGrades",
            &json!({"name": format!("courses/{COURSE}/offerings/{OFFERING}/grades")}),
        )
        .await;
    let sections = grades["sections"].as_array().unwrap();
    let section = sections.iter().find(|s| s["section"] == "001").unwrap();
    assert!(section.get("distribution").is_none(), "{section}");
    let others: i64 = sections
        .iter()
        .filter(|s| s["section"] != "001")
        .map(|s| total(&s["distribution"]))
        .sum();
    assert_eq!(total(&grades["distribution"]), others, "{grades}");

    leaky.server.stop().await;
    redacted.server.stop().await;
}

/// How many grades a `GradeDistribution`'s JSON counts.
fn total(distribution: &Value) -> i64 {
    distribution
        .as_object()
        .unwrap()
        .iter()
        .filter(|(key, _)| key.ends_with("Count"))
        .map(|(_, count)| {
            count
                .as_str()
                .map_or_else(|| count.as_i64().unwrap(), |c| c.parse().unwrap())
        })
        .sum()
}

#[tokio::test]
async fn serves_no_small_report_with_counts() {
    let leaky = Client::start(&leaky()).await;
    let db = leaky.server.state.course_db().current().unwrap();
    let reports: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM grades WHERE num_grades <= 5 AND a_count IS NOT NULL",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(reports, 0);
    leaky.server.stop().await;
}
