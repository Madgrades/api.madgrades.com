//! Keeps the server's database up to date with course-db's releases.
//!
//! Releases are kept in the data directory's `course-db/` folder, each as
//! `<tag>.sqlite`. The server serves the release its deployment pins (see
//! [`ReleasePin`]), or without a pin the latest. At startup it serves the
//! pinned release on disk, or without a pin the newest one there, or
//! downloads the release if there's none, trying again every minute until one
//! opens; until then it has no data to serve. With a pin, that's all: it
//! removes the releases on disk but the pinned one and the newest other, and
//! makes no further requests. Without one, it checks for a new
//! release every so often, and when there is one, downloads and gunzips it to
//! a temporary file beside the others, redacts its small grade reports (see
//! [`redact`]), checks that it opens and has the expected tables, renames it
//! into place and swaps it in. A release on disk with small reports that
//! aren't redacted, from before the server redacted them, is redacted in a
//! copy that replaces it. The release it
//! replaced stays until the next one, so requests that started on it can
//! still open connections to it.

use std::{
    ffi::OsStr,
    fs, io, iter,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use flate2::bufread::GzDecoder;
use tempfile::NamedTempFile;
use tokio::task::{JoinError, spawn_blocking};

use super::{
    CourseDb, Database,
    db::OpenError,
    github::{self, GitHubReleases, Release, ReleaseTag},
    redact,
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
    /// Redacting the release's small grade reports failed.
    #[error("redacting release {tag}: {source}")]
    Redact {
        /// The release.
        tag: String,
        /// Why.
        source: sqlx::Error,
    },
    /// The release's tag can't be a file name.
    #[error("release tag {0:?} isn't a valid file name")]
    Tag(String),
    /// The release's database is larger than [`MAX_DATABASE_BYTES`].
    #[error("release {0} is larger than {MAX_DATABASE_BYTES} bytes gunzipped")]
    TooLarge(String),
    /// A task opening or writing files panicked.
    #[error("updating panicked: {0}")]
    Panic(#[from] JoinError),
}

fn io_error(context: impl Into<String>) -> impl FnOnce(io::Error) -> UpdateError {
    let context = context.into();
    move |source| UpdateError::Io { context, source }
}

/// The largest database the server gunzips a release into. Releases are
/// about 410 MB; this leaves years of growth while keeping a gzip bomb from
/// filling the disk.
const MAX_DATABASE_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// The longest the server waits to try again when it has no release to serve
/// and getting one failed.
const RETRY: Duration = Duration::from_secs(60);

/// Which course-db release the server serves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReleasePin {
    /// The latest release on GitHub, and until a check finds it, the newest
    /// release on disk.
    Latest,
    /// Only the release with this tag, whether or not it's the latest. Each deployment pins the release it serves, so a release
    /// reaches it only once it's pinned there, and rolling back is pinning the
    /// one before.
    Tag(ReleaseTag),
}

/// Finds, downloads and swaps in course-db's releases.
#[derive(Clone, Debug)]
pub struct Updater {
    releases: GitHubReleases,
    dir: PathBuf,
    interval: Option<Duration>,
    pin: ReleasePin,
}

impl Updater {
    /// Creates an updater that serves the release `pin` names from
    /// `releases`, keeps them in `data_dir`'s `course-db/` folder, and checks
    /// for a new one every `interval`, or only until it has one for `None`.
    #[must_use]
    pub fn new(
        releases: GitHubReleases,
        data_dir: &Path,
        interval: Option<Duration>,
        pin: ReleasePin,
    ) -> Self {
        Self {
            releases,
            dir: data_dir.join("course-db"),
            interval,
            pin,
        }
    }

    /// The folder releases are kept in.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Unless `course_db` has a release already, swaps the release on disk
    /// into it, or the one from GitHub if there's none, trying again
    /// until one opens. Then, unless its interval is `None`, checks for a new
    /// release every interval, starting now, logging failures and trying again
    /// at the next check. It runs until it's aborted.
    pub async fn run(self, course_db: CourseDb) {
        let retry = self.interval.map_or(RETRY, |interval| interval.min(RETRY));
        while course_db.current().is_none() {
            match self.open_or_download().await {
                Ok(db) => {
                    tracing::info!(version = db.version(), "serving course-db release");
                    course_db.swap(db);
                }
                Err(error) => {
                    tracing::warn!(%error, "there's no course-db release to serve yet");
                    tokio::time::sleep(retry).await;
                }
            }
        }
        // A pinned server never downloads after this, so it removes the
        // releases a pin no longer needs here, or each promotion would leave
        // one more on disk.
        if let (ReleasePin::Tag(_), Some(current)) = (&self.pin, course_db.current()) {
            let dir = self.dir.clone();
            let current = current.path().to_owned();
            if let Err(error) =
                spawn_blocking(move || remove_all_but_newest_other(&dir, &current)).await
            {
                tracing::warn!(%error, "removing old course-db releases failed");
            }
        }
        let Some(interval) = self.interval else {
            return;
        };
        let mut ticks = tokio::time::interval(interval);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            if let Err(error) = self.check(&course_db).await {
                tracing::warn!(%error, "checking for a new course-db release failed");
            }
        }
    }

    /// Swaps the pinned release on disk, or without a pin the newest that
    /// opens, into `course_db`, returning whether there was one. It never
    /// downloads, so it's quick.
    ///
    /// # Errors
    ///
    /// Returns an error if the data directory can't be read.
    pub async fn open_from_disk(&self, course_db: &CourseDb) -> Result<bool, UpdateError> {
        let Some(db) = self.newest_on_disk().await? else {
            return Ok(false);
        };
        tracing::info!(version = db.version(), "serving course-db release");
        course_db.swap(db);
        Ok(true)
    }

    /// Opens the pinned release on disk, or without a pin the newest, or
    /// downloads the release if there's none.
    ///
    /// # Errors
    ///
    /// Returns an error if there's no release on disk and downloading one
    /// fails.
    pub async fn open_or_download(&self) -> Result<Database, UpdateError> {
        if let Some(db) = self.newest_on_disk().await? {
            return Ok(db);
        }
        tracing::info!(pin = ?self.pin, "no course-db release on disk; downloading it");
        let release = self.wanted().await?;
        self.download(&release).await
    }

    /// The release to serve: the pinned one, or without a pin the latest.
    async fn wanted(&self) -> Result<Release, UpdateError> {
        Ok(match &self.pin {
            ReleasePin::Latest => self.releases.latest().await?,
            ReleasePin::Tag(tag) => self.releases.tagged(tag).await?,
        })
    }

    /// Swaps in the pinned release, or without a pin the latest, if
    /// `course_db` isn't serving it already, returning whether it did.
    ///
    /// # Errors
    ///
    /// Returns an error if getting, downloading or opening the release fails,
    /// and then keeps serving the current one.
    pub async fn check(&self, course_db: &CourseDb) -> Result<bool, UpdateError> {
        // A pinned release never changes, so serving it needs no request.
        if let ReleasePin::Tag(tag) = &self.pin
            && course_db
                .current()
                .is_some_and(|db| db.version() == tag.as_str())
        {
            return Ok(false);
        }
        let release = self.wanted().await?;
        let current = course_db.current();
        if current
            .as_ref()
            .is_some_and(|db| db.version() == release.tag)
        {
            return Ok(false);
        }
        let db = self.download(&release).await?;
        let keep: Vec<PathBuf> = iter::once(&db)
            .chain(current.as_deref())
            .map(|db| db.path().to_owned())
            .collect();
        let old = course_db.swap(db);
        tracing::info!(
            version = release.tag,
            replaced = old.as_ref().map(|db| db.version()),
            "serving course-db release"
        );
        let dir = self.dir.clone();
        spawn_blocking(move || remove_releases(&dir, &keep)).await?;
        Ok(true)
    }

    /// The newest release in the folder that opens, by modification time,
    /// among those the pin allows: with a tag, only that release. Also removes
    /// temporary files a stopped download left.
    async fn newest_on_disk(&self) -> Result<Option<Database>, UpdateError> {
        let dir = self.dir.clone();
        let pin = self.pin.clone();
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
                } else if let Some(tag) = release_tag(&path)
                    && pin.allows(tag)
                {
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
            let opened = match Database::open(&path, &tag).await {
                Err(OpenError::Unredacted { .. }) => self.redact_on_disk(&path, &tag).await,
                opened => opened.map_err(UpdateError::from),
            };
            match opened {
                Ok(db) => return Ok(Some(db)),
                Err(error) => tracing::warn!(%error, "skipping a release on disk"),
            }
        }
        Ok(None)
    }

    /// Redacts the release `tag` at `path` in a copy, which replaces it, and
    /// opens it. The copy leaves the file a running server may still read as
    /// it is.
    async fn redact_on_disk(&self, path: &Path, tag: &str) -> Result<Database, UpdateError> {
        let copy = temporary_file(&self.dir)?;
        let (from, to) = (path.to_owned(), copy.path().to_owned());
        spawn_blocking(move || fs::copy(&from, &to))
            .await?
            .map_err(io_error(format!("copying release {tag}")))?;
        self.redacted(copy, path, tag).await
    }

    /// Redacts the release `tag` in the temporary file `sqlite`, checks that
    /// it opens, and renames it to `path`.
    async fn redacted(
        &self,
        sqlite: NamedTempFile,
        path: &Path,
        tag: &str,
    ) -> Result<Database, UpdateError> {
        let redacted =
            redact::redact(sqlite.path())
                .await
                .map_err(|source| UpdateError::Redact {
                    tag: tag.to_owned(),
                    source,
                })?;
        if redacted > 0 {
            tracing::error!(
                version = tag,
                redacted,
                "redacted small grade reports the release has counts for"
            );
        }
        // Check the file before it takes a release's name, and close it, since
        // its connections would open the old name.
        Database::open(sqlite.path(), tag).await?.close().await;
        sqlite
            .persist(path)
            .map_err(|e| e.error)
            .map_err(io_error(format!("renaming release {tag} into place")))?;
        Ok(Database::open(path, tag).await?)
    }

    /// Downloads `release`, checks that it opens, and renames it into place.
    async fn download(&self, release: &Release) -> Result<Database, UpdateError> {
        let tag = release.tag.clone();
        if ReleaseTag::parse(&tag).is_none() {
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
            // One byte past the limit tells a file at the limit from a larger
            // one.
            let mut decoder = io::Read::take(
                GzDecoder::new(io::BufReader::new(gz.as_file())),
                MAX_DATABASE_BYTES + 1,
            );
            let written = io::copy(&mut decoder, sqlite.as_file_mut())
                .map_err(io_error(format!("gunzipping release {gunzip_tag}")))?;
            if written > MAX_DATABASE_BYTES {
                return Err(UpdateError::TooLarge(gunzip_tag));
            }
            sqlite
                .as_file()
                .sync_all()
                .map_err(io_error(format!("gunzipping release {gunzip_tag}")))?;
            Ok::<_, UpdateError>(sqlite)
        })
        .await??;
        self.redacted(sqlite, &dir.join(format!("{tag}.sqlite")), &tag)
            .await
    }
}

