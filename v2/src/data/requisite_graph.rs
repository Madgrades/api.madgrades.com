//! The newest catalog's requisite links as a graph, held in memory once per
//! release: which courses have a prerequisites page, which courses a
//! course's requisites lead to, and a subject's courses to start with, which
//! may also be courses without a link that many students take.
//!
//! "Leads to" is every course reached by following links forward, which a
//! recursive query per course would read again on every request; the whole
//! graph is a few thousand courses and links, so walking it once per course
//! when the release is first asked takes milliseconds.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet, VecDeque},
    ops::Range,
};

use serde_json::Value;

use self::entry::Entry;
use super::{Database, Result, queries::requisites::Coverage};

mod entry;
#[cfg(test)]
mod tests;

/// How many academic years back from the newest term a course must have been
/// offered in to count: a term's code is its year times 10 plus its season.
const RECENT_YEARS: i64 = 5;

/// How many starting courses and next steps a subject shows.
const SHOWN: usize = 4;

/// How many academic years, the newest term's included, a subject's first
/// courses must have been offered in: the 9 terms the subject page counts as
/// recent (`SubjectPageCourse.recent_terms`).
const OFFERED_YEARS: i64 = 3;

/// The fewest courses a first course must lead to, one of them at least
/// listed under its subject, unless it's one of the subject's
/// [`MOST_TAKEN`].
const FEWEST_LATER: usize = 3;

/// How many of a subject's open introductory courses are first courses by
/// how many students take them, since no requisite names many a usual
/// introduction, such as ASTRON 103.
const MOST_TAKEN: usize = 3;

/// The numbers of the courses that can be among the [`MOST_TAKEN`]: those
/// under 100 are remedial courses, bands and co-ops.
const INTRODUCTORY: Range<u32> = 100..300;

/// The fewest students graded in the last academic year for a course to be
/// among the [`MOST_TAKEN`]. Fewer say nothing about where most start.
const FEWEST_GRADED: i64 = 10;

/// The lowest number of a graduate course.
const GRADUATE: u32 = 700;

/// The lowest number of an advanced course, which isn't a first course when
/// it needs another course, such as COMP SCI 475 after MATH 320.
const ADVANCED: u32 = 400;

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
    /// The newest term it was offered in, when that's too long ago for it to
    /// count in a [`Reach`].
    pub old_term: Option<i64>,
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

/// A subject's courses to start with, in the two ways its page shows them.
/// A first course leads to at least [`FEWEST_LATER`] courses, the subject's
/// own among them, or is one of the subject's [`MOST_TAKEN`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WhereToStart {
    /// The first courses that need no placement score and no specific
    /// course first, by course number.
    pub first: Vec<StartingCourse>,
    /// The first courses that need a placement score, or a course of another
    /// subject, by course number.
    pub gated: Vec<StartingCourse>,
    /// Whether a first semester of a language is among them and later ones,
    /// which are never first courses, are offered too: a student who knows
    /// the language may start in one of those.
    pub later_semesters: bool,
    /// Up to 4 courses whose requisites name no course, those that lead to
    /// the most first. `first` replaces it.
    pub starting: Vec<StartingCourse>,
    /// Up to 4 courses whose requisites name a course, those that lead to
    /// the most first. `gated` replaces it.
    pub next_steps: Vec<StartingCourse>,
}

impl WhereToStart {
    /// Every course on it, some more than once.
    pub fn courses(&self) -> impl Iterator<Item = &StartingCourse> {
        self.first
            .iter()
            .chain(&self.gated)
            .chain(&self.starting)
            .chain(&self.next_steps)
    }
}

/// One course, as the graph's loader reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CourseFacts {
    pub(super) course_id: String,
    /// Whether a requisite link resolves to it or from it.
    pub(super) linked: bool,
    /// The newest term it was offered in, if ever.
    pub(super) newest_term: Option<i64>,
    /// Its requisites, unless the newest catalog prints none.
    pub(super) requisites: Option<Facts>,
    /// Its course number, such as `300`, if known.
    pub(super) number: Option<String>,
    pub(super) title: String,
    /// Its students with an A to F grade in the academic year up to the
    /// newest term with grades.
    pub(super) graded: i64,
    /// Its foreign language and honors designations, as the Guide prints
    /// them, such as `2nd semester language`.
    pub(super) designations: Vec<String>,
    /// The code and abbreviation of each subject it's listed under.
    pub(super) listings: Vec<(String, String)>,
}

