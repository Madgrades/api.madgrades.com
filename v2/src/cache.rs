//! An in-memory cache of the services' responses. Responses only change when
//! the course data does, so a response is cached by its method, its request
//! and the data's version, and the cache is cleared when the version changes.

use std::{
    future::Future,
    sync::{Arc, Mutex, PoisonError},
};

use moka::future::Cache;
use prost::{Message, bytes::Bytes};
use tonic::Status;

/// How many bytes of requests and responses the cache holds before it evicts
/// the least used.
const CAPACITY_BYTES: u64 = 64 * 1024 * 1024;

/// A cached response's key: the data's version, the method's full name and
/// the encoded request.
type Key = (Arc<str>, &'static str, Bytes);

/// Encoded responses, by method, request and data version.
#[derive(Clone, Debug)]
pub struct ResponseCache {
    entries: Cache<Key, Bytes>,
    /// The data version the cache last saw, so it can clear itself when the
    /// version changes.
    version: Arc<Mutex<Arc<str>>>,
}

impl Default for ResponseCache {
    fn default() -> Self {
        Self::with_capacity(CAPACITY_BYTES)
    }
}

impl ResponseCache {
    /// Creates a cache that holds up to `bytes` of requests and responses.
    #[must_use]
    pub fn with_capacity(bytes: u64) -> Self {
        let entries = Cache::builder()
            .max_capacity(bytes)
            .weigher(|(_, method, request): &Key, response: &Bytes| {
                let bytes = method.len() + request.len() + response.len();
                u32::try_from(bytes).unwrap_or(u32::MAX)
            })
            .build();
        Self {
            entries,
            version: Arc::new(Mutex::new(Arc::from(""))),
        }
    }

    /// The response to `request` for `method` at `data_version`, from the
    /// cache, or from `load` if it isn't cached. Concurrent calls for the same
    /// request share one `load`, and errors aren't cached.
    ///
    /// # Errors
    ///
    /// Returns the error `load` returns.
    pub async fn get_or_load<Req, Resp, F>(
        &self,
        data_version: &Arc<str>,
        method: &'static str,
        request: &Req,
        load: F,
    ) -> Result<Resp, Status>
    where
        Req: Message,
        Resp: Message + Default,
        F: Future<Output = Result<Resp, Status>>,
    {
        self.check_version(data_version);
        let key = (
            Arc::clone(data_version),
            method,
            Bytes::from(request.encode_to_vec()),
        );
        let response = self
            .entries
            .try_get_with(key, async {
                load.await
                    .map(|response| Bytes::from(response.encode_to_vec()))
            })
            .await
            .map_err(|status| Status::clone(&status))?;
        Resp::decode(response).map_err(|error| {
            tracing::error!(%error, method, "failed to decode a cached response");
            Status::internal("The server failed to handle the request.")
        })
    }

    /// Clears the cache if `data_version` isn't the version it last saw.
    fn check_version(&self, data_version: &Arc<str>) {
        let mut version = self.version.lock().unwrap_or_else(PoisonError::into_inner);
        if **version != **data_version {
            self.entries.invalidate_all();
            *version = Arc::clone(data_version);
        }
    }

    /// How many responses the cache holds, once its pending work is done.
    #[cfg(test)]
    async fn len(&self) -> u64 {
        self.entries.run_pending_tasks().await;
        self.entries.entry_count()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::proto::madgrades::v2::{GetVersionRequest, Version};

    fn version(data_version: &str) -> Version {
        Version {
            name: "version".to_owned(),
            data_version: data_version.to_owned(),
            ..Version::default()
        }
    }

    #[tokio::test]
    async fn caches_responses_by_request_and_version() {
        let cache = ResponseCache::default();
        let loads = AtomicUsize::new(0);
        let get = |data_version: &str, name: &str| {
            let data_version: Arc<str> = data_version.into();
            let request = GetVersionRequest {
                name: name.to_owned(),
            };
            let cache = &cache;
            let loads = &loads;
            async move {
                cache
                    .get_or_load(&data_version, "Get", &request, async {
                        loads.fetch_add(1, Ordering::SeqCst);
                        Ok(version(&data_version))
                    })
                    .await
                    .unwrap()
            }
        };

        assert_eq!(get("v1", "version").await, version("v1"));
        assert_eq!(get("v1", "version").await, version("v1"));
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        get("v1", "other").await;
        assert_eq!(loads.load(Ordering::SeqCst), 2);
        assert_eq!(cache.len().await, 2);

        // A new version clears the cache.
        assert_eq!(get("v2", "version").await, version("v2"));
        assert_eq!(loads.load(Ordering::SeqCst), 3);
        assert_eq!(cache.len().await, 1);
    }

    #[tokio::test]
    async fn doesnt_cache_errors() {
        let cache = ResponseCache::default();
        let data_version: Arc<str> = "v1".into();
        let request = GetVersionRequest::default();
        for _ in 0..2 {
            let error = cache
                .get_or_load(&data_version, "Get", &request, async {
                    Err::<Version, _>(Status::not_found("No version."))
                })
                .await
                .unwrap_err();
            assert_eq!(error.code(), tonic::Code::NotFound);
            assert_eq!(error.message(), "No version.");
        }
        assert_eq!(cache.len().await, 0);
    }

    #[tokio::test]
    async fn evicts_beyond_its_capacity() {
        let cache = ResponseCache::with_capacity(64);
        let data_version: Arc<str> = "v1".into();
        for i in 0..10 {
            let request = GetVersionRequest {
                name: format!("version {i}"),
            };
            cache
                .get_or_load(&data_version, "Get", &request, async {
                    Ok(version(&"x".repeat(20)))
                })
                .await
                .unwrap();
        }
        assert!(cache.len().await < 10);
    }
}
