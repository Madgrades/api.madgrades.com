//! What the explore and search pages share: their subject and instructor
//! filters, with the chips of those that exist, and their courses' codes and
//! summaries.

use std::collections::HashMap;

use tonic::Status;

use super::{
    grades,
    names::{self, InstructorName, SubjectName},
    term::wire_term,
};
use crate::{
    data::{
        Database,
        queries::{
            course_summaries::{self, CourseSummary},
            courses::Course,
            instructors, subjects,
            terms::Term as DataTerm,
        },
    },
    proto::madgrades::v2::{FilterChoice, GradeDistribution, Term},
};

/// A page's subject and instructor filters, parsed from its request.
#[derive(Clone)]
pub(super) struct Filters {
    subjects: Vec<String>,
    instructors: Vec<String>,
}

/// The filters' subjects and instructors that exist, in the request's order.
pub(super) struct Picked {
    /// Every subject asked for, as resource names: one that doesn't exist
    /// matches nothing, as in v1.
    pub(super) subject_names: Vec<String>,
    /// Every subject asked for, as subject codes.
    pub(super) subject_codes: Vec<String>,
    /// The IDs of the instructors asked for that exist: one that doesn't is
    /// left out, as v1 ignored it.
    pub(super) instructor_ids: Vec<String>,
    /// The chips of the subjects that exist.
    pub(super) subjects: Vec<FilterChoice>,
    /// The chips of the instructors that exist.
    pub(super) instructors: Vec<FilterChoice>,
}

impl Filters {
    /// Parses the request's `subjects` and `instructors`, resource names.
    pub(super) fn parse(subjects: &[String], instructors: &[String]) -> Result<Self, Status> {
        Ok(Self {
            subjects: subjects
                .iter()
                .map(|s| SubjectName::parse("subjects", s).map(|n| n.subject))
                .collect::<Result<_, _>>()?,
            instructors: instructors
                .iter()
                .map(|i| InstructorName::parse("instructors", i).map(|n| n.instructor))
                .collect::<Result<_, _>>()?,
        })
    }

    /// The filters with no subjects or instructors, for a page that takes
    /// neither.
    pub(super) fn none() -> Self {
        Self {
            subjects: Vec::new(),
            instructors: Vec::new(),
        }
    }

    /// Reads which of the filters' subjects and instructors exist, and their
    /// names.
    pub(super) async fn read(&self, db: &Database) -> Result<Picked, Status> {
        let (subjects, instructors) = tokio::try_join!(
            subjects::existing(db, &self.subjects),
            instructors::existing(db, &self.instructors),
        )?;
        Ok(Picked {
            subject_names: self.subjects.iter().map(|s| names::subject(s)).collect(),
            subject_codes: self.subjects.clone(),
            instructor_ids: instructors.iter().map(|i| i.id.clone()).collect(),
            subjects: subjects
                .into_iter()
                .map(|s| FilterChoice {
                    resource: names::subject(&s.code),
                    display_name: s.display_name,
                })
                .collect(),
            instructors: instructors
                .into_iter()
                .map(|i| FilterChoice {
                    resource: names::instructor(&i.id),
                    display_name: i.display_name,
                })
                .collect(),
        })
    }
}

impl Picked {
    /// The resource names of the instructors that exist.
    pub(super) fn instructor_names(&self) -> Vec<String> {
        self.instructor_ids
            .iter()
            .map(|id| names::instructor(id))
            .collect()
    }
}

/// The abbreviations of the subjects `courses` are listed under, by code,
/// read at once for all of them.
pub(super) async fn abbreviations<'a>(
    db: &Database,
    courses: impl Iterator<Item = &'a Course>,
) -> Result<HashMap<String, String>, Status> {
    let mut codes: Vec<&str> = courses
        .flat_map(|c| c.subjects.iter().map(String::as_str))
        .collect();
    codes.sort_unstable();
    codes.dedup();
    Ok(subjects::existing(db, &codes)
        .await?
        .into_iter()
        .map(|s| (s.code, s.abbreviation))
        .collect())
}

/// The summaries of `courses`, by ID, read at once for all of them.
pub(super) async fn summaries<'a>(
    db: &Database,
    courses: impl Iterator<Item = &'a Course>,
) -> Result<HashMap<String, CourseSummary>, Status> {
    Ok(course_summaries::batch_get(db, courses.map(|c| c.id.as_str())).await?)
}

/// A course's summary as a search card and an explore row show it.
#[derive(Default)]
pub(super) struct WireSummary {
    pub(super) grades: Option<GradeDistribution>,
    pub(super) last_term: Option<Term>,
    pub(super) recent_terms: Vec<Term>,
    pub(super) recent_graded_per_year: f64,
    pub(super) graded_per_year: f64,
}

/// The summary of the course with `id` in `summaries` as its wire fields,
/// all empty for a course without one.
pub(super) fn wire_summary(
    id: &str,
    summaries: &HashMap<String, CourseSummary>,
) -> Result<WireSummary, Status> {
    let Some(summary) = summaries.get(id) else {
        return Ok(WireSummary::default());
    };
    let term = |code| wire_term(DataTerm::new(code));
    Ok(WireSummary {
        grades: Some(grades::distribution(&summary.distribution)?),
        last_term: Some(term(summary.last_term_code)?),
        recent_terms: summary
            .recent_term_codes
            .iter()
            .map(|&code| term(code))
            .collect::<Result<_, _>>()?,
        recent_graded_per_year: summary.recent_graded_per_year,
        graded_per_year: summary.graded_per_year,
    })
}

/// A course's codes, such as `COMP SCI 577`, one per subject it was ever
/// listed under, by abbreviation.
pub(super) fn codes(course: &Course, abbreviations: &HashMap<String, String>) -> Vec<String> {
    codes_under(&course.subjects, course, abbreviations)
}

/// A course's codes in its latest term, the course page's heading listing
/// first, from `latest_subjects` ([`course_page::latest_subjects`]): a code
/// it no longer has would name a course a student can't find.
///
/// [`course_page::latest_subjects`]: crate::data::queries::course_page::latest_subjects
pub(super) fn latest_codes(
    course: &Course,
    latest_subjects: &HashMap<String, Vec<String>>,
    abbreviations: &HashMap<String, String>,
) -> Vec<String> {
    let subjects = latest_subjects.get(&course.id).unwrap_or(&course.subjects);
    codes_under(subjects, course, abbreviations)
}

fn codes_under(
    subjects: &[String],
    course: &Course,
    abbreviations: &HashMap<String, String>,
) -> Vec<String> {
    subjects
        .iter()
        .map(|code| {
            let abbreviation = abbreviations
                .get(code)
                .map_or(code.as_str(), String::as_str);
            format!("{abbreviation} {}", course.number)
        })
        .collect()
}

/// How many pages `total` items make, `per_page` a page, at least 1.
pub(super) fn page_count(total: i64, per_page: usize) -> i64 {
    let per_page = i64::try_from(per_page).unwrap_or(i64::MAX);
    ((total + per_page - 1) / per_page).max(1)
}

/// The offset of the 1-based `page` of `per_page` items; 0 or less is the
/// first.
pub(super) fn offset(page: i32, per_page: usize) -> usize {
    usize::try_from(page.max(1) - 1)
        .unwrap_or(0)
        .saturating_mul(per_page)
}
