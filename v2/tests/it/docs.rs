//! Tests the docs pages.

use axum::{
    body::{self, Body},
    http::{Request, StatusCode, header},
};
use madgrades_api::{AppState, Config};
use tower::ServiceExt;

async fn get(uri: &str) -> (StatusCode, String, String) {
    let config = Config {
        api_db: ":memory:".into(),
        ..Config::default()
    };
    let state = AppState::new(&config).await.unwrap();
    let request = Request::get(uri).body(Body::empty()).unwrap();
    let response = madgrades_api::app(state).oneshot(request).await.unwrap();
    let status = response.status();
    let content_type = response.headers()[header::CONTENT_TYPE]
        .to_str()
        .unwrap()
        .to_owned();
    let body = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        content_type,
        String::from_utf8(body.to_vec()).unwrap(),
    )
}

#[tokio::test]
async fn index_lists_services_and_resources() {
    let (status, content_type, html) = get("/docs").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type, "text/html; charset=utf-8");
    assert!(html.contains("<h3 id=\"CourseService\">CourseService</h3>"));
    assert!(html.contains("<p>Lists and searches courses"));
    assert!(html.contains(r#"<a href="/docs/courseOffering">CourseOffering</a>"#));
    assert!(html.contains(r#"<a href="/docs/course#SearchCourses">SearchCourses</a>"#));
    assert!(
        html.contains("<td><code>/madgrades.v2.CourseService/GetCourseOfferingGrades</code></td>")
    );
    assert!(html.contains("<code>Content-Type: application/json</code>"));
    assert!(html.contains(r#"<a href="/#data">data and terms of use</a>"#));
    assert!(!html.contains("REST:"));
    assert!(
        html.contains(
            "<strong>API v1 is deprecated and will be turned off on June 1, 2027.</strong>"
        )
    );
    assert!(html.contains(r#"<a href="/docs/migrate-from-v1">migration guide</a>"#));
}

#[tokio::test]
async fn home_page_shows_the_api_and_mcp() {
    let (status, _, html) = get("/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"<h2 id="api">Use the API</h2>"#));
    assert!(html.contains(r#"<h2 id="mcp">Use it in an AI assistant (MCP)</h2>"#));
    assert!(html.contains(r#"<a href="/docs">Read the API docs</a>"#));
    assert!(html.contains(r#"<a class="button" href="/docs/mcp">Set up MCP</a>"#));
    assert!(html.contains("<code>http://localhost:8080/mcp</code>"));
    assert!(html.contains("claude mcp add --transport http madgrades http://localhost:8080/mcp"));
    assert!(html.contains("/madgrades.v2.CourseService/SearchCourses"));
    assert!(html.contains(r#"<a href="/docs/migrate-from-v1">migration guide</a>"#));
    assert!(html.contains(r#"<h2 id="data">Data and terms of use</h2>"#));
    assert!(!html.contains('\u{2014}'), "no em-dashes");
}

#[tokio::test]
async fn reference_links_to_mcp_near_the_top() {
    let (_, _, html) = get("/docs").await;
    let mcp = html.find(r#"<a href="/docs/mcp">Connect the MCP server</a>"#);
    let resources = html.find("<h2>Resources</h2>");
    assert!(mcp.is_some() && mcp < resources);
}

#[tokio::test]
async fn mcp_page_shows_how_to_connect() {
    let (status, content_type, html) = get("/docs/mcp").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type, "text/html; charset=utf-8");
    assert!(html.contains("claude mcp add --transport http madgrades http://localhost:8080/mcp"));
    assert!(html.contains(r#""url": "http://localhost:8080/mcp""#));
    assert!(html.contains(r#""httpUrl": "http://localhost:8080/mcp""#));
    assert!(html.contains(r#""server_url": "http://localhost:8080/mcp""#));
    assert!(html.contains(r#"<h2 id="groq">Groq API</h2>"#));
    assert!(html.contains("<code>list_subjects(query, limit)</code>"));
    assert!(html.contains("<code>compare_courses(courses)</code>"));
    assert!(html.contains("not affiliated with or endorsed by UW–Madison"));
    assert!(html.contains(r#"<a href="/docs/mcp" aria-current="page">MCP</a>"#));
    assert!(!html.contains('\u{2014}'), "no em-dashes");
}

#[tokio::test]
async fn migration_guide_maps_v1_to_v2() {
    let (status, content_type, html) = get("/docs/migrate-from-v1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type, "text/html; charset=utf-8");
    assert!(html.contains("<h1>Migrate from v1 to v2</h1>"));
    assert!(
        html.contains(
            "<strong>API v1 is deprecated and will be turned off on June 1, 2027.</strong>"
        )
    );
    assert!(html.contains(r#"<a href="/docs/migrate-from-v1" aria-current="page">"#));
    assert!(html.contains("<code>GET /v1/courses/:id/grades</code>"));
    assert!(html.contains(r#"<a href="/docs/course#SearchCourses">"#));
}

#[tokio::test]
async fn resource_page_has_fields_and_methods() {
    let (status, _, html) = get("/docs/courseOffering").await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("<h1>CourseOffering</h1>"));
    assert!(html.contains("<code>api.madgrades.com/CourseOffering</code>"));
    assert!(html.contains("<h3 id=\"ListCourseOfferings\">ListCourseOfferings</h3>"));
    assert!(html.contains(
        r#"<p><code class="grpc">madgrades.v2.CourseService/ListCourseOfferings</code></p>
<p>Lists a course's offerings"#
    ));
    assert!(!html.contains("REST:"));
    // A request field, linking to the resource it names.
    assert!(html.contains(
        r#"<td><code>parent</code></td>
<td><a href="/docs/course"><code>Course name</code></a><br><span class="behavior">REQUIRED</span></td>"#
    ));
    // A `curl` example with Connect and JSON, escaped for HTML.
    assert!(html.contains(
        r#"<pre><code class="language-sh">curl \
  -H &#34;Authorization: Bearer $MADGRADES_API_TOKEN&#34; \
  -H &#34;Content-Type: application/json&#34; \
  -d &#39;{&#34;parent&#34;: &#34;courses/{course}&#34;}&#39; \
  https://api.madgrades.com/madgrades.v2.CourseService/ListCourseOfferings</code></pre>"#
    ));
    // A field, with its behavior and its comment rendered from Markdown.
    assert!(html.contains(
        r#"<td><code>name</code></td>
<td><code>string</code><br><span class="behavior">IDENTIFIER</span></td>
<td><p>The course offering's resource name, such as"#
    ));
    // The method's example, as written in its comment.
    assert!(html.contains(r#"<pre><code class="language-textproto">name: "courses/641b1ff9"#));
    // Messages from other packages are described on the page too.
    assert!(html.contains(r#"<h3 id="google.type.TimeOfDay">google.type.TimeOfDay</h3>"#));
    assert!(html.contains("<code>WEDNESDAY</code>"));
}

#[tokio::test]
async fn resource_page_leaves_out_internal_comments() {
    let (status, _, html) = get("/docs/courseOfferingGrades").await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("The grades given in a course offering."));
    assert!(!html.contains("api-linter"));
}

#[tokio::test]
async fn unknown_resource_is_not_found() {
    let (status, content_type, html) = get("/docs/nothing").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(content_type, "text/html; charset=utf-8");
    assert!(html.contains("<code>nothing</code>"));
}

/// The pages fit a phone through `base.html`'s narrow-screen styles, which
/// stack `reference` tables into rows. The migration guide's rows say which
/// cell is v1 and which v2, since stacked rows have no column headers.
#[tokio::test]
async fn docs_pages_are_laid_out_for_phones() {
    for uri in [
        "/",
        "/docs",
        "/docs/course",
        "/docs/mcp",
        "/docs/migrate-from-v1",
    ] {
        let (status, _, html) = get(uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(
            html.contains(
                r#"<meta name="viewport" content="width=device-width, initial-scale=1">"#
            ),
            "{uri} has no viewport"
        );
        assert_eq!(
            html.matches("<table").count(),
            html.matches(r#"<table class="reference">"#).count(),
            "{uri} has a table without the reference class"
        );
    }
    let (_, _, html) = get("/docs/migrate-from-v1").await;
    let rows: Vec<&str> = html
        .lines()
        .filter(|line| line.starts_with("<tr><td"))
        .collect();
    assert!(rows.len() > 50);
    for row in rows {
        assert!(
            row.contains(r#"data-label="v1"#) && row.contains(r#"data-label="v2"#),
            "{row}"
        );
    }
}

/// On phones the header shows the name and a Menu button, a native
/// `<details>` disclosure that opens the main nav below it, so every page
/// keeps the same links in one nav. The footer keeps its links.
#[tokio::test]
async fn header_has_a_menu_button_for_phones() {
    for uri in [
        "/",
        "/docs",
        "/docs/course",
        "/docs/mcp",
        "/docs/migrate-from-v1",
    ] {
        let (_, _, html) = get(uri).await;
        let header = &html[html.find("<header>").unwrap()..html.find("</header>").unwrap()];
        assert!(header.contains(r#"<a href="/">Madgrades API</a>"#), "{uri}");
        assert!(header.contains(r#"<details class="nav-toggle">"#), "{uri}");
        assert!(
            header.contains(r#"<summary aria-controls="main-nav">"#),
            "{uri}"
        );
        assert!(header.contains("Menu</summary>"), "{uri}");
        assert_eq!(header.matches("<nav").count(), 1, "{uri} has one main nav");
        let nav = &header[header
            .find(r#"<nav id="main-nav" aria-label="Main">"#)
            .unwrap()..];
        for link in [
            r#"<a href="/docs""#,
            r#"<a href="/docs/mcp""#,
            r#"<a href="/docs/migrate-from-v1""#,
        ] {
            assert!(nav.contains(link), "{uri} nav lacks {link}");
        }
        let footer = &html[html.find("<footer>").unwrap()..];
        assert!(footer.contains(r#"<a href="https://madgrades.com">madgrades.com</a>"#));
        assert!(footer.contains(">Source on GitHub</a>"));
    }
    let (_, _, html) = get("/docs/mcp").await;
    assert!(html.contains(r#"<a href="/docs/mcp" aria-current="page">MCP</a>"#));
}
