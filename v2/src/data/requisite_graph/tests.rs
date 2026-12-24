//! The requisite graph over made-up links, and the fixture's.

use googletest::prelude::*;

use super::*;
use crate::data::testing::database;

fn course(id: &str, term: i64, names_course: bool, subjects: &[&str]) -> CourseFacts {
    CourseFacts {
        course_id: id.to_owned(),
        newest_term: Some(term),
        names_course,
        graduate_only: false,
        number: None,
        subjects: subjects.iter().map(|&s| s.to_owned()).collect(),
    }
}

fn edge(course: &str, required: &str, kind: LinkKind) -> (String, String, LinkKind) {
    (course.to_owned(), required.to_owned(), kind)
}

/// intro -> mid -> (adv, old), and cross -> adv from another subject;
/// `old` was last offered too long ago to count.
fn graph() -> RequisiteGraph {
    RequisiteGraph::build(
        &[
            edge("mid", "intro", LinkKind::OneOf),
            edge("mid", "intro", LinkKind::Required),
            edge("adv", "mid", LinkKind::Required),
            edge("old", "mid", LinkKind::OneOf),
            edge("adv", "cross", LinkKind::Concurrent),
            edge("adv", "gone", LinkKind::OneOf),
        ],
        vec![
            course("intro", 1272, false, &["1"]),
            course("mid", 1264, true, &["1"]),
            course("adv", 1222, true, &["1", "2"]),
            course("old", 1214, true, &["1"]),
            course("cross", 1272, false, &["2"]),
        ],
        Some(1272),
    )
}

#[gtest]
fn gives_each_option_of_a_one_of_full_credit() {
    // `next` needs one of `a` or `b`: each counts it as later, as madgrades.com
    // explains under "Show how this is counted" (docs/DECISIONS.md).
    let graph = RequisiteGraph::build(
        &[
            edge("next", "a", LinkKind::OneOf),
            edge("next", "b", LinkKind::OneOf),
        ],
        vec![
            course("a", 1272, false, &["1"]),
            course("b", 1272, false, &["1"]),
            course("next", 1272, true, &["1"]),
        ],
        Some(1272),
    );
    let later: Vec<usize> = graph
        .where_to_start("1")
        .starting
        .iter()
        .map(|s| s.reach.later)
        .collect();
    expect_that!(later, elements_are![eq(&1), eq(&1)]);
}

#[gtest]
fn orders_ties_by_course_number() {
    let numbered = |id: &str, number: &str| CourseFacts {
        number: Some(number.to_owned()),
        ..course(id, 1272, false, &["1"])
    };
    let graph = RequisiteGraph::build(
        &[
            edge("next", "z", LinkKind::Required),
            edge("next", "a", LinkKind::Required),
            edge("next", "m", LinkKind::Required),
        ],
        vec![
            numbered("z", "101"),
            numbered("a", "320"),
            numbered("m", "99"),
            course("next", 1272, true, &["1"]),
        ],
        Some(1272),
    );
    let order: Vec<String> = graph
        .where_to_start("1")
        .starting
        .into_iter()
        .map(|s| s.course_id)
        .collect();
    expect_that!(order, elements_are![eq("m"), eq("z"), eq("a")]);
}

#[gtest]
fn counts_recent_courses_reached_and_their_subjects() {
    let graph = graph();
    let start = graph.where_to_start("1");
    expect_that!(
        start.starting,
        elements_are![eq(&StartingCourse {
            course_id: "intro".to_owned(),
            reach: Reach {
                later: 2,
                subjects: 2,
                direct: 1
            },
        })]
    );
    expect_that!(
        start.next_steps,
        elements_are![eq(&StartingCourse {
            course_id: "mid".to_owned(),
            reach: Reach {
                later: 1,
                subjects: 2,
                direct: 1
            },
        })]
    );
    expect_that!(
        graph.where_to_start("2").starting,
        elements_are![field!(StartingCourse.course_id, eq("cross"))]
    );
    expect_that!(graph.where_to_start("3"), eq(&WhereToStart::default()));
}

