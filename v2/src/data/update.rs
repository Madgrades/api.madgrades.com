//! Keeps the server's database up to date with course-db's releases.
//!
//! Releases are kept in the data directory's `course-db/` folder, each as
//! `<tag>.sqlite`. At startup the server serves the newest one there, or
//! downloads the latest release if there's none. Then it checks for a new
//! release every so often, and when there is one, downloads and gunzips it to
//! a temporary file beside the others, checks that it opens and has the
//! expected tables, renames it into place and swaps it in. The release it
//! replaced stays until the next one, so requests that started on it can
//! still open connections to it.

use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use flate2::bufread::GzDecoder;
use tempfile::NamedTempFile;
use tokio::task::{JoinError, spawn_blocking};

use super::{
    CourseDb, Database,
    db::OpenError,
    github::{self, GitHubReleases, Release},
};

/// An error updating the database.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// Getting the release from GitHub failed.
    #[error(transparent)]
    GitHub(#[from] github::Error),
    /// Reading or writing the data directory failed.
    #[error("{context}: {source}")]
    Io {
        /// What failed.
        context: String,
        /// Why.
        source: io::Error,
    },
    /// The release's database can't be served.
    #[error(transparent)]
    Open(#[from] OpenError),
    /// The release's tag can't be a file name.
    #[error("release tag {0:?} isn't a valid file name")]
    Tag(String),
    /// A task opening or writing files panicked.
    #[error("updating panicked: {0}")]
    Panic(#[from] JoinError),
}

fn io_error(context: impl Into<String>) -> impl FnOnce(io::Error) -> UpdateError {
    let context = context.into();
    move |source| UpdateError::Io { context, source }
}

/// The variable with the directory the server keeps its data in, `data` by
/// default.
pub const DATA_DIR: &str = "MADGRADES_DATA_DIR";

/// The variable with how many seconds apart the server checks for a new
/// course-db release, 3600 by default. 0 turns the checks off.
pub const UPDATE_INTERVAL: &str = "MADGRADES_UPDATE_INTERVAL";

/// The variable with a GitHub token for checking course-db's releases, which
/// raises GitHub's rate limit. It's optional.
pub const GITHUB_TOKEN: &str = "GITHUB_TOKEN";

/// How the server keeps its course data, read from environment variables.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// The directory the server keeps its data in.
    pub data_dir: PathBuf,
    /// How often to check for a new release, or `None` to never check after
    /// startup.
    pub interval: Option<Duration>,
    /// A GitHub token for checking releases.
    pub github_token: Option<String>,
}

/// An environment variable with a value that isn't valid.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("{name} is {value:?}, but should be {expected}")]
pub struct SettingsError {
    name: &'static str,
    value: String,
    expected: &'static str,
}

impl Settings {
    /// Reads the settings from the process's environment variables.
    ///
    /// # Errors
    ///
    /// Returns an error if a variable is set to a value that isn't valid.
    pub fn from_env() -> Result<Self, SettingsError> {
        Self::from_vars(|name| std::env::var(name).ok())
    }

    /// Reads the settings from `var`, which returns a variable's value by its
    /// name, or `None` if it isn't set.
    ///
    /// # Errors
    ///
    /// Returns an error if a variable is set to a value that isn't valid.
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        let interval = match var(UPDATE_INTERVAL) {
            None => Some(Duration::from_secs(3600)),
            Some(value) => match value.parse() {
                Ok(0) => None,
                Ok(seconds) => Some(Duration::from_secs(seconds)),
                Err(_) => {
                    return Err(SettingsError {
                        name: UPDATE_INTERVAL,
                        value,
                        expected: "a whole number of seconds",
                    });
                }
            },
        };
        Ok(Self {
            data_dir: var(DATA_DIR).map_or_else(|| PathBuf::from("data"), PathBuf::from),
            interval,
            github_token: var(GITHUB_TOKEN).filter(|token| !token.is_empty()),
        })
    }

    /// Opens the newest release on disk, or downloads the latest from GitHub,
    /// and then checks GitHub for new ones every [`interval`](Self::interval).
    ///
    /// # Errors
    ///
    /// Returns an error if there's no release on disk and downloading one
    /// fails.
    pub async fn start(&self) -> Result<CourseDb, UpdateError> {
        let releases = GitHubReleases::new(github::API, self.github_token.clone())?;
        Updater::new(releases, &self.data_dir)
            .start(self.interval)
            .await
    }
}

