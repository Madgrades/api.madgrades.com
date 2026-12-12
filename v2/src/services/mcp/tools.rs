//! The MCP server's tools, each a few calls to the services' methods.

use rmcp::{
    ErrorData, handler::server::wrapper::Parameters, model::CallToolResult, schemars::JsonSchema,
    tool, tool_router,
};
use serde::Deserialize;

use super::{
    Madgrades,
    answers::{
        self, ComparedCourse, Comparison, CourseDetail, CourseGrades, CourseItem, CourseSearch,
        InstructorDetail, InstructorItem, InstructorSearch, Site, SubjectDetail, SubjectItem,
        SubjectList,
    },
    course_codes,
    resolve::{self, CourseRef, Failure, Lookup},
    short_data_terms,
};
use crate::proto::madgrades::v2::CoursePageSelection;

/// How many results a search returns unless asked for another number.
const DEFAULT_LIMIT: u32 = 10;

/// The most results a search or list returns, to keep answers small.
const MAX_LIMIT: u32 = 25;

/// How many subjects `list_subjects` returns unless asked for another number.
const DEFAULT_SUBJECT_LIMIT: u32 = 25;

/// The most subjects `list_subjects` returns.
const MAX_SUBJECT_LIMIT: u32 = 250;

/// The most courses `compare_courses` compares.
const MAX_COMPARED: usize = 5;

