//! The server's configuration: a textproto file of `madgrades.config.v1.Config`
//! (`proto/madgrades/config/v1/config.proto`), which `MADGRADES_CONFIG` names,
//! and the secrets, which come from environment variables and never from the
//! file.

#[cfg(test)]
mod tests;

use std::{
    env, ffi::OsString, fmt, fs, io, net::SocketAddr, path::PathBuf, sync::LazyLock, time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use oauth2::url::Url;
use prost_reflect::{DescriptorPool, DynamicMessage, MessageDescriptor, text_format};

pub use crate::data::update::ReleasePin;
use crate::{
    data::github::ReleaseTag,
    proto::{
        FULL_DESCRIPTOR_SET,
        madgrades::config::v1::{
            self as file, SiteLinks as FileSiteLinks, course_data::Updates as FileUpdates,
        },
    },
};

/// The variable with the path to the configuration file. Without it, the
/// server runs with the defaults for local development.
pub const CONFIG: &str = "MADGRADES_CONFIG";

/// The variable with a GitHub token the server checks course-db's releases
/// with, which raises GitHub's rate limit. Without it, the server checks
/// without one.
pub const GITHUB_TOKEN: &str = "MADGRADES_GITHUB_TOKEN";

/// The variable with the tag of the course-db release the server serves, such
/// as `db-2026-12-13-6da653d`. Without it, or empty, the server serves the
/// latest release. It isn't a secret, but unlike the file, which is shared by
/// every deployment of the same kind, it's set per deployment: Compose pins it
/// next to the image in each environment's file, so promoting a release or
/// rolling one back is a change to that pin.
pub const COURSE_DB_RELEASE: &str = "MADGRADES_COURSE_DB_RELEASE";

/// The variable with the GitHub OAuth app's client secret, required when the
/// file has `github_app`.
pub const GITHUB_CLIENT_SECRET: &str = "MADGRADES_GITHUB_CLIENT_SECRET";

/// The variable with the key that signs and encrypts cookies: at least 64
/// bytes, in base64. Without it, the server makes a key when it starts, so
/// sessions end when it restarts.
pub const COOKIE_KEY: &str = "MADGRADES_COOKIE_KEY";

/// The variable with the check key, which our automated checks send through
/// the site so their calls get a bucket of their own: at least 32
/// characters. Without it, every call through the site is a visitor's.
pub const CHECK_KEY: &str = "MADGRADES_CHECK_KEY";

/// The fewest characters a check key has, so it can't be guessed.
const CHECK_KEY_MIN_LEN: usize = 32;

/// The variables the server read its configuration from before the file,
/// and what replaced each. Setting one is an error.
const RETIRED: [(&str, Replacement); 11] = [
    ("MADGRADES_ADDR", Replacement::Field("listen_address")),
    ("MADGRADES_BASE_URL", Replacement::Field("base_uri")),
    ("MADGRADES_API_DB", Replacement::Field("api_db_path")),
    ("MADGRADES_BACKUP_DIR", Replacement::Field("backups.dir")),
    ("MADGRADES_BACKUPS_KEPT", Replacement::Field("backups.kept")),
    (
        "MADGRADES_GITHUB_CLIENT_ID",
        Replacement::Field("github_app.client_id"),
    ),
    (
        "MADGRADES_TRUSTED_PROXY",
        Replacement::Field("trusted_proxy"),
    ),
    ("MADGRADES_V1_URL", Replacement::Field("v1_uri")),
    ("MADGRADES_DATA_DIR", Replacement::Field("course_data.dir")),
    (
        "MADGRADES_UPDATE_INTERVAL",
        Replacement::Field("course_data.update_interval or course_data.no_updates"),
    ),
    ("MADGRADES_DATA_VERSION", Replacement::ReleaseTag),
];

/// What replaced a removed variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Replacement {
    /// A field of the configuration file, by its path.
    Field(&'static str),
    /// Nothing: the data's version is the course-db release's tag.
    ReleaseTag,
}

impl fmt::Display for Replacement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field(field) => write!(
                f,
                "it moved to {field} in the configuration file {CONFIG} names, so set that and unset the variable"
            ),
            Self::ReleaseTag => f.write_str(
                "the data's version is the course-db release's tag, so unset the variable",
            ),
        }
    }
}

/// The address the server listens on by default.
const DEFAULT_ADDR: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), 8080);

/// The URL people reach the server at by default.
const DEFAULT_BASE_URL: &str = "http://localhost:8080";

/// The madgrades.com site that MCP results link to by default.
const DEFAULT_SITE_URL: &str = "https://madgrades.com";

/// How often the server checks for a new course-db release by default.
const DEFAULT_UPDATE_INTERVAL: Duration = Duration::from_secs(3600);

