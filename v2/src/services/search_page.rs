//! `SearchPageService`: madgrades.com's course search page in one call,
//! shaped as the page shows it, so the site renders without processing data.
//! Only the site key may call it (`accounts::auth`).

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use tonic::{Request, Response, Status};

use super::{
    int32,
    names::{self, CourseName},
    page_filters::{self, Filters},
    respond,
};
use crate::{
    AppState,
    data::{
        Database, Error,
        queries::{ListRequest, course_summaries::CourseSummary, courses},
        search::{self, CourseSearchRequest},
    },
    proto::madgrades::v2::{
        SearchPageCourse, SearchPageSort, ShowSearchPageRequest, ShowSearchPageResponse,
        search_page_service_server,
    },
};

/// The courses a page, as madgrades.com shows them.
const COURSES_PER_PAGE: usize = 25;

/// `SearchPageService`, which reads the current course data.
pub(super) struct SearchPageService {
    pub(super) state: AppState,
}

/// A search page's request, parsed.
struct Page {
    /// The words, trimmed; empty lists every course.
    query: String,
    sort: SearchPageSort,
    filters: Filters,
    offset: usize,
    compare_course: Option<CourseName>,
}

impl Page {
    fn parse(request: &ShowSearchPageRequest) -> Result<Self, Status> {
        Ok(Self {
            query: request.query.trim().to_owned(),
            sort: SearchPageSort::try_from(request.sort)
                .map_err(|_| Status::invalid_argument("sort isn't a sort."))?,
            filters: Filters::parse(&request.subjects, &request.instructors)?,
            offset: page_filters::offset(request.page, COURSES_PER_PAGE),
            compare_course: (!request.compare_course.is_empty())
                .then(|| CourseName::parse("compare_course", &request.compare_course))
                .transpose()?,
        })
    }

    /// The order of the courses: the best match first with words, the most
    /// graded first without, as v1 sorted them, or by number.
    fn order_by(&self) -> &'static str {
        match self.sort {
            SearchPageSort::Unspecified if self.query.is_empty() => "graded desc",
            SearchPageSort::Unspecified => "",
            SearchPageSort::Number => "number",
            SearchPageSort::NumberDescending => "number desc",
        }
    }
}

#[tonic::async_trait]
impl search_page_service_server::SearchPageService for SearchPageService {
    async fn show_search_page(
        &self,
        request: Request<ShowSearchPageRequest>,
    ) -> Result<Response<ShowSearchPageResponse>, Status> {
        let request = request.into_inner();
        let page = Page::parse(&request)?;
        respond(
            &self.state,
            "madgrades.v2.SearchPageService/ShowSearchPage",
            &request,
            async |db| show(db, &page).await,
        )
        .await
    }
}

async fn show(db: &Database, page: &Page) -> Result<ShowSearchPageResponse, Status> {
    // The filters' instructors that exist go into the search, so they're
    // read first; the compared course meanwhile.
    let (picked, compared) = tokio::try_join!(
        page.filters.read(db),
        compared(db, page.compare_course.as_ref())
    )?;
    let list = ListRequest::built(page.offset, COURSES_PER_PAGE, page.order_by())?
        .any_of("subjects", &picked.subject_names)
        .any_of("instructors", &picked.instructor_names());
    let (found, corrected) = if page.query.is_empty() {
        (courses::list(db, &list).await?, None)
    } else {
        let request = CourseSearchRequest::built(&page.query, list)?;
        let (found, corrected) = tokio::try_join!(
            courses::search(db, &request),
            search::corrected_course_query(db, &request),
        )?;
        (found, corrected)
    };
    let shown = || found.items.iter().chain(compared.as_ref());
    let (abbreviations, summaries) = tokio::try_join!(
        page_filters::abbreviations(db, shown()),
        page_filters::summaries(db, shown()),
    )?;
    let total = found.total_size.unwrap_or_default();
    Ok(ShowSearchPageResponse {
        courses: found
            .items
            .iter()
            .map(|c| card(c, &abbreviations, &summaries))
            .collect::<Result<_, _>>()?,
        total_count: int32("total_count", total)?,
        page_count: int32(
            "page_count",
            page_filters::page_count(total, COURSES_PER_PAGE),
        )?,
        subjects: picked.subjects,
        instructors: picked.instructors,
        compare_course: compared
            .as_ref()
            .map(|c| card(c, &abbreviations, &summaries))
            .transpose()?,
        corrected_query: corrected.unwrap_or_default(),
    })
}

/// The compared course, or `None` without one or when it doesn't exist: the
/// page then searches as if there were none.
async fn compared(
    db: &Database,
    course: Option<&CourseName>,
) -> Result<Option<courses::Course>, Status> {
    let Some(course) = course else {
        return Ok(None);
    };
    match courses::get(db, &course.course).await {
        Ok(found) => Ok(Some(found)),
        Err(Error::NotFound(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn card(
    course: &courses::Course,
    abbreviations: &HashMap<String, String>,
    summaries: &HashMap<String, CourseSummary>,
) -> Result<SearchPageCourse, Status> {
    let summary = page_filters::wire_summary(&course.id, summaries)?;
    Ok(SearchPageCourse {
        course: names::course(&course.id),
        title: course.title.clone(),
        codes: page_filters::codes(course, abbreviations),
        code: course.code.clone(),
        grades: summary.grades,
        last_term: summary.last_term,
        recent_terms: summary.recent_terms,
        recent_graded_per_year: summary.recent_graded_per_year,
    })
}
