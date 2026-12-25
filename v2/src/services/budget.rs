//! Every method's time budget, checked against a real course-db release.
//!
//! The fixture is too small for timings to mean anything, so this test opens
//! the release that `MADGRADES_BUDGET_DB` names, calls each method over gRPC
//! at the worst inputs the release has (the course with the most offerings,
//! the instructor with the most teachings, the largest subject, ...), and
//! fails if a method's fastest time is over its budget. It's ignored unless
//! asked for, and CI's Budget job runs it in a release build; docs/TESTING.md
//! has how to run it and what the budgets mean.
//!
//! Each call is uncached: the server's database alternates between two
//! handles on the same file with different versions, and the response
//! cache, keyed by version, clears whenever the version changes.

mod page_calls;
mod requisite_pages;

use std::{num::NonZeroU32, sync::Arc, time::Instant};

use tonic::transport::Channel;

use crate::{
    AppState, Config,
    accounts::{
        Limit,
        site_key::{self, Origin},
    },
    data::{Database, search},
    proto::madgrades::v2::{
        BatchGetInstructorsRequest, GetCourseGradesRequest, GetCourseOfferingGradesRequest,
        GetCourseOfferingRequest, GetCourseRequest, GetInstructorGradesRequest,
        GetInstructorRequest, GetSubjectRequest, GetTermRequest, ListCourseOfferingsRequest,
        ListCoursesRequest, ListInstructorsRequest, ListSubjectsRequest, ListTermsRequest,
        ResolveCourseListingRequest, SearchCoursesRequest, SearchInstructorsRequest,
        SearchSubjectsRequest, ShowExplorePageRequest, ShowSearchPageRequest, SuggestRequest,
        course_service_client::CourseServiceClient,
        explore_page_service_client::ExplorePageServiceClient,
        instructor_service_client::InstructorServiceClient,
        search_page_service_client::SearchPageServiceClient,
        subject_service_client::SubjectServiceClient, term_service_client::TermServiceClient,
    },
    services::testing::{SITE, Server},
};

/// A method's budget on a GitHub-hosted runner unless it has its own. The
/// production server is about 6 times slower than a runner, so it's about
/// 60 ms there.
const BUDGET_MS: f64 = 10.0;

/// The budgets of the methods that are over the default today, about 1.5
/// times what they take on a runner, each with the issue that would bring it
/// down. Lower one when its issue is fixed.
///
/// Lists of courses and instructors sort and count every row that matches,
/// until course-db's releases index each order (#182).
const LIST_COURSES_MS: f64 = 50.0;
const LIST_INSTRUCTORS_MS: f64 = 35.0;
/// Course search ranks every match with BM25 before it pages (#182).
const SEARCH_COURSES_MS: f64 = 40.0;

/// How many times each call is timed; its fastest run is checked. A shared
/// runner only ever adds time (another job, a throttled core), so the fastest
/// of several runs is the call's own cost.
const RUNS: usize = 9;

/// The calibration workload's fastest time on the hosted runners the budgets
/// were set on (10.8 to 11.5 ms, 2026-12-11). Hosted runners vary: on four
/// runs of one commit it took 10.8, 11.5, 13.4 and 17.4 ms, and the slowest
/// call took 145, 148, 175 and 228 ms, so each time is divided by how much
/// slower than this the machine running the test is. Divided, that call
/// came to 12.9 to 13.4 ms on all four.
const CALIBRATION_MS: f64 = 11.0;

/// A fixed CPU and memory workload, unrelated to the server's code, so a
/// change to the server can't hide in the machine's measured speed. Returns
/// its fastest of `RUNS` times, in milliseconds.
fn calibrate() -> f64 {
    let mut fastest = f64::INFINITY;
    for _ in 0..RUNS {
        let start = Instant::now();
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut values: Vec<u64> = (0..1_000_000)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                state
            })
            .collect();
        values.sort_unstable();
        std::hint::black_box(&values);
        fastest = fastest.min(start.elapsed().as_secs_f64() * 1000.0);
    }
    fastest
}

