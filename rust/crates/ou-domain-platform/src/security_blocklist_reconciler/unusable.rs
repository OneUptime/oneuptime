//! A connection that is to hold the blocklist and whose settings OneUptime cannot use: a
//! destination of its own, which says why on each block. The project's other connections to the
//! same product go on holding theirs.

use super::types::{
    provider_name, BlockEntry, DestinationAdapter, DestinationCapacity, DestinationError, HeldItem,
    SupportVerdict, WriteResult,
};
use crate::security_data_hooks::security_block_rules::{Action, IndicatorType};
use async_trait::async_trait;
use uuid::Uuid;

/// A connection that holds nothing until its settings are corrected.
#[derive(Debug)]
pub(super) struct UnusableDestination {
    key: String,
    provider: &'static str,
    connection_id: Uuid,
    name: String,
    why: DestinationError,
}

impl UnusableDestination {
    /// The connection to `provider` that people see as `name`, and `why` it cannot be used.
    pub(super) fn new(
        provider: &'static str,
        connection_id: Uuid,
        name: String,
        why: String,
    ) -> Self {
        Self {
            key: format!("{provider}:{connection_id}"),
            provider,
            connection_id,
            name,
            why: DestinationError::plain(why),
        }
    }
}

#[async_trait]
impl DestinationAdapter for UnusableDestination {
    fn key(&self) -> &str {
        &self.key
    }

    fn provider(&self) -> &'static str {
        self.provider
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn connection_id(&self) -> Option<Uuid> {
        Some(self.connection_id)
    }

    fn enforces_on_every_machine(&self) -> bool {
        matches!(
            self.provider,
            provider_name::MICROSOFT_DEFENDER | provider_name::CROWDSTRIKE
        )
    }

    /// A pass asks this first, and goes no further.
    async fn prepare(&self) -> Result<(), DestinationError> {
        Err(self.why.clone())
    }

    fn supports(
        &self,
        _indicator_type: IndicatorType,
        _action: Action,
        _value: &str,
    ) -> SupportVerdict {
        SupportVerdict::Unsupported {
            reason: self.why.message.clone(),
            reason_sentence: None,
        }
    }

    async fn capacity(&self) -> Result<DestinationCapacity, DestinationError> {
        Err(self.why.clone())
    }

    async fn read_back(&self) -> Result<Vec<HeldItem>, DestinationError> {
        Err(self.why.clone())
    }

    async fn apply(&self, _entries: &[BlockEntry]) -> Result<Vec<WriteResult>, DestinationError> {
        Err(self.why.clone())
    }

    async fn remove(&self, _items: &[HeldItem]) -> Result<Vec<WriteResult>, DestinationError> {
        Err(self.why.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unusable_destination_reports_reason_and_endpoint_enforcement_scope() {
        let id = Uuid::new_v4();
        let defender = UnusableDestination::new(
            provider_name::MICROSOFT_DEFENDER,
            id,
            "Defender".to_string(),
            "missing tenant ID".to_string(),
        );
        assert_eq!(defender.key(), format!("MicrosoftDefender:{id}"));
        assert_eq!(defender.provider(), provider_name::MICROSOFT_DEFENDER);
        assert_eq!(defender.name(), "Defender");
        assert_eq!(defender.connection_id(), Some(id));
        assert!(defender.enforces_on_every_machine());

        let cloudflare = UnusableDestination::new(
            provider_name::CLOUDFLARE,
            id,
            "Cloudflare".to_string(),
            "bad token".to_string(),
        );
        assert!(!cloudflare.enforces_on_every_machine());
        assert!(matches!(
            cloudflare.supports(IndicatorType::IpAddress, Action::Block, "198.51.100.1"),
            SupportVerdict::Unsupported { ref reason, .. } if reason == "bad token"
        ));
        assert!(cloudflare.prepare().await.is_err());
        assert!(cloudflare.capacity().await.is_err());
        assert!(cloudflare.read_back().await.is_err());
        assert!(cloudflare.apply(&[]).await.is_err());
        assert!(cloudflare.remove(&[]).await.is_err());
    }
}
