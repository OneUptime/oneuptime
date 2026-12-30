//! The messages of a run's pages, each with where it goes and what its own log says of it.

use super::*;
use crate::paging_feed::channels::{OnCallPageChannel, ON_CALL_PAGE_CHANNELS};

/// The logs that say more of a message than the message itself does.
const LOGS: [(OnCallPageChannel, &str); 3] = [
    (OnCallPageChannel::Sms, "SmsLog"),
    (OnCallPageChannel::Call, "CallLog"),
    (OnCallPageChannel::WhatsApp, "WhatsAppLog"),
];

impl PgOnCallStore {
    pub(super) async fn list_page_messages_impl(
        &self,
        run_id: &str,
    ) -> Result<Vec<PageMessage>, DomainError> {
        let Some(run_id) = uuid_of(run_id) else {
            return Ok(Vec::new());
        };
        decode_all(self.all(&messages_sql(), run_id).await?)
    }
}

/// A method that is gone has no address any more, and a code comes with an SMS only.
fn messages_sql() -> String {
    let channels = ON_CALL_PAGE_CHANNELS.map(|info| {
        format!(
            r#"WHEN m."{}" IS NOT NULL THEN '{}'"#,
            info.field, info.value
        )
    });
    let addresses = ON_CALL_PAGE_CHANNELS.map(|info| {
        format!(
            r#"(SELECT method."{}"::text FROM "{}" method
                WHERE method."_id" = m."{}" AND method."deletedAt" IS NULL)"#,
            info.address, info.table, info.field
        )
    });
    let logs = LOGS.map(|(channel, table)| {
        let error_code = match channel {
            OnCallPageChannel::Sms => r#"log."errorCode""#,
            _ => "NULL",
        };
        format!(
            r#"WHEN m."{}" IS NOT NULL THEN (
                   SELECT jsonb_build_object('status', COALESCE(log."status", ''),
                       'statusMessage', log."statusMessage", 'errorCode', {error_code})
                   FROM "{table}" log
                   WHERE log."userOnCallLogTimelineId" = m."_id" AND log."deletedAt" IS NULL
                   ORDER BY log."createdAt" DESC LIMIT 1)"#,
            channel.info().field
        )
    });
    format!(
        r#"SELECT jsonb_build_object('id', m."_id", 'userId', m."userId",
               'lineId', m."onCallDutyPolicyExecutionLogTimelineId",
               'channel', CASE {} END, 'address', COALESCE({}),
               'status', COALESCE(m."status", ''), 'statusMessage', m."statusMessage",
               'log', CASE {} END,
               'acknowledgedAt', m."acknowledgedAt", 'createdAt', m."createdAt")
           FROM "UserOnCallLogTimeline" m
           WHERE m."onCallDutyPolicyExecutionLogId" = $1 AND m."deletedAt" IS NULL
           ORDER BY m."createdAt", m."_id""#,
        channels.join(" "),
        addresses.join(", "),
        logs.join(" ")
    )
}