/// The worst inputs in the release, found by what makes each method read the
/// most.
struct Worst {
    /// The course with the most offerings.
    course: String,
    /// The course with the most grade reports.
    graded_course: String,
    /// The course with the 100th most grade reports, a large course of the
    /// kind people look up.
    large_course: String,
    /// The offering with the most sections, and its course.
    offering: (String, String),
    /// The course whose offerings have the most sections in all.
    sectioned_course: String,
    /// The instructor with the most teachings.
    instructor: String,
    /// The subject with the most offerings.
    subject: String,
    /// The slug of the Guide course designation with the most courses.
    designation: String,
    /// The 100 instructors with the most grades.
    instructors: Vec<String>,
}

async fn worst(db: &Database) -> Worst {
    let one = async |sql: &'static str| -> String {
        sqlx::query_scalar(sql).fetch_one(db.pool()).await.unwrap()
    };
    let course =
        one("SELECT course_id FROM course_offerings GROUP BY 1 ORDER BY count(*) DESC LIMIT 1")
            .await;
    let graded_course = one(
        "SELECT co.course_id FROM grades g JOIN course_offerings co USING (course_offering_id) \
         GROUP BY 1 ORDER BY count(*) DESC LIMIT 1",
    )
    .await;
    let large_course = one(
        "SELECT co.course_id FROM grades g JOIN course_offerings co USING (course_offering_id) \
         GROUP BY 1 ORDER BY count(*) DESC LIMIT 1 OFFSET 99",
    )
    .await;
    let sections = "SELECT o.course_offering_id AS id, count(*) AS n FROM offerings o \
        JOIN sections x ON x.term_code = o.term_code AND x.subject_code = o.subject_code \
        AND x.course_number = o.course_number AND x.offer IS o.offer GROUP BY 1";
    let offering: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT id FROM ({sections}) ORDER BY n DESC LIMIT 1"
    )))
    .fetch_one(db.pool())
    .await
    .unwrap();
    let offering_course: String =
        sqlx::query_scalar("SELECT course_id FROM course_offerings WHERE course_offering_id = ?")
            .bind(&offering)
            .fetch_one(db.pool())
            .await
            .unwrap();
    let sectioned_course: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT co.course_id FROM ({sections}) s \
         JOIN course_offerings co ON co.course_offering_id = s.id \
         GROUP BY 1 ORDER BY sum(s.n) DESC LIMIT 1"
    )))
    .fetch_one(db.pool())
    .await
    .unwrap();
    let instructor =
        one("SELECT instructor_id FROM teachings GROUP BY 1 ORDER BY count(*) DESC LIMIT 1").await;
    let subject =
        one("SELECT subject_code FROM offerings GROUP BY 1 ORDER BY count(*) DESC LIMIT 1").await;
    let (category, value): (String, String) = sqlx::query_as(
        "SELECT category, value FROM current_course_designation \
         GROUP BY 1, 2 ORDER BY count(DISTINCT course_id) DESC LIMIT 1",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    let instructors = sqlx::query_scalar(
        "SELECT instructor_id FROM instructor_grades ORDER BY graded DESC LIMIT 100",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    Worst {
        course,
        graded_course,
        large_course,
        offering: (offering_course, offering),
        sectioned_course,
        instructor,
        subject,
        designation: search::slug(&category, &value),
        instructors,
    }
}

/// The clients of each service.
struct Clients {
    courses: CourseServiceClient<Channel>,
    instructors: InstructorServiceClient<Channel>,
    subjects: SubjectServiceClient<Channel>,
    terms: TermServiceClient<Channel>,
    explore_pages: ExplorePageServiceClient<Channel>,
    search_pages: SearchPageServiceClient<Channel>,
    channel: Channel,
}

/// A request to one of the methods.
enum Rpc {
    GetCourse(GetCourseRequest),
    GetCourseGrades(GetCourseGradesRequest),
    GetCourseOffering(GetCourseOfferingRequest),
    GetCourseOfferingGrades(GetCourseOfferingGradesRequest),
    ListCourseOfferings(ListCourseOfferingsRequest),
    ListCourses(ListCoursesRequest),
    ResolveCourseListing(ResolveCourseListingRequest),
    SearchCourses(SearchCoursesRequest),
    GetInstructor(GetInstructorRequest),
    GetInstructorGrades(GetInstructorGradesRequest),
    BatchGetInstructors(BatchGetInstructorsRequest),
    ListInstructors(ListInstructorsRequest),
    SearchInstructors(SearchInstructorsRequest),
    GetSubject(GetSubjectRequest),
    ListSubjects(ListSubjectsRequest),
    SearchSubjects(SearchSubjectsRequest),
    GetTerm(GetTermRequest),
    ListTerms(ListTermsRequest),
    ShowExplorePage(ShowExplorePageRequest),
    ShowSearchPage(ShowSearchPageRequest),
    Suggest(SuggestRequest),
    RequisitePage(requisite_pages::RequisitePage),
}

impl Rpc {
    /// Calls the method, failing the test if it fails.
    async fn call(&self, c: &mut Clients, server: &Server) {
        let status = match self {
            Self::GetCourse(m) => c.courses.get_course(server.request(m.clone())).await.err(),
            Self::GetCourseGrades(m) => c
                .courses
                .get_course_grades(server.request(m.clone()))
                .await
                .err(),
            Self::GetCourseOffering(m) => c
                .courses
                .get_course_offering(server.request(m.clone()))
                .await
                .err(),
            Self::GetCourseOfferingGrades(m) => c
                .courses
                .get_course_offering_grades(server.request(m.clone()))
                .await
                .err(),
            Self::ListCourseOfferings(m) => c
                .courses
                .list_course_offerings(server.request(m.clone()))
                .await
                .err(),
            Self::ListCourses(m) => c
                .courses
                .list_courses(server.request(m.clone()))
                .await
                .err(),
            Self::ResolveCourseListing(m) => c
                .courses
                .resolve_course_listing(server.request(m.clone()))
                .await
                .err(),
            Self::SearchCourses(m) => c
                .courses
                .search_courses(server.request(m.clone()))
                .await
                .err(),
            Self::GetInstructor(m) => c
                .instructors
                .get_instructor(server.request(m.clone()))
                .await
                .err(),
            Self::GetInstructorGrades(m) => c
                .instructors
                .get_instructor_grades(server.request(m.clone()))
                .await
                .err(),
            Self::BatchGetInstructors(m) => c
                .instructors
                .batch_get_instructors(server.request(m.clone()))
                .await
                .err(),
            Self::ListInstructors(m) => c
                .instructors
                .list_instructors(server.request(m.clone()))
                .await
                .err(),
            Self::SearchInstructors(m) => c
                .instructors
                .search_instructors(server.request(m.clone()))
                .await
                .err(),
            Self::GetSubject(m) => c
                .subjects
                .get_subject(server.request(m.clone()))
                .await
                .err(),
            Self::ListSubjects(m) => c
                .subjects
                .list_subjects(server.request(m.clone()))
                .await
                .err(),
            Self::SearchSubjects(m) => c
                .subjects
                .search_subjects(server.request(m.clone()))
                .await
                .err(),
            Self::GetTerm(m) => c.terms.get_term(server.request(m.clone())).await.err(),
            Self::ListTerms(m) => c.terms.list_terms(server.request(m.clone())).await.err(),
            Self::ShowExplorePage(m) => c
                .explore_pages
                .show_explore_page(server.site_request(m.clone()))
                .await
                .err(),
            Self::ShowSearchPage(m) => c
                .search_pages
                .show_search_page(server.site_request(m.clone()))
                .await
                .err(),
            Self::Suggest(m) => c
                .search_pages
                .suggest(server.site_request(m.clone()))
                .await
                .err(),
            Self::RequisitePage(page) => page.call(&c.channel, server).await,
        };
        assert!(status.is_none(), "{status:?}");
    }
}

/// One timed call: what it is, its budget in milliseconds and its request.
struct Call(String, f64, Rpc);

fn call(name: &str, budget: f64, rpc: Rpc) -> Call {
    Call(name.to_owned(), budget, rpc)
}

fn calls(worst: &Worst) -> Vec<Call> {
    let instructor = format!("instructors/{}", worst.instructor);
    let subject = format!("subjects/{}", worst.subject);
    let mut calls = course_calls(worst);
    calls.extend(other_calls(worst));
    calls.extend(list_calls(&subject));
    calls.extend(search_calls(&subject, &instructor));
    calls.extend(page_calls::calls(&subject, &instructor, &worst.designation));
    calls
}

/// Courses' and offerings' gets and lists.
fn course_calls(worst: &Worst) -> Vec<Call> {
    let course = format!("courses/{}", worst.course);
    let graded_course = format!("courses/{}", worst.graded_course);
    let sectioned_course = format!("courses/{}", worst.sectioned_course);
    let offering = format!(
        "courses/{}/offerings/{}",
        worst.offering.0, worst.offering.1
    );
    let offerings = |parent: &str| {
        Rpc::ListCourseOfferings(ListCourseOfferingsRequest {
            parent: parent.to_owned(),
            page_size: 100,
            ..Default::default()
        })
    };
    vec![
        call(
            "GetCourse, most offerings",
            BUDGET_MS,
            Rpc::GetCourse(GetCourseRequest {
                name: course.clone(),
            }),
        ),
        call(
            // Crediting each grade report's instructors reads every teaching
            // of its listing, until course-db indexes teachings by section
            // (#182).
            "GetCourseGrades, 100th most grade reports",
            20.0,
            Rpc::GetCourseGrades(GetCourseGradesRequest {
                name: format!("courses/{}/grades", worst.large_course),
            }),
        ),
        // Its response has every section of every term, about 17,500 for
        // the course with the most grade reports (#188).
        call(
            "GetCourseGrades, most grade reports",
            600.0,
            Rpc::GetCourseGrades(GetCourseGradesRequest {
                name: format!("{graded_course}/grades"),
            }),
        ),
        call(
            "GetCourseOffering, most sections",
            BUDGET_MS,
            Rpc::GetCourseOffering(GetCourseOfferingRequest {
                name: offering.clone(),
            }),
        ),
        call(
            "GetCourseOfferingGrades, most sections",
            BUDGET_MS,
            Rpc::GetCourseOfferingGrades(GetCourseOfferingGradesRequest {
                name: format!("{offering}/grades"),
            }),
        ),
        call(
            "ListCourseOfferings, most offerings, 100",
            50.0,
            offerings(&course),
        ),
        // Its response has about 5,400 sections (#188).
        call(
            "ListCourseOfferings, most sections, 100",
            50.0,
            offerings(&sectioned_course),
        ),
        // course-db has no index on course_offerings by term, so this sorts
        // all 250,000 offerings until a release has one (#182).
        call(
            "ListCourseOfferings, every course, 100",
            200.0,
            offerings("courses/-"),
        ),
    ]
}

/// Gets of instructors, subjects and terms.
fn other_calls(worst: &Worst) -> Vec<Call> {
    let instructor = format!("instructors/{}", worst.instructor);
    let subject = format!("subjects/{}", worst.subject);
    vec![
        call(
            // Every subject's abbreviation is compared, then one index range.
            "ResolveCourseListing",
            BUDGET_MS,
            Rpc::ResolveCourseListing(ResolveCourseListingRequest {
                listing: "comp sci 577".to_owned(),
            }),
        ),
        call(
            "GetInstructor",
            BUDGET_MS,
            Rpc::GetInstructor(GetInstructorRequest {
                name: instructor.clone(),
            }),
        ),
        call(
            "GetInstructorGrades, most teachings",
            BUDGET_MS,
            Rpc::GetInstructorGrades(GetInstructorGradesRequest {
                name: format!("{instructor}/grades"),
            }),
        ),
        call(
            "BatchGetInstructors, 100",
            BUDGET_MS,
            Rpc::BatchGetInstructors(BatchGetInstructorsRequest {
                names: worst
                    .instructors
                    .iter()
                    .map(|id| format!("instructors/{id}"))
                    .collect(),
            }),
        ),
        call(
            "GetSubject",
            BUDGET_MS,
            Rpc::GetSubject(GetSubjectRequest {
                name: subject.clone(),
            }),
        ),
        call(
            "GetTerm",
            BUDGET_MS,
            Rpc::GetTerm(GetTermRequest {
                name: "terms/1252".to_owned(),
            }),
        ),
        call(
            "ListTerms, 100",
            BUDGET_MS,
            Rpc::ListTerms(ListTermsRequest {
                page_size: 100,
                ..Default::default()
            }),
        ),
    ]
}

/// The explore pages' lists: every order, with and without the filters
/// they use.
fn list_calls(subject: &str) -> Vec<Call> {
    let mut calls = Vec::new();
    let filters = [
        String::new(),
        "graded >= 100 AND average_graded >= 20".to_owned(),
        format!("subjects:{subject:?}"),
    ];
    for order_by in [
        "",
        "gpa desc",
        "graded desc",
        "average_graded desc",
        "gpa",
        "graded",
    ] {
        for filter in &filters {
            let (order_by, filter) = (order_by.to_owned(), filter.clone());
            let label = format!("[{order_by}] [{filter}]");
            calls.push(call(
                &format!("ListCourses {label}"),
                LIST_COURSES_MS,
                Rpc::ListCourses(ListCoursesRequest {
                    page_size: 100,
                    order_by: order_by.clone(),
                    filter: filter.clone(),
                    ..Default::default()
                }),
            ));
            calls.push(call(
                &format!("ListInstructors {label}"),
                LIST_INSTRUCTORS_MS,
                Rpc::ListInstructors(ListInstructorsRequest {
                    page_size: 100,
                    order_by: order_by.clone(),
                    filter: filter.clone(),
                    ..Default::default()
                }),
            ));
            if !filter.starts_with("subjects") {
                calls.push(call(
                    &format!("ListSubjects {label}"),
                    BUDGET_MS,
                    Rpc::ListSubjects(ListSubjectsRequest {
                        page_size: 100,
                        order_by,
                        filter,
                        ..Default::default()
                    }),
                ));
            }
        }
    }
    calls
}

/// Searches: broad words that match many, several words, and course searches
/// filtered and sorted as the search page does.
fn search_calls(subject: &str, instructor: &str) -> Vec<Call> {
    let mut calls = Vec::new();
    for query in [
        "a",
        "intro",
        "the",
        "mathematics statistics computer science",
    ] {
        calls.push(call(
            &format!("SearchCourses {query:?}"),
            SEARCH_COURSES_MS,
            Rpc::SearchCourses(SearchCoursesRequest {
                query: query.to_owned(),
                page_size: 100,
                ..Default::default()
            }),
        ));
        calls.push(call(
            &format!("SearchInstructors {query:?}"),
            BUDGET_MS,
            Rpc::SearchInstructors(SearchInstructorsRequest {
                query: query.to_owned(),
                page_size: 100,
                ..Default::default()
            }),
        ));
        calls.push(call(
            &format!("SearchSubjects {query:?}"),
            BUDGET_MS,
            Rpc::SearchSubjects(SearchSubjectsRequest {
                query: query.to_owned(),
                page_size: 100,
                ..Default::default()
            }),
        ));
    }
    for (query, order_by, filter) in [
        ("intro", "", format!("subjects:{subject:?}")),
        ("a", "number", format!("subjects:{subject:?}")),
        ("comp sci", "", format!("instructors:{instructor:?}")),
        ("a", "number desc", "graded >= 100".to_owned()),
    ] {
        calls.push(call(
            &format!("SearchCourses {query:?} [{order_by}] [{filter}]"),
            SEARCH_COURSES_MS,
            Rpc::SearchCourses(SearchCoursesRequest {
                query: query.to_owned(),
                page_size: 100,
                order_by: order_by.to_owned(),
                filter,
                ..Default::default()
            }),
        ));
    }
    calls
}

#[tokio::test]
#[ignore = "needs a course-db release in MADGRADES_BUDGET_DB; CI's Budget job runs it"]
async fn every_method_is_within_its_budget() {
    let path = std::env::var("MADGRADES_BUDGET_DB")
        .expect("MADGRADES_BUDGET_DB names a course-db release to time the methods against");
    // The server redacts a release's small grade reports before it serves it;
    // so does this, in place.
    crate::data::redact::redact(std::path::Path::new(&path))
        .await
        .unwrap();
    let db = Database::open(&path, "budget-a").await.unwrap();
    let worst = worst(&db).await;
    let requisite_calls = requisite_pages::calls(&db).await;
    // Two handles on the same file, so each call can be made to a version the
    // cache hasn't seen. Both are opened as the server opens a release, since
    // one that isn't has none of its optional tables.
    let handles = [
        Arc::new(Database::open(&path, "budget-b").await.unwrap()),
        Arc::new(db),
    ];
    let state = AppState::new(&Config {
        api_db: ":memory:".into(),
        ..Config::default()
    })
    .await
    .unwrap();
    let course_db = state.course_db().clone();
    let accounts = state.accounts().clone();
    let server = Server::serve(state).await;
    // The page methods take only the site key, whose limit is sized for
    // people browsing; this test calls far faster.
    let unlimited = NonZeroU32::new(1_000_000).unwrap();
    site_key::set_limit(
        accounts.db(),
        &Origin::parse(SITE).unwrap(),
        Limit {
            burst: unlimited,
            per_second: unlimited,
        },
    )
    .await
    .unwrap();
    let channel = server.channel().await;
    let mut clients = Clients {
        courses: CourseServiceClient::new(channel.clone()),
        instructors: InstructorServiceClient::new(channel.clone()),
        subjects: SubjectServiceClient::new(channel.clone()),
        terms: TermServiceClient::new(channel.clone()),
        explore_pages: ExplorePageServiceClient::new(channel.clone()),
        search_pages: SearchPageServiceClient::new(channel.clone()),
        channel,
    };

    let calibration = calibrate();
    let speed = calibration / CALIBRATION_MS;
    println!(
        "calibration {calibration:.2}ms against {CALIBRATION_MS:.2}ms: times below are divided by {speed:.2}"
    );
    let mut over = Vec::new();
    let mut flip = 0;
    println!(
        "{:<72} {:>9} {:>9} {:>9} {:>9}",
        "method", "fastest", "median", "max", "budget"
    );
    let mut calls = calls(&worst);
    calls.extend(requisite_calls);
    for Call(name, budget_ms, rpc) in calls {
        let mut times = Vec::with_capacity(RUNS);
        // The first call fills the connections' caches and builds a search
        // table's typo index and the requisite graph, which happens once per
        // release; the second does for the other handle, and only the fastest
        // is checked.
        for run in 0..=RUNS {
            flip ^= 1;
            course_db.store(Arc::clone(&handles[flip]));
            let start = Instant::now();
            rpc.call(&mut clients, &server).await;
            if run > 0 {
                times.push(start.elapsed().as_secs_f64() * 1000.0 / speed);
            }
        }
        times.sort_by(f64::total_cmp);
        let (fastest, median, max) = (times[0], times[RUNS / 2], times[RUNS - 1]);
        let mark = if fastest > budget_ms { "  OVER" } else { "" };
        println!(
            "{name:<72} {fastest:>7.2}ms {median:>7.2}ms {max:>7.2}ms {budget_ms:>7.0}ms{mark}"
        );
        if fastest > budget_ms {
            over.push(name);
        }
    }
    assert!(over.is_empty(), "over budget: {over:?}");
}