/// A requested number of results, within 1 and [`MAX_LIMIT`].
fn limit(requested: Option<u32>) -> i32 {
    let limit = requested.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    i32::try_from(limit).unwrap_or(1)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub(super) struct CourseSearchInput {
    /// What to search for: a course code such as "comp sci 300" or "CS 577",
    /// or title words such as "organic chemistry". Typos are fine. May be
    /// omitted when filtering by subject, level, or recent_only.
    #[serde(default)]
    query: String,
    /// Optional subject filter: an abbreviation such as "COMP SCI" or "PSYCH",
    /// a name such as "Psychology", or a code such as "820".
    subject: Option<String>,
    /// Optional course level filter: a 100-level band ("100" through "900") or
    /// one of "intro" (100-299), "intermediate" (300-499), "advanced"
    /// (500-699), "undergrad" (100-699), or "grad" (700-999).
    level: Option<String>,
    /// When true, only return courses offered in the last 3 academic years.
    #[serde(default)]
    recent_only: bool,
    /// How many results to return, 10 by default and at most 25.
    #[schemars(range(min = 1, max = 25))]
    limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub(super) struct InstructorSearchInput {
    /// What to search for: an instructor's name or part of one. Typos are fine.
    query: String,
    /// How many results to return, 10 by default and at most 25.
    #[schemars(range(min = 1, max = 25))]
    limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub(super) struct ListSubjectsInput {
    /// Optional filter to match subject abbreviations or names, such as
    /// "engineering" or "data". Without it, returns subjects sorted
    /// alphabetically by abbreviation.
    query: Option<String>,
    /// How many subjects to return, 25 by default and at most 250.
    #[schemars(range(min = 1, max = 250))]
    limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub(super) struct CourseInput {
    /// The course: a code such as "COMP SCI 300", "MATH 221" or "CS 577",
    /// a title such as "Programming II", or a course ID.
    course: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub(super) struct CourseGradesInput {
    /// The course: a code such as "COMP SCI 300", a title, or a course ID.
    course: String,
    /// A term to show, such as "Fall 2024" or its code "1252". Without it,
    /// every term, with a GPA for each.
    term: Option<String>,
    /// An instructor of the course to show, by name, such as "Renault", or
    /// ID. Without it, every instructor.
    instructor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub(super) struct InstructorInput {
    /// The instructor: a name such as "Marc Renault" or "renault", or an
    /// instructor ID.
    instructor: String,
}

/// How to sort a subject's courses.
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub(super) enum SubjectSort {
    /// The most A to F grades first: the biggest courses.
    #[default]
    MostGraded,
    /// The highest GPA first. Small courses with few grades often lead.
    HighestGpa,
    /// The lowest GPA first.
    LowestGpa,
}

impl SubjectSort {
    fn order_by(self) -> &'static str {
        match self {
            Self::MostGraded => "graded desc",
            Self::HighestGpa => "gpa desc",
            Self::LowestGpa => "gpa",
        }
    }

    fn described(self) -> &'static str {
        match self {
            Self::MostGraded => "most graded",
            Self::HighestGpa => "highest GPA",
            Self::LowestGpa => "lowest GPA",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub(super) struct SubjectInput {
    /// The subject: an abbreviation such as "COMP SCI" or "MATH", a name
    /// such as "Computer Sciences", or a code such as "266".
    subject: String,
    /// How to sort its courses: "most_graded" (the default), "highest_gpa"
    /// or "lowest_gpa".
    #[serde(default)]
    sort: SubjectSort,
    /// How many of its courses to return, 10 by default and at most 25.
    #[schemars(range(min = 1, max = 25))]
    limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub(super) struct CompareInput {
    /// 2 to 5 courses, such as a planned schedule's "COMP SCI 300", "MATH
    /// 222" and "STAT 302": each a code, a title, or a course ID.
    courses: Vec<String>,
}

#[tool_router(vis = "pub(super)")]
impl Madgrades {
    fn site(&self) -> Site<'_> {
        Site {
            url: &self.state.site,
            links: self.state.site_links,
        }
    }

    fn lookup(&self) -> Lookup<'_> {
        Lookup { state: &self.state }
    }

    #[tool(
        description = concat!(
            "Search UW-Madison courses by code, title words, topic, subject, level, or \
             recency, with each course's GPA, grade count, last term, and recent students \
             per year. Matches typos and nicknames such as \"CS\". ",
            course_codes!(),
            " ",
            short_data_terms!()
        ),
        annotations(
            title = "Search courses",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn search_courses(
        &self,
        Parameters(CourseSearchInput {
            query,
            subject,
            level,
            recent_only,
            limit: n,
        }): Parameters<CourseSearchInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let result = async {
            let trimmed_query = query.trim();
            if trimmed_query.is_empty() && subject.is_none() && level.is_none() && !recent_only {
                return Err(Failure::NoMatch(
                    "Provide a query or at least one filter (subject, level, or recent_only)."
                        .to_owned(),
                ));
            }
            let lookup = self.lookup();
            let subjects = lookup.subjects().await?;
            let subject_name = match subject.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(s) => Some(lookup.subject(s, &subjects).await?),
                None => None,
            };
            let level_range = level
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(resolve::parse_level)
                .transpose()?;
            let (courses, total) = lookup
                .search_courses_filtered(
                    trimmed_query,
                    subject_name.as_deref(),
                    level_range,
                    recent_only,
                    limit(n),
                )
                .await?;
            let summaries = lookup.course_summaries(&courses).await?;
            let items = courses
                .iter()
                .map(|c| CourseItem::new(c, &subjects, summaries.get(&c.name), self.site()))
                .collect();
            Ok::<_, Failure>(CourseSearch::new(trimmed_query, total, items))
        }
        .await;
        match result {
            Ok(search) => answers::answer(self.site(), &search.summary(), &search),
            Err(error) => answers::failure(error),
        }
    }

    #[tool(
        description = concat!(
            "A UW-Madison course's grades across every term: its title, cross-listed \
             codes, A to F grade distribution and GPA, the terms with grades (each with \
             its GPA) and the instructors who gave the most grades, with their GPA in \
             the course: how hard it's graded and who teaches it. ",
            course_codes!(),
            " ",
            short_data_terms!()
        ),
        annotations(
            title = "Get a course",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn get_course(
        &self,
        Parameters(CourseInput { course }): Parameters<CourseInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let result = async {
            let lookup = self.lookup();
            let subjects = lookup.subjects().await?;
            let name = lookup
                .course(&CourseRef::parse(&course)?, &subjects)
                .await?;
            let page = lookup.course_page(&name, None).await?;
            Ok::<_, Failure>(CourseDetail::new(&page, &subjects, self.site()))
        }
        .await;
        match result {
            Ok(detail) => answers::answer(self.site(), &detail.summary(), &detail),
            Err(error) => answers::failure(error),
        }
    }

    #[tool(
        description = concat!(
            "A UW-Madison course's A to F grade distribution and GPA in one term, from \
             one instructor, or both, such as \"CHEM 103\" taught by \"Smith\" in \"Fall \
             2024\", for picking an instructor or section. Without a term, it lists the \
             GPA term by term. ",
            course_codes!(),
            " ",
            short_data_terms!()
        ),
        annotations(
            title = "Get a course's grades",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn get_course_grades(
        &self,
        Parameters(input): Parameters<CourseGradesInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let result = async {
            let lookup = self.lookup();
            let subjects = lookup.subjects().await?;
            let name = lookup
                .course(&CourseRef::parse(&input.course)?, &subjects)
                .await?;
            let whole = lookup.course_page(&name, None).await?;
            let selection = CoursePageSelection {
                instructor: input
                    .instructor
                    .as_deref()
                    .map(|i| resolve::course_instructor(&whole, i))
                    .transpose()?
                    .unwrap_or_default(),
                term: input
                    .term
                    .as_deref()
                    .map(|t| resolve::course_term(&whole, t))
                    .transpose()?
                    .unwrap_or_default(),
            };
            let asked = selection.clone();
            let page = if asked == CoursePageSelection::default() {
                whole
            } else {
                lookup.course_page(&name, Some(selection)).await?
            };
            // The page drops an instructor who has no grades in the term.
            if page.selection.as_ref() != Some(&asked) {
                return Err(Failure::NoMatch(
                    "That instructor has no grades in the course in that term.".to_owned(),
                ));
            }
            Ok(CourseGrades::new(&page, &subjects, self.site()))
        }
        .await;
        match result {
            Ok(grades) => answers::answer(self.site(), &grades.summary(), &grades),
            Err(error) => answers::failure(error),
        }
    }

    #[tool(
        description = concat!(
            "Search UW-Madison instructors by name, best match first, with each one's GPA \
             across every course they taught and how many A to F grades it rests on. ",
            short_data_terms!()
        ),
        annotations(
            title = "Search instructors",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn search_instructors(
        &self,
        Parameters(InstructorSearchInput { query, limit: n }): Parameters<InstructorSearchInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let result = self.lookup().search_instructors(&query, limit(n)).await;
        match result {
            Ok(found) => {
                let items = found
                    .iter()
                    .map(|i| InstructorItem::new(i, self.site()))
                    .collect();
                let search = InstructorSearch::new(&query, items);
                answers::answer(self.site(), &search.summary(), &search)
            }
            Err(status) => answers::failure(status.into()),
        }
    }

    #[tool(
        description = concat!(
            "A UW-Madison instructor's grades: their A to F distribution and GPA across \
             everything they taught, their first and last terms, and every course they \
             taught with their GPA in it. Finds them by name, and lists other instructors \
             whose names also match. ",
            short_data_terms!()
        ),
        annotations(
            title = "Get an instructor",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn get_instructor(
        &self,
        Parameters(InstructorInput { instructor }): Parameters<InstructorInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let result = async {
            let lookup = self.lookup();
            let (name, others) = lookup.instructor(&instructor).await?;
            let page = lookup.instructor_page(&name).await?;
            let subjects = lookup.subjects().await?;
            Ok::<_, Failure>(InstructorDetail::new(
                &page,
                &others,
                &subjects,
                self.site(),
            ))
        }
        .await;
        match result {
            Ok(detail) => answers::answer(self.site(), &detail.summary(), &detail),
            Err(error) => answers::failure(error),
        }
    }

    #[tool(
        description = concat!(
            "List UW-Madison subjects (departments) with their abbreviations and full \
             names, optionally filtered by keyword such as \"engineering\" or \"data\". ",
            short_data_terms!()
        ),
        annotations(
            title = "List subjects",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn list_subjects(
        &self,
        Parameters(ListSubjectsInput { query, limit: n }): Parameters<ListSubjectsInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let result = async {
            let lookup = self.lookup();
            let subjects = lookup.subjects().await?;
            let cap = usize::try_from(
                n.unwrap_or(DEFAULT_SUBJECT_LIMIT)
                    .clamp(1, MAX_SUBJECT_LIMIT),
            )
            .unwrap_or(25);
            let (matched, total) = lookup
                .filter_subjects(query.as_deref(), &subjects, cap)
                .await?;
            let items = matched
                .iter()
                .map(|s| SubjectItem::new(s, self.site()))
                .collect();
            Ok::<_, Failure>(SubjectList::new(query.as_deref(), total, items))
        }
        .await;
        match result {
            Ok(list) => answers::answer(self.site(), &list.summary(), &list),
            Err(error) => answers::failure(error),
        }
    }

    #[tool(
        description = concat!(
            "A UW-Madison subject (department), such as COMP SCI or MATH: its A to F \
             distribution and GPA across all its courses, how many courses it has, and \
             its top courses, by most grades given or by GPA. ",
            short_data_terms!()
        ),
        annotations(
            title = "Get a subject",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn get_subject(
        &self,
        Parameters(input): Parameters<SubjectInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let result = async {
            let lookup = self.lookup();
            let subjects = lookup.subjects().await?;
            let name = lookup.subject(&input.subject, &subjects).await?;
            let page = lookup
                .subject_page(&name, input.sort.order_by(), limit(input.limit))
                .await?;
            let summaries = lookup.course_summaries(&page.courses).await?;
            Ok::<_, Failure>(SubjectDetail::new(
                &page,
                input.sort.described(),
                &subjects,
                &summaries,
                self.site(),
            ))
        }
        .await;
        match result {
            Ok(detail) => answers::answer(self.site(), &detail.summary(), &detail),
            Err(error) => answers::failure(error),
        }
    }

    #[tool(
        description = concat!(
            "Compare 2 to 5 UW-Madison courses side by side, such as a planned \
             semester schedule, to see which class is easier or how hard the semester \
             looks: each one's A to F distribution, GPA, grade counts, recent students \
             per year, and terms, with a link to each course's madgrades.com page. ",
            course_codes!(),
            " ",
            short_data_terms!()
        ),
        annotations(
            title = "Compare courses",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn compare_courses(
        &self,
        Parameters(CompareInput { courses }): Parameters<CompareInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let result = async {
            if !(2..=MAX_COMPARED).contains(&courses.len()) {
                return Err(Failure::NoMatch(format!(
                    "A comparison takes 2 to {MAX_COMPARED} courses, not {}.",
                    courses.len()
                )));
            }
            let lookup = self.lookup();
            let subjects = lookup.subjects().await?;
            let mut pages = Vec::with_capacity(courses.len());
            for course in &courses {
                let name = lookup.course(&CourseRef::parse(course)?, &subjects).await?;
                let page = lookup.course_page(&name, None).await?;
                pages.push(page);
            }
            let course_protos: Vec<_> = pages.iter().filter_map(|p| p.course.clone()).collect();
            let summaries = lookup.course_summaries(&course_protos).await?;
            let compared = pages
                .iter()
                .map(|page| {
                    let key = page.course.as_ref().map_or_default(|c| c.name.as_str());
                    ComparedCourse::new(page, &subjects, summaries.get(key), self.site())
                })
                .collect();
            Ok(Comparison::new(compared, self.site()))
        }
        .await;
        match result {
            Ok(comparison) => answers::answer(self.site(), &comparison.summary(), &comparison),
            Err(error) => answers::failure(error),
        }
    }
}
