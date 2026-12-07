//! `InstructorService`: instructors and their grades.

use axum::Router;

use super::unimplemented;
use crate::AppState;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/v2/instructors", unimplemented("ListInstructors"))
        .route(
            "/v2/instructors:batchGet",
            unimplemented("BatchGetInstructors"),
        )
        .route("/v2/instructors:search", unimplemented("SearchInstructors"))
        .route(
            "/v2/instructors/{instructor}",
            unimplemented("GetInstructor"),
        )
        .route(
            "/v2/instructors/{instructor}/grades",
            unimplemented("GetInstructorGrades"),
        )
}
