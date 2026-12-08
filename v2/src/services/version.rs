//! `VersionService`, which reports the course data's version.

use tonic::{Request, Response, Status};

use super::respond;
use crate::{
    AppState,
    proto::madgrades::v2::{GetVersionRequest, Version, version_service_server},
};

/// The resource name of the `Version` singleton.
const NAME: &str = "version";

/// `VersionService`, which anyone can call without a token.
pub(super) struct VersionService {
    pub(super) state: AppState,
}

#[tonic::async_trait]
impl version_service_server::VersionService for VersionService {
    async fn get_version(
        &self,
        request: Request<GetVersionRequest>,
    ) -> Result<Response<Version>, Status> {
        let request = request.into_inner();
        // The name can only be one thing, so an empty one means the same.
        if !request.name.is_empty() && request.name != NAME {
            return Err(Status::not_found(format!(
                "There's no version named `{}`; its name is `{NAME}`.",
                request.name
            )));
        }
        respond(
            &self.state,
            "madgrades.v2.VersionService/GetVersion",
            &request,
            async |db| {
                Ok(Version {
                    name: NAME.to_owned(),
                    data_version: db.version().to_owned(),
                })
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use googletest::prelude::*;
    use tonic::Code;

    use super::*;
    use crate::{
        data::testing::{Fixture, VERSION},
        proto::madgrades::v2::version_service_server::VersionService as _,
        services::testing,
    };

    async fn data_version(service: &VersionService) -> std::result::Result<String, Status> {
        let request = Request::new(GetVersionRequest::default());
        Ok(service
            .get_version(request)
            .await?
            .into_inner()
            .data_version)
    }

    #[gtest]
    #[tokio::test]
    async fn reports_the_version_of_the_data_it_serves() {
        let (state, _fixture) = testing::state().await;
        let service = VersionService {
            state: state.clone(),
        };
        expect_that!(data_version(&service).await, ok(eq(VERSION)));

        // A new release replaces the cached response.
        let next = Fixture::with_version("db-next").await;
        state.course_db().swap(next.database().await);
        expect_that!(data_version(&service).await, ok(eq("db-next")));
    }

    #[gtest]
    #[tokio::test]
    async fn is_unavailable_before_the_data_is() {
        let config = crate::Config {
            api_db: ":memory:".into(),
            ..crate::Config::from_vars(|_| None).unwrap()
        };
        let service = VersionService {
            state: AppState::new(&config).await.unwrap(),
        };
        let status = data_version(&service).await.unwrap_err();
        expect_that!(status.code(), eq(Code::Unavailable));
        expect_that!(
            status.message(),
            contains_substring("Try again in a minute.")
        );
    }
}
