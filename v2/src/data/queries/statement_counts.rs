//! How many statements each resource's reads run. A page or batch reads each
//! table once for all its items, so its count is the same for one item as for
//! many; a statement per item made a page of 100 offerings take about 500.

use googletest::prelude::*;

use super::{
    ListRequest, course_summaries, courses, grades, instructors, offerings, subjects, terms,
};
use crate::data::{Database, testing::database};

const CS_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
const INTL_BUS_365: &str = "6e9aa1b1-8d83-3978-8f70-d990571a58c0";
const CS_252_1252: &str = "42d22794-76d2-37eb-9092-840b067069dd";

/// How many statements `read` runs on `db`.
async fn statements<T>(db: &Database, read: impl AsyncFnOnce() -> T) -> u64 {
    let before = db.statements();
    read().await;
    db.statements() - before
}

fn page(size: i32) -> ListRequest {
    ListRequest::parse("", size, "", 0, "", "").unwrap()
}

/// The statements a page of 1 and a page of 100 run, which a page that reads
/// each table once has the same of.
async fn one_and_many<T>(db: &Database, read: impl AsyncFn(i32) -> T) -> (u64, u64) {
    (
        statements(db, async || read(1).await).await,
        statements(db, async || read(100).await).await,
    )
}

#[gtest]
#[tokio::test]
async fn lists_run_the_same_statements_for_any_page_size() {
    let db = database().await;
    let lists = [
        (
            "ListCourses",
            one_and_many(&db, async |n| courses::list(&db, &page(n)).await.unwrap()).await,
        ),
        (
            "ListCourseOfferings",
            one_and_many(&db, async |n| {
                offerings::list(&db, Some(INTL_BUS_365), &page(n))
                    .await
                    .unwrap()
            })
            .await,
        ),
        (
            "ListCourseOfferings of every course",
            one_and_many(&db, async |n| {
                offerings::list(&db, None, &page(n)).await.unwrap()
            })
            .await,
        ),
        (
            "ListInstructors",
            one_and_many(&db, async |n| {
                instructors::list(&db, &page(n)).await.unwrap()
            })
            .await,
        ),
        (
            "ListSubjects",
            one_and_many(&db, async |n| subjects::list(&db, &page(n)).await.unwrap()).await,
        ),
        (
            "ListTerms",
            one_and_many(&db, async |n| terms::list(&db, &page(n)).await.unwrap()).await,
        ),
    ];
    for (name, (one, many)) in lists {
        expect_that!(many, eq(one), "{name}");
    }
}

#[gtest]
#[tokio::test]
async fn batch_gets_run_one_statement() {
    let db = database().await;
    let ids: Vec<String> = instructors::list(&db, &page(100))
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|i| i.id)
        .collect();
    expect_that!(ids.len(), eq(100));
    expect_that!(
        statements(&db, async || instructors::batch_get(&db, &ids)
            .await
            .unwrap())
        .await,
        eq(1)
    );
    let course_ids: Vec<String> = courses::list(&db, &page(100))
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|c| c.id)
        .collect();
    expect_that!(course_ids.len(), gt(1));
    expect_that!(
        statements(&db, async || course_summaries::batch_get(
            &db,
            course_ids.iter().map(String::as_str)
        )
        .await
        .unwrap())
        .await,
        eq(1)
    );
    let codes: Vec<String> = subjects::list(&db, &page(100))
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|s| s.code)
        .collect();
    expect_that!(codes.len(), gt(1));
    expect_that!(
        statements(&db, async || subjects::batch_get(&db, &codes)
            .await
            .unwrap())
        .await,
        eq(1)
    );
}

#[gtest]
#[tokio::test]
async fn gets_run_a_fixed_number_of_statements() {
    let db = database().await;
    // Resolving a legacy ID and checking the resource exists are 2 of each.
    let gets = [
        (
            "GetCourse",
            statements(&db, async || courses::get(&db, CS_252).await.unwrap()).await,
            6,
        ),
        (
            "GetCourseOffering",
            statements(&db, async || {
                offerings::get(&db, CS_252, CS_252_1252).await.unwrap()
            })
            .await,
            10,
        ),
        (
            "GetCourseGrades",
            statements(&db, async || grades::course(&db, CS_252).await.unwrap()).await,
            5,
        ),
        (
            "GetCourseOfferingGrades",
            statements(&db, async || {
                grades::offering(&db, CS_252, CS_252_1252).await.unwrap()
            })
            .await,
            7,
        ),
        (
            "GetInstructorGrades",
            statements(&db, async || {
                grades::instructor(&db, "0003467904").await.unwrap()
            })
            .await,
            3,
        ),
    ];
    for (name, count, expected) in gets {
        expect_that!(count, eq(expected), "{name}");
    }
}
