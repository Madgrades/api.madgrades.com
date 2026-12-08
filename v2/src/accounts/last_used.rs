//! When each token was last used, kept in memory and written to
//! `api_tokens` once a minute.
//!
//! The token check runs on every call, so writing there would put a write,
//! and the one connection to `api.sqlite`, in every request's path. Instead
//! a call notes its token in a map, which takes no I/O, and a task writes
//! the map in one transaction every [`FLUSH_INTERVAL`]: at most one write
//! per token per minute, with none while the API is idle. A crash loses at
//! most the last minute's uses, which only shows an older "last used".

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use sqlx::SqlitePool;

use super::api_tokens::{self, TokenId};
use crate::time::Timestamp;

/// How often the uses are written.
const FLUSH_INTERVAL: Duration = Duration::from_mins(1);

/// The uses since the last write: each token's latest.
#[derive(Clone, Debug, Default)]
pub(crate) struct LastUsed(Arc<Mutex<HashMap<TokenId, Timestamp>>>);

impl LastUsed {
    /// Notes that `token` was used now.
    pub(crate) fn record(&self, token: TokenId) {
        // A clock before 1970 isn't worth failing a call over.
        let Ok(now) = Timestamp::now() else {
            return;
        };
        // The map can't be left half-changed, so a panic elsewhere while
        // holding it doesn't make it wrong.
        let mut uses = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        uses.insert(token, now);
    }

    /// Writes the uses noted since the last write. If it fails, those uses
    /// are dropped rather than retried, since a later use replaces them.
    pub(crate) async fn flush(&self, pool: &SqlitePool) -> sqlx::Result<()> {
        let uses = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        if uses.is_empty() {
            return Ok(());
        }
        api_tokens::record_last_used(pool, uses).await
    }

    /// Writes the uses every [`FLUSH_INTERVAL`], until it's aborted.
    pub(crate) async fn run(self, pool: SqlitePool) {
        let mut interval = tokio::time::interval(FLUSH_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            if let Err(error) = self.flush(&pool).await {
                tracing::error!(%error, "failed to record when tokens were last used");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use googletest::prelude::*;

    use super::*;
    use crate::{
        accounts::{
            GitHubUser, Token,
            api_tokens::{Created, TokenName, create, list},
            store::upsert,
        },
        api_db::ApiDb,
    };

    #[gtest]
    #[tokio::test]
    async fn writes_the_latest_use_of_each_token() {
        let db = ApiDb::open(Path::new(":memory:"), None).await.unwrap();
        let pool = db.pool();
        let user = GitHubUser {
            id: 1,
            login: "bucky".to_owned(),
            name: None,
            email: None,
        };
        let account = upsert(pool, &user).await.unwrap();
        let name = TokenName::parse("App").unwrap();
        let token = Token::generate().unwrap();
        let Created::Made(id) = create(pool, account, &name, &token).await.unwrap() else {
            panic!("at the cap");
        };
        let last_used = LastUsed::default();
        last_used.record(id);
        last_used.record(id);
        expect_that!(last_used.0.lock().unwrap().len(), eq(1));
        // Nothing is written until the flush.
        expect_that!(list(pool, account).await.unwrap()[0].last_used_at, none());

        last_used.flush(pool).await.unwrap();
        expect_that!(
            list(pool, account).await.unwrap()[0].last_used_at,
            some(anything())
        );
        expect_that!(last_used.0.lock().unwrap().len(), eq(0));
        // With nothing new, a flush writes nothing.
        expect_that!(last_used.flush(pool).await, ok(eq(&())));
    }
}