impl ReleasePin {
    /// Whether the server may serve the release `tag` from disk.
    fn allows(&self, tag: &str) -> bool {
        match self {
            Self::Latest => true,
            Self::Tag(pinned) => pinned.as_str() == tag,
        }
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
        .filter(|tag| ReleaseTag::parse(tag).is_some())
}

/// Removes the releases in `dir` other than `current` and the newest other
/// one by modification time. That one may still be open in the container a
/// rolling deploy is replacing, and it's what a rollback would pin.
fn remove_all_but_newest_other(dir: &Path, current: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let newest_other = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| release_tag(path).is_some() && path != current)
        .max_by_key(|path| {
            fs::metadata(path)
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH)
        });
    let keep: Vec<PathBuf> = iter::once(current.to_owned()).chain(newest_other).collect();
    remove_releases(dir, &keep);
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
        updater_every(fake, data_dir, None).await
    }

    async fn updater_every(
        fake: &FakeGitHub,
        data_dir: &Path,
        interval: Option<Duration>,
    ) -> Updater {
        let releases = GitHubReleases::new(fake.serve().await, None).unwrap();
        Updater::new(releases, data_dir, interval, ReleasePin::Latest)
    }

    async fn pinned(fake: &FakeGitHub, data_dir: &Path, tag: &str) -> Updater {
        let releases = GitHubReleases::new(fake.serve().await, None).unwrap();
        Updater::new(
            releases,
            data_dir,
            None,
            ReleasePin::Tag(ReleaseTag::parse(tag).unwrap()),
        )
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

        let db = updater.open_or_download().await.unwrap();

        assert_eq!(db.version(), "db-1");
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

        let db = updater.open_or_download().await.unwrap();

        assert_eq!(db.version(), "db-new");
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
            .open_or_download()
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
        let course_db = CourseDb::new(updater.open_or_download().await.unwrap());

        fake.release("db-1", Some(release().await));
        assert!(!updater.check(&course_db).await.unwrap());

        fake.release("db-2", Some(release().await));
        let before = course_db.current().unwrap();
        assert!(updater.check(&course_db).await.unwrap());
        assert_eq!(course_db.current().unwrap().version(), "db-2");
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

    /// How many of the database's small grade reports aren't redacted.
    async fn small_reports(db: &Database) -> i64 {
        let mut connection = db.pool().acquire().await.unwrap();
        redact::count_small_reports(&mut connection).await.unwrap()
    }

    #[tokio::test]
    async fn redacts_a_downloaded_release() {
        let fake = FakeGitHub::default();
        let data = tempfile::tempdir().unwrap();
        let updater = updater(&fake, data.path()).await;
        let dir = updater.dir().to_owned();
        put_release(&dir, "db-1", Duration::ZERO).await;
        let course_db = CourseDb::new(updater.open_or_download().await.unwrap());
        let leaky = testing::Fixture::leaky().await;

        fake.release("db-2", Some(gzip(&fs::read(leaky.path()).unwrap())));
        assert!(updater.check(&course_db).await.unwrap());

        let db = course_db.current().unwrap();
        assert_eq!(db.version(), "db-2");
        assert_eq!(small_reports(&db).await, 0);
        assert_eq!(files(&dir), ["db-1.sqlite", "db-2.sqlite"]);
    }

    #[tokio::test]
    async fn redacts_a_release_on_disk_in_a_copy() {
        let fake = FakeGitHub::default();
        fake.fail(StatusCode::INTERNAL_SERVER_ERROR);
        let data = tempfile::tempdir().unwrap();
        let updater = updater(&fake, data.path()).await;
        let dir = updater.dir().to_owned();
        fs::create_dir_all(&dir).unwrap();
        let leaky = testing::Fixture::leaky().await;
        let path = dir.join("db-1.sqlite");
        fs::copy(leaky.path(), &path).unwrap();
        // A server still serving the release keeps reading the file it has.
        let before = fs::File::open(&path).unwrap();

        let db = updater.open_or_download().await.unwrap();

        assert_eq!(db.version(), "db-1");
        assert_eq!(small_reports(&db).await, 0);
        assert_eq!(files(&dir), ["db-1.sqlite"]);
        assert_eq!(
            before.metadata().unwrap().len(),
            fs::metadata(leaky.path()).unwrap().len()
        );
    }

    #[tokio::test]
    async fn skips_a_release_on_disk_it_cant_redact() {
        let fake = FakeGitHub::default();
        fake.fail(StatusCode::INTERNAL_SERVER_ERROR);
        let data = tempfile::tempdir().unwrap();
        let updater = updater(&fake, data.path()).await;
        let dir = updater.dir().to_owned();
        put_release(&dir, "db-old", Duration::from_secs(3600)).await;
        let leaky = testing::Fixture::leaky().await;
        let path = dir.join("db-new.sqlite");
        fs::copy(leaky.path(), &path).unwrap();
        // A file it can read but not write can't be redacted in place, and a
        // folder it can't write in can't hold a copy.
        let writable = fs::metadata(&dir).unwrap().permissions();
        let mut readonly = writable.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&dir, readonly).unwrap();

        let opened = updater.open_or_download().await;

        fs::set_permissions(&dir, writable).unwrap();
        assert_eq!(opened.unwrap().version(), "db-old");
    }

    async fn failed_check(asset: Vec<u8>, tag: &str) -> (UpdateError, Vec<String>) {
        let fake = FakeGitHub::default();
        let data = tempfile::tempdir().unwrap();
        let updater = updater(&fake, data.path()).await;
        let dir = updater.dir().to_owned();
        put_release(&dir, "db-1", Duration::ZERO).await;
        let course_db = CourseDb::new(updater.open_or_download().await.unwrap());

        fake.release(tag, Some(asset));
        let error = updater.check(&course_db).await.unwrap_err();
        assert_eq!(course_db.current().unwrap().version(), "db-1");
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
        // Redacting reads it first.
        assert!(matches!(error, UpdateError::Redact { .. }), "{error}");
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

    /// Waits until `course_db` serves `version`.
    async fn wait_for(course_db: &CourseDb, version: &str) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while course_db.current().is_none_or(|db| db.version() != version) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn checks_every_interval() {
        let fake = FakeGitHub::default();
        let data = tempfile::tempdir().unwrap();
        let updater = updater_every(&fake, data.path(), Some(Duration::from_millis(10))).await;
        put_release(updater.dir(), "db-1", Duration::ZERO).await;
        // The first check fails, and a later one swaps in db-2.
        fake.fail(StatusCode::INTERNAL_SERVER_ERROR);
        let course_db = CourseDb::empty();
        let task = tokio::spawn(updater.run(course_db.clone()));
        wait_for(&course_db, "db-1").await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        fake.release("db-2", Some(release().await));
        fake.recover();

        wait_for(&course_db, "db-2").await;
        task.abort();
    }

    #[tokio::test]
    async fn tries_again_until_there_is_a_release() {
        let fake = FakeGitHub::default();
        fake.fail(StatusCode::INTERNAL_SERVER_ERROR);
        let data = tempfile::tempdir().unwrap();
        let updater = updater_every(&fake, data.path(), Some(Duration::from_millis(10))).await;
        let course_db = CourseDb::empty();
        let task = tokio::spawn(updater.run(course_db.clone()));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(course_db.current().is_none());

        fake.release("db-1", Some(release().await));
        fake.recover();
        wait_for(&course_db, "db-1").await;
        task.abort();
    }

    #[tokio::test]
    async fn stops_after_the_first_release_without_an_interval() {
        let fake = FakeGitHub::default();
        fake.fail(StatusCode::INTERNAL_SERVER_ERROR);
        let data = tempfile::tempdir().unwrap();
        let updater = updater(&fake, data.path()).await;
        put_release(updater.dir(), "db-1", Duration::ZERO).await;
        let course_db = CourseDb::empty();
        updater.run(course_db.clone()).await;
        assert_eq!(course_db.current().unwrap().version(), "db-1");
    }

    #[tokio::test]
    async fn downloads_the_pinned_release_rather_than_the_latest() {
        let fake = FakeGitHub::default();
        fake.release("db-2", Some(release().await));
        fake.prerelease("db-3", Some(release().await));
        let data = tempfile::tempdir().unwrap();
        let updater = pinned(&fake, data.path(), "db-3").await;
        let dir = updater.dir().to_owned();

        let db = updater.open_or_download().await.unwrap();

        assert_eq!(db.version(), "db-3");
        assert_eq!(files(&dir), ["db-3.sqlite"]);
        assert_eq!(
            fake.paths(),
            ["/repos/Madgrades/madgrades-course-db/releases/tags/db-3"]
        );
    }

    #[tokio::test]
    async fn opens_only_the_pinned_release_on_disk() {
        let fake = FakeGitHub::default();
        fake.fail(StatusCode::INTERNAL_SERVER_ERROR);
        let data = tempfile::tempdir().unwrap();
        let updater = pinned(&fake, data.path(), "db-old").await;
        let dir = updater.dir().to_owned();
        put_release(&dir, "db-old", Duration::from_secs(7200)).await;
        put_release(&dir, "db-new", Duration::from_secs(3600)).await;

        let db = updater.open_or_download().await.unwrap();

        assert_eq!(db.version(), "db-old");
        assert_eq!(files(&dir), ["db-new.sqlite", "db-old.sqlite"]);
    }

    #[tokio::test]
    async fn serves_nothing_else_while_the_pinned_release_cant_be_had() {
        let fake = FakeGitHub::default();
        fake.release("db-new", Some(release().await));
        let data = tempfile::tempdir().unwrap();
        let updater = pinned(&fake, data.path(), "db-gone").await;
        put_release(updater.dir(), "db-new", Duration::ZERO).await;

        let error = updater.open_or_download().await.unwrap_err();

        assert!(error.to_string().contains("404"), "{error}");
        let course_db = CourseDb::empty();
        assert!(!updater.open_from_disk(&course_db).await.unwrap());
        assert!(course_db.current().is_none());
    }

    #[tokio::test]
    async fn checks_a_served_pin_without_a_request() {
        let fake = FakeGitHub::default();
        let data = tempfile::tempdir().unwrap();
        let updater = pinned(&fake, data.path(), "db-1").await;
        put_release(updater.dir(), "db-1", Duration::ZERO).await;
        let course_db = CourseDb::new(updater.open_or_download().await.unwrap());
        fake.fail(StatusCode::INTERNAL_SERVER_ERROR);

        assert!(!updater.check(&course_db).await.unwrap());

        assert_eq!(course_db.current().unwrap().version(), "db-1");
        assert_eq!(fake.paths(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn rolls_back_to_an_older_pin_and_keeps_one_other_release() {
        let fake = FakeGitHub::default();
        fake.fail(StatusCode::INTERNAL_SERVER_ERROR);
        let data = tempfile::tempdir().unwrap();
        let updater = pinned(&fake, data.path(), "db-2").await;
        let dir = updater.dir().to_owned();
        put_release(&dir, "db-1", Duration::from_hours(4)).await;
        put_release(&dir, "db-2", Duration::from_hours(3)).await;
        put_release(&dir, "db-3", Duration::from_hours(2)).await;
        put_release(&dir, "db-4", Duration::from_secs(3600)).await;

        // A restart pinned to db-2, older than what it served: no request,
        // and only db-2 and the newest other release, db-4, stay.
        let course_db = CourseDb::empty();
        updater.run(course_db.clone()).await;

        assert_eq!(course_db.current().unwrap().version(), "db-2");
        assert_eq!(files(&dir), ["db-2.sqlite", "db-4.sqlite"]);
        assert_eq!(fake.paths(), Vec::<String>::new());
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
