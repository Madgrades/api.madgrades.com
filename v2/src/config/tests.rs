#![expect(
    clippy::unnecessary_self_imports,
    reason = "googletest's matches_pattern! expands to one"
)]

use std::collections::HashMap;

use googletest::prelude::*;

use super::*;

const EXAMPLE: &str = include_str!("../../config/example.textproto");
const DOCKER: &str = include_str!("../../config/docker.textproto");

fn key() -> String {
    STANDARD.encode([7; 64])
}

fn config(textproto: &str, vars: &[(&str, &str)]) -> std::result::Result<Config, ConfigError> {
    let vars: HashMap<_, _> = vars.iter().copied().collect();
    Config::parse(textproto, |name| {
        vars.get(name).map(|&value| value.to_owned())
    })
}

fn error(textproto: &str, vars: &[(&str, &str)]) -> String {
    config(textproto, vars).unwrap_err().to_string()
}

#[gtest]
fn defaults_without_a_file() {
    let config = config("", &[]).unwrap();
    expect_that!(config, eq(&Config::default()));
    expect_that!(
        config,
        matches_pattern!(Config {
            addr: eq(&"0.0.0.0:8080".parse::<SocketAddr>().unwrap()),
            updates: matches_pattern!(Updates {
                data_dir: eq(&PathBuf::from("data")),
                interval: some(eq(&Duration::from_secs(3600))),
                github_token: none(),
                pin: eq(&ReleasePin::Latest),
            }),
            api_db: eq(&PathBuf::from("api.sqlite")),
            backups: none(),
            base_url: eq(&Url::parse("http://localhost:8080").unwrap()),
            github: none(),
            cookie_key: none(),
            check_key: none(),
            trusted_proxy: eq(&false),
            v1_url: none(),
            site_url: eq(&Url::parse("https://madgrades.com").unwrap()),
            site_links: eq(&SiteLinks::V2),
        })
    );
}

#[gtest]
fn reads_every_field() {
    let key = [7; 64];
    let config = config(
        r#"
            listen_address: "127.0.0.1:3000"
            base_uri: "https://api.madgrades.com"
            api_db_path: "/var/lib/madgrades/api.sqlite"
            backups { dir: "/var/backups/madgrades" kept: 3 }
            github_app { client_id: "client-id" }
            trusted_proxy: true
            v1_uri: "http://api-v1:80"
            site_uri: "https://staging.madgrades.com"
            site_links: SITE_LINKS_V1
            course_data {
              dir: "/var/lib/madgrades"
              update_interval { seconds: 60 }
            }
        "#,
        &[
            (GITHUB_CLIENT_SECRET, "client-secret"),
            (COOKIE_KEY, &STANDARD.encode(key)),
            (GITHUB_TOKEN, "github-token"),
            (CHECK_KEY, " 0123456789abcdef0123456789abcdef \n"),
            (COURSE_DB_RELEASE, "db-2026-12-13-6da653d\n"),
        ],
    )
    .unwrap();
    expect_that!(
        config,
        eq(&Config {
            addr: "127.0.0.1:3000".parse().unwrap(),
            updates: Updates {
                data_dir: "/var/lib/madgrades".into(),
                interval: Some(Duration::from_secs(60)),
                github_token: Some(Secret::new("github-token")),
                pin: ReleasePin::Tag(ReleaseTag::parse("db-2026-12-13-6da653d").unwrap()),
            },
            api_db: "/var/lib/madgrades/api.sqlite".into(),
            backups: Some(Backups {
                dir: "/var/backups/madgrades".into(),
                kept: 3,
            }),
            base_url: Url::parse("https://api.madgrades.com").unwrap(),
            github: Some(GitHub::new(
                "client-id".to_owned(),
                Secret::new("client-secret")
            )),
            cookie_key: Some(Secret::new(key)),
            check_key: Some(Secret::new("0123456789abcdef0123456789abcdef")),
            trusted_proxy: true,
            v1_url: Some(Url::parse("http://api-v1:80").unwrap()),
            site_url: Url::parse("https://staging.madgrades.com").unwrap(),
            site_links: SiteLinks::V1,
        })
    );
}

#[gtest]
fn parses_the_example() {
    let config = config(
        EXAMPLE,
        &[
            (GITHUB_CLIENT_SECRET, "client-secret"),
            (COOKIE_KEY, &key()),
        ],
    )
    .unwrap();
    expect_that!(
        config,
        matches_pattern!(Config {
            base_url: eq(&Url::parse("https://api.madgrades.com").unwrap()),
            backups: some(anything()),
            github: some(anything()),
            trusted_proxy: eq(&true),
            v1_url: some(anything()),
            ..
        })
    );
}

#[gtest]
fn parses_the_docker_image_config() {
    expect_that!(
        config(DOCKER, &[]),
        ok(matches_pattern!(Config {
            addr: eq(&"0.0.0.0:8080".parse::<SocketAddr>().unwrap()),
            api_db: eq(&PathBuf::from("/data/api.sqlite")),
            updates: matches_pattern!(Updates {
                data_dir: eq(&PathBuf::from("/data")),
                interval: some(eq(&Duration::from_secs(3600))),
                ..
            }),
            ..
        }))
    );
}