/// How many backups the server keeps by default.
const DEFAULT_BACKUPS_KEPT: usize = 7;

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
    /// The key our automated checks send through the site, if one is set.
    pub check_key: Option<Secret>,
    /// Whether the server is behind a reverse proxy whose `X-Forwarded-For`
    /// has the client's address.
    pub trusted_proxy: bool,
    /// The v1 server that `/v1` is forwarded to, if it's served.
    pub v1_url: Option<Url>,
    /// The madgrades.com site that the MCP server's results link to.
    pub site_url: Url,
    /// Which of the site's pages the MCP server's results link to.
    pub site_links: SiteLinks,
}

/// The madgrades.com pages that links go to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SiteLinks {
    /// v2's pages, by v2's IDs.
    #[default]
    V2,
    /// v1's pages, by v1's IDs, while madgrades.com still serves v1.
    V1,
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
    /// The release to serve.
    pub pin: ReleasePin,
}

/// Where to back `api.sqlite` up to, and how many days' backups to keep.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backups {
    /// The directory the backups are in.
    pub dir: PathBuf,
    /// How many of the most recent days to keep the last backup of, and how
    /// many backups from before a migration.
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

/// The defaults for local development: what the server runs with when there's
/// no configuration file and none of the secrets' variables are set.
impl Default for Config {
    fn default() -> Self {
        Self {
            addr: DEFAULT_ADDR,
            updates: Updates {
                data_dir: "data".into(),
                interval: Some(DEFAULT_UPDATE_INTERVAL),
                github_token: None,
                pin: ReleasePin::Latest,
            },
            api_db: "api.sqlite".into(),
            backups: None,
            base_url: url(DEFAULT_BASE_URL),
            github: None,
            cookie_key: None,
            check_key: None,
            trusted_proxy: false,
            v1_url: None,
            site_url: url(DEFAULT_SITE_URL),
            site_links: SiteLinks::V2,
        }
    }
}

/// The `madgrades.config.v1.Config` message, read once from the embedded
/// descriptor set.
#[expect(
    clippy::expect_used,
    reason = "the descriptor set is built into the binary, and the config tests parse it"
)]
static CONFIG_MESSAGE: LazyLock<MessageDescriptor> = LazyLock::new(|| {
    DescriptorPool::decode(FULL_DESCRIPTOR_SET)
        .expect("the embedded descriptor set decodes")
        .get_message_by_name("madgrades.config.v1.Config")
        .expect("the embedded descriptor set has madgrades.config.v1.Config")
});

impl Config {
    /// Reads the configuration from the file `MADGRADES_CONFIG` names, or the
    /// defaults without it, and the secrets from the process's environment.
    ///
    /// # Errors
    ///
    /// Returns an error if the file can't be read or isn't valid, or a
    /// variable is set to a value that isn't valid.
    pub fn from_env() -> Result<Self, ConfigError> {
        let textproto = if let Some(path) = env::var_os(CONFIG) {
            read(path)?
        } else {
            tracing::info!("{CONFIG} isn't set, so the server runs with the local defaults");
            String::new()
        };
        Self::parse(&textproto, |name| env::var(name).ok())
    }

    /// Parses the configuration from `textproto`, the configuration file's
    /// contents, and the secrets from `var`, which returns a variable's value by
    /// its name, or `None` if it isn't set. An empty file is the defaults.
    ///
    /// # Errors
    ///
    /// Returns an error if `textproto` isn't a valid configuration, or a
    /// variable is set to a value that isn't valid.
    pub fn parse(
        textproto: &str,
        var: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        // A deployment that still sets a removed variable would otherwise run
        // on the defaults, such as plain HTTP without sign-in.
        if let Some(&(name, replacement)) = RETIRED.iter().find(|(name, _)| var(name).is_some()) {
            return Err(ConfigError::Retired { name, replacement });
        }
        let message = DynamicMessage::parse_text_format(CONFIG_MESSAGE.clone(), textproto)
            .map_err(ConfigError::Syntax)?;
        // The dynamic message was parsed against this message's descriptor, so
        // it always decodes; an error here would be a bug in prost-reflect.
        let file: file::Config = message.transcode_to().map_err(ConfigError::Decode)?;
        Self::from_file(file, &var)
    }

