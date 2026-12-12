//! The newest catalog's requisite links as a graph, held in memory once per
//! release: which courses have a prerequisites page, which courses a
//! course's requisites lead to, and a subject's courses to start with.
//!
//! "Leads to" is every course reached by following links forward, which a
//! recursive query per course would read again on every request; the whole
//! graph is a few thousand courses and links, so walking it once per course
//! when the release is first asked takes milliseconds.

use std::collections::{HashMap, HashSet, VecDeque};

use super::{Database, Result};

/// How many academic years back from the newest term a course must have been
/// offered in to count: a term's code is its year times 10 plus its season.
const RECENT_YEARS: i64 = 5;

/// How many starting courses and next steps a subject shows.
const SHOWN: usize = 4;

/// How a course's requisites name another course.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LinkKind {
    /// It may or must be taken at the same time.
    Concurrent,
    /// It's one of the options.
    OneOf,
    /// Every way to meet the requisites needs it.
    Required,
}

impl LinkKind {
    fn parse(kind: &str) -> Option<Self> {
        match kind {
            "required" => Some(Self::Required),
            "one_of" => Some(Self::OneOf),
            "concurrent" => Some(Self::Concurrent),
            _ => None,
        }
    }
}

/// A course whose requisites name a given course, and how: the strongest
/// way when they name it more than once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaterCourse {
    /// The course's ID.
    pub course_id: String,
    /// How its requisites name the given course.
    pub kind: LinkKind,
}

/// How much a course leads to, counting only courses offered recently.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reach {
    /// The courses reached by following links forward from it.
    pub later: usize,
    /// The subjects those courses are listed under.
    pub subjects: usize,
    /// The courses whose requisites name it directly.
    pub direct: usize,
}

/// A course on a subject's "Where to start", with how much it leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartingCourse {
    /// The course's ID.
    pub course_id: String,
    /// How much it leads to.
    pub reach: Reach,
}

/// A subject's courses to start with and its key next steps, the ones that
/// lead to the most first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WhereToStart {
    /// Courses whose requisites name no course.
    pub starting: Vec<StartingCourse>,
    /// Courses whose requisites name a course.
    pub next_steps: Vec<StartingCourse>,
}

/// One course with a link, as the graph's loader reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CourseFacts {
    pub(super) course_id: String,
    /// The newest term it was offered in, if ever.
    pub(super) newest_term: Option<i64>,
    /// Whether its requisites' tree names any course.
    pub(super) names_course: bool,
    /// Whether every way to meet its requisites needs graduate or
    /// professional standing.
    pub(super) graduate_only: bool,
    /// Its course number, such as `300`, if known.
    pub(super) number: Option<String>,
    /// The codes of the subjects it's listed under.
    pub(super) subjects: Vec<String>,
}

#[derive(Debug)]
struct Node {
    id: String,
    /// The courses whose requisites name this one, each once.
    later: Vec<(usize, LinkKind)>,
    names_course: bool,
    graduate_only: bool,
    recent: bool,
    /// Its course number as a number, for ordering ties; `u32::MAX` when
    /// unknown.
    number: u32,
    subjects: Vec<String>,
    reach: Reach,
}

/// The requisite links of one release.
#[derive(Debug, Default)]
pub struct RequisiteGraph {
    index: HashMap<String, usize>,
    nodes: Vec<Node>,
    /// The courses with a link listed under each subject, by subject code.
    by_subject: HashMap<String, Vec<usize>>,
}

