//! Whether an Enterprise Edition feature works now (Node's
//! `EnterpriseEdition.isFeatureActive`): its runtime, as opposed to whether
//! its configuration may be changed, which the edition write gate decides.
//!
//! Here, below every crate that sends a notification or reads OneUptime
//! Health's facts, so that each can ask before it does what only the
//! Enterprise Edition may do - such as sending a page to a custom channel
//! ([`CUSTOM_NOTIFICATION_CHANNELS_FEATURE`]). The Community Edition's answer
//! is no ([`CommunityEditionFeatures`]); an Enterprise server answers by its
//! license (`ou_app::licensing::LicensedFeatures`).

use std::fmt::Debug;

/// Custom notification channels (Node's
/// `EnterpriseFeature.CustomNotificationChannels`, as a license names it):
/// while it is not active, no page, notification or check reaches a custom
/// channel (`CustomChannelEdition.isActive`).
pub const CUSTOM_NOTIFICATION_CHANNELS_FEATURE: &str = "custom-notification-channels";

/// Whether an Enterprise Edition feature works now (Node's
/// `EnterpriseEdition.isFeatureActive`): its runtime, as opposed to whether
/// its configuration may be changed. The Community Edition's answer is no
/// ([`CommunityEditionFeatures`]); an Enterprise server answers by its license.
pub trait EnterpriseFeatures: Send + Sync + Debug {
    /// Whether `feature` (`"help-and-support"`) works now.
    fn is_feature_active(&self, feature: &str) -> bool;

    /// Whether the Enterprise Edition is loaded at all (Node's
    /// `EnterpriseEdition.isLoaded`), whatever its license covers: no on the
    /// Community Edition.
    fn is_enterprise_edition(&self) -> bool {
        false
    }
}

/// The Community Edition's features: no Enterprise feature works.
#[derive(Debug, Default, Clone, Copy)]
pub struct CommunityEditionFeatures;

impl EnterpriseFeatures for CommunityEditionFeatures {
    fn is_feature_active(&self, _feature: &str) -> bool {
        false
    }
}

/// Whether anything may reach a custom channel now (Node's
/// `CustomChannelEdition.isActive`).
pub fn custom_channels_are_active(features: &dyn EnterpriseFeatures) -> bool {
    features.is_feature_active(CUSTOM_NOTIFICATION_CHANNELS_FEATURE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Covering(&'static str);

    impl EnterpriseFeatures for Covering {
        fn is_feature_active(&self, feature: &str) -> bool {
            feature == self.0
        }
    }

    #[test]
    fn custom_channels_are_active_only_where_the_license_covers_them() {
        assert!(!custom_channels_are_active(&CommunityEditionFeatures));
        assert!(!CommunityEditionFeatures.is_feature_active("help-and-support"));
        assert!(custom_channels_are_active(&Covering(
            "custom-notification-channels"
        )));
        assert!(!custom_channels_are_active(&Covering("help-and-support")));
        // Neither is the Enterprise Edition, unless it says so.
        assert!(!CommunityEditionFeatures.is_enterprise_edition());
        assert!(!Covering("help-and-support").is_enterprise_edition());
    }
}
