//! Integration tests for source provenance on `ShowCoursePage` and MCP
//! `get_course_grades`, covering databases both with and without provenance
//! columns on `mv_course_terms`.

use std::{net::SocketAddr, time::Duration};

use madgrades_api::{
    AppState, Config,
    accounts::site_key::{self, Origin},
    config::{ReleasePin, Updates},
    proto::madgrades::v2::{
        CoursePageSelection, ShowCoursePageRequest,
        course_page_service_client::CoursePageServiceClient,
    },
};
use reqwest::{StatusCode, header};
use serde_json::{Value, json};
use sqlx::{
    AssertSqlSafe, Connection as _,
    sqlite::{SqliteConnectOptions, SqliteConnection},
};
use tempfile::TempDir;
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};
use tonic::{Request, metadata::MetadataValue, transport::Channel};

const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
const SITE: &str = "https://madgrades.com";
const PROTOCOL_VERSION: &str = "2025-06-18";

struct ProvenanceServer {
    addr: SocketAddr,
    state: AppState,
    site_key: String,
    _data_dir: TempDir,
    shutdown: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<std::io::Result<()>>>,
}

impl ProvenanceServer {
    async fn start(extra_sql: Option<&str>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let data_dir = TempDir::new().unwrap();
        let tag = crate::support::write_release(data_dir.path()).await;
        if let Some(sql) = extra_sql {
            let db_path = data_dir
                .path()
                .join("course-db")
                .join(format!("{tag}.sqlite"));
            let mut connection =
                SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&db_path))
                    .await
                    .unwrap();
            sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
                .execute(&mut connection)
                .await
                .unwrap();
            connection.close().await.unwrap();
        }
        let config = Config {
            addr,
            updates: Updates {
                data_dir: data_dir.path().to_owned(),
                interval: None,
                github_token: None,
                pin: ReleasePin::Latest,
            },
            api_db: ":memory:".into(),
            ..Config::default()
        };
        let state = AppState::new(&config).await.unwrap();
        let site_key = site_key::create(state.accounts().db(), &Origin::parse(SITE).unwrap())
            .await
            .unwrap()
            .as_str()
            .to_owned();
        let (shutdown, shutdown_received) = oneshot::channel::<()>();
        let task = tokio::spawn(madgrades_api::serve(listener, state.clone(), async {
            let _ = shutdown_received.await;
        }));
        tokio::time::timeout(Duration::from_secs(10), async {
            while state.course_db().current().is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        Self {
            addr,
            state,
            site_key,
            _data_dir: data_dir,
            shutdown: Some(shutdown),
            task: Some(task),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    async fn channel(&self) -> Channel {
        Channel::from_shared(self.url(""))
            .unwrap()
            .connect()
            .await
            .unwrap()
    }

    fn site_request<T>(&self, message: T) -> Request<T> {
        let mut request = Request::new(message);
        let auth = MetadataValue::try_from(format!("Bearer {}", self.site_key)).unwrap();
        request.metadata_mut().insert("authorization", auth);
        request
            .metadata_mut()
            .insert("origin", MetadataValue::from_static(SITE));
        request
    }

    async fn call_mcp(&self, name: &str, arguments: Value) -> Value {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        });
        let response = reqwest::Client::new()
            .post(self.url("/mcp"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header("mcp-protocol-version", PROTOCOL_VERSION)
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let payload: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        let result = &payload["result"];
        assert_eq!(result["isError"], false, "{result}");
        result["structuredContent"].clone()
    }

    async fn stop(mut self) {
        self.shutdown.take().unwrap().send(()).unwrap();
        self.task.take().unwrap().await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn falls_back_cleanly_without_provenance_columns() {
    let server = ProvenanceServer::start(None).await;
    let db = server.state.course_db().current().unwrap();
    assert!(!db.has_term_sources());

    let mut client = CoursePageServiceClient::new(server.channel().await);
    let response = client
        .show_course_page(server.site_request(ShowCoursePageRequest {
            name: format!("courses/{CS_252}"),
            selection: Some(CoursePageSelection::default()),
            ..ShowCoursePageRequest::default()
        }))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(response.course.unwrap().term_sources, Vec::new());

    let grades = server
        .call_mcp("get_course_grades", json!({"course": "COMP SCI 252"}))
        .await;
    assert!(grades.get("sources").is_none(), "{grades}");

    server.stop().await;
}

#[tokio::test]
async fn serves_provenance_urls_on_course_page_and_mcp() {
    let sql = format!(
        "ALTER TABLE mv_course_terms ADD COLUMN pdf_page_start INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN pdf_page_end INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN clean_csv_line_start INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN clean_csv_line_end INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN raw_csv_line_start INTEGER;
         ALTER TABLE mv_course_terms ADD COLUMN raw_csv_line_end INTEGER;
         UPDATE mv_course_terms
            SET pdf_page_start = 44, pdf_page_end = 44,
                clean_csv_line_start = 15, clean_csv_line_end = 15,
                raw_csv_line_start = 31, raw_csv_line_end = 31
          WHERE course_id = '{CS_252}' AND term_code = 1244;
         UPDATE mv_course_terms
            SET pdf_page_start = 110, pdf_page_end = 111,
                clean_csv_line_start = 100, clean_csv_line_end = 105,
                raw_csv_line_start = 210, raw_csv_line_end = 216
          WHERE course_id = '{CS_252}' AND term_code = 1252;"
    );
    let server = ProvenanceServer::start(Some(&sql)).await;
    let db = server.state.course_db().current().unwrap();
    assert!(db.has_term_sources());

    // 1. gRPC ShowCoursePage
    let mut client = CoursePageServiceClient::new(server.channel().await);
    let response = client
        .show_course_page(server.site_request(ShowCoursePageRequest {
            name: format!("courses/{CS_252}"),
            selection: Some(CoursePageSelection::default()),
            ..ShowCoursePageRequest::default()
        }))
        .await
        .unwrap()
        .into_inner();
    let sources = response.course.unwrap().term_sources;
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[0].term_code, 1244);
    assert_eq!(
        sources[0].pdf_url,
        "https://raw.githubusercontent.com/Madgrades/madgrades-pdf-archive/main/grades/1244-grades.pdf#page=44"
    );
    assert_eq!(
        sources[0].clean_csv_url,
        "https://github.com/Madgrades/madgrades-course-data/blob/main/clean/grades/1244.csv?plain=1#L15"
    );
    assert_eq!(
        sources[0].raw_csv_url,
        "https://github.com/Madgrades/madgrades-course-data/blob/main/raw/1244-PDGR.csv?plain=1#L31"
    );
    assert_eq!(sources[1].term_code, 1252);
    assert_eq!(
        sources[1].pdf_url,
        "https://raw.githubusercontent.com/Madgrades/madgrades-pdf-archive/main/grades/1252-grades.pdf#page=110"
    );
    assert_eq!(
        sources[1].clean_csv_url,
        "https://github.com/Madgrades/madgrades-course-data/blob/main/clean/grades/1252.csv?plain=1#L100-L105"
    );
    assert_eq!(
        sources[1].raw_csv_url,
        "https://github.com/Madgrades/madgrades-course-data/blob/main/raw/1252-PDGR.csv?plain=1#L210-L216"
    );

    // 2. MCP get_course_grades for a specific term
    let term_grades = server
        .call_mcp(
            "get_course_grades",
            json!({"course": "COMP SCI 252", "term": "Fall 2024"}),
        )
        .await;
    let term_sources = term_grades["sources"].as_array().unwrap();
    assert_eq!(term_sources.len(), 1, "{term_grades}");
    assert_eq!(term_sources[0]["term_code"], 1252);
    assert_eq!(term_sources[0]["pdf_page_start"], 110);
    assert_eq!(term_sources[0]["pdf_page_end"], 111);
    assert_eq!(
        term_sources[0]["pdf_url"],
        "https://raw.githubusercontent.com/Madgrades/madgrades-pdf-archive/main/grades/1252-grades.pdf#page=110"
    );
    assert_eq!(
        term_sources[0]["clean_csv_url"],
        "https://github.com/Madgrades/madgrades-course-data/blob/main/clean/grades/1252.csv?plain=1#L100-L105"
    );
    assert_eq!(
        term_sources[0]["raw_csv_url"],
        "https://github.com/Madgrades/madgrades-course-data/blob/main/raw/1252-PDGR.csv?plain=1#L210-L216"
    );

    // 3. MCP get_course_grades without a term (newest first)
    let all_grades = server
        .call_mcp("get_course_grades", json!({"course": "COMP SCI 252"}))
        .await;
    let recent_sources = all_grades["sources"].as_array().unwrap();
    assert_eq!(recent_sources.len(), 2, "{all_grades}");
    assert_eq!(recent_sources[0]["term_code"], 1252);
    assert_eq!(recent_sources[1]["term_code"], 1244);

    server.stop().await;
}
