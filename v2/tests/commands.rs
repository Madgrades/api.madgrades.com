//! Tests the binary's commands: making the site key and importing v1's
//! accounts.
#![cfg(unix)]

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use madgrades_api::accounts::token;
use sqlx::{SqlitePool, sqlite::SqliteConnectOptions};
use tempfile::TempDir;

const BINARY: &str = env!("CARGO_BIN_EXE_madgrades-api");

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(BINARY)
        .args(args)
        .env("MADGRADES_API_DB", dir.join("api.sqlite"))
        .env("MADGRADES_BACKUP_DIR", dir.join("backups"))
        .env_remove("MADGRADES_BASE_URL")
        .env_remove("MADGRADES_TRUSTED_PROXY")
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

#[tokio::test]
async fn makes_the_site_key_and_shows_it_once() {
    let dir = TempDir::new().unwrap();
    let output = run(
        dir.path(),
        &["site-key", "create", "--origin", "https://madgrades.com"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let key = stdout(&output);
    let key = key.strip_suffix('\n').unwrap();
    assert!(key.starts_with("mg_"), "{key}");
    assert!(
        stderr(&output).contains("shown only this once"),
        "{}",
        stderr(&output)
    );

    let db = SqlitePool::connect_with(
        SqliteConnectOptions::new().filename(dir.path().join("api.sqlite")),
    )
    .await
    .unwrap();
    let row = sqlx::query!(
        "SELECT a.kind, s.allowed_origin, t.hash, t.source FROM accounts a
         JOIN site_accounts s ON s.account_id = a.id JOIN tokens t ON t.account_id = a.id"
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let (kind, origin, hash) = (row.kind, row.allowed_origin, row.hash);
    assert_eq!(row.source, "v2");
    assert_eq!(kind, "site");
    assert_eq!(origin, "https://madgrades.com");
    assert_eq!(hash, token::hash(key));
}

#[test]
fn rejects_an_invalid_origin() {
    let dir = TempDir::new().unwrap();
    let output = run(
        dir.path(),
        &["site-key", "create", "--origin", "https://madgrades.com/"],
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("isn't an origin"),
        "{}",
        stderr(&output)
    );
    assert_eq!(stdout(&output), "");
    assert!(!dir.path().join("api.sqlite").exists());
}

#[test]
fn imports_v1_accounts() {
    let dir = TempDir::new().unwrap();
    let users = dir.path().join("users.csv");
    let identities = dir.path().join("identities.csv");
    fs::write(
        &users,
        "\"1\",\"Ada\",\\N,\"2017-09-01 12:34:56\",\"0123456789abcdef0123456789abcdef\"\n\
         \"2\",\"Bob\",\\N,\"2017-09-02 12:34:56\",\\N\n",
    )
    .unwrap();
    fs::write(&identities, "\"1\",\"github\",\"9000001\"\n").unwrap();
    let args = [
        "import-v1",
        "--users",
        users.to_str().unwrap(),
        "--identities",
        identities.to_str().unwrap(),
    ];

    let output = run(dir.path(), &args);
    assert!(output.status.success(), "{}", stderr(&output));
    let summary = stdout(&output);
    assert!(
        summary.starts_with("Created 1 accounts and updated 0.\n"),
        "{summary}"
    );
    assert!(
        summary.contains("Skipped 1 users without a GitHub identity"),
        "{summary}"
    );
    // It backs up first.
    assert!(stderr(&output).contains("Backed api.sqlite up to "));

    let output = run(dir.path(), &args);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).starts_with("Created 0 accounts and updated 1.\n"));
}

#[test]
fn reports_an_unreadable_export() {
    let dir = TempDir::new().unwrap();
    let users = dir.path().join("users.csv");
    let identities = dir.path().join("identities.csv");
    fs::write(&identities, "").unwrap();
    let args = |users: &Path| {
        run(
            dir.path(),
            &[
                "import-v1",
                "--users",
                users.to_str().unwrap(),
                "--identities",
                identities.to_str().unwrap(),
            ],
        )
    };

    let output = args(&users);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains(&format!("{}: ", users.display())),
        "{}",
        stderr(&output)
    );

    fs::write(&users, "1,2,3\n").unwrap();
    let output = args(&users);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains(&format!("{}: line 1: has 3 fields", users.display())),
        "{}",
        stderr(&output)
    );

    fs::write(&users, "").unwrap();
    fs::write(&identities, "x,github,1\n").unwrap();
    let output = args(&users);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains(&format!("{}: line 1: user_id", identities.display())),
        "{}",
        stderr(&output)
    );
    assert!(!dir.path().join("api.sqlite").exists());
}

#[test]
fn reports_an_invalid_config() {
    let dir = TempDir::new().unwrap();
    let output = Command::new(BINARY)
        .args(["site-key", "create", "--origin", "https://madgrades.com"])
        .env("MADGRADES_API_DB", dir.path().join("missing/api.sqlite"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("api.sqlite: "),
        "{}",
        stderr(&output)
    );

    let output = Command::new(BINARY)
        .args(["site-key", "create", "--origin", "https://madgrades.com"])
        .env("MADGRADES_TRUSTED_PROXY", "maybe")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("MADGRADES_TRUSTED_PROXY is \"maybe\""),
        "{}",
        stderr(&output)
    );
}
