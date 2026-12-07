//! `VersionService`, which reports the course data's version.

use axum::{Json, extract::State};

use crate::{AppState, proto::madgrades::v2::Version};

/// The resource name of the `Version` singleton.
const NAME: &str = "version";

/// `GetVersion`, served at `GET /v2/version`.
pub(crate) async fn get_version(State(state): State<AppState>) -> Json<Version> {
    Json(Version {
        name: NAME.to_owned(),
        data_version: state.data_version.to_string(),
    })
}
