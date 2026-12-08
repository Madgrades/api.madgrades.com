//! Accounts and API tokens: signing in with GitHub, the pages at the root
//! where people get a token, and the check that calls to the API's services
//! have one.

pub(crate) mod auth;
mod github;
mod pages;
mod session;
pub mod site_key;
mod store;
pub mod token;
pub mod v1;

use std::{error::Error, path::Path, sync::Arc};

use axum::{
    Router,
    extract::FromRef,
    routing::{get, post},
};
use axum_extra::extract::cookie::Key;
use oauth2::url::Url;

use self::github::GitHub;
pub(crate) use self::pages::error_page;
pub use self::{
    auth::{PROTECTED_PREFIXES, PUBLIC_PREFIXES, needs_token, require_token},
    store::{Account, AccountId, Caller, GitHubUser, Kind, Limit},
    token::Token,
};
use crate::{
    AppState, Config,
    api_db::{self, ApiDb},
};

/// Accounts, their tokens, and signing in.
#[derive(Clone, Debug)]
pub struct Accounts {
    db: ApiDb,
    github: Option<Arc<GitHub>>,
    cookie_key: Key,
    base_url: Url,
}

impl Accounts {
    /// Opens `api.sqlite` and sets up sign-in, as `config` says.
    ///
    /// # Errors
    ///
    /// Returns an error if `api.sqlite` can't be opened or migrated, or the
    /// HTTP client for GitHub can't be made.
    pub fn new(config: &Config) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let db = ApiDb::open(&config.api_db, config.backups.clone())?;
        Self::with_db(db, config)
    }

    /// Sets up accounts in an open `api.sqlite`.
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP client for GitHub can't be made.
    pub fn with_db(db: ApiDb, config: &Config) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let github = if let Some(app) = &config.github {
            let redirect_url = config.base_url.join("auth/github/callback")?;
            Some(Arc::new(GitHub::new(app, redirect_url)?))
        } else {
            tracing::warn!(
                "sign-in is off, since MADGRADES_GITHUB_CLIENT_ID and \
                 MADGRADES_GITHUB_CLIENT_SECRET aren't set"
            );
            None
        };
        let cookie_key = if let Some(key) = &config.cookie_key {
            Key::try_from(key.expose())?
        } else {
            tracing::warn!(
                "sessions will end when the server restarts, since MADGRADES_COOKIE_KEY isn't set"
            );
            Key::try_generate().ok_or("failed to generate a cookie key")?
        };
        Ok(Self {
            db,
            github,
            cookie_key,
            base_url: config.base_url.clone(),
        })
    }

    /// Opens an empty `api.sqlite` in memory, for tests.
    ///
    /// # Errors
    ///
    /// Returns an error if the database can't be opened.
    pub fn in_memory(config: &Config) -> Result<Self, Box<dyn Error + Send + Sync>> {
        Self::with_db(ApiDb::open(Path::new(":memory:"), None)?, config)
    }

    /// The database the accounts are in.
    #[must_use]
    pub fn db(&self) -> &ApiDb {
        &self.db
    }

    /// Creates the account for a GitHub user, or updates it if it exists.
    ///
    /// # Errors
    ///
    /// Returns an error if the database fails.
    pub async fn upsert(&self, user: GitHubUser) -> Result<AccountId, api_db::Error> {
        self.db.call(move |c| store::upsert(c, &user)).await
    }

    /// The account with an ID, if it exists.
    ///
    /// # Errors
    ///
    /// Returns an error if the database fails.
    pub async fn get(&self, id: AccountId) -> Result<Option<Account>, api_db::Error> {
        self.db.call(move |c| store::get(c, id)).await
    }

    /// Gives an account a new token, replacing its old one. Returns `false`
    /// if the account doesn't exist.
    ///
    /// # Errors
    ///
    /// Returns an error if the database fails.
    pub async fn replace_token(&self, id: AccountId, token: &Token) -> Result<bool, api_db::Error> {
        let hash = token.hash();
        self.db
            .call(move |c| store::replace_token_hash(c, id, &hash))
            .await
    }

    /// The account a token belongs to, if any. A token made on v2 or
    /// imported from v1 is checked the same way, by its hash.
    ///
    /// # Errors
    ///
    /// Returns an error if the database fails.
    pub async fn authenticate(&self, token: &str) -> Result<Option<Caller>, api_db::Error> {
        let hash = token::hash(token);
        self.db.call(move |c| store::find_by_hash(c, &hash)).await
    }

    /// A new account with a new token, for tests of routes that need one.
    ///
    /// # Errors
    ///
    /// Returns an error if the database or the random number generator
    /// fails.
    pub async fn create_test_token(&self) -> Result<Token, Box<dyn Error + Send + Sync>> {
        let id = self
            .upsert(GitHubUser {
                id: -1,
                login: "test".to_owned(),
                name: None,
                email: None,
            })
            .await?;
        let token = Token::generate()?;
        self.replace_token(id, &token).await?;
        Ok(token)
    }
}

impl FromRef<AppState> for Key {
    fn from_ref(state: &AppState) -> Self {
        state.accounts.cookie_key.clone()
    }
}

/// The routes for the pages at the root and signing in.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(pages::index))
        .route("/account/token", post(pages::create_token))
        .route("/auth/github", get(pages::sign_in))
        .route("/auth/github/callback", get(pages::callback))
        .route("/auth/sign-out", post(pages::sign_out))
}
