//! `SearchPageService`: madgrades.com's course search page in one call,
//! shaped as the page shows it, so the site renders without processing data.
//! Only the site key may call it (`accounts::auth`).

#[cfg(test)]
mod description_tests;
#[cfg(test)]
mod ranking_tests;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use tonic::{Request, Response, Status};

use super::{
    int32,
    names::{self, CourseName},
    page_filters::{self, Filters, Picked},
    program::program as wire_program,
    respond,
    subject::subject as wire_subject,
    term::wire_term,
};
use crate::{
    AppState,
    data::{
        Database, Error,
        queries::{
            ListRequest,
            course_summaries::CourseSummary,
            courses::{
                self, Course, InstructorCourseMatch, LevelBands,
                OfferingPattern as DataOfferingPattern, TaughtSort, WhenOffered,
            },
            instructors::{self, SearchInstructor},
            programs::Kind,
            subjects,
            terms::Term as DataTerm,
        },
        search::{self, CourseSearchRequest},
    },
    proto::madgrades::v2::{
        CourseDesignation, MatchedInstructor, OfferingPattern, SearchPageCourse,
        SearchPageInstructor, SearchPagePrograms, SearchPageSort, ShowSearchPageRequest,
        ShowSearchPageResponse, Subject, SuggestRequest, SuggestResponse,
        program::Kind as WireKind, search_page_service_server,
    },
};

/// The courses a page, as madgrades.com shows them.
const COURSES_PER_PAGE: usize = 25;

/// Default and maximum course suggestions returned by `Suggest`.
const DEFAULT_SUGGEST_COURSES: usize = 5;
const MAX_SUGGEST_COURSES: usize = 10;

/// How many subjects and instructors `Suggest` returns, and programs of any
/// kind.
const SUGGEST_ENTITY_LIMIT: usize = 3;

/// How many matching instructors `ShowSearchPage` returns.
const MATCHING_INSTRUCTORS_LIMIT: usize = 5;

/// How many matching programs `ShowSearchPage` returns, and `Suggest` when
/// asked for some kinds: the site then moves majors that take no new students
/// after the others, so the 3 it shows need spares.
const MATCHING_PROGRAMS_LIMIT: usize = 5;

/// The most courses a subject and course number query names. One is usual;
/// a subject named by the start of several abbreviations ("bio") can name a
/// course in each.
const EXACT_MATCHES_LIMIT: usize = 10;

/// `SearchPageService`, which reads the current course data.
pub(super) struct SearchPageService {
    pub(super) state: AppState,
}

/// A search page's request, parsed.
#[derive(Clone)]
struct Page {
    /// The words, trimmed; empty lists every course.
    query: String,
    /// `query` parsed, or `None` when it's empty.
    words: Option<search::Query>,
    sort: SearchPageSort,
    filters: Filters,
    offset: usize,
    compare_course: Option<CourseName>,
    /// Without `designated`, which [`show`] sets from `designations`.
    when: WhenOffered,
    /// The Guide course designations' slugs, which the release's
    /// designations resolve.
    designations: Vec<String>,
    /// Whether to return every designation.
    list_designations: bool,
    /// The kinds of programs to match, or empty for any.
    program_kinds: Vec<Kind>,
}

