//! The Madgrades API's repo tooling: `cargo xtask <command>` from `v2/`.
//!
//! - `dev-db`: makes the database the sqlx query macros check queries
//!   against, and prints its `DATABASE_URL`.
//! - `prepare`: makes it and rewrites the macros' offline cache in `.sqlx/`
//!   from it, with `cargo sqlx prepare`.
//! - `prepare --check`: the same, but fails if the cache is out of date
//!   rather than rewriting it.
//!
//! The server reads two databases, `api.sqlite` and `course-db.sqlite`, but
//! the macros check against one, so the dev database has both schemas:
//! `api.sqlite`'s migrations and the course-db fixture's tables. No table
//! names collide.

use std::{
    error::Error,
    io::{self, Write as _},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use sqlx::{
    AssertSqlSafe, Connection as _,
    migrate::Migrator,
    sqlite::{SqliteConnectOptions, SqliteConnection},
};

const USAGE: &str = "usage: cargo xtask dev-db | prepare [--check]";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["dev-db"] => dev_db().await.and_then(|url| {
            writeln!(io::stdout().lock(), "DATABASE_URL={url}")?;
            Ok(ExitCode::SUCCESS)
        }),
        ["prepare"] => prepare(false).await,
        ["prepare", "--check"] => prepare(true).await,
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    result.unwrap_or_else(|error| {
        eprintln!("xtask: {error}");
        ExitCode::FAILURE
    })
}

/// The server crate's directory, `v2/`.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// Makes the dev database afresh in `target/sqlx/`, returning its URL.
async fn dev_db() -> Result<String, Box<dyn Error>> {
    let root = root();
    let dir = root.join("target/sqlx");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("dev.sqlite");
    for stale in ["dev.sqlite", "dev.sqlite-wal", "dev.sqlite-shm"] {
        match std::fs::remove_file(dir.join(stale)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }

    let mut connection = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true),
    )
    .await?;
    Migrator::new(root.join("migrations"))
        .await?
        .run(&mut connection)
        .await?;
    // One transaction, since one insert at a time waits for the disk each.
    let fixture = std::fs::read_to_string(root.join("tests/fixtures/course-db.sql"))?;
    let mut transaction = connection.begin().await?;
    sqlx::raw_sql(AssertSqlSafe(fixture))
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    connection.close().await?;

    let path = path.canonicalize()?;
    let path = path.to_str().ok_or("the dev database's path isn't UTF-8")?;
    Ok(format!("sqlite://{path}"))
}

/// Runs `cargo sqlx prepare` against the dev database, with `--check` if
/// `check`.
async fn prepare(check: bool) -> Result<ExitCode, Box<dyn Error>> {
    let url = dev_db().await?;
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.current_dir(root()).args(["sqlx", "prepare"]);
    if check {
        command.arg("--check");
    }
    let status = command
        .args(["--", "--all-targets"])
        .env("DATABASE_URL", url)
        .status()
        .map_err(|error| format!("running cargo sqlx (is sqlx-cli installed?): {error}"))?;
    Ok(if status.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
