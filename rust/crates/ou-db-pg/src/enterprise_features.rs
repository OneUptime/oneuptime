//! Whether an Enterprise Edition feature works now (Node's
//! `EnterpriseEdition.isFeatureActive`): its runtime, as opposed to whether
//! its configuration may be used, which fails closed (Node's
//! `EnterpriseEdition.isFeatureAvailable`, which the edition write gate and a
//! custom channel's test send ask).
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

/// Audit logs (Node's `EnterpriseFeature.AuditLogs`, as a license names it):
/// widening a project's audit log settings requires an active license that
/// includes it, while turning them off, narrowing retention, or re-saving
/// unchanged values is always allowed (`ProjectService.assertAuditLogSettingsChangeIsLicensed`).
pub const AUDIT_LOGS_FEATURE: &str = "audit-logs";

/// Help and Support customisation (Node's `EnterpriseFeature.HelpAndSupport`,
/// as a license names it): while it is not active, every reader of
/// `GlobalConfig.helpAndSupport` answers OneUptime's defaults (`#14825`).
pub const HELP_AND_SUPPORT_FEATURE: &str = "help-and-support";

/// What an Enterprise Edition feature answers on the Community Edition when
/// it is asked to be used (Node's `EnterpriseEdition.COMMUNITY_EDITION_MESSAGE`).
pub const COMMUNITY_EDITION_MESSAGE: &str = "This is a OneUptime Enterprise Edition feature and is not available in the Community Edition. Run the OneUptime Enterprise Edition image to use it. See https://oneuptime.com/enterprise/overview for details.";

/// What it answers on an Enterprise server without a usable license that
/// includes it (Node's `EnterpriseEdition.LICENSE_REQUIRED_MESSAGE`).
pub const LICENSE_REQUIRED_MESSAGE: &str = "This OneUptime Enterprise feature needs a valid Enterprise license that includes it. Enterprise configuration you already have is kept and can still be viewed or deleted, but it cannot be created or changed until a master admin adds or renews the license on Settings > License in the Admin Dashboard.";

/// Why an Enterprise Edition feature may not be used now (Node's
/// `EnterpriseEdition.assertFeatureAvailable`, which answered `402 Payment
/// Required`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureUnavailable {
    /// The Community Edition runs no Enterprise feature
    /// ([`COMMUNITY_EDITION_MESSAGE`]).
    CommunityEdition,
    /// An Enterprise server without a usable license that includes the
    /// feature ([`LICENSE_REQUIRED_MESSAGE`]).
    LicenseRequired,
}

impl FeatureUnavailable {
    /// The refusal, in Node's words.
    pub fn message(self) -> &'static str {
        match self {
            Self::CommunityEdition => COMMUNITY_EDITION_MESSAGE,
            Self::LicenseRequired => LICENSE_REQUIRED_MESSAGE,
        }
    }
}

/// Whether an Enterprise Edition feature works now (Node's
/// `EnterpriseEdition.isFeatureActive`): its runtime, as opposed to whether
/// its configuration may be used ([`Self::feature_availability`]). The
/// Community Edition's answer is no ([`CommunityEditionFeatures`]); an
/// Enterprise server answers by its license.
pub trait EnterpriseFeatures: Send + Sync + Debug {
    /// Whether `feature` (`"help-and-support"`) works now.
    fn is_feature_active(&self, feature: &str) -> bool;

    /// Whether `feature` may be used now as its configuration is (Node's
    /// `EnterpriseEdition.isFeatureAvailable`): failing closed, so a license
    /// not read yet refuses it, where [`Self::is_feature_active`] runs it.
    /// What refuses says why ([`FeatureUnavailable`]). An answer that reads
    /// no license has the feature available exactly while it is active.
    fn feature_availability(&self, feature: &str) -> Result<(), FeatureUnavailable> {
        if self.is_feature_active(feature) {
            Ok(())
        } else {
            Err(FeatureUnavailable::LicenseRequired)
        }
    }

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

    fn feature_availability(&self, _feature: &str) -> Result<(), FeatureUnavailable> {
        Err(FeatureUnavailable::CommunityEdition)
    }
}

/// Whether anything may reach a custom channel now (Node's
/// `CustomChannelEdition.isActive`).
pub fn custom_channels_are_active(features: &dyn EnterpriseFeatures) -> bool {
    features.is_feature_active(CUSTOM_NOTIFICATION_CHANNELS_FEATURE)
}

/// Whether the installation's custom Help and Support choices apply now
/// (Node's `EnterpriseEdition.isFeatureActive(EnterpriseFeature.HelpAndSupport)`, `#14825`):
/// false on the Community Edition or after an Enterprise license lapses past grace.
pub fn help_and_support_is_active(features: &dyn EnterpriseFeatures) -> bool {
    features.is_feature_active(HELP_AND_SUPPORT_FEATURE)
}

/// Whether a custom channel may be tried from a screen now (Node's
/// `CustomChannelEdition.assertAvailable`): the configuration question,
/// failing closed.
pub fn custom_channels_are_available(
    features: &dyn EnterpriseFeatures,
) -> Result<(), FeatureUnavailable> {
    features.feature_availability(CUSTOM_NOTIFICATION_CHANNELS_FEATURE)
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

    #[test]
    fn a_custom_channel_may_be_tried_only_where_the_license_covers_them_in_nodes_words() {
        let refusal = custom_channels_are_available(&CommunityEditionFeatures);
        assert_eq!(refusal, Err(FeatureUnavailable::CommunityEdition));
        assert_eq!(
            refusal.map_err(FeatureUnavailable::message),
            Err("This is a OneUptime Enterprise Edition feature and is not available in the Community Edition. Run the OneUptime Enterprise Edition image to use it. See https://oneuptime.com/enterprise/overview for details.")
        );
        assert_eq!(
            CommunityEditionFeatures.feature_availability("help-and-support"),
            Err(FeatureUnavailable::CommunityEdition)
        );
        assert_eq!(
            custom_channels_are_available(&Covering("custom-notification-channels")),
            Ok(())
        );
        let refusal = custom_channels_are_available(&Covering("help-and-support"));
        assert_eq!(refusal, Err(FeatureUnavailable::LicenseRequired));
        assert_eq!(
            refusal.map_err(FeatureUnavailable::message),
            Err("This OneUptime Enterprise feature needs a valid Enterprise license that includes it. Enterprise configuration you already have is kept and can still be viewed or deleted, but it cannot be created or changed until a master admin adds or renews the license on Settings > License in the Admin Dashboard.")
        );
    }
}
