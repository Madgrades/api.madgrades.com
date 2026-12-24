//! `ExplorePageService`: madgrades.com's explore pages in one call, shaped as
//! the page shows them, so the site renders without processing data. Only
//! the site key may call it (`accounts::auth`).

#[cfg(test)]
mod tests;

use tonic::{Request, Response, Status};

use super::{
    grades, int32, names,
    page_filters::{self, Filters, Picked},
    respond,
    term::wire_term,
};
use crate::{
    AppState,
    data::{
        Database,
        queries::{
            GradeTotals, ListRequest, courses, instructors, subjects, terms,
            terms::Term as DataTerm,
        },
    },
    proto::madgrades::v2::{
        ExploreEntity, ExploreRow, ExploreSort, ShowExplorePageRequest, ShowExplorePageResponse,
        Term, explore_page_service_server,
    },
};

/// The explore table's rows a page, as madgrades.com shows them.
const ROWS_PER_PAGE: usize = 15;

/// `ExplorePageService`, which reads the current course data.
pub(super) struct ExplorePageService {
    pub(super) state: AppState,
}

/// What a page lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entity {
    Courses,
    Instructors,
    Subjects,
}

/// The fewest A to F grades a row has, in all and per grade report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Minimums {
    graded: u32,
    average_graded: u32,
}

impl Entity {
    /// madgrades.com's minimums, which hide small classes unless instructors
    /// are picked, as v1's explore pages did.
    fn default_minimums(self) -> Minimums {
        let (graded, average_graded) = match self {
            Self::Courses => (1500, 25),
            Self::Instructors => (500, 25),
            Self::Subjects => (500, 1),
        };
        Minimums {
            graded,
            average_graded,
        }
    }
}

/// An explore page's request, parsed.
struct Page {
    entity: Entity,
    order_by: String,
    filters: Filters,
    min_graded: Option<u32>,
    min_average_graded: Option<u32>,
    offset: usize,
}

impl Page {
    fn parse(request: &ShowExplorePageRequest) -> Result<Self, Status> {
        let entity = match ExploreEntity::try_from(request.entity) {
            Ok(ExploreEntity::Courses) => Entity::Courses,
            Ok(ExploreEntity::Instructors) => Entity::Instructors,
            Ok(ExploreEntity::Subjects) => Entity::Subjects,
            Ok(ExploreEntity::Unspecified) | Err(_) => {
                return Err(Status::invalid_argument(
                    "entity must be courses, instructors or subjects.",
                ));
            }
        };
        let field = match ExploreSort::try_from(request.sort) {
            Ok(ExploreSort::Unspecified) => "graded",
            Ok(ExploreSort::Gpa) => "gpa",
            Ok(ExploreSort::AverageGraded) => "average_graded",
            Ok(ExploreSort::Name) => "display_name",
            Ok(ExploreSort::Courses) => "courses",
            Ok(ExploreSort::LastTerm) => "last_term",
            Err(_) => return Err(Status::invalid_argument("sort isn't a sort.")),
        };
        if entity == Entity::Courses && matches!(field, "display_name" | "courses" | "last_term") {
            return Err(Status::invalid_argument(
                "Courses sort by graded, gpa or average_graded.",
            ));
        }
        let direction = if request.ascending { "" } else { " desc" };
        let minimum = |name: &str, value: Option<i32>| {
            value
                .map(|v| {
                    u32::try_from(v)
                        .map_err(|_| Status::invalid_argument(format!("{name} can't be negative.")))
                })
                .transpose()
        };
        // Subjects are listed by their own totals, unfiltered.
        let filters = if entity == Entity::Subjects {
            Filters::none()
        } else {
            Filters::parse(&request.subjects, &request.instructors)?
        };
        Ok(Self {
            entity,
            order_by: format!("{field}{direction}"),
            filters,
            min_graded: minimum("min_graded", request.min_graded)?,
            min_average_graded: minimum("min_average_graded", request.min_average_graded)?,
            offset: page_filters::offset(request.page, ROWS_PER_PAGE),
        })
    }

    /// The minimums to apply: the request's, or else the defaults, which
    /// are 0 once instructors are picked.
    fn minimums(&self, picked: &Picked) -> Minimums {
        let defaults = if picked.instructor_ids.is_empty() {
            self.entity.default_minimums()
        } else {
            Minimums {
                graded: 0,
                average_graded: 0,
            }
        };
        Minimums {
            graded: self.min_graded.unwrap_or(defaults.graded),
            average_graded: self.min_average_graded.unwrap_or(defaults.average_graded),
        }
    }
}

#[tonic::async_trait]
impl explore_page_service_server::ExplorePageService for ExplorePageService {
    async fn show_explore_page(
        &self,
        request: Request<ShowExplorePageRequest>,
    ) -> Result<Response<ShowExplorePageResponse>, Status> {
        let request = request.into_inner();
        let page = Page::parse(&request)?;
        respond(
            &self.state,
            "madgrades.v2.ExplorePageService/ShowExplorePage",
            &request,
            async |db| show(db, &page).await,
        )
        .await
    }
}

