//! `SubjectService`: the subjects courses are listed under.

use axum::Router;

use super::unimplemented;
use crate::AppState;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/v2/subjects", unimplemented("ListSubjects"))
        .route("/v2/subjects:search", unimplemented("SearchSubjects"))
        .route("/v2/subjects/{subject}", unimplemented("GetSubject"))
}
