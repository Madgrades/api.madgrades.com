//! course-db's releases on GitHub, through GitHub's REST API.

use std::time::Duration;

use reqwest::{Client, RequestBuilder, header};
use serde::Deserialize;
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// GitHub's REST API.
pub const API: &str = "https://api.github.com";

/// The repository course-db releases its database from.
pub const REPOSITORY: &str = "Madgrades/madgrades-course-db";

/// The release asset with the gzipped database.
pub const ASSET: &str = "course-db.sqlite.gz";

/// The largest gzipped database the server downloads. Releases are about
/// 110 MB; this leaves years of growth while keeping a bad release, or
/// whatever answers in GitHub's place, from filling the disk.
pub const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

/// The longest a download may take in all, so a stalled or trickling one
/// fails and is tried again at the next check instead of hanging the
/// updater. A release takes seconds on a server's connection.
const DOWNLOAD_TIME: Duration = Duration::from_mins(15);

/// An error getting a release from GitHub.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The request failed, or GitHub returned an error.
    #[error("GitHub request failed: {0}")]
    Http(#[from] reqwest::Error),
    /// Writing the download failed.
    #[error("writing the download failed: {0}")]
    Io(#[from] std::io::Error),
    /// The latest release has no database.
    #[error("release {0} has no {ASSET}")]
    NoAsset(String),
    /// The download is larger than [`MAX_DOWNLOAD_BYTES`].
    #[error("{ASSET} is larger than {MAX_DOWNLOAD_BYTES} bytes")]
    TooLarge,
}

/// A release of course-db's database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// The release's tag, such as `db-2026-12-07-d145580`.
    pub tag: String,
    /// The API URL of its gzipped database.
    asset_url: String,
}

#[derive(Deserialize)]
struct ReleaseJson {
    tag_name: String,
    assets: Vec<AssetJson>,
}

#[derive(Deserialize)]
struct AssetJson {
    name: String,
    url: String,
}

/// Gets course-db's releases from a GitHub API.
#[derive(Clone, Debug)]
pub struct GitHubReleases {
    client: Client,
    api: String,
    token: Option<String>,
}

impl GitHubReleases {
    /// Creates a client of the GitHub API at `api`, usually [`API`], with an
    /// optional token.
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP client can't be built, such as without
    /// TLS roots.
    pub fn new(api: impl Into<String>, token: Option<String>) -> Result<Self, Error> {
        let client = Client::builder()
            .user_agent(concat!("madgrades-api/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            client,
            api: api.into().trim_end_matches('/').to_owned(),
            token,
        })
    }