/// Finds, downloads and swaps in course-db's releases.
#[derive(Clone, Debug)]
pub struct Updater {
    releases: GitHubReleases,
    dir: PathBuf,
}

impl Updater {
    /// Creates an updater that gets releases from `releases` and keeps them in
    /// `data_dir`'s `course-db/` folder.
    #[must_use]
    pub fn new(releases: GitHubReleases, data_dir: &Path) -> Self {
        Self {
            releases,
            dir: data_dir.join("course-db"),
        }
    }

    /// The folder releases are kept in.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Opens the newest release on disk, or downloads the latest if there's
    /// none, then, unless `interval` is `None`, checks for new releases every
    /// `interval` in a background task.
    ///
    /// # Errors
    ///
    /// Returns an error if there's no release on disk and downloading one
    /// fails.
    pub async fn start(self, interval: Option<Duration>) -> Result<CourseDb, UpdateError> {
        let db = if let Some(db) = self.newest_on_disk().await? {
            db
        } else {
            tracing::info!("no course-db release on disk; downloading the latest");
            let release = self.releases.latest().await?;
            self.download(&release).await?
        };
        tracing::info!(version = db.version(), "serving course-db release");
        let course_db = CourseDb::new(db);
        if let Some(interval) = interval {
            tokio::spawn(self.run(course_db.clone(), interval));
        }
        Ok(course_db)
    }

    /// Checks for a new release every `interval`, starting now, logging
    /// failures and trying again at the next check.
    pub async fn run(self, course_db: CourseDb, interval: Duration) {
        let mut ticks = tokio::time::interval(interval);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            if let Err(error) = self.check(&course_db).await {
                tracing::warn!(%error, "checking for a new course-db release failed");
            }
        }
    }

    /// Swaps in the latest release if `course_db` isn't serving it already,
    /// returning whether it did.
    ///
    /// # Errors
    ///
    /// Returns an error if getting, downloading or opening the release fails,
    /// and then keeps serving the current one.
    pub async fn check(&self, course_db: &CourseDb) -> Result<bool, UpdateError> {
        let release = self.releases.latest().await?;
        if release.tag == course_db.current().version() {
            return Ok(false);
        }
        let db = self.download(&release).await?;
        let keep = [db.path().to_owned(), course_db.current().path().to_owned()];
        let old = course_db.swap(db);
        tracing::info!(
            version = release.tag,
            replaced = old.version(),
            "serving course-db release"
        );
        let dir = self.dir.clone();
        spawn_blocking(move || remove_releases(&dir, &keep)).await?;
        Ok(true)
    }

    /// The newest release in the folder that opens, by modification time.
    /// Also removes temporary files a stopped download left.
    async fn newest_on_disk(&self) -> Result<Option<Database>, UpdateError> {
        let dir = self.dir.clone();
        let releases = spawn_blocking(move || {
            fs::create_dir_all(&dir).map_err(io_error(format!("creating {}", dir.display())))?;
            let mut releases = Vec::new();
            let entries =
                fs::read_dir(&dir).map_err(io_error(format!("reading {}", dir.display())))?;
            for entry in entries {
                let path = entry
                    .map_err(io_error(format!("reading {}", dir.display())))?
                    .path();
                if is_temporary(&path) {
                    remove(&path);
                } else if let Some(tag) = release_tag(&path) {
                    let modified = fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    releases.push((modified, tag.to_owned(), path));
                }
            }
            releases.sort_by(|a, b| b.cmp(a));
            Ok::<_, UpdateError>(releases)
        })
        .await??;
        for (_, tag, path) in releases {
            match Database::open(&path, tag).await {
                Ok(db) => return Ok(Some(db)),
                Err(error) => tracing::warn!(%error, "skipping a release on disk"),
            }
        }
        Ok(None)
    }

    /// Downloads `release`, checks that it opens, and renames it into place.
    async fn download(&self, release: &Release) -> Result<Database, UpdateError> {
        let tag = release.tag.clone();
        if !is_valid_tag(&tag) {
            return Err(UpdateError::Tag(tag));
        }
        let dir = self.dir.clone();
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(io_error(format!("creating {}", dir.display())))?;
        let gz = temporary_file(&dir)?;
        let mut out = tokio::fs::File::from_std(
            gz.reopen()
                .map_err(io_error(format!("opening {}", gz.path().display())))?,
        );
        tracing::info!(version = tag, "downloading course-db release");
        self.releases.download(release, &mut out).await?;
        drop(out);

        let gunzip_tag = tag.clone();
        let gunzip_dir = dir.clone();
        let sqlite = spawn_blocking(move || {
            let mut sqlite = temporary_file(&gunzip_dir)?;
            let mut decoder = GzDecoder::new(io::BufReader::new(gz.as_file()));
            io::copy(&mut decoder, sqlite.as_file_mut())
                .and_then(|_| sqlite.as_file().sync_all())
                .map_err(io_error(format!("gunzipping release {gunzip_tag}")))?;
            Ok::<_, UpdateError>(sqlite)
        })
        .await??;
        // Check the file before it takes a release's name, and close it, since
        // its connections would open the old name.
        Database::open(sqlite.path(), &tag).await?.close().await;
        let path = dir.join(format!("{tag}.sqlite"));
        sqlite
            .persist(&path)
            .map_err(|e| e.error)
            .map_err(io_error(format!("renaming release {tag} into place")))?;
        Ok(Database::open(path, tag).await?)
    }
}

