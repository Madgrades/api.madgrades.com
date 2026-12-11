//! Shared grade-distribution formatting and site-link helpers for MCP answers.

use serde::Serialize;

use crate::{
    config::SiteLinks,
    data::queries::course_page::GpaCounts,
    proto::madgrades::v2::{Course, GpaGradeCounts},
};

/// Something by each A to F grade.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(super) struct Letters<T> {
    #[serde(rename = "A")]
    pub(super) a: T,
    #[serde(rename = "AB")]
    pub(super) ab: T,
    #[serde(rename = "B")]
    pub(super) b: T,
    #[serde(rename = "BC")]
    pub(super) bc: T,
    #[serde(rename = "C")]
    pub(super) c: T,
    #[serde(rename = "D")]
    pub(super) d: T,
    #[serde(rename = "F")]
    pub(super) f: T,
}

/// An A to F grade distribution.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Grades {
    /// How many A to F grades there are.
    pub(super) graded: i64,
    pub(super) gpa: Option<f64>,
    pub(super) counts: Letters<i64>,
    /// Each grade's share of `graded`, in percent.
    pub(super) percent: Letters<f64>,
}

impl Grades {
    pub(super) fn new(counts: &GpaGradeCounts) -> Option<Self> {
        let counts = GpaCounts {
            a: counts.a,
            ab: counts.ab,
            b: counts.b,
            bc: counts.bc,
            c: counts.c,
            d: counts.d,
            f: counts.f,
        };
        let graded = counts.graded();
        #[expect(clippy::cast_precision_loss, reason = "a percentage to show")]
        let percent = |count: i64| round(100.0 * count as f64 / graded as f64, 1);
        (graded > 0).then(|| Self {
            graded,
            gpa: counts.gpa().map(|gpa| round(gpa, 2)),
            counts: Letters {
                a: counts.a,
                ab: counts.ab,
                b: counts.b,
                bc: counts.bc,
                c: counts.c,
                d: counts.d,
                f: counts.f,
            },
            percent: Letters {
                a: percent(counts.a),
                ab: percent(counts.ab),
                b: percent(counts.b),
                bc: percent(counts.bc),
                c: percent(counts.c),
                d: percent(counts.d),
                f: percent(counts.f),
            },
        })
    }

    /// "GPA 3.19 from 1555 A to F grades (33% A)".
    pub(super) fn describe(&self) -> String {
        match self.gpa {
            Some(gpa) => format!(
                "GPA {gpa:.2} from {} A to F grades ({:.0}% A)",
                self.graded, self.percent.a
            ),
            None => "no A to F grades".to_owned(),
        }
    }
}

pub(super) fn grades(counts: Option<&GpaGradeCounts>) -> Option<Grades> {
    counts.and_then(Grades::new)
}

/// `value` rounded to `places` decimal places, to keep answers short.
pub(super) fn round(value: f64, places: i32) -> f64 {
    let scale = 10_f64.powi(places);
    (value * scale).round() / scale
}

/// A page an answer links, and where that page shows how its GPA is
/// calculated and which Registrar reports it sums.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(in crate::services::mcp) struct PageLink {
    pub(in crate::services::mcp) url: String,
    /// The page's Sources: the weighted GPA formula and each term's
    /// Registrar PDF page and CSV rows. v1 pages have none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::services::mcp) sources_url: Option<String>,
}

impl PageLink {
    pub(in crate::services::mcp) fn new(site: Site<'_>, url: String) -> Self {
        let sources_url = match site.links {
            SiteLinks::V2 => Some(format!("{url}#sources")),
            SiteLinks::V1 => None,
        };
        Self { url, sources_url }
    }
}

/// The links an answer gives, to madgrades.com's pages, in the style of the
/// site's version.
#[derive(Clone, Copy, Debug)]
pub(in crate::services::mcp) struct Site<'a> {
    pub(in crate::services::mcp) url: &'a str,
    pub(in crate::services::mcp) links: SiteLinks,
}

impl Site<'_> {
    /// The line every answer ends with, ready to cite as it is.
    pub(in crate::services::mcp) fn source(&self) -> String {
        format!(
            "Source: Madgrades ({}), from UW–Madison's public grade distribution \
             reports; not an official record.",
            self.url
        )
    }

    /// The ID the site's course pages know `course` by: v1 knows a course
    /// that has legacy IDs by the oldest of them.
    fn course_id<'c>(&self, course: &'c Course) -> &'c str {
        let id = course.name.trim_start_matches("courses/");
        match self.links {
            SiteLinks::V2 => id,
            SiteLinks::V1 => course.legacy_ids.first().map_or(id, String::as_str),
        }
    }

    /// The ID the site knows an instructor by: v1's are numbers, without
    /// v2's leading zeros.
    fn instructor_id(&self, name: &str) -> String {
        let id = name.trim_start_matches("instructors/");
        match self.links {
            SiteLinks::V2 => id.to_owned(),
            SiteLinks::V1 => id
                .parse::<u64>()
                .map_or_else(|_| id.to_owned(), |n| n.to_string()),
        }
    }

    /// A course's page, showing `instructor` and `term` if they're given.
    pub(super) fn course(
        &self,
        course: &Course,
        instructor: Option<&str>,
        term: Option<&str>,
    ) -> String {
        let mut query = Vec::new();
        if let Some(instructor) = instructor {
            query.push(format!("instructorId={}", self.instructor_id(instructor)));
        }
        if let Some(term) = term {
            query.push(format!("termCode={}", term.trim_start_matches("terms/")));
        }
        let query = if query.is_empty() {
            String::new()
        } else {
            format!("?{}", query.join("&"))
        };
        format!("{}/courses/{}{query}", self.url, self.course_id(course))
    }

    /// Two courses side by side.
    pub(super) fn comparison(&self, first: &Course, second: &Course) -> String {
        format!(
            "{}?compareWith={}",
            self.course(first, None, None),
            self.course_id(second)
        )
    }

    /// An instructor's page, or in v1, which has none, the courses they
    /// taught.
    pub(super) fn instructor(&self, name: &str) -> String {
        let id = self.instructor_id(name);
        match self.links {
            SiteLinks::V2 => format!("{}/instructors/{id}", self.url),
            SiteLinks::V1 => format!("{}/search?instructors%5B%5D={id}", self.url),
        }
    }

    /// A subject's page, or in v1, which has none, its courses.
    pub(super) fn subject(&self, name: &str) -> String {
        let code = name.trim_start_matches("subjects/");
        match self.links {
            SiteLinks::V2 => format!("{}/subjects/{code}", self.url),
            SiteLinks::V1 => format!("{}/search?subjects%5B%5D={code}", self.url),
        }
    }
}
