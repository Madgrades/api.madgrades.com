//! Setup the integration tests share.

pub mod browser;
pub mod github;

use std::path::Path;

use sqlx::{
    AssertSqlSafe, Connection as _,
    sqlite::{SqliteConnectOptions, SqliteConnection},
};

/// Writes the course-db fixture, a slice of a real release, as the release
/// `db-test` in `data_dir`'s `course-db/` folder, where the server looks for
/// releases, and returns its tag. It's one transaction, since one insert at
/// a time waits for the disk each.
pub async fn write_release(data_dir: &Path) -> &'static str {
    let tag = "db-test";
    let dir = data_dir.join("course-db");
    std::fs::create_dir_all(&dir).unwrap();
    let options = SqliteConnectOptions::new()
        .filename(dir.join(format!("{tag}.sqlite")))
        .create_if_missing(true);
    let mut connection = SqliteConnection::connect_with(&options).await.unwrap();
    let mut transaction = connection.begin().await.unwrap();
    sqlx::raw_sql(AssertSqlSafe(include_str!("../fixtures/course-db.sql")))
        .execute(&mut *transaction)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    connection.close().await.unwrap();
    tag
}
