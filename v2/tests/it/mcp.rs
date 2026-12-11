//! Tests the MCP server over HTTP, as an assistant's client calls it:
//! initializing, listing the tools, calling each, bad input and the rate
//! limit.

use reqwest::{StatusCode, header};
use serde_json::{Value, json};

use madgrades_api::config::SiteLinks;

use crate::api::Server;

/// The protocol version the tests' requests say they speak.
const PROTOCOL_VERSION: &str = "2025-06-18";

/// Posts a JSON-RPC message to `/mcp` and returns the response's status
/// and body.
async fn post(server: &Server, body: &Value) -> (StatusCode, Value) {
    let response = reqwest::Client::new()
        .post(server.url("/mcp"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header("mcp-protocol-version", PROTOCOL_VERSION)
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    let body = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or_else(|_| panic!("not JSON: {text}"))
    };
    (status, body)
}

/// Calls the tool `name` with `arguments` and returns its result.
async fn call(server: &Server, name: &str, arguments: Value) -> Value {
    let (status, body) = post(
        server,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], 7, "{body}");
    body["result"].clone()
}

/// A successful tool result's structured content, checking it has the
/// summary and the JSON as text too.
fn content(result: &Value) -> &Value {
    assert_eq!(result["isError"], false, "{result}");
    let text = result["content"].as_array().unwrap();
    assert_eq!(text.len(), 2, "{result}");
    let json: Value = serde_json::from_str(text[1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(json, result["structuredContent"]);
    &result["structuredContent"]
}

/// A tool error's message.
fn error_text(result: &Value) -> &str {
    assert_eq!(result["isError"], true, "{result}");
    result["content"][0]["text"].as_str().unwrap()
}

#[tokio::test]
async fn initializes_and_lists_its_tools() {
    let server = Server::start().await;
    let (status, body) = post(
        &server,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1.0"},
            },
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let result = &body["result"];
    assert_eq!(result["serverInfo"]["name"], "madgrades");
    assert!(result["capabilities"]["tools"].is_object(), "{result}");
    let instructions = result["instructions"].as_str().unwrap();
    assert!(instructions.contains("isn't affiliated"), "{instructions}");
    assert!(
        instructions.contains("registrar's reports"),
        "{instructions}"
    );
    // Prompts often name a course only by its code, and ask about a
    // schedule, so the instructions say whose codes those are and what
    // people ask.
    for phrase in [
        "even when the question doesn't say UW–Madison",
        "\"COMP SCI 300\"",
        "planned schedule",
        "which class is easier",
        "Always link the madgrades.com page",
    ] {
        assert!(instructions.contains(phrase), "{phrase}: {instructions}");
    }
    let icon = &result["serverInfo"]["icons"][0];
    assert_eq!(icon["src"], "http://localhost:8080/icon.png", "{result}");
    assert_eq!(icon["mimeType"], "image/png");

    let (status, body) = post(
        &server,
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");

    let (status, body) = post(
        &server,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tools = body["result"]["tools"].as_array().unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "compare_courses",
            "get_course",
            "get_course_grades",
            "get_instructor",
            "get_subject",
            "list_subjects",
            "search_courses",
            "search_instructors",
        ]
    );
    for tool in tools {
        let description = tool["description"].as_str().unwrap();
        assert!(description.contains("not an official record"), "{tool}");
        if COURSE_TOOLS.contains(&tool["name"].as_str().unwrap()) {
            assert!(
                description.contains("Course codes in UW-Madison's format")
                    && description.contains("\"COMP SCI 300\""),
                "says what a course code looks like: {tool}"
            );
        }
        assert!(
            !description.contains("parsing can go wrong"),
            "tool description should not repeat full INSTRUCTIONS boilerplate: {tool}"
        );
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{tool}");
        assert_eq!(tool["annotations"]["destructiveHint"], false, "{tool}");
        assert_eq!(tool["annotations"]["idempotentHint"], true, "{tool}");
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
    }
    server.stop().await;
}

#[tokio::test]
async fn searches_courses() {
    let server = Server::start().await;
    let result = call(
        &server,
        "search_courses",
        json!({"query": "programing", "limit": 3}),
    )
    .await;
    let found = content(&result);
    let first = &found["courses"][0];
    assert_eq!(first["codes"], json!(["COMP SCI 300"]), "{found}");
    assert_eq!(first["title"], "Programming II");
    assert_eq!(
        first["url"],
        "https://madgrades.com/courses/07eabcce-fdab-3781-99ca-7dc2dc3544ae"
    );
    assert!(first["last_term"].is_string(), "{first}");
    assert!(first["recent_graded_per_year"].is_number(), "{first}");
    assert!(found["courses"].as_array().unwrap().len() <= 3);
    let summary = result["content"][0]["text"].as_str().unwrap();
    assert!(
        summary.contains("COMP SCI 300 (Programming II)"),
        "{summary}"
    );

    // Filtered search without a text query: introductory COMP SCI courses.
    let filtered = call(
        &server,
        "search_courses",
        json!({"subject": "COMP SCI", "level": "intro", "recent_only": true, "limit": 5}),
    )
    .await;
    let filtered = content(&filtered);
    let courses = filtered["courses"].as_array().unwrap();
    assert!(!courses.is_empty(), "{filtered}");
    for course in courses {
        let codes = course["codes"].as_array().unwrap();
        assert!(
            codes
                .iter()
                .any(|c| c.as_str().unwrap().starts_with("COMP SCI ")),
            "{course}"
        );
        let num: i64 = codes[0]
            .as_str()
            .unwrap()
            .split_whitespace()
            .last()
            .unwrap()
            .parse()
            .unwrap();
        assert!((100..=299).contains(&num), "{course}");
    }
    server.stop().await;
}

#[tokio::test]
async fn lists_subjects() {
    let server = Server::start().await;
    let all = call(&server, "list_subjects", json!({"limit": 10})).await;
    let all = content(&all);
    assert!(all["total"].as_u64().unwrap() >= 2, "{all}");
    assert!(!all["subjects"].as_array().unwrap().is_empty(), "{all}");

    let filtered = call(&server, "list_subjects", json!({"query": "comp"})).await;
    let filtered = content(&filtered);
    let subjects = filtered["subjects"].as_array().unwrap();
    assert!(
        subjects.iter().any(|s| s["abbreviation"] == "COMP SCI"),
        "{filtered}"
    );
    server.stop().await;
}

#[tokio::test]
async fn serves_server_card_and_cors() {
    let server = Server::start().await;
    let client = reqwest::Client::new();

    let preflight = client
        .request(reqwest::Method::OPTIONS, server.url("/mcp"))
        .header(header::ORIGIN, "https://inspector.modelcontextprotocol.io")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .header(
            header::ACCESS_CONTROL_REQUEST_HEADERS,
            "content-type, accept, mcp-protocol-version, mcp-session-id",
        )
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        preflight.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "*"
    );

    let card_resp = client
        .get(server.url("/.well-known/mcp/server-card.json"))
        .header(header::ORIGIN, "https://example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(card_resp.status(), StatusCode::OK);
    assert_eq!(
        card_resp.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "*"
    );
    let card: Value = card_resp.json().await.unwrap();
    assert_eq!(card["serverInfo"]["name"], "madgrades", "{card}");
    assert_eq!(card["transport"]["type"], "streamable-http", "{card}");
    assert_eq!(card["transport"]["endpoint"], "/mcp", "{card}");
    assert_eq!(card["authentication"]["required"], false, "{card}");
    assert_eq!(
        card["privacyPolicyUrl"], "https://madgrades.com/privacy",
        "{card}"
    );
    server.stop().await;
}

#[tokio::test]
async fn gets_a_course_by_its_code() {
    let server = Server::start().await;
    for course in [
        "COMP SCI 300",
        "comp sci 300",
        "CS 300",
        "compsci300",
        "Programming II",
    ] {
        let result = call(&server, "get_course", json!({"course": course})).await;
        let course_json = content(&result);
        assert_eq!(course_json["title"], "Programming II", "{course}");
        assert_eq!(course_json["grades"]["graded"], 1555, "{course_json}");
        assert_eq!(course_json["grades"]["gpa"], 3.19, "{course_json}");
        assert_ne!(course_json["terms"], json!([]));
        let instructors = course_json["top_instructors"].as_array().unwrap();
        assert!(!instructors.is_empty(), "{course_json}");
        let graded: Vec<i64> = instructors
            .iter()
            .map(|i| i["graded"].as_i64().unwrap())
            .collect();
        assert!(graded.windows(2).all(|w| w[0] >= w[1]), "{graded:?}");
    }
    server.stop().await;
}

#[tokio::test]
async fn gets_a_courses_grades_by_term_and_instructor() {
    let server = Server::start().await;
    let whole = call(&server, "get_course", json!({"course": "COMP SCI 300"})).await;
    let whole = content(&whole).clone();
    let term = whole["terms"][0]["term"].as_str().unwrap();
    let instructor = &whole["top_instructors"][0];
    let last_name = instructor["name"]
        .as_str()
        .unwrap()
        .split_whitespace()
        .last()
        .unwrap()
        .to_lowercase();

    let by_term = call(
        &server,
        "get_course_grades",
        json!({"course": "COMP SCI 300", "term": term}),
    )
    .await;
    let by_term = content(&by_term);
    assert_eq!(by_term["shown"]["term"], term, "{by_term}");
    assert!(by_term["grades"]["graded"].as_i64().unwrap() > 0);
    assert_ne!(by_term["instructors_in_term"], json!([]));

    let by_instructor = call(
        &server,
        "get_course_grades",
        json!({"course": "COMP SCI 300", "instructor": last_name}),
    )
    .await;
    let by_instructor = content(&by_instructor);
    assert_eq!(by_instructor["shown"]["instructor"], instructor["name"]);
    assert_eq!(by_instructor["grades"]["graded"], instructor["graded"]);
    assert_ne!(by_instructor["by_term"], json!([]));
    assert!(
        by_instructor["url"]
            .as_str()
            .unwrap()
            .contains("?instructorId="),
        "{by_instructor}"
    );

    let unknown = call(
        &server,
        "get_course_grades",
        json!({"course": "COMP SCI 300", "term": "Fall 1066"}),
    )
    .await;
    assert!(error_text(&unknown).contains("no grades for \"Fall 1066\""));
    server.stop().await;
}

#[tokio::test]
async fn searches_and_gets_instructors() {
    let server = Server::start().await;
    let found = call(&server, "search_instructors", json!({"query": "skrentny"})).await;
    let found = content(&found);
    let first = &found["instructors"][0];
    assert_eq!(first["name"], "JIM SKRENTNY", "{found}");
    assert_eq!(first["id"], "instructors/0000636841");

    for instructor in ["skrentny", "636841", "instructors/0000636841"] {
        let result = call(&server, "get_instructor", json!({"instructor": instructor})).await;
        let detail = content(&result);
        assert_eq!(detail["name"], "JIM SKRENTNY", "{instructor}");
        assert_eq!(
            detail["url"],
            "https://madgrades.com/instructors/0000636841"
        );
        let courses = detail["courses"].as_array().unwrap();
        assert!(!courses.is_empty(), "{detail}");
        assert!(
            courses[0]["url"]
                .as_str()
                .unwrap()
                .ends_with("?instructorId=0000636841"),
            "{detail}"
        );
    }
    server.stop().await;
}

#[tokio::test]
async fn gets_a_subject() {
    let server = Server::start().await;
    for subject in ["COMP SCI", "Computer Sciences", "266", "compsci"] {
        let result = call(
            &server,
            "get_subject",
            json!({"subject": subject, "limit": 2}),
        )
        .await;
        let detail = content(&result);
        assert_eq!(detail["abbreviation"], "COMP SCI", "{subject}");
        assert_eq!(detail["url"], "https://madgrades.com/subjects/266");
        assert_eq!(detail["courses"].as_array().unwrap().len(), 2, "{detail}");
    }
    let by_gpa = call(
        &server,
        "get_subject",
        json!({"subject": "COMP SCI", "sort": "highest_gpa"}),
    )
    .await;
    let gpas: Vec<f64> = content(&by_gpa)["courses"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["gpa"].as_f64().unwrap())
        .collect();
    assert!(gpas.windows(2).all(|w| w[0] >= w[1]), "{gpas:?}");
    server.stop().await;
}

/// The tools that take or find a course by its code.
const COURSE_TOOLS: [&str; 4] = [
    "compare_courses",
    "get_course",
    "get_course_grades",
    "search_courses",
];

/// Every tool's text, which some clients show the model alone, links each
/// thing it names to its madgrades.com page and ends with the source line.
#[tokio::test]
async fn every_answers_text_links_madgrades_and_cites_its_source() {
    let server = Server::start().await;
    for (name, arguments) in [
        ("search_courses", json!({"query": "COMP SCI 300"})),
        ("get_course", json!({"course": "COMP SCI 300"})),
        ("get_course_grades", json!({"course": "COMP SCI 300"})),
        ("search_instructors", json!({"query": "skrentny"})),
        ("get_instructor", json!({"instructor": "skrentny"})),
        ("list_subjects", json!({"query": "math"})),
        ("get_subject", json!({"subject": "MATH"})),
        (
            "compare_courses",
            json!({"courses": ["COMP SCI 300", "MATH 221", "MATH 222"]}),
        ),
    ] {
        let result = call(&server, name, arguments).await;
        let answer = content(&result);
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("https://madgrades.com/"), "{name}: {text}");
        assert!(
            text.ends_with(
                "Source: Madgrades (https://madgrades.com), from UW–Madison's public grade \
                 distribution reports; not an official record."
            ),
            "{name}: {text}"
        );
        // Each course a list or comparison names has its own link.
        if ["search_courses", "get_subject", "compare_courses"].contains(&name) {
            for course in answer["courses"].as_array().unwrap() {
                let url = course["url"].as_str().unwrap();
                assert!(text.contains(url), "{name} lacks {url}: {text}");
            }
        }
    }
    server.stop().await;
}

#[tokio::test]
async fn compares_courses() {
    let server = Server::start().await;
    let result = call(
        &server,
        "compare_courses",
        json!({"courses": ["MATH 221", "MATH 222"]}),
    )
    .await;
    let comparison = content(&result);
    let courses = comparison["courses"].as_array().unwrap();
    assert_eq!(courses[0]["codes"], json!(["MATH 221"]), "{comparison}");
    assert_eq!(courses[1]["codes"], json!(["MATH 222"]));
    assert!(courses[0]["last_term"].is_string(), "{comparison}");
    assert!(
        courses[0]["recent_graded_per_year"].is_number(),
        "{comparison}"
    );
    assert_eq!(
        comparison["compare_url"],
        "https://madgrades.com/courses/2c825f2f-8ffd-32eb-b4a5-5ae0b15642db?compareWith=ddd2b9ef-a078-3410-a9fc-57703c32e571"
    );

    let one = call(&server, "compare_courses", json!({"courses": ["MATH 221"]})).await;
    assert!(error_text(&one).contains("takes 2 to 5 courses"));
    server.stop().await;
}

#[tokio::test]
async fn links_to_v1_pages_when_configured() {
    let server = Server::start_with(|config| config.site_links = SiteLinks::V1).await;
    // A course with a legacy ID is linked by it, with v1's instructor ID.
    let course = call(&server, "get_course", json!({"course": "MATH 221"})).await;
    let course = content(&course);
    assert_eq!(
        course["url"],
        "https://madgrades.com/courses/ba5e501e-ce8d-30f5-afc5-974a94abb3b4"
    );
    let instructor_url = course["top_instructors"][0]["url"].as_str().unwrap();
    assert!(
        instructor_url.starts_with(
            "https://madgrades.com/courses/ba5e501e-ce8d-30f5-afc5-974a94abb3b4?instructorId="
        ),
        "{instructor_url}"
    );
    assert!(
        !instructor_url.contains("instructorId=0"),
        "{instructor_url}"
    );
    // One without keeps its ID, which v1 has too.
    let found = call(&server, "search_courses", json!({"query": "COMP SCI 300"})).await;
    assert_eq!(
        content(&found)["courses"][0]["url"],
        "https://madgrades.com/courses/07eabcce-fdab-3781-99ca-7dc2dc3544ae"
    );
    let comparison = call(
        &server,
        "compare_courses",
        json!({"courses": ["MATH 221", "MATH 222"]}),
    )
    .await;
    assert_eq!(
        content(&comparison)["compare_url"],
        "https://madgrades.com/courses/ba5e501e-ce8d-30f5-afc5-974a94abb3b4?compareWith=6a44f01b-2a3a-31c2-913d-2aa593d3a352"
    );
    // v1 has no instructor or subject pages, so they link to its search.
    let instructor = call(&server, "get_instructor", json!({"instructor": "skrentny"})).await;
    let instructor = content(&instructor);
    assert_eq!(
        instructor["url"],
        "https://madgrades.com/search?instructors%5B%5D=636841"
    );
    assert!(
        instructor["courses"][0]["url"]
            .as_str()
            .unwrap()
            .ends_with("?instructorId=636841"),
        "{instructor}"
    );
    let subject = call(&server, "get_subject", json!({"subject": "COMP SCI"})).await;
    assert_eq!(
        content(&subject)["url"],
        "https://madgrades.com/search?subjects%5B%5D=266"
    );
    server.stop().await;
}

/// The tools' names, which descriptions and results never mention: each
/// tool's text states facts about itself, not what to call next.
const TOOLS: [&str; 8] = [
    "compare_courses",
    "get_course",
    "get_course_grades",
    "get_instructor",
    "get_subject",
    "list_subjects",
    "search_courses",
    "search_instructors",
];

fn assert_names_no_tool(text: &str) {
    for tool in TOOLS {
        assert!(!text.contains(tool), "names {tool}: {text}");
    }
}

#[tokio::test]
async fn descriptions_and_errors_name_no_tool() {
    let server = Server::start().await;
    let (_, body) = post(
        &server,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    for tool in body["result"]["tools"].as_array().unwrap() {
        let description = tool["description"].as_str().unwrap();
        assert_names_no_tool(description);
        assert!(!description.contains("point people"), "{description}");
        assert_names_no_tool(&tool["inputSchema"].to_string());
    }
    // Every error a tool answers with, from bad or unknown input.
    for (name, arguments) in [
        ("get_course", json!({"course": " "})),
        ("get_course", json!({"course": "ZZZZ 999"})),
        ("get_course", json!({"course": "qqqqxxxxzzzz"})),
        (
            "get_course",
            json!({"course": "courses/00000000-0000-0000-0000-000000000000"}),
        ),
        ("get_instructor", json!({"instructor": "9999999999"})),
        ("get_instructor", json!({"instructor": "qqqqxxxxzzzz"})),
        ("get_subject", json!({"subject": "qqqqxxxxzzzz"})),
        ("search_courses", json!({})),
        ("search_courses", json!({"level": "bogus"})),
        ("compare_courses", json!({"courses": ["MATH 221"]})),
        (
            "get_course_grades",
            json!({"course": "COMP SCI 300", "term": "Fall 1066"}),
        ),
        (
            "get_course_grades",
            json!({"course": "COMP SCI 300", "instructor": "qqqqxxxxzzzz"}),
        ),
    ] {
        let result = call(&server, name, arguments.clone()).await;
        assert_names_no_tool(error_text(&result));
    }
    server.stop().await;
}

#[tokio::test]
async fn answers_bad_input_with_errors() {
    let server = Server::start().await;
    // What the assistant asked for not existing is the tool's answer.
    let empty = call(&server, "get_course", json!({"course": " "})).await;
    assert!(error_text(&empty).contains("The course is empty"));
    let missing = call(&server, "get_course", json!({"course": "ZZZZ 999"})).await;
    assert!(error_text(&missing).contains("No course matches"));
    // A number some other subject has isn't that subject's course.
    let elsewhere = call(&server, "get_course", json!({"course": "HISTORY 300"})).await;
    let text = error_text(&elsewhere);
    assert!(text.contains("No course matches \"HISTORY 300\""), "{text}");
    let no_id = call(
        &server,
        "get_course",
        json!({"course": "00000000-0000-0000-0000-000000000000"}),
    )
    .await;
    assert!(error_text(&no_id).contains("There's no course"));
    let no_instructor = call(
        &server,
        "get_instructor",
        json!({"instructor": "9999999999"}),
    )
    .await;
    assert!(error_text(&no_instructor).contains("There's no instructor"));
    let long = call(
        &server,
        "search_courses",
        json!({"query": "a b c d e f g h i j k l"}),
    )
    .await;
    assert_eq!(long["isError"], true, "{long}");

    // Arguments that don't fit the schema are the tool's error too, so the
    // assistant can correct them.
    for (name, arguments) in [
        ("get_course", json!({})),
        ("search_courses", json!({"query": 5})),
        ("get_subject", json!({"subject": "MATH", "sort": "best"})),
    ] {
        let result = call(&server, name, arguments).await;
        assert!(
            error_text(&result).contains("parameters"),
            "{name}: {result}"
        );
    }

    // A tool that doesn't exist is a JSON-RPC error.
    let (status, body) = post(
        &server,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "drop_tables", "arguments": {}},
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], 3);
    assert_eq!(body["error"]["code"], -32602, "{body}");

    let (status, _) = post(&server, &json!("not a request")).await;
    assert!(status.is_client_error(), "{status}");
    server.stop().await;
}