async fn show(db: &Database, page: &Page) -> Result<ShowExplorePageResponse, Status> {
    let (picked, first_term) = tokio::try_join!(page.filters.read(db), first_term(db))?;
    let minimums = page.minimums(&picked);
    let list = ListRequest::built(page.offset, ROWS_PER_PAGE, &page.order_by)?
        .at_least("graded", minimums.graded)
        .at_least("average_graded", minimums.average_graded);
    let (rows, total) = match page.entity {
        Entity::Courses => course_rows(db, &list, &picked).await?,
        Entity::Instructors => instructor_rows(db, &list, &picked).await?,
        Entity::Subjects => subject_rows(db, &list).await?,
    };
    let total = total.unwrap_or_default();
    Ok(ShowExplorePageResponse {
        rows,
        total_count: int32("total_count", total)?,
        page_count: int32("page_count", page_filters::page_count(total, ROWS_PER_PAGE))?,
        subjects: picked.subjects,
        instructors: picked.instructors,
        first_term,
    })
}

async fn course_rows(
    db: &Database,
    list: &ListRequest,
    picked: &Picked,
) -> Result<(Vec<ExploreRow>, Option<i64>), Status> {
    let list = list
        .clone()
        .any_of("subjects", &picked.subject_names)
        .any_of("instructors", &picked.instructor_names());
    let found = courses::list(db, &list).await?;
    let (abbreviations, summaries) = tokio::try_join!(
        page_filters::abbreviations(db, found.items.iter()),
        page_filters::summaries(db, found.items.iter()),
    )?;
    let rows = found
        .items
        .iter()
        .map(|c| {
            let summary = page_filters::wire_summary(&c.id, &summaries)?;
            Ok(ExploreRow {
                grades: summary.grades,
                last_term: summary.last_term,
                recent_terms: summary.recent_terms,
                #[expect(deprecated, reason = "the site reads it until it switches")]
                recent_graded_per_year: summary.recent_graded_per_year,
                graded_per_year: summary.graded_per_year,
                ..row(
                    names::course(&c.id),
                    c.code.clone(),
                    c.title.clone(),
                    page_filters::codes(c, &abbreviations),
                    &c.grades,
                )?
            })
        })
        .collect::<Result<_, Status>>()?;
    Ok((rows, found.total_size))
}

async fn instructor_rows(
    db: &Database,
    list: &ListRequest,
    picked: &Picked,
) -> Result<(Vec<ExploreRow>, Option<i64>), Status> {
    let list = list.clone().any_of("subjects", &picked.subject_names);
    let found = if picked.instructor_ids.is_empty() {
        instructors::list(db, &list).await?
    } else {
        instructors::list_among(db, &list, &picked.instructor_ids).await?
    };
    let ids = || found.items.iter().map(|i| i.id.as_str());
    let (distributions, activity) = tokio::try_join!(
        instructors::distributions(db, ids()),
        instructors::activity(db, ids()),
    )?;
    let rows = found
        .items
        .into_iter()
        .map(|i| {
            let distribution = distributions
                .get(&i.id)
                .map(grades::distribution)
                .transpose()?;
            let activity = activity.get(&i.id).copied().unwrap_or_default();
            Ok(ExploreRow {
                grades: distribution,
                course_count: int32("course_count", activity.course_count)?,
                last_term: activity.last_term_code.map(wire_term_code).transpose()?,
                ..row(
                    names::instructor(&i.id),
                    i.code,
                    i.display_name,
                    Vec::new(),
                    &i.grades,
                )?
            })
        })
        .collect::<Result<_, Status>>()?;
    Ok((rows, found.total_size))
}

async fn subject_rows(
    db: &Database,
    list: &ListRequest,
) -> Result<(Vec<ExploreRow>, Option<i64>), Status> {
    let found = subjects::list(db, list).await?;
    let codes = || found.items.iter().map(|s| s.code.as_str());
    let (distributions, activity) = tokio::try_join!(
        subjects::distributions(db, codes()),
        subjects::activity(db, codes()),
    )?;
    let rows = found
        .items
        .into_iter()
        .map(|s| {
            let distribution = distributions
                .get(&s.code)
                .map(grades::distribution)
                .transpose()?;
            let activity = activity.get(&s.code).copied().unwrap_or_default();
            Ok(ExploreRow {
                grades: distribution,
                course_count: int32("course_count", activity.course_count)?,
                last_term: activity.last_term_code.map(wire_term_code).transpose()?,
                ..row(
                    names::subject(&s.code),
                    String::new(),
                    s.display_name,
                    Vec::new(),
                    &s.grades,
                )?
            })
        })
        .collect::<Result<_, Status>>()?;
    Ok((rows, found.total_size))
}

fn row(
    resource: String,
    code: String,
    display_name: String,
    codes: Vec<String>,
    grades: &GradeTotals,
) -> Result<ExploreRow, Status> {
    #[expect(
        clippy::cast_precision_loss,
        reason = "counts of grades are far below f64's exact integers"
    )]
    let average_graded = if grades.grade_reports == 0 {
        0.0
    } else {
        grades.graded as f64 / grades.grade_reports as f64
    };
    Ok(ExploreRow {
        resource,
        display_name,
        codes,
        graded: int32("graded", grades.graded)?,
        average_graded,
        gpa: grades.gpa,
        code,
        ..ExploreRow::default()
    })
}

/// The term with `code` as the wire shows it.
fn wire_term_code(code: i64) -> Result<Term, Status> {
    wire_term(DataTerm::new(code))
}

/// The oldest term, the first the totals count.
async fn first_term(db: &Database) -> Result<Option<Term>, Status> {
    let oldest = ListRequest::parse("", 1, "", 0, "name", "")?;
    terms::list(db, &oldest)
        .await?
        .items
        .into_iter()
        .next()
        .map(wire_term)
        .transpose()
}
