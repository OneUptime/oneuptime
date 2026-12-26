//! When a monitor was last heard from, as the API answers it.

use std::sync::Arc;

use async_trait::async_trait;
use ou_base_api::BeforeSend;
use ou_cache::CacheBackend;
use ou_db_pg::PgRow;
use ou_monitor::heartbeat_state::MonitorHeartbeatState;
use ou_schema_ir::PgTableDescriptor;

/// Shows each monitor with its last report and the time of its last request, which its row is
/// told only every so often.
pub(crate) struct LatestArrivals(MonitorHeartbeatState);

impl LatestArrivals {
    /// Those kept in `cache`, where the ingest writes them.
    pub(crate) fn kept_in(cache: Arc<dyn CacheBackend>) -> Self {
        Self(MonitorHeartbeatState::with_cache(cache))
    }
}

#[async_trait]
impl BeforeSend for LatestArrivals {
    async fn before_send(&self, table: &'static PgTableDescriptor, records: &mut [PgRow]) {
        if table.table_name == "Monitor" {
            self.0.put_latest_arrivals_over(records).await;
        }
    }
}