/// What course-db read from a course's requisites.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Facts {
    pub(super) coverage: Coverage,
    pub(super) tree: Option<Value>,
}

/// Which of [`WhereToStart`]'s ranked lists a course can be on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum List {
    /// `starting`: its requisites were all read and name no course.
    Starting,
    /// `next_steps`: its requisites name a course.
    NextSteps,
    /// Neither: only graduate students can take it, or part of its
    /// requisites wasn't read, so it may need a course.
    Neither,
}

impl List {
    fn of(requisites: Option<&Facts>) -> Self {
        let Some(facts) = requisites else {
            return Self::Neither;
        };
        let tree = facts.tree.as_ref();
        if tree.is_some_and(needs_graduate_standing) {
            Self::Neither
        } else if tree.is_some_and(names_course) {
            Self::NextSteps
        } else if matches!(facts.coverage, Coverage::Full | Coverage::None) {
            Self::Starting
        } else {
            Self::Neither
        }
    }
}

/// What can make a course a first course of its subjects, as far as its
/// number, title, designations and offerings say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grounds {
    /// Nothing: it's a graduate course, a later semester of a language, only
    /// for honors students or wasn't offered in the last [`OFFERED_YEARS`].
    Nothing,
    /// Only leading to [`FEWEST_LATER`] courses.
    Later,
    /// That, or being among the [`MOST_TAKEN`] with this many students.
    LaterOrStudents(i64),
}

/// How long ago a course was last offered, longest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Offered {
    /// Over [`RECENT_YEARS`] ago, or never.
    LongAgo,
    /// In the last [`RECENT_YEARS`].
    Recently,
    /// In the last [`OFFERED_YEARS`].
    Lately,
}

impl Offered {
    /// For a course last offered `ago` before the newest term, in term
    /// codes: 10 are a year.
    fn of(ago: Option<i64>) -> Self {
        match ago {
            Some(ago) if ago < 10 * OFFERED_YEARS => Self::Lately,
            Some(ago) if ago <= 10 * RECENT_YEARS => Self::Recently,
            _ => Self::LongAgo,
        }
    }
}

/// Which semester of a language a course is, as the Guide designates it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Semester {
    First,
    /// Any after the first, such as `5th + semester language`.
    Later,
}

impl Semester {
    fn of(designations: &[String]) -> Option<Self> {
        let mut semesters = designations
            .iter()
            .filter(|value| value.ends_with("semester language"))
            .peekable();
        semesters.peek()?;
        Some(if semesters.all(|value| value.starts_with("1st")) {
            Self::First
        } else {
            Self::Later
        })
    }
}

#[derive(Debug)]
struct Node {
    id: String,
    title: String,
    /// Whether a requisite link resolves to it or from it.
    linked: bool,
    /// The courses whose requisites name this one, each once.
    later: Vec<(usize, LinkKind)>,
    list: List,
    entry: Entry,
    /// When its entry is by another course, whether one that needs only a
    /// placement score itself, or nothing, is enough.
    one_course_away: bool,
    /// The listings it has, each a subject as [`entry::bare`] writes it and
    /// a course number, as other courses' requisites name it.
    named_as: Vec<(String, String)>,
    /// The codes of the subjects it's listed under whose courses or credits
    /// its requisites name.
    own_subjects_named: HashSet<String>,
    grounds: Grounds,
    semester: Option<Semester>,
    newest_term: Option<i64>,
    offered: Offered,
    /// Its course number as a number, for ordering ties; `u32::MAX` when
    /// unknown.
    number: u32,
    subjects: Vec<String>,
    reach: Reach,
    /// The codes of the subjects it's listed under that a course it leads to
    /// is listed under too.
    leads_within: Vec<String>,
}

