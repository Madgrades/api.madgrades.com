//! The server's configuration, read from environment variables.

use std::{env, error::Error, fmt, net::SocketAddr, path::PathBuf, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use oauth2::url::Url;

/// The variable with the address to listen on, `0.0.0.0:8080` by default.
pub const ADDR: &str = "MADGRADES_ADDR";

/// The variable with the directory the server keeps course-db's releases in,
/// in its `course-db/` folder, `data` by default.
pub const DATA_DIR: &str = "MADGRADES_DATA_DIR";

/// The variable with how many seconds apart the server checks for a new
/// course-db release, 3600 by default. 0 turns the checks off once the server
/// has a release.
pub const UPDATE_INTERVAL: &str = "MADGRADES_UPDATE_INTERVAL";

/// The variable with a GitHub token the server checks course-db's releases
/// with, which raises GitHub's rate limit. Without it, the server checks
/// without one.
pub const GITHUB_TOKEN: &str = "MADGRADES_GITHUB_TOKEN";

/// The variable with the path to `api.sqlite`, `api.sqlite` by default.
pub const API_DB: &str = "MADGRADES_API_DB";

/// The variable with the directory to back `api.sqlite` up to. Without it,
/// there are no backups.
pub const BACKUP_DIR: &str = "MADGRADES_BACKUP_DIR";

/// The variable with the number of backups to keep, 7 by default.
pub const BACKUPS_KEPT: &str = "MADGRADES_BACKUPS_KEPT";

/// The variable with the URL people reach the server at,
/// `http://localhost:8080` by default. GitHub sends people back to it after
/// they sign in.
pub const BASE_URL: &str = "MADGRADES_BASE_URL";

/// The variable with the GitHub OAuth app's client ID. Without it and
/// [`GITHUB_CLIENT_SECRET`], sign-in is off.
pub const GITHUB_CLIENT_ID: &str = "MADGRADES_GITHUB_CLIENT_ID";

/// The variable with the GitHub OAuth app's client secret.
pub const GITHUB_CLIENT_SECRET: &str = "MADGRADES_GITHUB_CLIENT_SECRET";

/// The variable with the key that signs and encrypts cookies: at least 64
/// bytes, in base64. Without it, the server makes a key when it starts, so
/// sessions end when it restarts.
pub const COOKIE_KEY: &str = "MADGRADES_COOKIE_KEY";

/// The variable that says the server is behind a reverse proxy that appends
/// the client's address to `X-Forwarded-For`: `true` or `false`, `false` by
/// default. When it's `true`, the rate limits take a client's address from
/// that header's last entry rather than the connection's.
pub const TRUSTED_PROXY: &str = "MADGRADES_TRUSTED_PROXY";
/// The variable with the URL of the v1 server, such as `http://api-v1:80`,
/// which `/v1` and v1's assets are forwarded to. Without it, `/v1` isn't
/// served.
pub const V1_URL: &str = "MADGRADES_V1_URL";

/// The server's configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The address to listen on.
    pub addr: SocketAddr,
    /// How the server gets and updates the course data.
    pub updates: Updates,
    /// The path to `api.sqlite`, or `:memory:` for a database that lasts as
    /// long as the server.
    pub api_db: PathBuf,
    /// Where to back `api.sqlite` up to, if anywhere.
    pub backups: Option<Backups>,
    /// The URL people reach the server at.
    pub base_url: Url,
    /// The GitHub OAuth app people sign in with, if sign-in is on.
    pub github: Option<GitHub>,
    /// The key that signs and encrypts cookies, if one is set.
    pub cookie_key: Option<Secret>,
    /// Whether the server is behind a reverse proxy whose `X-Forwarded-For`
    /// has the client's address.
    pub trusted_proxy: bool,
    /// The v1 server that `/v1` is forwarded to, if it's served.
    pub v1_url: Option<Url>,
}

/// Where the server keeps course-db's releases, and how it checks for new
/// ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Updates {
    /// The directory the releases are in, in its `course-db/` folder.
    pub data_dir: PathBuf,
    /// How often to check for a new release, or `None` to stop once there's
    /// one.
    pub interval: Option<Duration>,
    /// A GitHub token to check releases with, if one is set.
    pub github_token: Option<Secret>,
}

/// Where to back `api.sqlite` up to, and how many backups to keep.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backups {
    /// The directory the backups are in.
    pub dir: PathBuf,
    /// How many of the most recent backups to keep.
    pub kept: usize,
}

/// A GitHub OAuth app, and the GitHub endpoints it uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHub {
    /// The app's client ID.
    pub client_id: String,
    /// The app's client secret.
    pub client_secret: Secret,
    /// The page people authorize the app on.
    pub authorize_url: Url,
    /// The endpoint that exchanges an authorization code for an access token.
    pub token_url: Url,
    /// The root of GitHub's REST API.
    pub api_url: Url,
}

