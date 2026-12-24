//! What Meta reports of a WhatsApp message, told to the on-call page it was sent for and to the
//! server's health.

use ou_db_pg::DbError;
use ou_delivery_ledger::DeliveryConfig;
use serde_json::Value;
use uuid::Uuid;

use super::provider_reports::note_server_health;
use super::NotificationRouterState;
use crate::messaging_push::WhatsAppDeliveryStatus;
use crate::server_delivery_reports::whatsapp_report;
use crate::whatsapp_store::whatsapp_page_line;

/// Tells an on-call page what Meta reports of the WhatsApp message it was sent as. That Meta sent
/// the message on, the page says already.
pub(super) async fn tell_page_of_whatsapp(
    state: &NotificationRouterState,
    page: Option<Uuid>,
    message_id: &str,
    status: WhatsAppDeliveryStatus,
    report: &Value,
) -> Result<(), DbError> {
    let page_status = match status {
        WhatsAppDeliveryStatus::Sent => return Ok(()),
        WhatsAppDeliveryStatus::Delivered | WhatsAppDeliveryStatus::Read => "Sent",
        WhatsAppDeliveryStatus::Failed => "Error",
    };
    let Some((store, page)) = state.data_store.as_deref().zip(page) else {
        return Ok(());
    };
    let line = whatsapp_page_line(message_id, status, report);
    store
        .record_on_call_timeline_provider_report(&page.to_string(), page_status, &line)
        .await?;
    Ok(())
}

/// Writes for the server's health what Meta reports of a WhatsApp message that had not ended
/// before. Every one goes out through the server's own business account.
pub(super) async fn note_whatsapp_health(
    state: &NotificationRouterState,
    status: WhatsAppDeliveryStatus,
    report: &Value,
) {
    let health = whatsapp_report(status, report);
    if let Some((store, health)) = state.data_store.as_deref().zip(health) {
        note_server_health(store, DeliveryConfig::Server, &health).await;
    }
}
