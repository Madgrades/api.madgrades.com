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

/// Runs the binary with `args` and a configuration file in `dir` with
/// `textproto`, without the secrets' variables.
fn run_with_config(dir: &Path, textproto: &str, args: &[&str]) -> Output {
    let config = dir.join("config.textproto");
    fs::write(&config, textproto).unwrap();
    Command::new(BINARY)
        .args(args)
        .env("MADGRADES_CONFIG", config)
        .env_remove("MADGRADES_GITHUB_CLIENT_SECRET")
        .env_remove("MADGRADES_COOKIE_KEY")
        .output()
        .unwrap()
}

fn run(dir: &Path, args: &[&str]) -> Output {
    let textproto = format!(
        "api_db_path: {:?}\nbackups {{ dir: {:?} }}\n",
        dir.join("api.sqlite"),
        dir.join("backups"),
    );
    run_with_config(dir, &textproto, args)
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
        "SELECT account.kind, site.allowed_origin, token.name, token.hash, token.source
         FROM accounts AS account
         INNER JOIN site_accounts AS site ON account.id = site.account_id
         INNER JOIN api_tokens AS token ON account.id = token.account_id"
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let (kind, origin, hash) = (row.kind, row.allowed_origin, row.hash);
    assert_eq!(row.source, "v2");
    assert_eq!(row.name, "Site key");
    assert_eq!(kind, "site");
    assert_eq!(origin, "https://madgrades.com");
    assert_eq!(hash, token::hash(key));
}

#[test]
fn lists_and_sets_site_key_limits() {
    let dir = TempDir::new().unwrap();
    let origin = "https://staging.madgrades.com";
    let output = run(dir.path(), &["site-key", "create", "--origin", origin]);
    assert!(output.status.success(), "{}", stderr(&output));

    let output = run(dir.path(), &["site-key", "list"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "https://staging.madgrades.com: a bucket of 9600 calls that refills at 96 a second; in \
         pages of 16 calls, 600 that refills at 6 a second\n"
    );

    let set = |burst: &str, per_second: &str| {
        run(
            dir.path(),
            &[
                "site-key",
                "set-limit",
                "--origin",
                origin,
                "--burst",
                burst,
                "--per-second",
                per_second,
            ],
        )
    };
    let output = set("1920", "32");
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "https://staging.madgrades.com's site key was a bucket of 9600 calls that refills at \
         96 a second; in pages of 16 calls, 600 that refills at 6 a second.\nIt's now a bucket \
         of 1920 calls that refills at 32 a second; in pages of 16 calls, 120 that refills at \
         2 a second.\n"
    );
    let output = run(dir.path(), &["site-key", "list"]);
    assert!(
        stdout(&output).contains("a bucket of 1920 calls"),
        "{}",
        stdout(&output)
    );

    // A bucket smaller than a page, or a 0, is refused.
    for (burst, per_second) in [("15", "1"), ("0", "1"), ("16", "0")] {
        let output = set(burst, per_second);
        assert!(!output.status.success());
        assert_eq!(stdout(&output), "");
    }
    let output = run(dir.path(), &["site-key", "list"]);
    assert!(
        stdout(&output).contains("a bucket of 1920 calls"),
        "{}",
        stdout(&output)
    );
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
    let create = ["site-key", "create", "--origin", "https://madgrades.com"];
    let output = run_with_config(
        dir.path(),
        &format!("api_db_path: {:?}", dir.path().join("missing/api.sqlite")),
        &create,
    );
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("api.sqlite: "),
        "{}",
        stderr(&output)
    );

    let output = run_with_config(dir.path(), "trusted_proxy: maybe", &create);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("isn't a valid madgrades.config.v1.Config"),
        "{}",
        stderr(&output)
    );
}
