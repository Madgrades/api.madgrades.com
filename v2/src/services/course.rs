//! `CourseService`: courses, their offerings, and their grades.

use axum::Router;

use super::unimplemented;
use crate::AppState;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/v2/courses", unimplemented("ListCourses"))
        .route("/v2/courses:search", unimplemented("SearchCourses"))
        .route("/v2/courses/{course}", unimplemented("GetCourse"))
        .route(
            "/v2/courses/{course}/grades",
            unimplemented("GetCourseGrades"),
        )
        .route(
            "/v2/courses/{course}/offerings",
            unimplemented("ListCourseOfferings"),
        )
        .route(
            "/v2/courses/{course}/offerings/{offering}",
            unimplemented("GetCourseOffering"),
        )
        .route(
            "/v2/courses/{course}/offerings/{offering}/grades",
            unimplemented("GetCourseOfferingGrades"),
        )
}