/// The requisite links of one release.
#[derive(Debug, Default)]
pub struct RequisiteGraph {
    index: HashMap<String, usize>,
    nodes: Vec<Node>,
    /// The courses listed under each subject, by subject code.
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
            sqlx::query_file!(
                "src/data/requisite_graph/courses.sql",
                FEWEST_GRADED,
                INTRODUCTORY.start,
                INTRODUCTORY.end
            )
            .fetch_all(db.pool()),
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
                let listings = serde_json::from_str(&course.listings)
                    .map_err(|e| invalid(&format!("listings: {e}")))?;
                let designations = serde_json::from_str(&course.designations)
                    .map_err(|e| invalid(&format!("designations: {e}")))?;
                let requisites = course
                    .status
                    .map(|status| {
                        Ok::<_, super::Error>(Facts {
                            coverage: Coverage::parse(Some(&status))
                                .ok_or_else(|| invalid(&format!("status {status:?}")))?,
                            tree: course
                                .tree
                                .as_deref()
                                .map(serde_json::from_str)
                                .transpose()
                                .map_err(|e| invalid(&format!("tree: {e}")))?,
                        })
                    })
                    .transpose()?;
                Ok(CourseFacts {
                    course_id: course.course_id,
                    linked: course.linked,
                    newest_term: course.newest_term,
                    requisites,
                    number: course.number,
                    title: course.title,
                    graded: course.graded,
                    designations,
                    listings,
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
        let mut graph = Self::default();
        let mut trees = Vec::with_capacity(courses.len());
        for course in courses {
            let position = graph.nodes.len();
            for (subject, _) in &course.listings {
                graph
                    .by_subject
                    .entry(subject.clone())
                    .or_default()
                    .push(position);
            }
            graph.index.insert(course.course_id.clone(), position);
            graph.nodes.push(node(&course, newest_term));
            trees.push(course.requisites.and_then(|r| r.tree));
        }
        let mut required_by: Vec<Vec<usize>> = vec![Vec::new(); graph.nodes.len()];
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
            required_by[course].push(required);
            let strongest = later.entry((required, course)).or_insert(*kind);
            *strongest = (*strongest).max(*kind);
            let shared: Vec<String> = graph.nodes[course]
                .subjects
                .iter()
                .filter(|subject| graph.nodes[required].subjects.contains(subject))
                .cloned()
                .collect();
            graph.nodes[course].own_subjects_named.extend(shared);
        }
        for ((required, course), kind) in later {
            graph.nodes[required].later.push((course, kind));
        }
        for position in 0..graph.nodes.len() {
            let (reach, leads_within) = graph.walk(position);
            graph.nodes[position].reach = reach;
            graph.nodes[position].leads_within = leads_within;
            graph.nodes[position].one_course_away = trees[position].as_ref().is_some_and(|tree| {
                entry::opened_by(tree, &|code| {
                    required_by[position]
                        .iter()
                        .map(|&required| &graph.nodes[required])
                        .any(|required| required.is_first_step() && required.is_named(code))
                })
            });
        }
        graph
    }