    /// The configuration from the parsed file and the secrets from `var`.
    fn from_file(
        file: file::Config,
        var: &impl Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let defaults = Self::default();
        let site_links = match file.site_links() {
            FileSiteLinks::Unspecified | FileSiteLinks::V2 => SiteLinks::V2,
            FileSiteLinks::V1 => SiteLinks::V1,
        };
        let addr = match file.listen_address {
            Some(value) => value.parse().map_err(|_| ConfigError::Invalid {
                name: "listen_address",
                value: Value::Shown(value),
                expected: "a socket address such as 0.0.0.0:8080",
            })?,
            None => defaults.addr,
        };
        let base_url = match file.base_uri {
            Some(value) => http_url(
                "base_uri",
                value,
                "an http or https URL such as https://api.madgrades.com",
            )?,
            None => defaults.base_url,
        };
        let api_db = match file.api_db_path {
            Some(value) => path("api_db_path", value)?,
            None => defaults.api_db,
        };
        let backups = file.backups.map(backups).transpose()?;
        let github = github(file.github_app, var)?;
        let cookie_key = match var(COOKIE_KEY) {
            Some(value) => match STANDARD.decode(value.trim()) {
                Ok(key) if key.len() >= 64 => Some(Secret::new(key)),
                _ => {
                    return Err(ConfigError::Invalid {
                        name: COOKIE_KEY,
                        value: Value::Hidden,
                        expected: "at least 64 bytes in base64, such as from `openssl rand -base64 64`",
                    });
                }
            },
            None => None,
        };
        // Empty is unset, as Compose passes a variable .env leaves empty.
        let check_key = match var(CHECK_KEY).filter(|value| !value.trim().is_empty()) {
            Some(value) if value.trim().len() >= CHECK_KEY_MIN_LEN => {
                Some(Secret::new(value.trim()))
            }
            Some(_) => {
                return Err(ConfigError::Invalid {
                    name: CHECK_KEY,
                    value: Value::Hidden,
                    expected: "at least 32 characters, such as from `openssl rand -hex 32`",
                });
            }
            None => None,
        };
        let v1_url = file
            .v1_uri
            .map(|value| {
                http_url(
                    "v1_uri",
                    value,
                    "an http or https URL such as http://api-v1:80",
                )
            })
            .transpose()?;
        let site_url = match file.site_uri {
            Some(value) => http_url(
                "site_uri",
                value,
                "an http or https URL such as https://madgrades.com",
            )?,
            None => defaults.site_url,
        };
        let updates = updates(file.course_data.unwrap_or_default(), defaults.updates, var)?;
        // Over HTTPS, the server is in production, where starting without
        // sign-in or with sessions that end on restart is a mistake.
        if base_url.scheme() == "https" {
            let required = [
                ("github_app", github.is_some()),
                (COOKIE_KEY, cookie_key.is_some()),
            ];
            if let Some((name, _)) = required.into_iter().find(|(_, set)| !set) {
                return Err(ConfigError::Invalid {
                    name,
                    value: Value::Unset,
                    expected: "set, since base_uri is https",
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
            check_key,
            trusted_proxy: file.trusted_proxy,
            v1_url,
            site_url,
            site_links,
        })
    }
}

/// Reads the configuration file at `path`.
fn read(path: OsString) -> Result<String, ConfigError> {
    let path = PathBuf::from(path);
    tracing::info!(path = %path.display(), "reading the configuration");
    fs::read_to_string(&path).map_err(|source| ConfigError::Read { path, source })
}

/// The backups from the file's `backups`.
fn backups(backups: file::Backups) -> Result<Backups, ConfigError> {
    let kept = match backups.kept {
        Some(kept) => match usize::try_from(kept) {
            Ok(kept) if kept > 0 => kept,
            _ => {
                return Err(ConfigError::Invalid {
                    name: "backups.kept",
                    value: Value::Shown(kept.to_string()),
                    expected: "a positive number",
                });
            }
        },
        None => DEFAULT_BACKUPS_KEPT,
    };
    Ok(Backups {
        dir: path("backups.dir", backups.dir)?,
        kept,
    })
}

/// The GitHub app from the file's `github_app` and its secret from `var`.
/// Each needs the other.
fn github(
    app: Option<file::GitHubApp>,
    var: &impl Fn(&str) -> Option<String>,
) -> Result<Option<GitHub>, ConfigError> {
    match (app, var(GITHUB_CLIENT_SECRET)) {
        (Some(app), Some(secret)) => {
            if app.client_id.is_empty() {
                return Err(ConfigError::Invalid {
                    name: "github_app.client_id",
                    value: Value::Shown(app.client_id),
                    expected: "the GitHub OAuth app's client ID",
                });
            }
            Ok(Some(GitHub::new(app.client_id, Secret::new(secret))))
        }
        (None, None) => Ok(None),
        (Some(_), None) => Err(ConfigError::Invalid {
            name: GITHUB_CLIENT_SECRET,
            value: Value::Unset,
            expected: "set, since github_app is",
        }),
        (None, Some(_)) => Err(ConfigError::Invalid {
            name: "github_app",
            value: Value::Unset,
            expected: "set, since MADGRADES_GITHUB_CLIENT_SECRET is",
        }),
    }
}

/// How the server gets and updates the course data, from the file's
/// `course_data`, with `defaults` for what it leaves out, and the GitHub token
/// from `var`.
fn updates(
    course_data: file::CourseData,
    defaults: Updates,
    var: &impl Fn(&str) -> Option<String>,
) -> Result<Updates, ConfigError> {
    let data_dir = match course_data.dir {
        Some(dir) => path("course_data.dir", dir)?,
        None => defaults.data_dir,
    };
    let interval = match course_data.updates {
        Some(FileUpdates::UpdateInterval(interval)) => match Duration::try_from(interval) {
            Ok(interval) if !interval.is_zero() => Some(interval),
            _ => {
                return Err(ConfigError::Invalid {
                    name: "course_data.update_interval",
                    value: Value::Shown(format!(
                        "{{ seconds: {} nanos: {} }}",
                        interval.seconds, interval.nanos
                    )),
                    expected: "a positive duration such as { seconds: 3600 }, \
                                   or no_updates {} to stop checking",
                });
            }
        },
        Some(FileUpdates::NoUpdates(())) => None,
        None => defaults.interval,
    };
    // Empty is unset, as Compose passes a variable left empty.
    let pin = match var(COURSE_DB_RELEASE).filter(|tag| !tag.trim().is_empty()) {
        Some(tag) => match ReleaseTag::parse(tag.trim()) {
            Some(tag) => ReleasePin::Tag(tag),
            None => {
                return Err(ConfigError::Invalid {
                    name: COURSE_DB_RELEASE,
                    value: Value::Shown(tag),
                    expected: "a course-db release tag such as db-2026-12-13-6da653d, or empty for the latest",
                });
            }
        },
        None => ReleasePin::Latest,
    };
    Ok(Updates {
        data_dir,
        interval,
        github_token: var(GITHUB_TOKEN)
            .filter(|token| !token.is_empty())
            .map(Secret::new),
        pin,
    })
}

/// Parses `value`, the value of the field `name`, as a path, which can't be
/// empty.
fn path(name: &'static str, value: String) -> Result<PathBuf, ConfigError> {
    if value.is_empty() {
        return Err(ConfigError::Invalid {
            name,
            value: Value::Shown(value),
            expected: "a path",
        });
    }
    Ok(value.into())
}

/// Parses `value`, the value of the field `name`, as an http or https URL
/// with a host, or returns an error saying it should be `expected`.
fn http_url(name: &'static str, value: String, expected: &'static str) -> Result<Url, ConfigError> {
    match Url::parse(&value) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && url.has_host() => Ok(url),
        _ => Err(ConfigError::Invalid {
            name,
            value: Value::Shown(value),
            expected,
        }),
    }
}

/// A configuration the server can't run with.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The configuration file can't be read.
    #[error("couldn't read the configuration file {}: {source}", path.display())]
    Read {
        /// The file's path, from `MADGRADES_CONFIG`.
        path: PathBuf,
        /// Why it can't be read.
        source: io::Error,
    },
    /// The configuration file isn't textproto, or has a field
    /// `madgrades.config.v1.Config` doesn't.
    #[error("the configuration file isn't a valid madgrades.config.v1.Config: {0}")]
    Syntax(text_format::ParseError),
    /// The parsed file doesn't decode as the generated message.
    #[error("the configuration file isn't a valid madgrades.config.v1.Config: {0}")]
    Decode(prost::DecodeError),
    /// A variable the server no longer reads is set.
    #[error("{name} is set, but the server no longer reads it: {replacement}")]
    Retired {
        /// The variable's name.
        name: &'static str,
        /// What replaced it.
        replacement: Replacement,
    },
    /// A field or variable has a value that isn't valid.
    #[error("{}", invalid(name, value, expected))]
    Invalid {
        /// The field's path in the file, such as `backups.kept`, or the
        /// variable's name.
        name: &'static str,
        /// Its value.
        value: Value,
        /// What it should be.
        expected: &'static str,
    },
}

/// The value of a field or variable in a [`ConfigError`].
#[derive(Debug, PartialEq, Eq)]
pub enum Value {
    /// A value the error repeats.
    Shown(String),
    /// A secret, which the error doesn't repeat.
    Hidden,
    /// No value.
    Unset,
}

/// The message for [`ConfigError::Invalid`].
fn invalid(name: &str, value: &Value, expected: &str) -> String {
    match value {
        Value::Shown(value) => format!("{name} is {value:?}, but should be {expected}"),
        Value::Hidden => format!("{name} isn't valid: it should be {expected}"),
        Value::Unset => format!("{name} isn't set, but should be {expected}"),
    }
}