#[tokio::test]
async fn limits_each_address_with_its_own_bucket() {
    let server = Server::start().await;
    let list = json!({"jsonrpc": "2.0", "id": 9, "method": "tools/list"});
    // The bucket holds 120 calls and refills at one a second. A slow runner
    // (coverage builds take seconds for these calls) earns a call back per
    // second, so the limit is checked against the time the calls took.
    let start = std::time::Instant::now();
    let mut allowed = 0_u64;
    let mut limited = None;
    for _ in 0..1000 {
        let (status, body) = post(&server, &list).await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            limited = Some(body);
            break;
        }
        assert_eq!(status, StatusCode::OK, "{body}");
        allowed += 1;
    }
    let refilled = start.elapsed().as_secs() + 1;
    let body = limited.expect("calls past the bucket are over the limit");
    assert!(
        (120..=120 + refilled).contains(&allowed),
        "{allowed} calls allowed in {refilled} s; the bucket holds 120 and refills one a second"
    );
    assert_eq!(body["jsonrpc"], "2.0");
    assert_eq!(body["id"], 9);
    assert_eq!(body["error"]["code"], -32000);
    assert!(
        body["error"]["data"]["retry_after_seconds"]
            .as_u64()
            .unwrap()
            >= 1
    );

    // The API's anonymous bucket is separate.
    let version = reqwest::Client::new()
        .post(server.url("/madgrades.v2.VersionService/GetVersion"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(r#"{"name": "version"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(version.status(), StatusCode::OK);
    server.stop().await;
}
