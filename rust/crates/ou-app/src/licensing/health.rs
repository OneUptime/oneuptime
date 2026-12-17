//! The license, as OneUptime Health reads it (#14998): the Enterprise
//! module's, through the relay it is installed in as the server boots.
//! OneUptime Cloud renews its own, so nothing is judged there, as the Node
//! release's `enterpriseLicenseFindings` judged nothing with billing on.

use async_trait::async_trait;
use ou_admin::enterprise_license::{EnterpriseLicenseFacts, LicenseSource};

use super::{license_snapshot, LicensingRelay};

/// The license the Enterprise module holds, for OneUptime Health.
#[derive(Debug, Clone)]
pub struct HealthLicense {
    relay: LicensingRelay,
    is_billing_enabled: bool,
}

impl HealthLicense {
    /// The license `relay` holds once the Enterprise module installs it;
    /// none on OneUptime Cloud (`billing_enabled`).
    pub fn new(relay: LicensingRelay, is_billing_enabled: bool) -> Self {
        Self {
            relay,
            is_billing_enabled,
        }
    }
}

#[async_trait]
impl LicenseSource for HealthLicense {
    async fn license(&self) -> Option<EnterpriseLicenseFacts> {
        if self.is_billing_enabled {
            return None;
        }
        let snapshot = license_snapshot(self.relay.get()).await?;
        Some(EnterpriseLicenseFacts {
            status: snapshot.status.as_str().to_string(),
            expires_at: snapshot.expires_at,
            grace_ends_at: snapshot.grace_ends_at,
        })
    }
}
