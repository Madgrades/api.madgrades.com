use std::time::Instant;

use googletest::prelude::*;
use sqlx::{SqliteConnection, sqlite::SqliteConnectOptions};

use super::*;
use crate::data::{Database, db::OpenError, testing};

/// The tables [`recompute_totals`] writes.
const TOTALS: [&str; 13] = [
    "mv_course_terms",
    "mv_course",
    "mv_course_instructor_terms",
    "mv_course_instructors",
    "mv_instructor_terms",
    "mv_instructor_courses",
    "mv_instructor",
    "mv_subject_terms",
    "mv_subject",
    "mv_subject_courses",
    "course_grades",
    "subject_grades",
    "instructor_grades",
];

async fn connect(path: &Path) -> SqliteConnection {
    SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(path))
        .await
        .unwrap()
}

/// The rows of `table` in only one of `connection`'s database and the
/// attached `other`.
async fn differences(connection: &mut SqliteConnection, table: &str) -> i64 {
    let sql = format!(
        "SELECT (SELECT count(*) FROM (SELECT * FROM main.{table} EXCEPT \
         SELECT * FROM other.{table})) + (SELECT count(*) FROM (SELECT * FROM other.{table} \
         EXCEPT SELECT * FROM main.{table}))"
    );
    sqlx::query_scalar(AssertSqlSafe(sql))
        .fetch_one(connection)
        .await
        .unwrap()
}

/// Every table of [`TOTALS`] with rows that differ between the databases at
/// `a` and `b`.
async fn tables_that_differ(a: &Path, b: &Path) -> Vec<&'static str> {
    let mut connection = connect(a).await;
    sqlx::query("ATTACH DATABASE ? AS other")
        .bind(b.to_str().unwrap())
        .execute(&mut connection)
        .await
        .unwrap();
    let mut differ = Vec::new();
    for table in TOTALS {
        if differences(&mut connection, table).await > 0 {
            differ.push(table);
        }
    }
    differ
}

#[gtest]
#[tokio::test]
async fn recomputes_the_totals_course_db_computes() {
    let fixture = testing::Fixture::new().await;
    let copy = fixture.path().with_file_name("copy.sqlite");
    std::fs::copy(fixture.path(), &copy).unwrap();
    let mut connection = connect(&copy).await;
    // Change every total with grade reports, so recomputing has to write
    // each one. One without any has no grade rows a redaction could change,
    // so it's left as it is.
    for table in TOTALS {
        let set = if table.starts_with("mv_") && table != "mv_subject_courses" {
            "a_count = a_count + 1, grade_reports = grade_reports + 1"
        } else {
            "graded = graded + 1, grade_reports = grade_reports + 1, gpa = 0"
        };
        sqlx::raw_sql(AssertSqlSafe(format!(
            "UPDATE {table} SET {set} WHERE grade_reports > 0"
        )))
        .execute(&mut connection)
        .await
        .unwrap();
    }
    expect_that!(tables_that_differ(fixture.path(), &copy).await, len(eq(13)));

    recompute_totals(&mut connection).await.unwrap();
    connection.close().await.unwrap();

    expect_that!(tables_that_differ(fixture.path(), &copy).await, is_empty());
}

#[gtest]
#[tokio::test]
async fn redacts_small_reports_and_their_totals() {
    let leaky = testing::Fixture::leaky().await;
    let expected = testing::Fixture::new().await;
    // The release it should be: the section redacted, as the registrar
    // redacts one, and the totals without it.
    let mut connection = connect(expected.path()).await;
    let cleared: Vec<String> = GRADES
        .iter()
        .flat_map(|g| [format!("{g}_count = NULL"), format!("{g}_pct = NULL")])
        .collect();
    sqlx::raw_sql(AssertSqlSafe(format!(
        "UPDATE grades SET num_grades = 3, redacted = 1, ave_gpa = NULL, {} \
         WHERE rowid = ({})",
        cleared.join(", "),
        testing::LEAKY_SECTION
    )))
    .execute(&mut connection)
    .await
    .unwrap();
    recompute_totals(&mut connection).await.unwrap();
    connection.close().await.unwrap();
    expect_that!(
        tables_that_differ(leaky.path(), expected.path()).await,
        not(is_empty())
    );

    let redacted = redact(leaky.path()).await.unwrap();

    expect_that!(redacted, eq(1));
    expect_that!(
        tables_that_differ(leaky.path(), expected.path()).await,
        is_empty()
    );
    let mut connection = connect(leaky.path()).await;
    expect_that!(count_small_reports(&mut connection).await.unwrap(), eq(0));
    let sql =
        "SELECT count(*) FROM (SELECT * FROM grades EXCEPT SELECT * FROM other.grades)".to_owned();
    sqlx::query("ATTACH DATABASE ? AS other")
        .bind(expected.path().to_str().unwrap())
        .execute(&mut connection)
        .await
        .unwrap();
    let different: i64 = sqlx::query_scalar(AssertSqlSafe(sql))
        .fetch_one(&mut connection)
        .await
        .unwrap();
    expect_that!(different, eq(0));
    // Redacted, it's served.
    leaky.database().await;
}

#[gtest]
#[tokio::test]
async fn refuses_to_open_a_release_with_small_reports() {
    let leaky = testing::Fixture::leaky().await;
    let error = Database::open(leaky.path(), "v").await.unwrap_err();
    expect_that!(
        error,
        matches_pattern!(OpenError::Unredacted { count: eq(&1), .. })
    );
    expect_that!(
        error.to_string(),
        contains_substring("1 grade reports of 5 or fewer students that aren't redacted")
    );
}

#[gtest]
#[tokio::test]
async fn leaves_a_release_without_small_reports_as_it_is() {
    let fixture = testing::Fixture::new().await;
    let copy = fixture.path().with_file_name("copy.sqlite");
    std::fs::copy(fixture.path(), &copy).unwrap();
    expect_that!(redact(&copy).await.unwrap(), eq(0));
    expect_that!(tables_that_differ(fixture.path(), &copy).await, is_empty());
}

#[tokio::test]
async fn fails_on_a_file_that_isnt_a_release() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("other.sqlite");
    std::fs::write(&path, "").unwrap();
    let error = redact(&path).await.unwrap_err();
    assert!(
        error.to_string().contains("no such table: grades"),
        "{error}"
    );
}

/// Recomputes the totals of the release at `MADGRADES_BUDGET_DB` in a copy,
/// checking it agrees with course-db's, then redacts it.
#[tokio::test]
#[ignore = "needs a course-db release at MADGRADES_BUDGET_DB"]
async fn redacts_a_real_release() {
    let path = std::env::var("MADGRADES_BUDGET_DB")
        .expect("MADGRADES_BUDGET_DB is the path to a course-db release");
    let dir = tempfile::tempdir_in(Path::new(&path).parent().unwrap()).unwrap();
    let copy = dir.path().join("copy.sqlite");
    std::fs::copy(&path, &copy).unwrap();
    let mut connection = connect(&copy).await;
    let started = Instant::now();
    recompute_totals(&mut connection).await.unwrap();
    println!("recomputed the totals in {:?}", started.elapsed());
    connection.close().await.unwrap();
    assert_eq!(
        tables_that_differ(Path::new(&path), &copy).await,
        Vec::<&str>::new()
    );

    let started = Instant::now();
    let redacted = redact(&copy).await.unwrap();
    println!("redacted {redacted} reports in {:?}", started.elapsed());
    println!(
        "totals that changed: {:?}",
        tables_that_differ(Path::new(&path), &copy).await
    );
    Database::open(&copy, "redacted").await.unwrap();
}