    /// How much the course at `start` leads to, and which of its own subjects
    /// (`Node.leads_within`).
    fn walk(&self, start: usize) -> (Reach, Vec<String>) {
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
                if node.is_recent() {
                    later += 1;
                    subjects.extend(node.subjects.iter().map(String::as_str));
                }
            }
        }
        let direct = self.nodes[start]
            .later
            .iter()
            .filter(|&&(next, _)| self.nodes[next].is_recent())
            .count();
        let reach = Reach {
            later,
            subjects: subjects.len(),
            direct,
        };
        let within = self.nodes[start]
            .subjects
            .iter()
            .filter(|subject| subjects.contains(subject.as_str()))
            .cloned()
            .collect();
        (reach, within)
    }

    /// Whether the course with ID `course` has a prerequisites page: a link
    /// resolves to it or from it.
    #[must_use]
    pub fn has_page(&self, course: &str) -> bool {
        self.index
            .get(course)
            .is_some_and(|&position| self.nodes[position].linked)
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
            .map(|&(next, kind)| {
                let node = &self.nodes[next];
                LaterCourse {
                    course_id: node.id.clone(),
                    kind,
                    old_term: node.newest_term.filter(|_| !node.is_recent()),
                }
            })
            .collect();
        later.sort_by(|a, b| a.course_id.cmp(&b.course_id));
        later
    }

    /// The subject with code `subject`'s courses to start with, never ranked
    /// by grades.
    #[must_use]
    pub fn where_to_start(&self, subject: &str) -> WhereToStart {
        let mut listed: Vec<&Node> = self
            .by_subject
            .get(subject)
            .into_iter()
            .flatten()
            .map(|&position| &self.nodes[position])
            .collect();
        listed.sort_by(|a, b| (a.number, &a.id).cmp(&(b.number, &b.id)));
        let open: Vec<(&Node, Group)> = listed
            .iter()
            .filter(|node| node.grounds != Grounds::Nothing)
            .filter_map(|&node| Some((node, node.group(subject)?)))
            // The Guide may print no requisite for a second half, but one a
            // placement opens, such as ESL 118, is where some start.
            .filter(|&(node, group)| group == Group::Gated || !node.is_second_half(&listed))
            .collect();
        let mut taken: Vec<(i64, &str)> = open
            .iter()
            .filter_map(|(node, _)| match node.grounds {
                Grounds::LaterOrStudents(students) => Some((students, node.id.as_str())),
                Grounds::Later | Grounds::Nothing => None,
            })
            .collect();
        // A stable sort, so ties stay in course number order.
        taken.sort_by_key(|&(students, _)| Reverse(students));
        taken.truncate(MOST_TAKEN);
        let mut first_courses = open;
        first_courses.retain(|(node, _)| {
            node.leads_on(subject) || taken.iter().any(|&(_, id)| id == node.id)
        });
        let first = |wanted: Group| -> Vec<StartingCourse> {
            first_courses
                .iter()
                .filter(|&&(_, group)| group == wanted)
                .map(|(node, _)| node.starting())
                .collect()
        };
        // Ties, which read as no difference, stay in course number order, so
        // no order among them looks like a ranking.
        let mut ranked: Vec<&Node> = listed
            .iter()
            .copied()
            .filter(|node| node.is_recent() && node.reach.later > 0)
            .collect();
        ranked.sort_by_key(|node| Reverse((node.reach.later, node.reach.direct)));
        let most = |shown: &dyn Fn(&Node) -> bool| -> Vec<StartingCourse> {
            ranked
                .iter()
                .filter(|node| shown(node))
                .take(SHOWN)
                .map(|node| node.starting())
                .collect()
        };
        WhereToStart {
            first: first(Group::Open),
            gated: first(Group::Gated),
            later_semesters: first_courses
                .iter()
                .any(|(node, _)| node.semester == Some(Semester::First))
                && listed.iter().any(|node| {
                    node.offered == Offered::Lately && node.semester == Some(Semester::Later)
                }),
            starting: most(&|node| node.list == List::Starting),
            next_steps: most(&|node| node.list == List::NextSteps),
        }
    }
}

/// Which of [`WhereToStart`]'s groups of first courses a course can be in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    /// `first`.
    Open,
    /// `gated`.
    Gated,
}

impl Node {
    /// Its group among the first courses of `subject`, if a new student can
    /// get into it.
    fn group(&self, subject: &str) -> Option<Group> {
        match self.entry {
            Entry::WithoutCourse => Some(Group::Open),
            Entry::ByPlacement => Some(Group::Gated),
            Entry::ByCourse => (self.number < ADVANCED
                && self.one_course_away
                && !self.own_subjects_named.contains(subject))
            .then_some(Group::Gated),
            Entry::Closed => None,
        }
    }

    /// Whether it was offered recently enough to count in a [`Reach`].
    fn is_recent(&self) -> bool {
        self.offered >= Offered::Recently
    }

    /// Whether it leads to enough courses to be a first course of `subject`.
    /// One that only other subjects build on isn't: ECON lists The Real
    /// Estate Process, which only real estate courses name.
    fn leads_on(&self, subject: &str) -> bool {
        self.reach.later >= FEWEST_LATER && self.leads_within.iter().any(|own| own == subject)
    }

    /// Whether its title is another's of `listed` with `II` for `I`, such as
    /// Heritage and Values II.
    fn is_second_half(&self, listed: &[&Self]) -> bool {
        self.title.strip_suffix(" II").is_some_and(|title| {
            listed.iter().any(|node| {
                node.offered == Offered::Lately && node.title.strip_suffix(" I") == Some(title)
            })
        })
    }

