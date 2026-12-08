//! Accounts and API tokens: signing in with GitHub, the pages where people
//! see their account and manage their tokens, and the check that calls to
//! the API's services have one.

pub mod api_tokens;
pub(crate) mod auth;
mod github;
mod last_used;
pub(crate) mod pages;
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

pub(crate) use self::pages::error_page;
pub use self::{
    api_tokens::{ApiToken, Created, TokenId, TokenName},
    auth::{PROTECTED_PREFIXES, PUBLIC_PREFIXES, needs_token, require_token},
    store::{Account, AccountId, Caller, GitHubUser, Kind, Limit, TokenSource},
    token::Token,
};
use self::{github::GitHub, last_used::LastUsed, session::CookieNames};
use crate::{
    AppState, Config,
    api_db::{self, ApiDb},
};

/// Where signing in with GitHub starts.
const SIGN_IN_PATH: &str = "/auth/github";

/// Where GitHub sends the browser back to finish signing in.
const CALLBACK_PATH: &str = "/auth/github/callback";

/// Whether `path` is one of the sign-in routes, which have their own rate
/// limit since each callback calls GitHub.
pub(crate) fn is_sign_in(path: &str) -> bool {
    path == SIGN_IN_PATH || path == CALLBACK_PATH
}

/// Accounts, their tokens, and signing in.
#[derive(Clone, Debug)]
pub struct Accounts {
    db: ApiDb,
    github: Option<Arc<GitHub>>,
    cookie_key: Key,
    cookie_names: CookieNames,
    base_url: Url,
    last_used: LastUsed,
}

impl Accounts {
    /// The URL people reach the server at, the configuration's `base_uri`.
    pub(crate) fn base_url(&self) -> &Url {
        &self.base_url
    }

    /// Opens `api.sqlite` and sets up sign-in, as `config` says.
    ///
    /// # Errors
    ///
    /// Returns an error if `api.sqlite` can't be opened or migrated, or the
    /// HTTP client for GitHub can't be made.
    pub async fn new(config: &Config) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let db = ApiDb::open(&config.api_db, config.backups.clone()).await?;
        Self::with_db(db, config)
    }

    /// Sets up accounts in an open `api.sqlite`.
    ///
    /// # Errors
    ///
    /// Returns an error if the HTTP client for GitHub can't be made.
    pub fn with_db(db: ApiDb, config: &Config) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let github = if let Some(app) = &config.github {
            let redirect_url = config.base_url.join(CALLBACK_PATH)?;
            Some(Arc::new(GitHub::new(app, redirect_url)?))
        } else {
            tracing::warn!("sign-in is off, since the configuration has no github_app");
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
            cookie_names: CookieNames::for_base_url(&config.base_url),
            base_url: config.base_url.clone(),
            last_used: LastUsed::default(),
        })
    }

    /// Opens an empty `api.sqlite` in memory, for tests.
    ///
    /// # Errors
    ///
    /// Returns an error if the database can't be opened.
    pub async fn in_memory(config: &Config) -> Result<Self, Box<dyn Error + Send + Sync>> {
        Self::with_db(ApiDb::open(Path::new(":memory:"), None).await?, config)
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
        Ok(store::upsert(self.db.pool(), &user).await?)
    }

    /// The account with an ID, if it exists.
    ///
    /// # Errors
    ///
    /// Returns an error if the database fails.
    pub async fn get(&self, id: AccountId) -> Result<Option<Account>, api_db::Error> {
        Ok(store::get(self.db.pool(), id).await?)
    }

    /// An account's tokens, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error if the database fails.
    pub async fn tokens(&self, account: AccountId) -> Result<Vec<ApiToken>, api_db::Error> {
        Ok(api_tokens::list(self.db.pool(), account).await?)
    }

    /// Gives an account a new token, unless it has
    /// [`api_tokens::MAX_TOKENS`] already.
    ///
    /// # Errors
    ///
    /// Returns an error if the database fails.
    pub async fn create_token(
        &self,
        account: AccountId,
        name: &TokenName,
        token: &Token,
    ) -> Result<Created, api_db::Error> {
        Ok(api_tokens::create(self.db.pool(), account, name, token).await?)
    }

    /// Gives one of an account's tokens a new value. Returns `false` if the
    /// account has no such token.
    ///
    /// # Errors
    ///
    /// Returns an error if the database fails.
    pub async fn regenerate_token(
        &self,
        account: AccountId,
        id: TokenId,
        token: &Token,
    ) -> Result<bool, api_db::Error> {
        Ok(api_tokens::regenerate(self.db.pool(), account, id, token).await?)
    }

    /// Deletes one of an account's tokens, returning its name, or `None` if
    /// the account has no such token.
    ///
    /// # Errors
    ///
    /// Returns an error if the database fails.
    pub async fn delete_token(
        &self,
        account: AccountId,
        id: TokenId,
    ) -> Result<Option<String>, api_db::Error> {
        Ok(api_tokens::delete(self.db.pool(), account, id).await?)
    }

    /// Writes when tokens were last used, which the server does every minute
    /// and when it stops.
    ///
    /// # Errors
    ///
    /// Returns an error if the database fails.
    pub async fn flush_last_used(&self) -> Result<(), api_db::Error> {
        Ok(self.last_used.flush(self.db.pool()).await?)
    }

    /// Writes when tokens were last used every minute, until it's aborted.
    pub(crate) async fn run_last_used(self) {
        self.last_used.run(self.db.pool().clone()).await;
    }

    /// The account a token belongs to, if any. A token made on v2 or
    /// imported from v1 is checked the same way, by its hash.
    ///
    /// # Errors
    ///
    /// Returns an error if the database fails.
    pub async fn authenticate(&self, token: &str) -> Result<Option<Caller>, api_db::Error> {
        Ok(store::find_by_hash(self.db.pool(), &token::hash(token)).await?)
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
        self.create_token(id, &TokenName::parse("Test")?, &token)
            .await?;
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
        .route("/account", get(pages::account::show))
        .route(
            "/account/tokens",
            get(pages::tokens::list).post(pages::tokens::create),
        )
        .route(
            "/account/tokens/{id}/regenerate",
            post(pages::tokens::regenerate),
        )
        .route("/account/tokens/{id}/delete", post(pages::tokens::delete))
        .route("/account/copy.js", get(pages::tokens::copy_script))
        .route(SIGN_IN_PATH, get(pages::sign_in::start))
        .route(CALLBACK_PATH, get(pages::sign_in::callback))
        .route("/auth/sign-out", post(pages::sign_in::sign_out))
}
