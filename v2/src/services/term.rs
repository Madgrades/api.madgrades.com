//! `TermService`: the terms the API has data for.

use axum::Router;

use super::unimplemented;
use crate::AppState;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/v2/terms", unimplemented("ListTerms"))
        .route("/v2/terms/{term}", unimplemented("GetTerm"))
}