    fn get(&self, url: &str, accept: &str) -> RequestBuilder {
        let request = self
            .client
            .get(url)
            .header(header::ACCEPT, accept)
            .header("X-GitHub-Api-Version", "2022-11-28");
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    /// The latest release.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails or the release has no database.
    pub async fn latest(&self) -> Result<Release, Error> {
        let url = format!("{}/repos/{REPOSITORY}/releases/latest", self.api);
        let release: ReleaseJson = self
            .get(&url, "application/vnd.github+json")
            .timeout(Duration::from_secs(60))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let asset = release
            .assets
            .into_iter()
            .find(|asset| asset.name == ASSET)
            .ok_or_else(|| Error::NoAsset(release.tag_name.clone()))?;
        Ok(Release {
            tag: release.tag_name,
            asset_url: asset.url,
        })
    }

    /// Downloads `release`'s gzipped database into `out`.
    ///
    /// # Errors
    ///
    /// Returns an error if the request or writing fails, the download is
    /// larger than [`MAX_DOWNLOAD_BYTES`], or it takes longer than
    /// [`DOWNLOAD_TIME`].
    pub async fn download(
        &self,
        release: &Release,
        out: &mut (impl AsyncWrite + Unpin),
    ) -> Result<(), Error> {
        // The asset's API URL redirects to its file, and reqwest doesn't send
        // the token to the redirect's other host.
        let mut response = self
            .get(&release.asset_url, "application/octet-stream")
            .timeout(DOWNLOAD_TIME)
            .send()
            .await?
            .error_for_status()?;
        if response
            .content_length()
            .is_some_and(|length| length > MAX_DOWNLOAD_BYTES)
        {
            return Err(Error::TooLarge);
        }
        // The length can be missing or wrong, so count what arrives too.
        let mut written: u64 = 0;
        while let Some(chunk) = response.chunk().await? {
            written = written.saturating_add(chunk.len() as u64);
            if written > MAX_DOWNLOAD_BYTES {
                return Err(Error::TooLarge);
            }
            out.write_all(&chunk).await?;
        }
        out.flush().await?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        net::SocketAddr,
        sync::{Arc, Mutex},
    };

    use axum::{
        Json, Router,
        extract::State,
        http::{HeaderMap, StatusCode},
        response::{IntoResponse, Redirect, Response},
        routing::get,
    };
    use serde_json::json;

    use super::*;

    /// A fake GitHub API serving one release, which tests change.
    #[derive(Clone, Default)]
    pub(crate) struct FakeGitHub {
        state: Arc<Mutex<FakeState>>,
    }

    #[derive(Default)]
    struct FakeState {
        tag: String,
        asset: Option<Vec<u8>>,
        status: Option<StatusCode>,
        authorization: Vec<Option<String>>,
    }

    impl FakeGitHub {
        /// Serves the fake on a local port, returning its API URL.
        pub(crate) async fn serve(&self) -> String {
            let app = Router::new()
                .route(
                    "/repos/Madgrades/madgrades-course-db/releases/latest",
                    get(latest),
                )
                .route("/asset", get(|| async { Redirect::temporary("/file") }))
                .route("/file", get(file))
                .with_state(self.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr: SocketAddr = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            format!("http://{addr}")
        }

        /// Makes `tag` the latest release, with `asset` as its gzipped
        /// database, or none.
        pub(crate) fn release(&self, tag: &str, asset: Option<Vec<u8>>) {
            let mut state = self.state.lock().unwrap();
            state.tag = tag.to_owned();
            state.asset = asset;
        }

        /// Fails every request with `status`.
        pub(crate) fn fail(&self, status: StatusCode) {
            self.state.lock().unwrap().status = Some(status);
        }

        /// Stops failing requests.
        pub(crate) fn recover(&self) {
            self.state.lock().unwrap().status = None;
        }

        fn authorization(&self) -> Vec<Option<String>> {
            self.state.lock().unwrap().authorization.clone()
        }
    }

    async fn latest(State(fake): State<FakeGitHub>, headers: HeaderMap) -> Response {
        let mut state = fake.state.lock().unwrap();
        state.authorization.push(
            headers
                .get(header::AUTHORIZATION)
                .map(|v| v.to_str().unwrap().to_owned()),
        );
        if let Some(status) = state.status {
            return status.into_response();
        }
        let host = headers[header::HOST].to_str().unwrap();
        let mut assets = vec![json!({"name": "other.txt", "url": format!("http://{host}/other")})];
        if state.asset.is_some() {
            assets.push(json!({"name": ASSET, "url": format!("http://{host}/asset")}));
        }
        Json(json!({"tag_name": state.tag, "assets": assets})).into_response()
    }

    async fn file(State(fake): State<FakeGitHub>, headers: HeaderMap) -> Response {
        assert_eq!(headers[header::ACCEPT], "application/octet-stream");
        let state = fake.state.lock().unwrap();
        state.asset.clone().unwrap_or_default().into_response()
    }

    #[tokio::test]
    async fn gets_the_latest_release() {
        let fake = FakeGitHub::default();
        fake.release("db-1", Some(b"gzipped".to_vec()));
        let api = fake.serve().await;
        let releases = GitHubReleases::new(format!("{api}/"), Some("secret".into())).unwrap();

        let release = releases.latest().await.unwrap();
        assert_eq!(release.tag, "db-1");
        let mut out = Vec::new();
        releases.download(&release, &mut out).await.unwrap();
        assert_eq!(out, b"gzipped");
        assert_eq!(fake.authorization(), [Some("Bearer secret".to_owned())]);
    }

    #[tokio::test]
    async fn sends_no_token_without_one() {
        let fake = FakeGitHub::default();
        fake.release("db-1", Some(Vec::new()));
        let releases = GitHubReleases::new(fake.serve().await, None).unwrap();
        releases.latest().await.unwrap();
        assert_eq!(fake.authorization(), [None]);
    }

    #[tokio::test]
    async fn rejects_a_release_without_a_database() {
        let fake = FakeGitHub::default();
        fake.release("db-1", None);
        let releases = GitHubReleases::new(fake.serve().await, None).unwrap();
        let error = releases.latest().await.unwrap_err();
        assert_eq!(error.to_string(), "release db-1 has no course-db.sqlite.gz");
    }

    #[tokio::test]
    async fn reports_errors() {
        let fake = FakeGitHub::default();
        fake.fail(StatusCode::FORBIDDEN);
        let releases = GitHubReleases::new(fake.serve().await, None).unwrap();
        let error = releases.latest().await.unwrap_err();
        assert!(matches!(error, Error::Http(_)), "{error}");
        assert!(error.to_string().contains("403"), "{error}");
    }
}
