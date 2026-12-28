//! The stream keys of a cloud connection stop working at once, on every server, when its streaming
//! is stopped, when it is paused and when it is deleted; one that replaces another works at once.
//! Each server's ingest keeps a connection for a minute, and is told to read it again
//! (`CloudStreamAuthenticator.forget`).

use super::delete_guards::start_new_generation;
use super::*;
use ou_telemetry::cloud_connection_service::CLOUD_STREAM_GENERATION_NAMESPACE;

/// Has the ingest of every server read the cloud connections `ids` again.
pub(crate) async fn read_cloud_streams_again(cache: Option<&Arc<dyn CacheBackend>>, ids: &[Uuid]) {
    for id in ids {
        start_new_generation(cache, CLOUD_STREAM_GENERATION_NAMESPACE, &id.to_string()).await;
    }
}

/// Tells the ingest of a connection that was changed or deleted.
#[derive(Default)]
pub(super) struct CloudStreamHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for CloudStreamHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudStreamHooks")
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

impl CloudStreamHooks {
    pub(super) fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ModelHooks for CloudStreamHooks {
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        read_cloud_streams_again(self.cache.as_ref(), updated_ids).await;
        Ok(())
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        read_cloud_streams_again(self.cache.as_ref(), deleted_ids).await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        read_cloud_streams_again(self.cache.as_ref(), deleted_ids).await;
        Ok(())
    }
}
