//! The server's configuration, read from environment variables.

use std::{env, error::Error, fmt, net::SocketAddr};

/// The variable with the address to listen on, `0.0.0.0:8080` by default.
pub const ADDR: &str = "MADGRADES_ADDR";

/// The variable with the course data's version, `unknown` by default. It
/// stands in for the release tag until the server loads releases itself.
pub const DATA_VERSION: &str = "MADGRADES_DATA_VERSION";

/// The server's configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The address to listen on.
    pub addr: SocketAddr,
    /// The version of the course data being served.
    pub data_version: String,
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
                value,
                expected: "a socket address such as 0.0.0.0:8080",
            })?,
            None => SocketAddr::from(([0, 0, 0, 0], 8080)),
        };
        let data_version = var(DATA_VERSION).unwrap_or_else(|| "unknown".to_owned());
        Ok(Self { addr, data_version })
    }
}

/// An environment variable with a value that isn't valid.
#[derive(Debug, PartialEq, Eq)]
pub struct ConfigError {
    name: &'static str,
    value: String,
    expected: &'static str,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} is {:?}, but should be {}",
            self.name, self.value, self.expected
        )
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

    #[test]
    fn defaults() {
        assert_eq!(
            config(&[]),
            Ok(Config {
                addr: "0.0.0.0:8080".parse().unwrap(),
                data_version: "unknown".to_owned(),
            })
        );
    }

    #[test]
    fn reads_variables() {
        assert_eq!(
            config(&[(ADDR, "127.0.0.1:3000"), (DATA_VERSION, "v2026.1")]),
            Ok(Config {
                addr: "127.0.0.1:3000".parse().unwrap(),
                data_version: "v2026.1".to_owned(),
            })
        );
    }

    #[test]
    fn rejects_invalid_addr() {
        let error = config(&[(ADDR, "localhost")]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "MADGRADES_ADDR is \"localhost\", but should be a socket address such as 0.0.0.0:8080"
        );
    }
}