impl RequisiteGraph {
    /// Reads the graph from `db`, or an empty one from a release without
    /// requisite links.
    ///
    /// # Errors
    ///
    /// Returns an error if SQLite fails or a row isn't valid.
    pub(super) async fn load(db: &Database) -> Result<Self> {
        if !db.has_requisite_links() {
            return Ok(Self::default());
        }
        let (edges, courses, newest) = tokio::try_join!(
            sqlx::query_file!("src/data/requisite_graph/edges.sql").fetch_all(db.pool()),
            sqlx::query_file!("src/data/requisite_graph/courses.sql").fetch_all(db.pool()),
            sqlx::query_scalar!("SELECT MAX(term_code) FROM course_offerings").fetch_one(db.pool()),
        )?;
        let edges = edges
            .into_iter()
            .map(|edge| {
                let kind = LinkKind::parse(&edge.kind)
                    .ok_or_else(|| invalid(&format!("link kind {:?}", edge.kind)))?;
                Ok((edge.course_id, edge.required_course_id, kind))
            })
            .collect::<Result<Vec<_>>>()?;
        let courses = courses
            .into_iter()
            .map(|course| {
                let subjects = serde_json::from_str(&course.subjects)
                    .map_err(|e| invalid(&format!("subjects: {e}")))?;
                let graduate_only = match course.tree.as_deref() {
                    None => false,
                    Some(tree) => needs_graduate_standing(
                        &serde_json::from_str(tree).map_err(|e| invalid(&format!("tree: {e}")))?,
                    ),
                };
                Ok(CourseFacts {
                    course_id: course.course_id,
                    newest_term: course.newest_term,
                    names_course: course.names_course,
                    graduate_only,
                    number: course.number,
                    subjects,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self::build(&edges, courses, newest))
    }

    /// The graph of `edges`, each a course, the course its requisites name
    /// and how, over `courses`, with `newest_term` the newest term in the
    /// data. A link to a course missing from `courses` is left out.
    pub(super) fn build(
        edges: &[(String, String, LinkKind)],
        courses: Vec<CourseFacts>,
        newest_term: Option<i64>,
    ) -> Self {
        let cutoff = newest_term.map(|newest| newest - 10 * RECENT_YEARS);
        let mut graph = Self::default();
        for course in courses {
            let position = graph.nodes.len();
            for subject in &course.subjects {
                graph
                    .by_subject
                    .entry(subject.clone())
                    .or_default()
                    .push(position);
            }
            graph.index.insert(course.course_id.clone(), position);
            graph.nodes.push(Node {
                recent: matches!((course.newest_term, cutoff), (Some(term), Some(cutoff)) if term >= cutoff),
                id: course.course_id,
                later: Vec::new(),
                names_course: course.names_course,
                graduate_only: course.graduate_only,
                number: course
                    .number
                    .as_deref()
                    .and_then(|number| number.parse().ok())
                    .unwrap_or(u32::MAX),
                subjects: course.subjects,
                reach: Reach::default(),
            });
        }
        let mut later: HashMap<(usize, usize), LinkKind> = HashMap::new();
        for (course, required, kind) in edges {
            let (Some(&course), Some(&required)) =
                (graph.index.get(course), graph.index.get(required))
            else {
                continue;
            };
            if course == required {
                continue;
            }
            let strongest = later.entry((required, course)).or_insert(*kind);
            *strongest = (*strongest).max(*kind);
        }
        for ((required, course), kind) in later {
            graph.nodes[required].later.push((course, kind));
        }
        for position in 0..graph.nodes.len() {
            graph.nodes[position].reach = graph.walk(position);
        }
        graph
    }

    /// How much the course at `start` leads to.
    fn walk(&self, start: usize) -> Reach {
        let mut seen = HashSet::from([start]);
        let mut queue: VecDeque<usize> = VecDeque::from([start]);
        let mut subjects: HashSet<&str> = HashSet::new();
        let mut later = 0;
        while let Some(position) = queue.pop_front() {
            for &(next, _) in &self.nodes[position].later {
                if !seen.insert(next) {
                    continue;
                }
                queue.push_back(next);
                let node = &self.nodes[next];
                if node.recent {
                    later += 1;
                    subjects.extend(node.subjects.iter().map(String::as_str));
                }
            }
        }
        let direct = self.nodes[start]
            .later
            .iter()
            .filter(|&&(next, _)| self.nodes[next].recent)
            .count();
        Reach {
            later,
            subjects: subjects.len(),
            direct,
        }
    }

    /// Whether the course with ID `course` has a prerequisites page: a link
    /// resolves to it or from it.
    #[must_use]
    pub fn has_page(&self, course: &str) -> bool {
        self.index.contains_key(course)
    }

    /// The courses whose requisites name the course with ID `course`, by ID.
    #[must_use]
    pub fn later(&self, course: &str) -> Vec<LaterCourse> {
        let Some(&position) = self.index.get(course) else {
            return Vec::new();
        };
        let mut later: Vec<LaterCourse> = self.nodes[position]
            .later
            .iter()
            .map(|&(next, kind)| LaterCourse {
                course_id: self.nodes[next].id.clone(),
                kind,
            })
            .collect();
        later.sort_by(|a, b| a.course_id.cmp(&b.course_id));
        later
    }

    /// The courses to start with in the subject with code `subject`, and its
    /// next steps: courses offered recently that lead to at least one other
    /// and that an undergraduate can take, those that lead to the most
    /// first, never ranked by grades.
    #[must_use]
    pub fn where_to_start(&self, subject: &str) -> WhereToStart {
        let mut candidates: Vec<&Node> = self
            .by_subject
            .get(subject)
            .into_iter()
            .flatten()
            .map(|&position| &self.nodes[position])
            .filter(|node| node.recent && !node.graduate_only && node.reach.later > 0)
            .collect();
        // Ties, which read as no difference, go by course number, so no
        // order among them looks like a ranking.
        candidates.sort_by(|a, b| {
            (b.reach.later, b.reach.direct)
                .cmp(&(a.reach.later, a.reach.direct))
                .then_with(|| a.number.cmp(&b.number))
                .then_with(|| a.id.cmp(&b.id))
        });
        let shown = |names_course: bool| -> Vec<StartingCourse> {
            candidates
                .iter()
                .filter(|node| node.names_course == names_course)
                .take(SHOWN)
                .map(|node| StartingCourse {
                    course_id: node.id.clone(),
                    reach: node.reach,
                })
                .collect()
        };
        WhereToStart {
            starting: shown(false),
            next_steps: shown(true),
        }
    }
}

/// Whether every way to meet a requisites tree (course-db's JSON) needs
/// graduate or professional standing: a standing whose levels are all
/// graduate or professional, needed by an "and" or by every part of an
/// "or". Such a course is no place for an undergraduate to start.
fn needs_graduate_standing(node: &serde_json::Value) -> bool {
    let parts = || {
        node.get("args")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
    };
    match node.get("type").and_then(serde_json::Value::as_str) {
        Some("and" | "concurrent") => parts().any(needs_graduate_standing),
        Some("or") => {
            let mut parts = parts().peekable();
            parts.peek().is_some() && parts.all(needs_graduate_standing)
        }
        Some("standing") => {
            let levels: Vec<&str> = node
                .get("levels")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .collect();
            !levels.is_empty()
                && levels
                    .iter()
                    .all(|level| level.contains("graduate") || level.contains("professional"))
        }
        _ => false,
    }
}

fn invalid(what: &str) -> super::Error {
    super::Error::Sqlite(sqlx::Error::Decode(
        format!("course-db's requisite links have an invalid {what}").into(),
    ))
}

#[cfg(test)]
mod tests {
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
}
