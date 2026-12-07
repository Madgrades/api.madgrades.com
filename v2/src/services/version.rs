//! `VersionService`, which reports the course data's version.

use tonic::{Request, Response, Status};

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
        let data_version = &self.state.data_version;
        let version = self
            .state
            .cache
            .get_or_load(
                data_version,
                "madgrades.v2.VersionService/GetVersion",
                &request,
                async {
                    Ok(Version {
                        name: NAME.to_owned(),
                        data_version: data_version.to_string(),
                    })
                },
            )
            .await?;
        Ok(Response::new(version))
    }
}