impl GitHub {
    /// An app on github.com with the given credentials.
    #[must_use]
    pub fn new(client_id: String, client_secret: Secret) -> Self {
        Self {
            client_id,
            client_secret,
            authorize_url: url("https://github.com/login/oauth/authorize"),
            token_url: url("https://github.com/login/oauth/access_token"),
            api_url: url("https://api.github.com/"),
        }
    }
}

/// Parses a URL that's known to be valid.
#[expect(
    clippy::unreachable,
    reason = "only called with constant URLs, which the config tests parse"
)]
fn url(url: &str) -> Url {
    Url::parse(url).unwrap_or_else(|error| unreachable!("{url} is invalid: {error}"))
}

/// A secret value, which `Debug` doesn't show.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Vec<u8>);

impl Secret {
    /// Wraps a secret value.
    #[must_use]
    pub fn new(value: impl Into<Vec<u8>>) -> Self {
        Self(value.into())
    }

    /// The secret's bytes.
    #[must_use]
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl Config {
    /// Reads the configuration from the process's environment variables.
    ///
    /// # Errors
    ///
    /// Returns an error if a variable is set to a value that isn't valid.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_vars(|name| env::var(name).ok())
    }

    /// Reads the configuration from `var`, which returns a variable's value by
    /// its name, or `None` if it isn't set.
    ///
    /// # Errors
    ///
    /// Returns an error if a variable is set to a value that isn't valid.
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let addr = match var(ADDR) {
            Some(value) => value.parse().map_err(|_| ConfigError {
                name: ADDR,
                value: Value::Shown(value),
                expected: "a socket address such as 0.0.0.0:8080",
            })?,
            None => SocketAddr::from(([0, 0, 0, 0], 8080)),
        };
        let updates = updates(&var)?;
        let api_db = PathBuf::from(var(API_DB).unwrap_or_else(|| "api.sqlite".to_owned()));
        let kept = match var(BACKUPS_KEPT) {
            Some(value) => match value.parse() {
                Ok(kept) if kept > 0 => kept,
                _ => {
                    return Err(ConfigError {
                        name: BACKUPS_KEPT,
                        value: Value::Shown(value),
                        expected: "a positive number",
                    });
                }
            },
            None => 7,
        };
        let backups = var(BACKUP_DIR).map(|dir| Backups {
            dir: dir.into(),
            kept,
        });
        let base_url = match var(BASE_URL) {
            Some(value) => http_url(
                BASE_URL,
                value,
                "an http or https URL such as https://api.madgrades.com",
            )?,
            None => url("http://localhost:8080"),
        };
        let github = match (var(GITHUB_CLIENT_ID), var(GITHUB_CLIENT_SECRET)) {
            (Some(id), Some(secret)) => Some(GitHub::new(id, Secret::new(secret))),
            (None, None) => None,
            (Some(_), None) => {
                return Err(ConfigError {
                    name: GITHUB_CLIENT_SECRET,
                    value: Value::Unset,
                    expected: "set, since MADGRADES_GITHUB_CLIENT_ID is",
                });
            }
            (None, Some(_)) => {
                return Err(ConfigError {
                    name: GITHUB_CLIENT_ID,
                    value: Value::Unset,
                    expected: "set, since MADGRADES_GITHUB_CLIENT_SECRET is",
                });
            }
        };
        let cookie_key = match var(COOKIE_KEY) {
            Some(value) => match STANDARD.decode(value.trim()) {
                Ok(key) if key.len() >= 64 => Some(Secret::new(key)),
                _ => {
                    return Err(ConfigError {
                        name: COOKIE_KEY,
                        value: Value::Hidden,
                        expected: "at least 64 bytes in base64, such as from `openssl rand -base64 64`",
                    });
                }
            },
            None => None,
        };
        let trusted_proxy = parse_bool(TRUSTED_PROXY, var(TRUSTED_PROXY))?;
        let v1_url = var(V1_URL)
            .map(|value| {
                http_url(
                    V1_URL,
                    value,
                    "an http or https URL such as http://api-v1:80",
                )
            })
            .transpose()?;
        // Over HTTPS, the server is in production, where starting without
        // sign-in or with sessions that end on restart is a mistake.
        if base_url.scheme() == "https" {
            let required = [
                (GITHUB_CLIENT_ID, github.is_some()),
                (COOKIE_KEY, cookie_key.is_some()),
            ];
            if let Some((name, _)) = required.into_iter().find(|(_, set)| !set) {
                return Err(ConfigError {
                    name,
                    value: Value::Unset,
                    expected: "set, since MADGRADES_BASE_URL is https",
                });
            }
        }
        Ok(Self {
            addr,
            updates,
            api_db,
            backups,
            base_url,
            github,
            cookie_key,
            trusted_proxy,
            v1_url,
        })
    }
}

