//! What a student new to a subject needs to get into a course, read from its
//! requisites' tree (course-db's JSON).

use std::collections::HashSet;

use serde_json::Value;

use crate::data::queries::requisites::Coverage;

/// The easiest way into a course for a first-year student with no university
/// course, consent or program to their name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Entry {
    /// Neither a placement score, a general education requirement nor a
    /// course comes first.
    WithoutCourse,
    /// A placement score is enough, one that meets a general education
    /// requirement (Communication A or Quantitative Reasoning A) included.
    ByPlacement,
    /// Another course, or credits, comes first.
    ByCourse,
    /// Every way in needs a consent, a program or a standing such a student
    /// doesn't have, sophomore standing included, or the requisites couldn't
    /// be read, so nobody knows.
    Closed,
}

impl Entry {
    /// The way into a course whose requisites have `coverage` and `tree`.
    pub(super) fn of(coverage: Coverage, tree: Option<&Value>) -> Self {
        match (coverage, tree) {
            (Coverage::None, None) => Self::WithoutCourse,
            (Coverage::Unparsed, _) | (_, None) => Self::Closed,
            (_, Some(tree)) => {
                let placement = Allowed {
                    placement: true,
                    ..Allowed::default()
                };
                let course = Allowed {
                    credits: true,
                    course: &|_| true,
                    ..placement
                };
                if lets_in(tree, &Allowed::default()) {
                    Self::WithoutCourse
                } else if lets_in(tree, &placement) {
                    Self::ByPlacement
                } else if lets_in(tree, &course) {
                    Self::ByCourse
                } else {
                    Self::Closed
                }
            }
        }
    }
}

/// Whether requisites that couldn't be read still say that a placement score
/// into the course itself, `abbreviation` `number`, opens it, as COMP SCI
/// 300's do. "Placement into MUS PERF 102 and declared in Music" doesn't: the
/// score isn't enough.
pub(super) fn own_placement(
    coverage: Coverage,
    tree: Option<&Value>,
    abbreviation: &str,
    number: &str,
) -> bool {
    let Some(tree) = tree.filter(|_| matches!(coverage, Coverage::Unparsed)) else {
        return false;
    };
    text(tree, "text")
        .split_once(&format!("placement into {abbreviation} {number}"))
        .is_some_and(|(_, rest)| {
            !rest.starts_with(|c: char| c.is_ascii_alphanumeric())
                && !rest.trim_start().starts_with("and ")
        })
}

/// Whether some of the courses that `opens` accepts, each by its code, such
/// as `COMP SCI/E C E 252`, are enough to get into a course with `tree`,
/// beside a placement score.
pub(super) fn opened_by(tree: &Value, opens: &dyn Fn(&str) -> bool) -> bool {
    lets_in(
        tree,
        &Allowed {
            placement: true,
            credits: false,
            course: opens,
        },
    )
}

/// What a student may use to get in: by default, nothing.
#[derive(Clone, Copy)]
struct Allowed<'a> {
    placement: bool,
    credits: bool,
    /// Which courses, by code.
    course: &'a dyn Fn(&str) -> bool,
}

impl Default for Allowed<'_> {
    fn default() -> Self {
        Self {
            placement: false,
            credits: false,
            course: &|_| false,
        }
    }
}

/// Whether the requisites under `node` let such a student in. A node this
/// doesn't know, such as an `unparsed` one, never does.
fn lets_in(node: &Value, allowed: &Allowed<'_>) -> bool {
    let mut parts = array(node, "args");
    match text(node, "type") {
        "none" => true,
        "placement" => allowed.placement,
        // A new student has met neither: a placement score meets it, or a
        // first course such as MATH 112.
        "gened" if matches!(text(node, "code"), "QR-A" | "COMM-A") => allowed.placement,
        "course" => (allowed.course)(text(node, "code")),
        // Every other requirement, such as QR-B, takes a course.
        "credits" | "gened" => allowed.credits,
        "and" | "concurrent" => parts.all(|part| lets_in(part, allowed)),
        "or" => parts.any(|part| lets_in(part, allowed)),
        "standing" => array(node, "levels")
            .filter_map(Value::as_str)
            .any(|level| matches!(level, "first-year" | "freshman")),
        "audience" => admits(&text(node, "text").to_lowercase()),
        _ => false,
    }
}

/// Whether a lowercase sentence saying who can take a course lets in a
/// first-year student.
fn admits(audience: &str) -> bool {
    if let Some(barred) = audience.strip_prefix("not open to") {
        return !barred.contains("first-year") && !barred.contains("freshm");
    }
    audience.starts_with("first year students")
        // ENGL 100, whose text bars only those who must take an English
        // test first.
        || audience.starts_with("students required to take the msn eslat")
}