#[gtest]
fn leaves_out_courses_only_graduate_students_can_take() {
    let graph = RequisiteGraph::build(
        &[
            edge("next", "grad", LinkKind::OneOf),
            edge("next", "intro", LinkKind::OneOf),
        ],
        vec![
            CourseFacts {
                graduate_only: true,
                ..course("grad", 1272, false, &["1"])
            },
            course("intro", 1272, false, &["1"]),
            course("next", 1272, true, &["1"]),
        ],
        Some(1272),
    );
    expect_that!(
        graph.where_to_start("1").starting,
        elements_are![field!(StartingCourse.course_id, eq("intro"))]
    );
}

#[gtest]
fn graduate_standing_must_be_needed_every_way() {
    let standing = |level: &str| serde_json::json!({"type": "standing", "levels": [level]});
    let course = serde_json::json!({"type": "course", "code": "COMP SCI 300"});
    expect_that!(
        needs_graduate_standing(&standing("graduate/professional")),
        eq(true)
    );
    expect_that!(needs_graduate_standing(&standing("senior")), eq(false));
    expect_that!(
        needs_graduate_standing(
            &serde_json::json!({"type": "or", "args": [course, standing("graduate/professional")]})
        ),
        eq(false)
    );
    expect_that!(
        needs_graduate_standing(
            &serde_json::json!({"type": "and", "args": [course, standing("graduate/professional")]})
        ),
        eq(true)
    );
    expect_that!(
        needs_graduate_standing(
            &serde_json::json!({"type": "or", "args": [standing("graduate"), standing("professional")]})
        ),
        eq(true)
    );
}

#[gtest]
fn keeps_the_strongest_kind_of_each_link() {
    let graph = graph();
    expect_that!(
        graph.later("intro"),
        elements_are![eq(&LaterCourse {
            course_id: "mid".to_owned(),
            kind: LinkKind::Required
        })]
    );
    expect_that!(
        graph.later("mid"),
        elements_are![
            field!(LaterCourse.course_id, eq("adv")),
            field!(LaterCourse.course_id, eq("old"))
        ]
    );
}

#[gtest]
fn a_page_needs_a_link_either_way() {
    let graph = graph();
    expect_that!(graph.has_page("intro"), eq(true));
    expect_that!(graph.has_page("adv"), eq(true));
    expect_that!(graph.has_page("gone"), eq(false));
    expect_that!(graph.later("gone"), is_empty());
}

#[gtest]
fn survives_a_cycle() {
    let graph = RequisiteGraph::build(
        &[
            edge("a", "b", LinkKind::OneOf),
            edge("b", "a", LinkKind::OneOf),
        ],
        vec![
            course("a", 1272, false, &["1"]),
            course("b", 1272, true, &["1"]),
        ],
        Some(1272),
    );
    let later: Vec<usize> = graph
        .where_to_start("1")
        .starting
        .iter()
        .map(|s| s.reach.later)
        .collect();
    expect_that!(later, elements_are![eq(&1)]);
}

const COMP_SCI_252: &str = "cac576c6-784e-3f56-8a53-6000c77c9a70";
const MATH_221: &str = "2c825f2f-8ffd-32eb-b4a5-5ae0b15642db";

#[gtest]
#[tokio::test]
async fn loads_the_fixture_s_links() {
    let db = database().await;
    let graph = RequisiteGraph::load(&db).await.unwrap();
    let comp_sci = graph.where_to_start("266");
    expect_that!(
        comp_sci.starting,
        elements_are![eq(&StartingCourse {
            course_id: COMP_SCI_252.to_owned(),
            reach: Reach {
                later: 3,
                subjects: 1,
                direct: 1
            },
        })]
    );
    let math = graph.where_to_start("600");
    expect_that!(math.starting, is_empty());
    expect_that!(
        math.next_steps.first(),
        some(eq(&StartingCourse {
            course_id: MATH_221.to_owned(),
            reach: Reach {
                later: 3,
                subjects: 2,
                direct: 1
            },
        }))
    );
    expect_that!(
        graph.has_page("cb3d7c76-77ff-3904-81cb-3c4a4e2aa8d4"),
        eq(false)
    );
}