/// How the server gets and updates the course data, from `var`.
fn updates(var: &impl Fn(&str) -> Option<String>) -> Result<Updates, ConfigError> {
    let interval = match var(UPDATE_INTERVAL) {
        Some(value) => match value.parse() {
            Ok(0) => None,
            Ok(seconds) => Some(Duration::from_secs(seconds)),
            Err(_) => {
                return Err(ConfigError {
                    name: UPDATE_INTERVAL,
                    value: Value::Shown(value),
                    expected: "a whole number of seconds",
                });
            }
        },
        None => Some(Duration::from_secs(3600)),
    };
    Ok(Updates {
        data_dir: PathBuf::from(var(DATA_DIR).unwrap_or_else(|| "data".to_owned())),
        interval,
        github_token: var(GITHUB_TOKEN)
            .filter(|token| !token.is_empty())
            .map(Secret::new),
    })
}

/// A `true` or `false` variable's value, `false` if it isn't set.
fn parse_bool(name: &'static str, value: Option<String>) -> Result<bool, ConfigError> {
    match value.as_deref() {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(ConfigError {
            name,
            value: Value::Shown(value.unwrap_or_default()),
            expected: "true or false",
        }),
    }
}

/// Parses `value`, the value of the variable `name`, as an http or https URL
/// with a host, or returns an error saying it should be `expected`.
fn http_url(name: &'static str, value: String, expected: &'static str) -> Result<Url, ConfigError> {
    match Url::parse(&value) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && url.has_host() => Ok(url),
        _ => Err(ConfigError {
            name,
            value: Value::Shown(value),
            expected,
        }),
    }
}

/// An environment variable with a value that isn't valid.
#[derive(Debug, PartialEq, Eq)]
pub struct ConfigError {
    name: &'static str,
    value: Value,
    expected: &'static str,
}

/// The value of a variable in a [`ConfigError`].
#[derive(Debug, PartialEq, Eq)]
enum Value {
    Shown(String),
    /// A secret, which the error doesn't repeat.
    Hidden,
    Unset,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = self.name;
        let expected = self.expected;
        match &self.value {
            Value::Shown(value) => write!(f, "{name} is {value:?}, but should be {expected}"),
            Value::Hidden => write!(f, "{name} isn't valid: it should be {expected}"),
            Value::Unset => write!(f, "{name} isn't set, but should be {expected}"),
        }
    }
}

