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
    /// The release has no database.
    #[error("release {0} has no {ASSET}")]
    NoAsset(String),
    /// The download is larger than [`MAX_DOWNLOAD_BYTES`].
    #[error("{ASSET} is larger than {MAX_DOWNLOAD_BYTES} bytes")]
    TooLarge,
}

/// A release's tag that is safe as a file name and in a URL's path: letters,
/// digits, `-`, `_` and `.`, not starting with `.`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseTag(String);

impl ReleaseTag {
    /// `tag` as a release tag, or `None` if it isn't safe as one.
    #[must_use]
    pub fn parse(tag: &str) -> Option<Self> {
        let valid = !tag.is_empty()
            && !tag.starts_with('.')
            && tag
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        valid.then(|| Self(tag.to_owned()))
    }

    /// The tag.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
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
        self.release(&format!("{}/repos/{REPOSITORY}/releases/latest", self.api))
            .await
    }

    /// The release tagged `tag`, whether or not it's the latest, as a
    /// pre-release never is.
    ///
    /// # Errors
    ///
    /// Returns an error if the request fails, there's no such release, or it
    /// has no database.
    pub async fn tagged(&self, tag: &ReleaseTag) -> Result<Release, Error> {
        self.release(&format!(
            "{}/repos/{REPOSITORY}/releases/tags/{}",
            self.api,
            tag.as_str()
        ))
        .await
    }

    /// The release at the API URL `url`.
    async fn release(&self, url: &str) -> Result<Release, Error> {
        let release: ReleaseJson = self
            .get(url, "application/vnd.github+json")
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
        collections::HashMap,
        net::SocketAddr,
        sync::{Arc, Mutex},
    };

    use axum::{
        Json, Router,
        extract::{Path, State},
        http::{HeaderMap, StatusCode, Uri},
        response::{IntoResponse, Redirect, Response},
        routing::get,
    };
    use serde_json::json;

    use super::*;

    /// A fake GitHub API serving releases, one of them the latest, which
    /// tests change.
    #[derive(Clone, Default)]
    pub(crate) struct FakeGitHub {
        state: Arc<Mutex<FakeState>>,
    }

    #[derive(Default)]
    struct FakeState {
        /// The latest release's tag.
        latest: String,
        /// Every release's gzipped database, or none, by tag.
        assets: HashMap<String, Option<Vec<u8>>>,
        status: Option<StatusCode>,
        authorization: Vec<Option<String>>,
        /// The API paths requested, in order.
        paths: Vec<String>,
    }

    impl FakeGitHub {
        /// Serves the fake on a local port, returning its API URL.
        pub(crate) async fn serve(&self) -> String {
            let app = Router::new()
                .route(
                    "/repos/Madgrades/madgrades-course-db/releases/latest",
                    get(latest),
                )
                .route(
                    "/repos/Madgrades/madgrades-course-db/releases/tags/{tag}",
                    get(tagged),
                )
                .route(
                    "/asset/{tag}",
                    get(|Path(tag): Path<String>| async move {
                        Redirect::temporary(&format!("/file/{tag}"))
                    }),
                )
                .route("/file/{tag}", get(file))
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
            state.latest = tag.to_owned();
            state.assets.insert(tag.to_owned(), asset);
        }

        /// Adds the pre-release `tag`, with `asset` as its gzipped database,
        /// which never becomes the latest.
        pub(crate) fn prerelease(&self, tag: &str, asset: Option<Vec<u8>>) {
            self.state
                .lock()
                .unwrap()
                .assets
                .insert(tag.to_owned(), asset);
        }

        /// The API paths requested so far, in order.
        pub(crate) fn paths(&self) -> Vec<String> {
            self.state.lock().unwrap().paths.clone()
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

    async fn latest(State(fake): State<FakeGitHub>, uri: Uri, headers: HeaderMap) -> Response {
        let tag = fake.state.lock().unwrap().latest.clone();
        answer(&fake, &uri, &headers, &tag)
    }

    async fn tagged(
        State(fake): State<FakeGitHub>,
        Path(tag): Path<String>,
        uri: Uri,
        headers: HeaderMap,
    ) -> Response {
        answer(&fake, &uri, &headers, &tag)
    }

    /// The release `tag` as GitHub's API answers it, or 404 if there's none.
    fn answer(fake: &FakeGitHub, uri: &Uri, headers: &HeaderMap, tag: &str) -> Response {
        let mut state = fake.state.lock().unwrap();
        state.paths.push(uri.path().to_owned());
        state.authorization.push(
            headers
                .get(header::AUTHORIZATION)
                .map(|v| v.to_str().unwrap().to_owned()),
        );
        if let Some(status) = state.status {
            return status.into_response();
        }
        let Some(asset) = state.assets.get(tag) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let host = headers[header::HOST].to_str().unwrap();
        let mut assets = vec![json!({"name": "other.txt", "url": format!("http://{host}/other")})];
        if asset.is_some() {
            assets.push(json!({"name": ASSET, "url": format!("http://{host}/asset/{tag}")}));
        }
        Json(json!({"tag_name": tag, "assets": assets})).into_response()
    }

    async fn file(
        State(fake): State<FakeGitHub>,
        Path(tag): Path<String>,
        headers: HeaderMap,
    ) -> Response {
        assert_eq!(headers[header::ACCEPT], "application/octet-stream");
        let state = fake.state.lock().unwrap();
        state
            .assets
            .get(&tag)
            .cloned()
            .flatten()
            .unwrap_or_default()
            .into_response()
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

    fn tag(tag: &str) -> ReleaseTag {
        ReleaseTag::parse(tag).unwrap()
    }

    #[test]
    fn takes_only_tags_safe_as_file_names() {
        assert_eq!(
            tag("db-2026-12-13-6da653d").as_str(),
            "db-2026-12-13-6da653d"
        );
        for bad in ["", ".db", "../db", "db/1", "db 1", "db?x"] {
            assert_eq!(ReleaseTag::parse(bad), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn gets_a_release_by_its_tag() {
        let fake = FakeGitHub::default();
        fake.release("db-2", Some(b"latest".to_vec()));
        fake.prerelease("db-3", Some(b"pinned".to_vec()));
        let releases = GitHubReleases::new(fake.serve().await, None).unwrap();

        let release = releases.tagged(&tag("db-3")).await.unwrap();
        assert_eq!(release.tag, "db-3");
        let mut out = Vec::new();
        releases.download(&release, &mut out).await.unwrap();
        assert_eq!(out, b"pinned");
        assert_eq!(
            fake.paths(),
            ["/repos/Madgrades/madgrades-course-db/releases/tags/db-3"]
        );
    }

    #[tokio::test]
    async fn reports_a_missing_tag() {
        let fake = FakeGitHub::default();
        fake.release("db-2", Some(Vec::new()));
        let releases = GitHubReleases::new(fake.serve().await, None).unwrap();
        let error = releases.tagged(&tag("db-9")).await.unwrap_err();
        assert!(error.to_string().contains("404"), "{error}");
    }
}
