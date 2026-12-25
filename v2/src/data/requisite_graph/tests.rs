//! The requisite graph over made-up links, and the fixture's.

use googletest::prelude::*;
use serde_json::json;

use super::*;
use crate::data::testing::{database, database_with_sql};

/// A course with a requisites tree that names a course or nothing.
fn course(id: &str, term: i64, names_course: bool, subjects: &[&str]) -> CourseFacts {
    let tree = if names_course {
        json!({"type": "course", "code": "OTHER 1"})
    } else {
        json!({"type": "none"})
    };
    CourseFacts {
        course_id: id.to_owned(),
        linked: true,
        newest_term: Some(term),
        requisites: Some(Facts {
            coverage: Coverage::Full,
            tree: Some(tree),
        }),
        number: None,
        title: String::new(),
        graded: 0,
        designations: Vec::new(),
        listings: subjects
            .iter()
            .map(|&s| (s.to_owned(), format!("SUBJECT {s}")))
            .collect(),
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
                requisites: Some(Facts {
                    coverage: Coverage::Full,
                    tree: Some(json!({"type": "standing", "levels": ["graduate/professional"]})),
                }),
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
            kind: LinkKind::Required,
            old_term: None,
        })]
    );
    expect_that!(
        graph.later("mid"),
        elements_are![
            eq(&LaterCourse {
                course_id: "adv".to_owned(),
                kind: LinkKind::Required,
                old_term: None,
            }),
            eq(&LaterCourse {
                course_id: "old".to_owned(),
                kind: LinkKind::OneOf,
                old_term: Some(1214),
            })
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

/// `start`'s first courses and those after another, in order.
fn firsts(graph: &RequisiteGraph, subject: &str) -> (Vec<String>, Vec<String>) {
    let start = graph.where_to_start(subject);
    let ids = |courses: Vec<StartingCourse>| courses.into_iter().map(|c| c.course_id).collect();
    (ids(start.first), ids(start.gated))
}

/// A graph where each of `courses` leads to 3 courses, one of them of
/// subject 1. `links` are other links among `courses`.
fn leading(courses: &[CourseFacts], links: &[(&str, &str)]) -> RequisiteGraph {
    let mut edges: Vec<_> = links
        .iter()
        .map(|(course, required)| edge(course, required, LinkKind::OneOf))
        .collect();
    let mut all = courses.to_vec();
    for later in ["x", "y", "z"] {
        let subject = if later == "z" { "1" } else { "9" };
        all.push(course(later, 1272, true, &[subject]));
        edges.extend(
            courses
                .iter()
                .map(|c| edge(later, &c.course_id, LinkKind::OneOf)),
        );
    }
    RequisiteGraph::build(&edges, all, Some(1272))
}

/// An open course of subject 1, `M S & E`, with a number.
fn numbered(number: &str) -> CourseFacts {
    CourseFacts {
        number: Some(number.to_owned()),
        listings: vec![("1".to_owned(), "M S & E".to_owned())],
        ..course(number, 1272, false, &[])
    }
}

fn with_tree(course: CourseFacts, coverage: Coverage, tree: serde_json::Value) -> CourseFacts {
    CourseFacts {
        requisites: Some(Facts {
            coverage,
            tree: Some(tree),
        }),
        ..course
    }
}

fn needs(number: &str, code: &str) -> CourseFacts {
    with_tree(
        numbered(number),
        Coverage::Full,
        json!({"type": "course", "code": code}),
    )
}

#[gtest]
fn lists_every_first_course_by_number() {
    let graph = leading(&["210", "99", "300", "100", "200"].map(numbered), &[]);
    expect_that!(
        firsts(&graph, "1").0,
        elements_are![eq("99"), eq("100"), eq("200"), eq("210"), eq("300")]
    );
}

#[gtest]
fn a_first_course_is_undergraduate_offered_lately_and_leads_to_enough() {
    let old = |number: &str, term| CourseFacts {
        newest_term: term,
        ..numbered(number)
    };
    let graph = leading(
        &[
            numbered("699"),
            numbered("700"),
            old("101", Some(1244)),
            old("102", Some(1242)),
            old("103", None),
            CourseFacts {
                number: None,
                ..numbered("no number")
            },
        ],
        &[],
    );
    expect_that!(firsts(&graph, "1").0, elements_are![eq("101"), eq("699")]);

    let two_later = RequisiteGraph::build(
        &[
            edge("x", "101", LinkKind::OneOf),
            edge("y", "101", LinkKind::OneOf),
        ],
        vec![
            numbered("101"),
            course("x", 1272, true, &["1"]),
            course("y", 1272, true, &["1"]),
        ],
        Some(1272),
    );
    expect_that!(firsts(&two_later, "1").0, is_empty());
}

#[gtest]
fn a_first_course_of_a_subject_leads_to_one_of_its_courses() {
    // `mid` alone names both, as REAL EST 410 names The Real Estate Process,
    // a course of subject 9 listed under subject 1 too.
    let listed = |id: &str, number: &str| CourseFacts {
        number: Some(number.to_owned()),
        ..course(id, 1272, false, &["1", "9"])
    };
    let links = [
        edge("mid", "101", LinkKind::Required),
        edge("mid", "102", LinkKind::Required),
        edge("x", "mid", LinkKind::Required),
        edge("y", "mid", LinkKind::Required),
        edge("own", "102", LinkKind::Required),
        edge("last", "own", LinkKind::Required),
    ];
    let later = |own_term| {
        vec![
            listed("101", "101"),
            listed("102", "102"),
            course("mid", 1272, true, &["9"]),
            course("x", 1272, true, &["9"]),
            course("y", 1272, true, &["9"]),
            course("own", 1272, true, &["9"]),
            // Reached through another course.
            course("last", own_term, true, &["1"]),
        ]
    };
    let graph = RequisiteGraph::build(&links, later(1272), Some(1272));
    expect_that!(firsts(&graph, "1").0, elements_are![eq("102")]);
    expect_that!(firsts(&graph, "9").0, elements_are![eq("101"), eq("102")]);

    // Too old to count.
    let graph = RequisiteGraph::build(&links, later(1214), Some(1272));
    expect_that!(firsts(&graph, "1").0, is_empty());
}

#[gtest]
fn leaves_out_the_second_half_of_a_course_beside_its_first() {
    let placement = json!({"type": "placement", "targets": ["M S E"]});
    expect_that!(
        unlinked(vec![
            titled("101", "Heritage and Values I"),
            titled("102", "Heritage and Values II"),
        ]),
        (elements_are![eq("101")], is_empty())
    );
    // ESL 118, which a placement opens, and halves with no first one.
    expect_that!(
        unlinked(vec![
            CourseFacts {
                graded: 0,
                ..titled("117", "Academic Writing I")
            },
            with_tree(
                titled("118", "Academic Writing II"),
                Coverage::Full,
                placement
            ),
            titled("202", "History of Western Art II"),
            CourseFacts {
                newest_term: Some(1234),
                ..titled("103", "Leadership I")
            },
            titled("104", "Leadership II"),
        ]),
        (
            elements_are![eq("104"), eq("202")],
            elements_are![eq("118")]
        )
    );
}

#[gtest]
fn puts_placement_and_other_subjects_courses_gated() {
    let elsewhere = CourseFacts {
        listings: vec![("1".to_owned(), "M S & E".to_owned())],
        ..needs("202", "PHYSICS 103")
    };
    let other = |id: &str, subject: &str, number: &str, tree| {
        with_tree(
            CourseFacts {
                number: Some(number.to_owned()),
                listings: vec![(subject.to_owned(), subject.to_owned())],
                ..course(id, 1272, false, &[])
            },
            Coverage::Full,
            tree,
        )
    };
    let placement = json!({"type": "placement", "targets": ["MATH 221"]});
    let after = |code: &str| json!({"type": "course", "code": code});
    let graph = leading(
        &[
            other("calculus", "MATH", "221", placement.clone()),
            other("calculus 2", "MATH", "222", after("MATH 221")),
            other("algebra", "MATH", "320", placement),
            // Two courses deep, as E C E 230 is.
            needs("230", "MATH 222"),
            with_tree(
                numbered("500"),
                Coverage::Full,
                json!({"type": "placement", "targets": ["M S E 500"]}),
            ),
            // PHYSICS 201, which needs calculus.
            needs("201", "MATH 221"),
            needs("399", "MATH 221"),
            // Too advanced to be first, as COMP SCI 475 is.
            needs("400", "MATH 320"),
            // Its own subject's course, which the Guide prints without `&`.
            needs("351", "M S E 350"),
            // Its own subject's course, known only by its link.
            elsewhere,
            numbered("101"),
        ],
        &[
            ("202", "101"),
            ("201", "calculus"),
            ("calculus 2", "calculus"),
            ("399", "calculus"),
            ("230", "calculus 2"),
            ("400", "algebra"),
        ],
    );
    expect_that!(
        firsts(&graph, "1"),
        (
            elements_are![eq("101")],
            elements_are![eq("201"), eq("399"), eq("500")]
        )
    );
}

#[gtest]
fn never_says_an_unread_course_needs_nothing() {
    let unparsed = json!({"type": "unparsed", "text": "CONC[X 1] is required"});
    let graph = leading(
        &[
            with_tree(numbered("101"), Coverage::Unparsed, unparsed.clone()),
            with_tree(
                numbered("102"),
                Coverage::Partial,
                json!({"type": "and", "args": [{"type": "gened", "code": "QR-A"}, unparsed]}),
            ),
            CourseFacts {
                requisites: None,
                ..numbered("103")
            },
        ],
        &[],
    );
    expect_that!(graph.where_to_start("1"), eq(&WhereToStart::default()));
}

/// An open course no requisite names, which `graded` students took last year.
fn taken(number: &str, graded: i64) -> CourseFacts {
    CourseFacts {
        linked: false,
        graded,
        ..numbered(number)
    }
}

fn titled(number: &str, title: &str) -> CourseFacts {
    CourseFacts {
        title: title.to_owned(),
        ..taken(number, 900)
    }
}

/// The first courses of subject 1 when nothing leads to anything.
fn unlinked(courses: Vec<CourseFacts>) -> (Vec<String>, Vec<String>) {
    firsts(&RequisiteGraph::build(&[], courses, Some(1272)), "1")
}

#[gtest]
fn lists_the_introductions_most_students_take() {
    let qr_a = json!({"type": "gened", "code": "QR-A"});
    expect_that!(
        unlinked(vec![
            taken("120", 40),
            taken("104", 50),
            // ASTRON 103, which a gen ed requirement opens.
            with_tree(taken("103", 500), Coverage::Full, qr_a),
            // As many students as 120, whose number is lower.
            taken("299", 40),
        ]),
        (
            elements_are![eq("104"), eq("120")],
            elements_are![eq("103")]
        )
    );
}

#[gtest]
fn only_courses_that_can_be_first_take_a_place_among_the_most_taken() {
    let designated = |number: &str, value: &str| CourseFacts {
        designations: vec![value.to_owned()],
        ..taken(number, 900)
    };
    let sophomore = json!({"type": "standing", "levels": ["sophomore"]});
    expect_that!(
        unlinked(vec![
            with_tree(taken("210", 900), Coverage::Full, sophomore),
            needs("211", "M S E 101"),
            CourseFacts {
                requisites: None,
                ..taken("212", 900)
            },
            CourseFacts {
                newest_term: Some(1234),
                ..taken("213", 900)
            },
            // A band, and a course past the introductions.
            taken("99", 900),
            taken("300", 900),
            titled("214", "Freshman Seminar in Genetics"),
            titled("215", "Special Topics: Asia"),
            titled("216", "Workshop in Dance"),
            designated("217", "2nd semester language"),
            designated("218", "Honors Only Courses (H)"),
            taken("219", 9),
            taken("101", 10),
            designated("102", "1st semester language"),
            designated("103", "Honors Optional (%)"),
        ]),
        (elements_are![eq("101"), eq("102"), eq("103")], is_empty())
    );
}

#[gtest]
fn leaves_out_later_semesters_of_a_language_that_lead_on() {
    let semester = |number: &str, value: &str| CourseFacts {
        designations: vec![value.to_owned()],
        ..with_tree(
            numbered(number),
            Coverage::Full,
            json!({"type": "placement", "targets": ["M S E"]}),
        )
    };
    let graph = leading(
        &[
            semester("101", "1st semester language"),
            semester("102", "2nd semester language"),
            semester("311", "5th + semester language"),
        ],
        &[],
    );
    expect_that!(firsts(&graph, "1").1, elements_are![eq("101")]);
}

#[gtest]
fn says_when_a_listed_language_goes_on() {
    let semester = |number: &str, value: &str| CourseFacts {
        designations: vec![value.to_owned()],
        ..taken(number, 100)
    };
    let first = semester("101", "1st semester language");
    let second = semester("102", "2nd semester language");
    let goes_on = |courses: Vec<CourseFacts>| {
        RequisiteGraph::build(&[], courses, Some(1272))
            .where_to_start("1")
            .later_semesters
    };
    expect_that!(goes_on(vec![first.clone(), second.clone()]), eq(true));
    expect_that!(goes_on(vec![first.clone(), taken("102", 100)]), eq(false));
    // CHICLA 222: the list has no first semester to be past.
    expect_that!(goes_on(vec![taken("101", 100), second.clone()]), eq(false));
    let old = |course: &CourseFacts| CourseFacts {
        newest_term: Some(1234),
        ..course.clone()
    };
    expect_that!(goes_on(vec![first.clone(), old(&second)]), eq(false));
    expect_that!(goes_on(vec![old(&first), second]), eq(false));
}

#[gtest]
fn a_course_without_a_link_has_no_page() {
    let graph = RequisiteGraph::build(&[], vec![taken("101", 100)], Some(1272));
    expect_that!(firsts(&graph, "1").0, elements_are![eq("101")]);
    expect_that!(graph.has_page("101"), eq(false));
    expect_that!(graph.later("101"), is_empty());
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
    expect_that!(
        firsts(&graph, "266"),
        (elements_are![eq(COMP_SCI_252)], is_empty())
    );
    let math = graph.where_to_start("600");
    expect_that!(math.first, is_empty());
    expect_that!(
        math.gated,
        elements_are![field!(StartingCourse.course_id, eq(MATH_221))]
    );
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
}

const HISTORY_101: &str = "cb3d7c76-77ff-3904-81cb-3c4a4e2aa8d4";
const SPANISH_102: &str = "0ccc7cf0-048e-35a3-8dd3-001dcf3334f7";

#[gtest]
#[tokio::test]
async fn loads_much_taken_courses_without_a_link() {
    let db = database().await;
    let graph = RequisiteGraph::load(&db).await.unwrap();
    expect_that!(firsts(&graph, "448").0, elements_are![eq(HISTORY_101)]);
    expect_that!(graph.has_page(HISTORY_101), eq(false));
    // The second semester of a language.
    expect_that!(firsts(&graph, "912"), (is_empty(), is_empty()));

    let undesignated = database_with_sql("DELETE FROM current_course_designation").await;
    let graph = RequisiteGraph::load(&undesignated).await.unwrap();
    expect_that!(firsts(&graph, "912").1, elements_are![eq(SPANISH_102)]);

    let topics = database_with_sql("UPDATE courses SET full_title = 'Topics in History'").await;
    let graph = RequisiteGraph::load(&topics).await.unwrap();
    expect_that!(firsts(&graph, "448").0, is_empty());

    // Its grades are over a year older than the newest ones.
    let earlier = database_with_sql(&format!(
        "UPDATE mv_course_terms SET a_count = 0, ab_count = 0, b_count = 0, bc_count = 0, \
         c_count = 0, d_count = 0, f_count = 0 WHERE course_id = '{HISTORY_101}' \
         AND term_code > 1242"
    ))
    .await;
    let graph = RequisiteGraph::load(&earlier).await.unwrap();
    expect_that!(firsts(&graph, "448").0, is_empty());
}

#[gtest]
#[tokio::test]
async fn loads_a_course_under_a_subject_without_an_abbreviation() {
    let db =
        database_with_sql("UPDATE subjects SET abbreviation = NULL WHERE subject_code = '320'")
            .await;
    let graph = RequisiteGraph::load(&db).await.unwrap();
    expect_that!(firsts(&graph, "320").0, elements_are![eq(COMP_SCI_252)]);
}