/// A temporary file in `dir`, named so it's never taken for a release.
fn temporary_file(dir: &Path) -> Result<NamedTempFile, UpdateError> {
    tempfile::Builder::new()
        .prefix(".")
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(io_error(format!("creating a file in {}", dir.display())))
}

fn is_temporary(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.starts_with('.'))
        && path.extension() == Some(OsStr::new("tmp"))
}

/// The tag of a release's file, `<tag>.sqlite`.
fn release_tag(path: &Path) -> Option<&str> {
    path.file_name()
        .and_then(OsStr::to_str)
        .and_then(|name| name.strip_suffix(".sqlite"))
        .filter(|tag| is_valid_tag(tag))
}

/// Whether `tag` is safe as a file name: letters, digits, `-`, `_` and `.`,
/// not starting with `.`.
fn is_valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && !tag.starts_with('.')
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Removes the releases in `dir` other than `keep`.
fn remove_releases(dir: &Path, keep: &[PathBuf]) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for path in entries.filter_map(|entry| entry.ok().map(|e| e.path())) {
        if release_tag(&path).is_some() && !keep.contains(&path) {
            remove(&path);
        }
    }
}

fn remove(path: &Path) {
    match fs::remove_file(path) {
        Ok(()) => tracing::info!(path = %path.display(), "removed an old file"),
        Err(error) => tracing::warn!(%error, path = %path.display(), "removing an old file failed"),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use axum::http::StatusCode;
    use flate2::{Compression, write::GzEncoder};

    use super::*;
    use crate::data::{github::tests::FakeGitHub, testing};

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    /// The fixture's database, gzipped like a release's.
    async fn release() -> Vec<u8> {
        let fixture = testing::Fixture::new().await;
        gzip(&fs::read(fixture.path()).unwrap())
    }

    async fn updater(fake: &FakeGitHub, data_dir: &Path) -> Updater {
        let releases = GitHubReleases::new(fake.serve().await, None).unwrap();
        Updater::new(releases, data_dir)
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    async fn put_release(dir: &Path, tag: &str, age: Duration) {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(format!("{tag}.sqlite"));
        testing::write(&path).await;
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - age)
            .unwrap();
    }

    #[tokio::test]
    async fn downloads_a_release_when_there_is_none() {
        let fake = FakeGitHub::default();
        fake.release("db-1", Some(release().await));
        let data = tempfile::tempdir().unwrap();
        let updater = updater(&fake, data.path()).await;
        let dir = updater.dir().to_owned();

        let course_db = updater.start(None).await.unwrap();

        assert_eq!(course_db.current().version(), "db-1");
        assert_eq!(files(&dir), ["db-1.sqlite"]);
    }

    #[tokio::test]
    async fn opens_the_newest_release_on_disk() {
        let fake = FakeGitHub::default();
        fake.fail(StatusCode::INTERNAL_SERVER_ERROR);
        let data = tempfile::tempdir().unwrap();
        let updater = updater(&fake, data.path()).await;
        let dir = updater.dir().to_owned();
        put_release(&dir, "db-old", Duration::from_secs(7200)).await;
        put_release(&dir, "db-new", Duration::from_secs(3600)).await;
        fs::write(dir.join("db-broken.sqlite"), "not a database").unwrap();
        fs::write(dir.join(".stopped.tmp"), "partial").unwrap();
        fs::write(dir.join("notes.txt"), "").unwrap();

        let course_db = updater.start(None).await.unwrap();

        assert_eq!(course_db.current().version(), "db-new");
        assert_eq!(
            files(&dir),
            [
                "db-broken.sqlite",
                "db-new.sqlite",
                "db-old.sqlite",
                "notes.txt"
            ]
        );
    }

    #[tokio::test]
    async fn fails_to_start_without_a_release() {
        let fake = FakeGitHub::default();
        fake.fail(StatusCode::INTERNAL_SERVER_ERROR);
        let data = tempfile::tempdir().unwrap();
        let error = updater(&fake, data.path())
            .await
            .start(None)
            .await
            .unwrap_err();
        assert!(matches!(error, UpdateError::GitHub(_)), "{error}");
    }

    #[tokio::test]
    async fn swaps_in_new_releases() {
        let fake = FakeGitHub::default();
        let data = tempfile::tempdir().unwrap();
        let updater = updater(&fake, data.path()).await;
        let dir = updater.dir().to_owned();
        put_release(&dir, "db-1", Duration::ZERO).await;
        let course_db = updater.clone().start(None).await.unwrap();

        fake.release("db-1", Some(release().await));
        assert!(!updater.check(&course_db).await.unwrap());

        fake.release("db-2", Some(release().await));
        let before = course_db.current();
        assert!(updater.check(&course_db).await.unwrap());
        assert_eq!(course_db.current().version(), "db-2");
        // The replaced release stays for the requests still reading it.
        assert_eq!(files(&dir), ["db-1.sqlite", "db-2.sqlite"]);
        sqlx::query!("SELECT 1 AS x")
            .fetch_one(before.pool())
            .await
            .unwrap();

        fake.release("db-3", Some(release().await));
        assert!(updater.check(&course_db).await.unwrap());
        assert_eq!(files(&dir), ["db-2.sqlite", "db-3.sqlite"]);
    }

    async fn failed_check(asset: Vec<u8>, tag: &str) -> (UpdateError, Vec<String>) {
        let fake = FakeGitHub::default();
        let data = tempfile::tempdir().unwrap();
        let updater = updater(&fake, data.path()).await;
        let dir = updater.dir().to_owned();
        put_release(&dir, "db-1", Duration::ZERO).await;
        let course_db = updater.clone().start(None).await.unwrap();

        fake.release(tag, Some(asset));
        let error = updater.check(&course_db).await.unwrap_err();
        assert_eq!(course_db.current().version(), "db-1");
        (error, files(&dir))
    }

    #[tokio::test]
    async fn keeps_the_current_release_when_a_download_isnt_gzipped() {
        let (error, files) = failed_check(b"not gzipped".to_vec(), "db-2").await;
        assert!(
            error.to_string().starts_with("gunzipping release db-2: "),
            "{error}"
        );
        assert_eq!(files, ["db-1.sqlite"]);
    }

    #[tokio::test]
    async fn keeps_the_current_release_when_a_download_isnt_a_database() {
        let (error, files) = failed_check(gzip(b"not a database"), "db-2").await;
        assert!(matches!(error, UpdateError::Open(_)), "{error}");
        assert_eq!(files, ["db-1.sqlite"]);
    }

    #[tokio::test]
    async fn rejects_a_tag_that_isnt_a_file_name() {
        let (error, files) = failed_check(release().await, "../db-2").await;
        assert_eq!(
            error.to_string(),
            "release tag \"../db-2\" isn't a valid file name"
        );
        assert_eq!(files, ["db-1.sqlite"]);
    }

    #[tokio::test]
    async fn checks_every_interval() {
        let fake = FakeGitHub::default();
        let data = tempfile::tempdir().unwrap();
        let updater = updater(&fake, data.path()).await;
        put_release(updater.dir(), "db-1", Duration::ZERO).await;
        // The first check fails, and a later one swaps in db-2.
        fake.fail(StatusCode::INTERNAL_SERVER_ERROR);
        let course_db = updater
            .start(Some(Duration::from_millis(10)))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        fake.release("db-2", Some(release().await));
        fake.recover();

        tokio::time::timeout(Duration::from_secs(10), async {
            while course_db.current().version() != "db-2" {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    fn settings(vars: &[(&str, &str)]) -> Result<Settings, SettingsError> {
        Settings::from_vars(|name| {
            vars.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| (*v).to_owned())
        })
    }

    #[test]
    fn reads_settings() {
        assert_eq!(
            settings(&[]),
            Ok(Settings {
                data_dir: PathBuf::from("data"),
                interval: Some(Duration::from_secs(3600)),
                github_token: None,
            })
        );
        assert_eq!(
            settings(&[
                (DATA_DIR, "/var/lib/madgrades"),
                (UPDATE_INTERVAL, "60"),
                (GITHUB_TOKEN, "token"),
            ]),
            Ok(Settings {
                data_dir: PathBuf::from("/var/lib/madgrades"),
                interval: Some(Duration::from_secs(60)),
                github_token: Some("token".to_owned()),
            })
        );
        let off = settings(&[(UPDATE_INTERVAL, "0"), (GITHUB_TOKEN, "")]).unwrap();
        assert_eq!((off.interval, off.github_token), (None, None));
        assert_eq!(
            settings(&[(UPDATE_INTERVAL, "1h")])
                .unwrap_err()
                .to_string(),
            "MADGRADES_UPDATE_INTERVAL is \"1h\", but should be a whole number of seconds"
        );
    }

    #[tokio::test]
    async fn starts_from_settings() {
        let data = tempfile::tempdir().unwrap();
        put_release(&data.path().join("course-db"), "db-1", Duration::ZERO).await;
        let settings = Settings {
            data_dir: data.path().to_owned(),
            interval: None,
            github_token: None,
        };
        let course_db = settings.start().await.unwrap();
        assert_eq!(course_db.current_version(), "db-1");
    }

    #[test]
    fn tells_release_files() {
        assert_eq!(release_tag(Path::new("d/db-1.sqlite")), Some("db-1"));
        assert_eq!(release_tag(Path::new("d/.db-1.sqlite")), None);
        assert_eq!(release_tag(Path::new("d/db 1.sqlite")), None);
        assert_eq!(release_tag(Path::new("d/db-1.txt")), None);
        assert!(is_temporary(Path::new("d/.abc.tmp")));
        assert!(!is_temporary(Path::new("d/abc.tmp")));
    }

    #[test]
    fn ignores_a_missing_folder_when_removing() {
        remove_releases(Path::new("/nonexistent/course-db"), &[]);
        remove(Path::new("/nonexistent/course-db/db-1.sqlite"));
    }
}