    /// Whether no course has to come before it.
    fn is_first_step(&self) -> bool {
        matches!(self.entry, Entry::WithoutCourse | Entry::ByPlacement)
    }

    /// Whether `code`, as a requisites tree prints it, names it.
    fn is_named(&self, code: &str) -> bool {
        entry::listings(code).any(|(subject, number)| {
            self.named_as
                .iter()
                .any(|(own, own_number)| *own == subject && own_number == number)
        })
    }

    fn starting(&self) -> StartingCourse {
        StartingCourse {
            course_id: self.id.clone(),
            reach: self.reach,
        }
    }
}

/// `course` as a node without its links, with `newest` the newest term in the
/// data.
fn node(course: &CourseFacts, newest: Option<i64>) -> Node {
    let offered = Offered::of(
        newest
            .zip(course.newest_term)
            .map(|(newest, last)| newest - last),
    );
    let tree = course.requisites.as_ref().and_then(|r| r.tree.as_ref());
    let mut named = HashSet::new();
    if let Some(tree) = tree {
        entry::named_subjects(tree, &mut named);
    }
    let number = course
        .number
        .as_deref()
        .and_then(|number| number.parse().ok())
        .unwrap_or(u32::MAX);
    let semester = Semester::of(&course.designations);
    let honors_only = course
        .designations
        .iter()
        .any(|value| value == "Honors Only Courses (H)");
    let grounds = if number >= GRADUATE
        || offered != Offered::Lately
        || honors_only
        || semester == Some(Semester::Later)
    {
        Grounds::Nothing
    } else if INTRODUCTORY.contains(&number)
        && course.graded >= FEWEST_GRADED
        && !varies(&course.title)
    {
        Grounds::LaterOrStudents(course.graded)
    } else {
        Grounds::Later
    };
    Node {
        linked: course.linked,
        later: Vec::new(),
        list: List::of(course.requisites.as_ref()),
        entry: course.requisites.as_ref().map_or(Entry::Closed, |r| {
            let own = course.number.as_deref().is_some_and(|number| {
                course.listings.iter().any(|(_, abbreviation)| {
                    entry::own_placement(r.coverage, tree, abbreviation, number)
                })
            });
            if own {
                Entry::ByPlacement
            } else {
                Entry::of(r.coverage, tree)
            }
        }),
        one_course_away: false,
        named_as: course
            .listings
            .iter()
            .filter_map(|(_, abbreviation)| {
                Some((entry::bare(abbreviation), course.number.clone()?))
            })
            .collect(),
        own_subjects_named: course
            .listings
            .iter()
            .filter(|(_, abbreviation)| named.contains(&entry::bare(abbreviation)))
            .map(|(code, _)| code.clone())
            .collect(),
        grounds,
        semester,
        newest_term: course.newest_term,
        offered,
        number,
        subjects: course
            .listings
            .iter()
            .map(|(code, _)| code.clone())
            .collect(),
        reach: Reach::default(),
        leads_within: Vec::new(),
        id: course.course_id.clone(),
        title: course.title.clone(),
    }
}

/// Whether a course's title says that it teaches something else each time or
/// goes beside a subject's courses: a seminar, a workshop or a topics
/// course. Many students can take one without it being where to start.
fn varies(title: &str) -> bool {
    title
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| matches!(word, "seminar" | "topics" | "workshop"))
}

/// Whether a requisites tree names any course.
fn names_course(node: &Value) -> bool {
    node.get("type").and_then(Value::as_str) == Some("course")
        || node
            .get("args")
            .and_then(Value::as_array)
            .is_some_and(|parts| parts.iter().any(names_course))
}

/// Whether every way to meet a requisites tree (course-db's JSON) needs
/// graduate or professional standing: a standing whose levels are all
/// graduate or professional, needed by an "and" or by every part of an
/// "or". Such a course is no place for an undergraduate to start.
fn needs_graduate_standing(node: &Value) -> bool {
    let parts = || {
        node.get("args")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    };
    match node.get("type").and_then(Value::as_str) {
        Some("and" | "concurrent") => parts().any(needs_graduate_standing),
        Some("or") => {
            let mut parts = parts().peekable();
            parts.peek().is_some() && parts.all(needs_graduate_standing)
        }
        Some("standing") => {
            let levels: Vec<&str> = node
                .get("levels")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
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