#[gtest]
fn backups_kept_defaults_to_seven() {
    expect_that!(
        config(r#"backups { dir: "backups" }"#, &[]),
        ok(field!(
            Config.backups,
            some(eq(&Backups {
                dir: "backups".into(),
                kept: 7,
            }))
        ))
    );
}

#[gtest]
fn no_updates_stops_checking() {
    expect_that!(
        config("course_data { no_updates {} }", &[(GITHUB_TOKEN, "")]),
        ok(field!(
            Config.updates,
            matches_pattern!(Updates {
                data_dir: eq(&PathBuf::from("data")),
                interval: none(),
                github_token: none(),
                pin: eq(&ReleasePin::Latest),
            })
        ))
    );
}

#[gtest]
fn rejects_unknown_fields() {
    expect_that!(
        error("listen_adress: \"0.0.0.0:8080\"", &[]),
        all!(
            starts_with("the configuration file isn't a valid madgrades.config.v1.Config"),
            contains_substring("listen_adress")
        )
    );
    expect_that!(
        error("backups { dir: \"b\" keep: 3 }", &[]),
        contains_substring("'keep' not found")
    );
}

#[gtest]
fn rejects_text_that_isnt_textproto() {
    expect_that!(
        error("listen_address = 8080", &[]),
        starts_with("the configuration file isn't a valid madgrades.config.v1.Config")
    );
    expect_that!(
        error("trusted_proxy: yes", &[]),
        starts_with("the configuration file isn't a valid madgrades.config.v1.Config")
    );
}

#[gtest]
fn secrets_come_only_from_the_environment() {
    for field in [
        "cookie_key: \"x\"",
        "github_app { client_id: \"id\" client_secret: \"x\" }",
        "course_data { github_token: \"x\" }",
    ] {
        expect_that!(
            error(field, &[]),
            contains_substring("not found"),
            "{field}"
        );
    }
}

#[gtest]
fn debug_hides_secrets() {
    let config = config(
        "github_app { client_id: \"client-id\" }",
        &[
            (GITHUB_CLIENT_SECRET, "client-secret"),
            (GITHUB_TOKEN, "github-token"),
        ],
    )
    .unwrap();
    let debug = format!("{config:?}");
    expect_that!(debug, contains_substring("client-id"));
    expect_that!(debug, not(contains_substring("client-secret")));
    expect_that!(debug, not(contains_substring("github-token")));
}

#[gtest]
fn rejects_invalid_values() {
    let cases = [
        (
            r#"listen_address: "localhost""#,
            r#"listen_address is "localhost", but should be a socket address such as 0.0.0.0:8080"#,
        ),
        (
            r#"base_uri: "api.madgrades.com""#,
            r#"base_uri is "api.madgrades.com", but should be an http or https URL such as https://api.madgrades.com"#,
        ),
        (
            r#"base_uri: "ftp://api.madgrades.com""#,
            r#"base_uri is "ftp://api.madgrades.com", but should be an http or https URL such as https://api.madgrades.com"#,
        ),
        (
            r#"v1_uri: "api-v1:80""#,
            r#"v1_uri is "api-v1:80", but should be an http or https URL such as http://api-v1:80"#,
        ),
        (
            r#"site_uri: "madgrades.com""#,
            r#"site_uri is "madgrades.com", but should be an http or https URL such as https://madgrades.com"#,
        ),
        (
            r#"api_db_path: """#,
            r#"api_db_path is "", but should be a path"#,
        ),
        (
            "backups { kept: 3 }",
            r#"backups.dir is "", but should be a path"#,
        ),
        (
            r#"backups { dir: "b" kept: 0 }"#,
            r#"backups.kept is "0", but should be a positive number"#,
        ),
        (
            r#"backups { dir: "b" kept: -1 }"#,
            r#"backups.kept is "-1", but should be a positive number"#,
        ),
        (
            r#"course_data { dir: "" }"#,
            r#"course_data.dir is "", but should be a path"#,
        ),
        (
            "course_data { update_interval {} }",
            r#"course_data.update_interval is "{ seconds: 0 nanos: 0 }", but should be a positive duration such as { seconds: 3600 }, or no_updates {} to stop checking"#,
        ),
        (
            "course_data { update_interval { seconds: -1 } }",
            r#"course_data.update_interval is "{ seconds: -1 nanos: 0 }", but should be a positive duration such as { seconds: 3600 }, or no_updates {} to stop checking"#,
        ),
    ];
    for (textproto, expected) in cases {
        expect_that!(error(textproto, &[]), eq(expected), "{textproto}");
    }
}

#[gtest]
fn serves_the_latest_release_without_a_pin() {
    for vars in [
        &[][..],
        &[(COURSE_DB_RELEASE, "")],
        &[(COURSE_DB_RELEASE, " \n")],
    ] {
        expect_that!(
            config(DOCKER, vars),
            ok(field!(
                Config.updates,
                field!(Updates.pin, eq(&ReleasePin::Latest))
            )),
            "{vars:?}"
        );
    }
}

#[gtest]
fn rejects_a_pin_that_isnt_a_release_tag() {
    for tag in ["../db-1", "db 1", ".db-1", "db-1/x"] {
        expect_that!(
            error(DOCKER, &[(COURSE_DB_RELEASE, tag)]),
            eq(&format!(
                "MADGRADES_COURSE_DB_RELEASE is {tag:?}, but should be a course-db release \
                 tag such as db-2026-12-13-6da653d, or empty for the latest"
            )),
            "{tag}"
        );
    }
}

#[gtest]
fn rejects_two_update_settings() {
    expect_that!(
        error(
            "course_data { update_interval { seconds: 60 } no_updates {} }",
            &[]
        ),
        contains_substring("already set for oneof 'updates'")
    );
}

#[gtest]
fn rejects_half_a_github_app() {
    expect_that!(
        error("github_app { client_id: \"client-id\" }", &[]),
        eq("MADGRADES_GITHUB_CLIENT_SECRET isn't set, but should be set, since github_app is")
    );
    expect_that!(
        error("", &[(GITHUB_CLIENT_SECRET, "client-secret")]),
        eq("github_app isn't set, but should be set, since MADGRADES_GITHUB_CLIENT_SECRET is")
    );
    expect_that!(
        error("github_app {}", &[(GITHUB_CLIENT_SECRET, "client-secret")]),
        eq(r#"github_app.client_id is "", but should be the GitHub OAuth app's client ID"#)
    );
}

#[gtest]
fn rejects_invalid_cookie_key_without_showing_it() {
    for key in ["not base64!", &STANDARD.encode([1; 32])] {
        let error = error("", &[(COOKIE_KEY, key)]);
        expect_that!(
            error,
            all!(
                starts_with("MADGRADES_COOKIE_KEY isn't valid"),
                not(contains_substring(key))
            )
        );
    }
}

#[gtest]
fn takes_a_check_key_of_32_characters_or_none() {
    let short = "0123456789abcdef0123456789abcde";
    expect_that!(
        error("", &[(CHECK_KEY, short)]),
        all!(
            starts_with("MADGRADES_CHECK_KEY isn't valid"),
            not(contains_substring(short))
        )
    );
    expect_that!(
        config("", &[(CHECK_KEY, "  ")]),
        ok(matches_pattern!(Config {
            check_key: none(),
            ..
        }))
    );
}

#[gtest]
fn requires_sign_in_and_a_cookie_key_over_https() {
    let key = key();
    let https = r#"base_uri: "https://api.madgrades.com""#;
    let github = r#"github_app { client_id: "client-id" }"#;
    let secret = (GITHUB_CLIENT_SECRET, "client-secret");

    expect_that!(
        error(https, &[(COOKIE_KEY, &key)]),
        eq("github_app isn't set, but should be set, since base_uri is https")
    );
    expect_that!(
        error(&format!("{https} {github}"), &[secret]),
        eq("MADGRADES_COOKIE_KEY isn't set, but should be set, since base_uri is https")
    );
    expect_that!(
        config(&format!("{https} {github}"), &[secret, (COOKIE_KEY, &key)]),
        ok(matches_pattern!(Config {
            github: some(anything()),
            cookie_key: some(anything()),
            ..
        }))
    );

    // Over HTTP, as on localhost, both are optional.
    expect_that!(
        config(r#"base_uri: "http://localhost:3000""#, &[]),
        ok(matches_pattern!(Config {
            github: none(),
            cookie_key: none(),
            ..
        }))
    );
}

#[gtest]
fn rejects_removed_variables() {
    let cases = [
        (
            "MADGRADES_ADDR",
            "MADGRADES_ADDR is set, but the server no longer reads it: it moved to \
             listen_address in the configuration file MADGRADES_CONFIG names, so set that \
             and unset the variable",
        ),
        (
            "MADGRADES_BASE_URL",
            "MADGRADES_BASE_URL is set, but the server no longer reads it: it moved to \
             base_uri in the configuration file MADGRADES_CONFIG names, so set that and \
             unset the variable",
        ),
        (
            "MADGRADES_DATA_VERSION",
            "MADGRADES_DATA_VERSION is set, but the server no longer reads it: the data's \
             version is the course-db release's tag, so unset the variable",
        ),
    ];
    for (name, expected) in cases {
        expect_that!(error("", &[(name, "anything")]), eq(expected), "{name}");
    }
    // Every one is refused, even empty, and even with a valid file.
    for (name, replacement) in RETIRED {
        expect_that!(
            config(DOCKER, &[(name, "")]),
            err(matches_pattern!(ConfigError::Retired {
                name: eq(&name),
                replacement: eq(&replacement),
            })),
            "{name}"
        );
    }
}
