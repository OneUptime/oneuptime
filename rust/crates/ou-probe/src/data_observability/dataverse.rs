//! Tests for Dataverse table-health collection on the probe via [`ou_data_source_reader::engines`].

use super::*;

pub(super) async fn collect_dataverse_through(
    transport: Arc<dyn ConnectorTransport>,
    ctx: &CollectCtx<'_>,
) -> Result<TableHealthSnapshot, String> {
    collect_via_shared_engine_with_transport("dataverse", ctx, transport).await
}

mod tests;
