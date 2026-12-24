//! The pages that read the requisite links: their calls at the worst inputs
//! the release has.

use tonic::{Status, transport::Channel};

use super::{BUDGET_MS, Call, Rpc, call};
use crate::{
    data::Database,
    proto::madgrades::v2::{
        ShowCoursePageRequest, ShowCoursePrerequisitesPageRequest, ShowProgramPageRequest,
        ShowSubjectPageRequest, course_page_service_client::CoursePageServiceClient,
        course_prerequisites_page_service_client::CoursePrerequisitesPageServiceClient,
        program_page_service_client::ProgramPageServiceClient,
        subject_page_service_client::SubjectPageServiceClient,
    },
    services::testing::Server,
};

/// The budget of the program page with the longest requirements, about 1.5
/// times what it takes on a runner. It names 425 courses, and most of the
/// time is reading the subjects and titles of their 8,600 offerings, which
/// course-db has no table of by course: #340.
const LONGEST_PROGRAM_MS: f64 = 40.0;

/// A request to one of the pages.
pub(super) enum RequisitePage {
    Course(ShowCoursePageRequest),
    Prerequisites(ShowCoursePrerequisitesPageRequest),
    Subject(ShowSubjectPageRequest),
    Program(ShowProgramPageRequest),
}

impl RequisitePage {
    /// Calls the page's method.
    pub(super) async fn call(&self, channel: &Channel, server: &Server) -> Option<Status> {
        let channel = channel.clone();
        match self {
            Self::Course(m) => CoursePageServiceClient::new(channel)
                .show_course_page(server.site_request(m.clone()))
                .await
                .err(),
            Self::Prerequisites(m) => CoursePrerequisitesPageServiceClient::new(channel)
                .show_course_prerequisites_page(server.site_request(m.clone()))
                .await
                .err(),
            Self::Subject(m) => SubjectPageServiceClient::new(channel)
                .show_subject_page(server.site_request(m.clone()))
                .await
                .err(),
            Self::Program(m) => ProgramPageServiceClient::new(channel)
                .show_program_page(server.site_request(m.clone()))
                .await
                .err(),
        }
    }
}

/// The course page and prerequisites page of the course that the most
/// courses' requisites name, the page of the subject with the most linked
/// courses with its first courses, and the page of the program with the
/// longest requirements.
pub(super) async fn calls(db: &Database) -> Vec<Call> {
    let one = async |sql: &'static str| -> String {
        sqlx::query_scalar(sql).fetch_one(db.pool()).await.unwrap()
    };
    let course = one(
        "SELECT required_course_id FROM current_course_requisite_edge \
         GROUP BY 1 ORDER BY count(DISTINCT course_id) DESC LIMIT 1",
    )
    .await;
    let subject = one("SELECT subject_code FROM course_listings \
         JOIN current_course_requisite_edge USING (course_id) \
         GROUP BY 1 ORDER BY count(DISTINCT course_id) DESC LIMIT 1")
    .await;
    let program = one("SELECT program_key FROM current_program_requirement_item \
         GROUP BY 1 ORDER BY count(*) DESC LIMIT 1")
    .await;
    let name = format!("courses/{course}");
    let page = |label: &str, budget: f64, page: RequisitePage| {
        call(label, budget, Rpc::RequisitePage(page))
    };
    vec![
        page(
            "ShowCoursePage, named by the most requisites",
            BUDGET_MS,
            RequisitePage::Course(ShowCoursePageRequest {
                name: name.clone(),
                ..ShowCoursePageRequest::default()
            }),
        ),
        page(
            "ShowCoursePrerequisitesPage, named by the most requisites",
            BUDGET_MS,
            RequisitePage::Prerequisites(ShowCoursePrerequisitesPageRequest { name }),
        ),
        page(
            "ShowSubjectPage, first courses, most linked courses",
            BUDGET_MS,
            RequisitePage::Subject(ShowSubjectPageRequest {
                name: format!("subjects/{subject}"),
                include_starting_courses: true,
                ..ShowSubjectPageRequest::default()
            }),
        ),
        page(
            "ShowProgramPage, longest requirements",
            LONGEST_PROGRAM_MS,
            RequisitePage::Program(ShowProgramPageRequest {
                name: format!("programs/{program}"),
            }),
        ),
    ]
}