/// Adds the abbreviation of each subject whose courses or credits the tree
/// under `node` names, as [`bare`] writes it. Credits of no subject, such as
/// `3 credits`, name none.
pub(super) fn named_subjects(node: &Value, subjects: &mut HashSet<String>) {
    match text(node, "type") {
        "course" => subjects.extend(listings(text(node, "code")).map(|(subject, _)| subject)),
        "credits" => {
            let named = array(node, "subjects").chain(node.get("subject"));
            subjects.extend(
                named
                    .filter_map(Value::as_str)
                    .map(bare)
                    .filter(|subject| !subject.is_empty()),
            );
        }
        _ => {}
    }
    for part in array(node, "args") {
        named_subjects(part, subjects);
    }
}

/// The listings a course's code names, each a subject as [`bare`] writes it
/// and a course number: `COMP SCI/E C E 252` is COMPSCI 252 and ECE 252.
pub(super) fn listings(code: &str) -> impl Iterator<Item = (String, &str)> {
    let (subjects, number) = code.rsplit_once(' ').unwrap_or_default();
    subjects
        .split('/')
        .map(move |subject| (bare(subject), number))
}

/// A subject's abbreviation with only its letters and digits, since the Guide
/// drops the ampersand: `M S E` is `M S & E`.
pub(super) fn bare(abbreviation: &str) -> String {
    abbreviation
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

fn text<'a>(node: &'a Value, key: &str) -> &'a str {
    node.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn array<'a>(node: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    node.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;
    use serde_json::json;

    use super::*;

    fn course(code: &str) -> Value {
        json!({"type": "course", "code": code, "printed": code})
    }

    fn placement(target: &str) -> Value {
        json!({"type": "placement", "targets": [target]})
    }

    fn or(args: &[Value]) -> Value {
        json!({"type": "or", "args": args})
    }

    fn and(args: &[Value]) -> Value {
        json!({"type": "and", "args": args})
    }

    fn standing(level: &str) -> Value {
        json!({"type": "standing", "levels": [level], "only": false})
    }

    fn audience(text: &str) -> Value {
        json!({"type": "audience", "text": text})
    }

    #[gtest]
    fn reads_the_easiest_way_in() {
        let gened = json!({"type": "gened", "code": "QR-A"});
        let consent = json!({"type": "consent", "of": "instructor"});
        let program = json!({"type": "program", "verb": "declared", "names": ["Nursing"]});
        let credits = json!({"type": "credits", "count": 3, "subject": "ART"});
        let unparsed = json!({"type": "unparsed", "text": "CONC[X] is required"});
        for (tree, expected) in [
            (json!({"type": "none"}), Entry::WithoutCourse),
            (gened.clone(), Entry::ByPlacement),
            (json!({"type": "gened", "code": "QR-B"}), Entry::ByCourse),
            // COMP SCI 200: the other way in changes nothing.
            (or(&[gened.clone(), program.clone()]), Entry::ByPlacement),
            (placement("MATH 96"), Entry::ByPlacement),
            // MATH 221.
            (
                or(&[
                    course("MATH 114"),
                    and(&[course("MATH 112"), course("MATH 113")]),
                    placement("MATH 221"),
                ]),
                Entry::ByPlacement,
            ),
            // STAT 371, partly read.
            (
                or(&[
                    and(&[course("MATH 112"), unparsed.clone()]),
                    placement("MATH 221"),
                ]),
                Entry::ByPlacement,
            ),
            (course("MATH 221"), Entry::ByCourse),
            (credits.clone(), Entry::ByCourse),
            (and(&[placement("MATH 221"), credits]), Entry::ByCourse),
            (
                json!({"type": "concurrent", "args": [course("MUSIC 121")]}),
                Entry::ByCourse,
            ),
            (consent.clone(), Entry::Closed),
            (program.clone(), Entry::Closed),
            (and(&[course("ART 100"), program]), Entry::Closed),
            (
                or(&[consent, standing("graduate/professional")]),
                Entry::Closed,
            ),
            (or(&[]), Entry::Closed),
            (unparsed.clone(), Entry::Closed),
            (and(&[gened.clone(), unparsed]), Entry::Closed),
            (json!({"type": "new kind"}), Entry::Closed),
            (standing("junior"), Entry::Closed),
            // GEN BUS 310.
            (standing("sophomore"), Entry::Closed),
            // COM ARTS 350: a first-year still needs the course.
            (
                or(&[course("COM ARTS 250"), standing("sophomore")]),
                Entry::ByCourse,
            ),
            // ANAT&PHY 335 and GEOG 371: the standing is needed either way.
            (
                and(&[course("CHEM 103"), standing("sophomore")]),
                Entry::Closed,
            ),
            (and(&[gened, standing("sophomore")]), Entry::Closed),
            (
                json!({"type": "standing", "levels": ["freshman", "sophomore"], "only": true}),
                Entry::WithoutCourse,
            ),
            (
                audience("Not open to students declared in Art"),
                Entry::WithoutCourse,
            ),
            (audience("Not open to First-Year students"), Entry::Closed),
            (audience("Not open to freshmen"), Entry::Closed),
            (audience("Open only to transfer students"), Entry::Closed),
            // SOC WORK 100.
            (
                or(&[
                    audience("First year students"),
                    audience("first year transfer students only"),
                ]),
                Entry::WithoutCourse,
            ),
            (audience("first year transfer students only"), Entry::Closed),
            // ENGL 100.
            (
                audience(
                    "Students required to take the MSN ESLAT cannot enroll until the ESL 118 \
                     requirement is satisfied",
                ),
                Entry::WithoutCourse,
            ),
        ] {
            expect_that!(
                Entry::of(Coverage::Full, Some(&tree)),
                eq(expected),
                "{tree}"
            );
        }
    }

    #[gtest]
    fn requisites_nobody_could_read_are_closed() {
        let none = json!({"type": "none"});
        expect_that!(Entry::of(Coverage::None, None), eq(Entry::WithoutCourse));
        expect_that!(Entry::of(Coverage::Full, None), eq(Entry::Closed));
        expect_that!(Entry::of(Coverage::Partial, None), eq(Entry::Closed));
        expect_that!(Entry::of(Coverage::Unparsed, None), eq(Entry::Closed));
        expect_that!(
            Entry::of(Coverage::Unparsed, Some(&none)),
            eq(Entry::Closed)
        );
    }

    #[gtest]
    fn an_unread_text_can_still_offer_placement_into_the_course() {
        let opens = |words: &str, abbreviation: &str, number: &str| {
            let tree = json!({"type": "unparsed", "text": words});
            own_placement(Coverage::Unparsed, Some(&tree), abbreviation, number)
        };
        let cs_300 = "Satisfied QR-A and (COMP SCI 200, or placement into COMP SCI 300) \
                      or (E C E 252 and E C E 203)";
        expect_that!(opens(cs_300, "COMP SCI", "300"), eq(true));
        expect_that!(opens(cs_300, "COMP SCI", "30"), eq(false));
        expect_that!(opens(cs_300, "E C E", "252"), eq(false));
        let music = "MUS PERF 101 or placement into MUS PERF 102 and declared in Music";
        expect_that!(opens(music, "MUS PERF", "102"), eq(false));
        expect_that!(
            own_placement(Coverage::Full, None, "COMP SCI", "300"),
            eq(false)
        );
    }

    #[gtest]
    fn some_courses_are_enough_to_get_in() {
        let tree = or(&[
            and(&[standing("sophomore"), course("MATH 221")]),
            course("MATH 222"),
            course("COMP SCI/E C E 252"),
        ]);
        expect_that!(opened_by(&tree, &|code| code == "MATH 222"), eq(true));
        expect_that!(opened_by(&tree, &|code| code == "MATH 221"), eq(false));
        let credits = json!({"type": "credits", "count": 3, "subject": "ART"});
        expect_that!(opened_by(&credits, &|_| true), eq(false));
    }

    #[gtest]
    fn names_the_subjects_of_courses_and_credits() {
        let tree = or(&[
            course("COMP SCI/E C E 252"),
            and(&[course("M S & E 350"), placement("MATH 221")]),
            json!({"type": "credits", "count": 3, "subject": "C&E SOC"}),
            json!({"type": "credits", "count": 3, "subjects": ["ART", "DANCE"]}),
            json!({"type": "credits", "count": 3, "subject": ""}),
            json!({"type": "credits", "count": 3}),
        ]);
        let mut subjects = HashSet::new();
        named_subjects(&tree, &mut subjects);
        expect_that!(
            subjects,
            unordered_elements_are![
                eq("COMPSCI"),
                eq("ECE"),
                eq("MSE"),
                eq("CESOC"),
                eq("ART"),
                eq("DANCE")
            ]
        );
    }
}