impl Page {
    fn parse(request: &ShowSearchPageRequest) -> Result<Self, Status> {
        let term_code = match request.term_code {
            0 => None,
            n if n > 0 => Some(i64::from(n)),
            _ => return Err(Status::invalid_argument("term_code can't be negative.")),
        };
        let pattern = match OfferingPattern::try_from(request.offering_pattern) {
            Ok(OfferingPattern::Unspecified) => DataOfferingPattern::Any,
            Ok(OfferingPattern::EveryTerm) => DataOfferingPattern::EveryTerm,
            Ok(OfferingPattern::Fall) => DataOfferingPattern::Fall,
            Ok(OfferingPattern::Spring) => DataOfferingPattern::Spring,
            Ok(OfferingPattern::Summer) => DataOfferingPattern::Summer,
            Err(_) => {
                return Err(Status::invalid_argument(
                    "offering_pattern isn't an offering pattern.",
                ));
            }
        };
        let mut levels = LevelBands::default();
        for &level in &request.levels {
            if !levels.insert(level) {
                return Err(Status::invalid_argument(
                    "levels must be 100, 200, 300, 400, 500, 600, or 700.",
                ));
            }
        }
        let query = request.query.trim().to_owned();
        Ok(Self {
            words: (!query.is_empty())
                .then(|| search::Query::parse(&query))
                .transpose()?,
            query,
            sort: SearchPageSort::try_from(request.sort)
                .map_err(|_| Status::invalid_argument("sort isn't a sort."))?,
            filters: Filters::parse(&request.subjects, &request.instructors)?,
            offset: page_filters::offset(request.page, COURSES_PER_PAGE),
            compare_course: (!request.compare_course.is_empty())
                .then(|| CourseName::parse("compare_course", &request.compare_course))
                .transpose()?,
            when: WhenOffered {
                term_code,
                pattern,
                levels,
                ..WhenOffered::default()
            },
            designations: request.designations.clone(),
            list_designations: request.list_designations,
            program_kinds: program_kinds(&request.program_kinds)?,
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

    fn taught_sort(&self) -> TaughtSort {
        match self.sort {
            SearchPageSort::Unspecified => TaughtSort::Recent,
            SearchPageSort::Number => TaughtSort::Number,
            SearchPageSort::NumberDescending => TaughtSort::NumberDescending,
        }
    }
}

/// A request's `program_kinds`.
fn program_kinds(kinds: &[i32]) -> Result<Vec<Kind>, Status> {
    kinds
        .iter()
        .map(|&kind| match WireKind::try_from(kind) {
            Ok(WireKind::Major) => Ok(Kind::Major),
            Ok(WireKind::Option) => Ok(Kind::Option),
            Ok(WireKind::Certificate) => Ok(Kind::Certificate),
            Ok(WireKind::Minor) => Ok(Kind::Minor),
            Ok(WireKind::Unspecified) | Err(_) => Err(Status::invalid_argument(
                "program_kinds has one that isn't a kind of program.",
            )),
        })
        .collect()
}

/// A parsed `Suggest` request.
struct Suggest {
    query: search::Query,
    /// The query as typed, for the designations it names.
    text: String,
    limit: usize,
    /// The kinds of programs to match, or empty for any.
    program_kinds: Vec<Kind>,
}

impl Suggest {
    fn parse(request: &SuggestRequest) -> Result<Self, Status> {
        let query = search::Query::parse_start(&request.query)?;
        let limit = match request.limit {
            0 => DEFAULT_SUGGEST_COURSES,
            n if n > 0 => usize::try_from(n)
                .unwrap_or(MAX_SUGGEST_COURSES)
                .min(MAX_SUGGEST_COURSES),
            _ => return Err(Status::invalid_argument("limit can't be negative.")),
        };
        Ok(Self {
            query,
            text: request.query.clone(),
            limit,
            program_kinds: program_kinds(&request.program_kinds)?,
        })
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
        Box::pin(respond(
            &self.state,
            "madgrades.v2.SearchPageService/ShowSearchPage",
            &request,
            async |db| show(db, &page).await,
        ))
        .await
    }

    async fn suggest(
        &self,
        request: Request<SuggestRequest>,
    ) -> Result<Response<SuggestResponse>, Status> {
        let request = request.into_inner();
        let req = Suggest::parse(&request)?;
        Box::pin(respond(
            &self.state,
            "madgrades.v2.SearchPageService/Suggest",
            &request,
            async |db| suggest(db, &req).await,
        ))
        .await
    }
}

async fn suggest(db: &Database, req: &Suggest) -> Result<SuggestResponse, Status> {
    let (courses, subjects, instructors, designations, programs) = tokio::try_join!(
        suggest_courses(db, &req.query, req.limit),
        suggest_subjects(db, &req.query),
        suggest_instructors(db, &req.query),
        async { Ok::<_, Status>(db.designations().await?) },
        async { Ok::<_, Status>(db.programs().await?) },
    )?;
    let named = designations.suggest(&req.text);
    // Any kind keeps 3, since a site that names none shows all it gets.
    let programs_limit = if req.program_kinds.is_empty() {
        SUGGEST_ENTITY_LIMIT
    } else {
        MATCHING_PROGRAMS_LIMIT
    };
    Ok(SuggestResponse {
        designations_lead: named.lead,
        designations: wire_designations(&named)?,
        programs: Some(wire_programs(programs.search(
            &req.query,
            &req.program_kinds,
            programs_limit,
        ))?),
        courses,
        subjects,
        instructors,
    })
}

async fn suggest_courses(
    db: &Database,
    query: &search::Query,
    limit: usize,
) -> Result<Vec<SearchPageCourse>, Status> {
    let exact = search::exact_match(db, query).await?;
    let mut exact_ids = exact.map_or_else(Vec::new, |e| e.course_ids);
    exact_ids.truncate(limit);
    let list = ListRequest::built(0, limit.saturating_sub(exact_ids.len()).max(1), "")?;
    let request = CourseSearchRequest::from_query(query.clone(), list);
    let (exact, mut others) = tokio::try_join!(
        async { Ok::<_, Status>(courses::batch_get(db, &exact_ids).await?) },
        async {
            Ok::<_, Status>(
                courses::search_when(db, &request, &WhenOffered::default(), &exact_ids)
                    .await?
                    .page
                    .items,
            )
        },
    )?;
    others.truncate(limit - exact.len());
    let (abbreviations, summaries) = tokio::try_join!(
        page_filters::abbreviations(db, exact.iter().chain(&others)),
        page_filters::summaries(db, exact.iter().chain(&others)),
    )?;
    let exact = exact
        .iter()
        .map(|c| exact_card(c, &abbreviations, &summaries));
    let others = others
        .iter()
        .map(|c| card(c, &abbreviations, &summaries, None));
    exact.chain(others).collect()
}

/// The courses of `exact` that the page's `picked` filters and `when` keep,
/// most graded first. Without filters they're read by ID; with them, as the
/// courses listed under the named subjects with the number, which the
/// filters then narrow as they narrow any list.
async fn exact_courses(
    db: &Database,
    exact: Option<&search::ExactMatch>,
    picked: &Picked,
    when: &WhenOffered,
) -> Result<Vec<Course>, Status> {
    let Some(exact) = exact else {
        return Ok(Vec::new());
    };
    let instructors = picked.instructor_names();
    if picked.subject_names.is_empty() && instructors.is_empty() && *when == WhenOffered::default()
    {
        return Ok(courses::batch_get(db, &exact.course_ids).await?);
    }
    let subjects: Vec<String> = exact
        .subject_codes
        .iter()
        .map(|code| names::subject(code))
        .collect();
    let list = ListRequest::built(0, EXACT_MATCHES_LIMIT, "graded desc")?
        .equal_to("number", &exact.number)
        .any_of("subjects", &subjects)
        .any_of("subjects", &picked.subject_names)
        .any_of("instructors", &instructors);
    Ok(courses::list_when(db, &list, when).await?.items)
}

async fn suggest_subjects(db: &Database, query: &search::Query) -> Result<Vec<Subject>, Status> {
    let ids = search::subjects(db, query, SUGGEST_ENTITY_LIMIT).await?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    subjects::batch_get(db, &ids)
        .await?
        .into_iter()
        .map(wire_subject)
        .collect()
}

async fn suggest_instructors(
    db: &Database,
    query: &search::Query,
) -> Result<Vec<SearchPageInstructor>, Status> {
    let ids = search::instructors(db, query, SUGGEST_ENTITY_LIMIT).await?;
    read_search_instructors(db, &ids).await
}

async fn read_search_instructors(
    db: &Database,
    ids: &[String],
) -> Result<Vec<SearchPageInstructor>, Status> {
    instructors::search_summaries(db, ids)
        .await?
        .into_iter()
        .map(wire_search_instructor)
        .collect()
}

async fn show(db: &Database, page: &Page) -> Result<ShowSearchPageResponse, Status> {
    let release = db.designations().await?;
    let designations = release.named(&page.designations)?;
    let page = &Page {
        when: WhenOffered {
            designated: search::courses_matching(&designations),
            ..page.when.clone()
        },
        ..page.clone()
    };
    // The filters' instructors that exist go into the search, so they're
    // read first; the compared course meanwhile.
    let (picked, compared) = tokio::try_join!(
        page.filters.read(db),
        compared(db, page.compare_course.as_ref())
    )?;
    let mut response = match &page.words {
        None => Box::pin(show_unfiltered(db, page, picked, compared)).await?,
        Some(words) => Box::pin(show_query(db, page, words, picked, compared)).await?,
    };
    if let Some(term_code) = page.when.term_code {
        with_term_graded(db, &mut response, term_code).await?;
    }
    // On the first page, as the exact matches are.
    if let Some(words) = page.words.as_ref().filter(|_| page.offset == 0) {
        let named = release.suggest(&page.query);
        response.matching_designations_lead = named.lead;
        response.matching_designations = wire_designations(&named)?;
        let found =
            db.programs()
                .await?
                .search(words, &page.program_kinds, MATCHING_PROGRAMS_LIMIT);
        response.matching_programs = Some(wire_programs(found)?);
    }
    response.designations = designations
        .into_iter()
        .map(wire_designation)
        .collect::<Result<_, _>>()?;
    if page.list_designations {
        response.all_designations = release
            .all()
            .iter()
            .map(wire_designation)
            .collect::<Result<_, _>>()?;
    }
    Ok(response)
}

/// Sets each course card's `term_graded`: its A to F grades in `term_code`,
/// read for the whole page in one statement.
async fn with_term_graded(
    db: &Database,
    response: &mut ShowSearchPageResponse,
    term_code: i64,
) -> Result<(), Status> {
    let cards = || {
        response
            .courses
            .iter()
            .chain(&response.exact_matches)
            .chain(&response.compare_course)
    };
    let ids: Vec<String> = cards()
        .filter_map(|card| card.course.strip_prefix("courses/").map(str::to_owned))
        .collect();
    let graded = courses::term_graded(db, ids.iter().map(String::as_str), term_code).await?;
    for card in response
        .courses
        .iter_mut()
        .chain(&mut response.exact_matches)
        .chain(&mut response.compare_course)
    {
        let count = card
            .course
            .strip_prefix("courses/")
            .and_then(|id| graded.get(id))
            .copied()
            .unwrap_or_default();
        card.term_graded = Some(int32("term_graded", count)?);
    }
    Ok(())
}

async fn show_unfiltered(
    db: &Database,
    page: &Page,
    picked: Picked,
    compared: Option<Course>,
) -> Result<ShowSearchPageResponse, Status> {
    let list = ListRequest::built(page.offset, COURSES_PER_PAGE, page.order_by())?
        .any_of("subjects", &picked.subject_names)
        .any_of("instructors", &picked.instructor_names());
    // A term's courses without a sort come largest in that term first.
    let found = match (page.sort, page.when.term_code) {
        (SearchPageSort::Unspecified, Some(term_code)) => {
            courses::list_when_by_term_graded(db, &list, &page.when, term_code).await?
        }
        _ => courses::list_when(db, &list, &page.when).await?,
    };
    let total = found.total_size.unwrap_or_default();
    build_response(
        db,
        Vec::new(),
        found.items,
        total,
        picked,
        compared,
        None,
        Vec::new(),
        None,
        &HashMap::new(),
    )
    .await
}

async fn show_query(
    db: &Database,
    page: &Page,
    parsed_query: &search::Query,
    picked: Picked,
    compared: Option<Course>,
) -> Result<ShowSearchPageResponse, Status> {
    let list = ListRequest::built(page.offset, COURSES_PER_PAGE, page.order_by())?
        .any_of("subjects", &picked.subject_names)
        .any_of("instructors", &picked.instructor_names());
    let search_req = CourseSearchRequest::from_query(parsed_query.clone(), list);
    // The courses a subject and number name are found first, so the other
    // matches leave them out on every page; they're shown on the first.
    let exact = search::exact_match(db, parsed_query).await?;
    let exact_ids = exact
        .as_ref()
        .map_or_else(Vec::new, |e| e.course_ids.clone());
    let shown = exact.as_ref().filter(|_| page.offset == 0);
    let (exact, text_result, corrected, matching_ids) = tokio::try_join!(
        exact_courses(db, shown, &picked, &page.when),
        async { Ok(courses::search_when(db, &search_req, &page.when, &exact_ids).await?) },
        async { Ok(search::corrected_course_query(db, &search_req).await?) },
        async { Ok(search::instructors(db, parsed_query, MATCHING_INSTRUCTORS_LIMIT).await?) },
    )?;

    // A subject and number names its course, not an instructor's.
    let top_id = (picked.instructor_ids.is_empty() && exact_ids.is_empty())
        .then(|| matching_ids.first().map(String::as_str))
        .flatten();
    let (matching_instructors, taught) =
        tokio::try_join!(read_search_instructors(db, &matching_ids), async {
            match top_id {
                Some(id) => courses::taught_by(
                    db,
                    id,
                    &picked.subject_codes,
                    &page.when,
                    page.taught_sort(),
                )
                .await
                .map_err(Status::from),
                None => Ok(Vec::new()),
            }
        })?;

    if taught.is_empty() {
        let total = text_result.page.total_size.unwrap_or_default();
        return build_response(
            db,
            exact,
            text_result.page.items,
            total,
            picked,
            compared,
            corrected,
            matching_instructors,
            None,
            &HashMap::new(),
        )
        .await;
    }

    let taught_map: HashMap<String, (i64, i64)> = taught
        .iter()
        .map(|m| (m.course_id.clone(), (m.first_term_code, m.last_term_code)))
        .collect();
    let top_instructor = matching_instructors.first().cloned();
    let (items, total, corrected) = merge_with_taught(
        db,
        page,
        &picked,
        parsed_query,
        text_result,
        &taught,
        &taught_map,
        corrected,
    )
    .await?;

    build_response(
        db,
        Vec::new(),
        items,
        total,
        picked,
        compared,
        corrected,
        matching_instructors,
        top_instructor.as_ref(),
        &taught_map,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "combines course text results and instructor-taught matches in one place"
)]
async fn merge_with_taught(
    db: &Database,
    page: &Page,
    picked: &Picked,
    parsed_query: &search::Query,
    text_result: courses::CourseSearchPage,
    taught: &[InstructorCourseMatch],
    taught_map: &HashMap<String, (i64, i64)>,
    corrected: Option<String>,
) -> Result<(Vec<Course>, i64, Option<String>), Status> {
    let text_total = usize::try_from(text_result.page.total_size.unwrap_or_default()).unwrap_or(0);
    let prefer_instructor = !text_result.has_all_words_match || !text_result.all_words_indexed;
    let corrected = if prefer_instructor { None } else { corrected };

    if text_total == 0 {
        let items = batch_taught_slice(db, taught, page.offset, COURSES_PER_PAGE).await?;
        let total = i64::try_from(taught.len()).unwrap_or(i64::MAX);
        return Ok((items, total, corrected));
    }

    if prefer_instructor {
        return Box::pin(merge_prefer_instructor(
            db,
            page,
            picked,
            parsed_query,
            text_result,
            text_total,
            taught,
            taught_map,
            corrected,
        ))
        .await;
    }

    // Text matches come first, followed by any taught courses not already in
    // the text search results.
    let taught_ids: Vec<String> = taught.iter().map(|m| m.course_id.clone()).collect();
    let in_text: HashSet<String> = if text_total <= COURSES_PER_PAGE && page.offset == 0 {
        text_result
            .page
            .items
            .iter()
            .map(|c| c.id.clone())
            .collect()
    } else {
        courses::matching_ids(
            db,
            parsed_query,
            &picked.subject_names,
            &page.when,
            &taught_ids,
        )
        .await?
        .into_iter()
        .collect()
    };
    let extra_taught: Vec<InstructorCourseMatch> = taught
        .iter()
        .filter(|m| !in_text.contains(&m.course_id))
        .cloned()
        .collect();
    let mut items = text_result.page.items;
    let remaining = COURSES_PER_PAGE.saturating_sub(items.len());
    if remaining > 0 && !extra_taught.is_empty() {
        let extra_offset = page.offset.saturating_sub(text_total);
        items.extend(batch_taught_slice(db, &extra_taught, extra_offset, remaining).await?);
    }
    let total = i64::try_from(text_total.saturating_add(extra_taught.len())).unwrap_or(i64::MAX);
    Ok((items, total, corrected))
}

#[expect(
    clippy::too_many_arguments,
    reason = "merges instructor-first results with remaining text search matches"
)]
async fn merge_prefer_instructor(
    db: &Database,
    page: &Page,
    picked: &Picked,
    parsed_query: &search::Query,
    text_result: courses::CourseSearchPage,
    text_total: usize,
    taught: &[InstructorCourseMatch],
    taught_map: &HashMap<String, (i64, i64)>,
    corrected: Option<String>,
) -> Result<(Vec<Course>, i64, Option<String>), Status> {
    let mut items = batch_taught_slice(db, taught, page.offset, COURSES_PER_PAGE).await?;
    let remaining = COURSES_PER_PAGE.saturating_sub(items.len());
    let text_offset = page.offset.saturating_sub(taught.len());
    let filtered_total = if text_total <= COURSES_PER_PAGE && page.offset == 0 {
        let kept: Vec<Course> = text_result
            .page
            .items
            .into_iter()
            .filter(|c| !taught_map.contains_key(&c.id))
            .collect();
        let count = kept.len();
        items.extend(kept.into_iter().take(remaining));
        count
    } else {
        let taught_ids: Vec<String> = taught.iter().map(|m| m.course_id.clone()).collect();
        let list = ListRequest::built(text_offset, remaining.max(1), page.order_by())?
            .any_of("subjects", &picked.subject_names)
            .any_of("instructors", &picked.instructor_names());
        let req = CourseSearchRequest::from_query(parsed_query.clone(), list);
        let extra = courses::search_when(db, &req, &page.when, &taught_ids).await?;
        let count = usize::try_from(extra.page.total_size.unwrap_or_default()).unwrap_or(0);
        if remaining > 0 {
            items.extend(extra.page.items.into_iter().take(remaining));
        }
        count
    };
    let total = i64::try_from(taught.len().saturating_add(filtered_total)).unwrap_or(i64::MAX);
    Ok((items, total, corrected))
}

async fn batch_taught_slice(
    db: &Database,
    taught: &[InstructorCourseMatch],
    offset: usize,
    limit: usize,
) -> Result<Vec<Course>, Status> {
    let ids: Vec<&str> = taught
        .iter()
        .skip(offset)
        .take(limit)
        .map(|m| m.course_id.as_str())
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(courses::batch_get(db, &ids).await?)
}

#[expect(
    clippy::too_many_arguments,
    reason = "assembles ShowSearchPageResponse from fetched parts"
)]
async fn build_response(
    db: &Database,
    exact: Vec<Course>,
    items: Vec<Course>,
    total: i64,
    picked: Picked,
    compared: Option<Course>,
    corrected: Option<String>,
    matching_instructors: Vec<SearchPageInstructor>,
    top_instructor: Option<&SearchPageInstructor>,
    taught_map: &HashMap<String, (i64, i64)>,
) -> Result<ShowSearchPageResponse, Status> {
    let shown = || exact.iter().chain(&items).chain(compared.as_ref());
    let (abbreviations, summaries) = tokio::try_join!(
        page_filters::abbreviations(db, shown()),
        page_filters::summaries(db, shown()),
    )?;
    let courses = items
        .iter()
        .map(|c| {
            let matched = top_instructor.and_then(|inst| {
                taught_map
                    .get(&c.id)
                    .map(|&(first, last)| wire_matched_instructor(inst, first, last))
            });
            let matched = matched.transpose()?;
            card(c, &abbreviations, &summaries, matched)
        })
        .collect::<Result<_, _>>()?;
    Ok(ShowSearchPageResponse {
        courses,
        total_count: int32("total_count", total)?,
        page_count: int32(
            "page_count",
            page_filters::page_count(total, COURSES_PER_PAGE),
        )?,
        subjects: picked.subjects,
        instructors: picked.instructors,
        compare_course: compared
            .as_ref()
            .map(|c| card(c, &abbreviations, &summaries, None))
            .transpose()?,
        corrected_query: corrected.unwrap_or_default(),
        matching_instructors,
        exact_matches: exact
            .iter()
            .map(|c| exact_card(c, &abbreviations, &summaries))
            .collect::<Result<_, _>>()?,
        designations: Vec::new(),
        all_designations: Vec::new(),
        matching_designations: Vec::new(),
        matching_designations_lead: false,
        matching_programs: None,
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

fn wire_designation(designation: &search::Designation) -> Result<CourseDesignation, Status> {
    Ok(CourseDesignation {
        slug: designation.slug.clone(),
        category: designation.category.clone(),
        value: designation.value.clone(),
        course_count: int32(
            "course_count",
            i64::try_from(designation.course_count()).unwrap_or(i64::MAX),
        )?,
    })
}

fn wire_designations(named: &search::Suggested<'_>) -> Result<Vec<CourseDesignation>, Status> {
    named
        .designations
        .iter()
        .map(|designation| wire_designation(designation))
        .collect()
}

fn wire_programs(found: search::FoundPrograms<'_>) -> Result<SearchPagePrograms, Status> {
    Ok(SearchPagePrograms {
        programs: found
            .programs
            .into_iter()
            .map(|program| wire_program(program.clone()))
            .collect::<Result<_, _>>()?,
        lead: found.lead,
    })
}

fn wire_search_instructor(instructor: SearchInstructor) -> Result<SearchPageInstructor, Status> {
    Ok(SearchPageInstructor {
        instructor: names::instructor(&instructor.id),
        code: instructor.code,
        display_name: instructor.display_name,
        first_term: instructor
            .first_term_code
            .map(|code| wire_term(DataTerm::new(code)))
            .transpose()?,
        last_term: instructor
            .last_term_code
            .map(|code| wire_term(DataTerm::new(code)))
            .transpose()?,
    })
}

fn wire_matched_instructor(
    instructor: &SearchPageInstructor,
    first_term_code: i64,
    last_term_code: i64,
) -> Result<MatchedInstructor, Status> {
    Ok(MatchedInstructor {
        instructor: instructor.instructor.clone(),
        display_name: instructor.display_name.clone(),
        code: instructor.code.clone(),
        first_year: int32("first_year", DataTerm::new(first_term_code).year)?,
        last_year: int32("last_year", DataTerm::new(last_term_code).year)?,
    })
}

fn card(
    course: &courses::Course,
    abbreviations: &HashMap<String, String>,
    summaries: &HashMap<String, CourseSummary>,
    matched_instructor: Option<MatchedInstructor>,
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
        #[expect(deprecated, reason = "the site reads it until it switches")]
        recent_graded_per_year: summary.recent_graded_per_year,
        graded_per_year: summary.graded_per_year,
        matched_instructor,
        exact_match: false,
        term_graded: None,
    })
}

/// A course's card, as an exact match.
fn exact_card(
    course: &courses::Course,
    abbreviations: &HashMap<String, String>,
    summaries: &HashMap<String, CourseSummary>,
) -> Result<SearchPageCourse, Status> {
    Ok(SearchPageCourse {
        exact_match: true,
        ..card(course, abbreviations, summaries, None)?
    })
}