impl Error for ConfigError {}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn config(vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let vars: HashMap<_, _> = vars.iter().copied().collect();
        Config::from_vars(|name| vars.get(name).map(|&value| value.to_owned()))
    }

    fn error(vars: &[(&str, &str)]) -> String {
        config(vars).unwrap_err().to_string()
    }

    #[test]
    fn defaults() {
        assert_eq!(
            config(&[]),
            Ok(Config {
                addr: "0.0.0.0:8080".parse().unwrap(),
                updates: Updates {
                    data_dir: "data".into(),
                    interval: Some(Duration::from_secs(3600)),
                    github_token: None,
                },
                api_db: "api.sqlite".into(),
                backups: None,
                base_url: Url::parse("http://localhost:8080").unwrap(),
                github: None,
                cookie_key: None,
                trusted_proxy: false,
                v1_url: None,
            })
        );
    }

    #[test]
    fn reads_variables() {
        let key = [7; 64];
        let config = config(&[
            (ADDR, "127.0.0.1:3000"),
            (DATA_DIR, "/var/lib/madgrades"),
            (UPDATE_INTERVAL, "60"),
            (GITHUB_TOKEN, "github-token"),
            (API_DB, "/var/lib/madgrades/api.sqlite"),
            (BACKUP_DIR, "/var/backups/madgrades"),
            (BACKUPS_KEPT, "3"),
            (BASE_URL, "https://api.madgrades.com"),
            (GITHUB_CLIENT_ID, "client-id"),
            (GITHUB_CLIENT_SECRET, "client-secret"),
            (COOKIE_KEY, &STANDARD.encode(key)),
            (TRUSTED_PROXY, "true"),
            (V1_URL, "http://api-v1:80"),
        ])
        .unwrap();
        assert_eq!(
            config,
            Config {
                addr: "127.0.0.1:3000".parse().unwrap(),
                updates: Updates {
                    data_dir: "/var/lib/madgrades".into(),
                    interval: Some(Duration::from_secs(60)),
                    github_token: Some(Secret::new("github-token")),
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
                trusted_proxy: true,
                v1_url: Some(Url::parse("http://api-v1:80").unwrap()),
            }
        );
    }

    #[test]
    fn debug_hides_secrets() {
        let config = config(&[
            (GITHUB_CLIENT_ID, "client-id"),
            (GITHUB_CLIENT_SECRET, "client-secret"),
            (GITHUB_TOKEN, "github-token"),
        ])
        .unwrap();
        let debug = format!("{config:?}");
        assert!(debug.contains("client-id"), "{debug}");
        assert!(!debug.contains("client-secret"), "{debug}");
        assert!(!debug.contains("github-token"), "{debug}");
    }

    #[test]
    fn rejects_invalid_addr() {
        assert_eq!(
            error(&[(ADDR, "localhost")]),
            "MADGRADES_ADDR is \"localhost\", but should be a socket address such as 0.0.0.0:8080"
        );
    }

    #[test]
    fn reads_update_interval() {
        let off = config(&[(UPDATE_INTERVAL, "0"), (GITHUB_TOKEN, "")]).unwrap();
        assert_eq!(off.updates.interval, None);
        assert_eq!(off.updates.github_token, None);
        for interval in ["1h", "-1"] {
            assert_eq!(
                error(&[(UPDATE_INTERVAL, interval)]),
                format!(
                    "MADGRADES_UPDATE_INTERVAL is {interval:?}, but should be a whole number of seconds"
                )
            );
        }
    }

    #[test]
    fn rejects_invalid_backups_kept() {
        for kept in ["0", "-1", "many"] {
            assert_eq!(
                error(&[(BACKUPS_KEPT, kept)]),
                format!("MADGRADES_BACKUPS_KEPT is {kept:?}, but should be a positive number")
            );
        }
    }

    #[test]
    fn requires_sign_in_and_a_cookie_key_over_https() {
        let key = STANDARD.encode([7; 64]);
        let github = [
            (GITHUB_CLIENT_ID, "client-id"),
            (GITHUB_CLIENT_SECRET, "client-secret"),
        ];
        let https = (BASE_URL, "https://api.madgrades.com");

        assert_eq!(
            error(&[https, (COOKIE_KEY, &key)]),
            "MADGRADES_GITHUB_CLIENT_ID isn't set, but should be set, since \
             MADGRADES_BASE_URL is https"
        );
        assert_eq!(
            error(&[https, github[0], github[1]]),
            "MADGRADES_COOKIE_KEY isn't set, but should be set, since MADGRADES_BASE_URL is https"
        );
        let production = config(&[https, github[0], github[1], (COOKIE_KEY, &key)]).unwrap();
        assert!(production.github.is_some() && production.cookie_key.is_some());

        // Over HTTP, as on localhost, both are optional.
        let local = config(&[(BASE_URL, "http://localhost:3000")]).unwrap();
        assert!(local.github.is_none() && local.cookie_key.is_none());
    }

    #[test]
    fn rejects_invalid_base_url() {
        for url in [
            "api.madgrades.com",
            "ftp://api.madgrades.com",
            "mailto:a@b.c",
        ] {
            assert!(
                error(&[(BASE_URL, url)]).starts_with("MADGRADES_BASE_URL is "),
                "{url}"
            );
        }
    }

    #[test]
    fn rejects_invalid_v1_url() {
        for url in ["api-v1:80", "ftp://api-v1"] {
            assert!(
                error(&[(V1_URL, url)]).starts_with("MADGRADES_V1_URL is "),
                "{url}"
            );
        }
    }

    #[test]
    fn rejects_half_a_github_app() {
        assert_eq!(
            error(&[(GITHUB_CLIENT_ID, "client-id")]),
            "MADGRADES_GITHUB_CLIENT_SECRET isn't set, but should be set, since \
             MADGRADES_GITHUB_CLIENT_ID is"
        );
        assert_eq!(
            error(&[(GITHUB_CLIENT_SECRET, "client-secret")]),
            "MADGRADES_GITHUB_CLIENT_ID isn't set, but should be set, since \
             MADGRADES_GITHUB_CLIENT_SECRET is"
        );
    }

    #[test]
    fn rejects_invalid_cookie_key_without_showing_it() {
        for key in ["not base64!", &STANDARD.encode([1; 32])] {
            let error = error(&[(COOKIE_KEY, key)]);
            assert!(
                error.starts_with("MADGRADES_COOKIE_KEY isn't valid"),
                "{error}"
            );
            assert!(!error.contains(key), "{error}");
        }
    }

    #[test]
    fn reads_trusted_proxy() {
        assert!(!config(&[(TRUSTED_PROXY, "false")]).unwrap().trusted_proxy);
        assert_eq!(
            error(&[(TRUSTED_PROXY, "yes")]),
            "MADGRADES_TRUSTED_PROXY is \"yes\", but should be true or false"
        );
    }
}
