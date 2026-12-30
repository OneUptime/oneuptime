//! Node's `VerificationCodeRateLimit.checkAddAllowed`, which the create routes of the email,
//! SMS, call, WhatsApp and incoming call number APIs ran in their `onBeforeCreate`: adding one
//! of these methods sends its first code at once, a message on somebody's phone and a line on
//! the project's bill, so each add is counted before it is made - per person, per kind of
//! method in the request's project, and per client address - in the Add bucket every server
//! shares (5, 20 and 150 in a quarter of an hour, `NOTIFICATION_VERIFICATION_ADD_RATE_LIMIT_*`).

use crate::router::{CreateGate, CreateRefusal};
use async_trait::async_trait;
use axum::http::HeaderMap;
use ou_db_pg::{DbError, InteractionProps};
use ou_schema_ir::PgTableDescriptor;
use ou_security::{
    ClientIp, ClientIpResolver, RateLimitDecision, VerificationCodeRateLimit,
    VerificationCodeRateLimitBucket,
};
use std::net::IpAddr;
use std::sync::Arc;

/// The tables whose create sends a first code: those of Node's five APIs that count an add.
pub const TABLES_WHOSE_ADDS_ARE_COUNTED: [&str; 5] = [
    "UserEmail",
    "UserSMS",
    "UserCall",
    "UserWhatsApp",
    "UserIncomingCallNumber",
];

/// Counts each add of a method that sends a code, and refuses the add over a limit (a
/// [`CreateGate`] for the CRUD routes).
pub struct NotificationMethodAddLimit {
    limit: Arc<VerificationCodeRateLimit>,
    client_ip: ClientIpResolver,
}

impl std::fmt::Debug for NotificationMethodAddLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotificationMethodAddLimit")
            .field("client_ip", &self.client_ip)
            .finish_non_exhaustive()
    }
}

impl NotificationMethodAddLimit {
    /// Counts in `limit`'s Add bucket, telling clients apart as `client_ip` does.
    pub fn new(limit: Arc<VerificationCodeRateLimit>, client_ip: ClientIpResolver) -> Self {
        Self { limit, client_ip }
    }
}

#[async_trait]
impl CreateGate for NotificationMethodAddLimit {
    async fn before_create(
        &self,
        table: &'static PgTableDescriptor,
        props: &InteractionProps,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
    ) -> Result<(), CreateRefusal> {
        if !TABLES_WHOSE_ADDS_ARE_COUNTED.contains(&table.table_name) {
            return Ok(());
        }
        // A create that names no person is refused before anything is sent, so counting it
        // would only spend the budgets of everybody behind the same address.
        let Some(user_id) = props.user_id.as_deref() else {
            return Ok(());
        };
        let bucket = VerificationCodeRateLimitBucket::Add;
        let channel_key = VerificationCodeRateLimit::resolve_channel_key(
            table.crud_api_path.unwrap_or_default(),
            props.tenant_id.as_deref(),
        );
        let user_key = VerificationCodeRateLimit::resolve_user_key(Some(user_id));
        let client = ClientIp(self.client_ip.resolve(headers, peer));
        let client_key = client.as_rate_limit_key();
        match self
            .limit
            .consume(bucket, &channel_key, &user_key, client_key)
            .await
        {
            RateLimitDecision::RateLimited {
                retry_after_seconds,
                is_first_rejection_in_window,
                ..
            } => {
                if is_first_rejection_in_window {
                    tracing::warn!(
                        item = %channel_key,
                        user = %user_key,
                        client = %client_key,
                        "VerificationCodeRateLimit: refused an add of a notification method"
                    );
                }
                Err(CreateRefusal {
                    error: DbError::TooManyRequests(bucket.refusal_message().to_string()),
                    retry_after_seconds: Some(retry_after_seconds),
                })
            }
            RateLimitDecision::Allowed | RateLimitDecision::CounterUnavailable => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security::{InMemoryRateLimitStore, VerificationCodeRateLimitConfig};

    #[test]
    fn debug_formats_notification_method_add_limit() {
        let store = Arc::new(InMemoryRateLimitStore::new());
        let limit = Arc::new(VerificationCodeRateLimit::new(
            store,
            VerificationCodeRateLimitConfig::default(),
        ));
        let gate = NotificationMethodAddLimit::new(limit, ClientIpResolver::default());
        assert!(format!("{gate:?}").contains("NotificationMethodAddLimit"));
    }
}
