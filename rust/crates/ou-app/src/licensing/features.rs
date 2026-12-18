//! Whether an Enterprise Edition feature works now, as Community code asks it
//! (Node's `EnterpriseEdition.isFeatureActive`): the feature's runtime - where
//! Give feedback goes once a master admin chose it on Help and Support, say -
//! as opposed to whether its configuration may be changed, which
//! [`super::AppEditionWriteGate`] decides and which fails closed.
//!
//! On an Enterprise server, a feature works with billing on (OneUptime Cloud,
//! where plans gate it), while the license is not read yet or the start of
//! the trial is not known (an unknown license state counts as licensed), and
//! otherwise while the license is usable and covers it. The Community Edition
//! runs no Enterprise feature (`ou_domain_core::CommunityEditionFeatures`).
//!
//! Whether a feature may be used as its configuration is (Node's
//! `isFeatureAvailable`, a custom channel's test send) fails closed instead:
//! with billing on, or while the license is read, usable and covers it
//! ([`super::license_entitles`]).

use std::sync::Arc;

use chrono::Utc;
use ou_db_pg::enterprise_features::FeatureUnavailable;
use ou_domain_core::{CommunityEditionFeatures, EnterpriseFeatures};

use crate::licensing::{
    license_entitles, EnterpriseLicenseFeatures, EnterpriseLicenseSnapshot,
    EnterpriseLicenseStatus, LicensingRelay,
};

/// An Enterprise server's features, by its license.
#[derive(Debug, Clone)]
pub struct LicensedFeatures {
    billing_enabled: bool,
    licensing: LicensingRelay,
}

impl LicensedFeatures {
    /// The features of an Enterprise server billing its projects or not, by
    /// the license `licensing` holds once the Enterprise module has booted.
    pub fn new(billing_enabled: bool, licensing: LicensingRelay) -> Self {
        Self {
            billing_enabled,
            licensing,
        }
    }
}

/// Whether `feature` works now on an Enterprise server whose license is
/// `snapshot` (`EnterpriseEdition.isFeatureActive`, with the module loaded).
pub fn is_feature_active(
    billing_enabled: bool,
    snapshot: Option<&EnterpriseLicenseSnapshot>,
    feature: &str,
) -> bool {
    if billing_enabled {
        return true;
    }
    // Not read yet: until it is, the features keep running as if licensed.
    let Some(snapshot) = snapshot else {
        return true;
    };
    // No license this installation can date, and the trial's start not
    // recorded yet (`isTrialStartUnknown`): not known to be over.
    if snapshot.status == EnterpriseLicenseStatus::Missing && snapshot.grace_ends_at.is_none() {
        return true;
    }
    let is_grace_over = snapshot.status == EnterpriseLicenseStatus::Grace
        && snapshot.grace_ends_at.is_some_and(|end| Utc::now() >= end);
    let covers = match &snapshot.features {
        EnterpriseLicenseFeatures::All => true,
        EnterpriseLicenseFeatures::Listed(listed) => listed
            .iter()
            .any(|listed| listed == "*" || listed == feature),
    };
    snapshot.is_usable() && !is_grace_over && covers
}

/// Which Enterprise features work now on a server of the edition `is_enterprise` says: by the
/// license `licensing` holds once the Enterprise module hands it over, or always with billing
/// on; none on the Community Edition. What every part that asks shares - the routes, the
/// on-call pages, the workers and OneUptime Health.
pub fn server_features(
    is_enterprise: bool,
    billing_enabled: bool,
    licensing: LicensingRelay,
) -> Arc<dyn EnterpriseFeatures> {
    if is_enterprise {
        Arc::new(LicensedFeatures::new(billing_enabled, licensing))
    } else {
        Arc::new(CommunityEditionFeatures)
    }
}

impl EnterpriseFeatures for LicensedFeatures {
    fn is_feature_active(&self, feature: &str) -> bool {
        let snapshot = self
            .licensing
            .get()
            .and_then(|licensing| licensing.cached_snapshot());
        is_feature_active(self.billing_enabled, snapshot.as_ref(), feature)
    }

    fn feature_availability(&self, feature: &str) -> Result<(), FeatureUnavailable> {
        // OneUptime Cloud: plans gate the features there.
        if self.billing_enabled {
            return Ok(());
        }
        let snapshot = self
            .licensing
            .get()
            .and_then(|licensing| licensing.cached_snapshot());
        if license_entitles(snapshot.as_ref(), feature) {
            Ok(())
        } else {
            Err(FeatureUnavailable::LicenseRequired)
        }
    }

    /// Made only where the Enterprise Edition is loaded ([`server_features`]).
    fn is_enterprise_edition(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    const FEATURE: &str = ou_domain_core::HELP_AND_SUPPORT_FEATURE;

    fn snapshot(
        status: EnterpriseLicenseStatus,
        features: EnterpriseLicenseFeatures,
    ) -> EnterpriseLicenseSnapshot {
        EnterpriseLicenseSnapshot {
            status,
            features,
            grace_ends_at: Some(Utc::now() + Duration::days(3)),
            ..EnterpriseLicenseSnapshot::missing(None)
        }
    }

    #[test]
    fn a_feature_works_while_the_license_is_usable_and_covers_it() {
        let listed = |names: &[&str]| {
            EnterpriseLicenseFeatures::Listed(
                names.iter().map(|name| (*name).to_string()).collect(),
            )
        };
        for (status, features, works) in [
            (
                EnterpriseLicenseStatus::Valid,
                EnterpriseLicenseFeatures::All,
                true,
            ),
            (EnterpriseLicenseStatus::Valid, listed(&[FEATURE]), true),
            (EnterpriseLicenseStatus::Valid, listed(&["*"]), true),
            (EnterpriseLicenseStatus::Valid, listed(&["scim"]), false),
            (
                EnterpriseLicenseStatus::Grace,
                EnterpriseLicenseFeatures::All,
                true,
            ),
            (
                EnterpriseLicenseStatus::Expired,
                EnterpriseLicenseFeatures::All,
                false,
            ),
            (
                EnterpriseLicenseStatus::Invalid,
                EnterpriseLicenseFeatures::All,
                false,
            ),
            (
                EnterpriseLicenseStatus::Missing,
                EnterpriseLicenseFeatures::All,
                false,
            ),
        ] {
            assert_eq!(
                is_feature_active(false, Some(&snapshot(status, features.clone())), FEATURE),
                works,
                "{status:?} {features:?}"
            );
        }
        let mut lapsed = snapshot(
            EnterpriseLicenseStatus::Grace,
            EnterpriseLicenseFeatures::All,
        );
        lapsed.grace_ends_at = Some(Utc::now() - Duration::seconds(1));
        assert!(!is_feature_active(false, Some(&lapsed), FEATURE));
    }

    #[test]
    fn an_unknown_license_or_billing_runs_the_feature() {
        assert!(is_feature_active(false, None, FEATURE));
        assert!(is_feature_active(
            false,
            Some(&EnterpriseLicenseSnapshot::missing(None)),
            FEATURE
        ));
        let expired = snapshot(
            EnterpriseLicenseStatus::Expired,
            EnterpriseLicenseFeatures::All,
        );
        assert!(is_feature_active(true, Some(&expired), FEATURE));
        // An Enterprise server whose module has not handed over its license yet.
        let features = LicensedFeatures::new(false, LicensingRelay::new());
        assert!(features.is_feature_active(FEATURE));
    }

    #[test]
    fn the_community_edition_runs_no_feature_and_an_enterprise_server_asks_its_license() {
        let custom_channels = ou_db_pg::enterprise_features::CUSTOM_NOTIFICATION_CHANNELS_FEATURE;
        for billing_enabled in [false, true] {
            assert!(
                !server_features(false, billing_enabled, LicensingRelay::new())
                    .is_feature_active(custom_channels)
            );
        }
        // Not read yet, or OneUptime Cloud: as if licensed.
        assert!(
            server_features(true, false, LicensingRelay::new()).is_feature_active(custom_channels)
        );
        assert!(
            server_features(true, true, LicensingRelay::new()).is_feature_active(custom_channels)
        );
        // Whether the Enterprise Edition is loaded, whatever its license covers.
        assert!(server_features(true, false, LicensingRelay::new()).is_enterprise_edition());
        assert!(!server_features(false, false, LicensingRelay::new()).is_enterprise_edition());
    }

    /// A license provider whose last read license is `0`.
    #[derive(Debug)]
    struct Holding(Option<EnterpriseLicenseSnapshot>);

    #[async_trait::async_trait]
    impl crate::licensing::EnterpriseLicensing for Holding {
        async fn snapshot(&self) -> Result<EnterpriseLicenseSnapshot, ou_db_pg::DbError> {
            Ok(self
                .0
                .clone()
                .unwrap_or_else(|| EnterpriseLicenseSnapshot::missing(None)))
        }
        fn cached_snapshot(&self) -> Option<EnterpriseLicenseSnapshot> {
            self.0.clone()
        }
        async fn seat_usage(
            &self,
        ) -> Result<Option<crate::licensing::SeatUsage>, ou_db_pg::DbError> {
            Ok(None)
        }
        async fn assert_seat_available_for_new_user(&self) -> Result<(), ou_db_pg::DbError> {
            Ok(())
        }
    }

    fn holding(license: Option<EnterpriseLicenseSnapshot>) -> LicensingRelay {
        let relay = LicensingRelay::new();
        relay.set(Arc::new(Holding(license)));
        relay
    }

    /// Node's `isFeatureAvailable`: the Community Edition never; OneUptime Cloud always; an
    /// Enterprise server only while the license it has read is usable and covers the feature -
    /// not while it is not read yet, nor while the trial's start is unknown, though the
    /// feature runs then.
    #[test]
    fn a_feature_is_available_as_its_configuration_only_where_the_license_covers_it() {
        let custom_channels = ou_db_pg::enterprise_features::CUSTOM_NOTIFICATION_CHANNELS_FEATURE;
        let expired = snapshot(
            EnterpriseLicenseStatus::Expired,
            EnterpriseLicenseFeatures::All,
        );
        let without_channels = snapshot(
            EnterpriseLicenseStatus::Valid,
            EnterpriseLicenseFeatures::Listed(vec!["scim".to_string()]),
        );
        let mut grace_over = snapshot(
            EnterpriseLicenseStatus::Grace,
            EnterpriseLicenseFeatures::All,
        );
        grace_over.grace_ends_at = Some(Utc::now() - Duration::seconds(1));
        for billing_enabled in [false, true] {
            assert_eq!(
                server_features(false, billing_enabled, holding(Some(expired.clone())))
                    .feature_availability(custom_channels),
                Err(FeatureUnavailable::CommunityEdition)
            );
        }
        assert_eq!(
            server_features(true, true, holding(Some(expired.clone())))
                .feature_availability(custom_channels),
            Ok(())
        );
        assert_eq!(
            server_features(true, true, LicensingRelay::new())
                .feature_availability(custom_channels),
            Ok(())
        );
        for (license, available) in [
            (None, false),
            (Some(EnterpriseLicenseSnapshot::missing(None)), false),
            (Some(expired), false),
            (Some(without_channels), false),
            (Some(grace_over), false),
            (
                Some(snapshot(
                    EnterpriseLicenseStatus::Valid,
                    EnterpriseLicenseFeatures::Listed(vec![custom_channels.to_string()]),
                )),
                true,
            ),
            (
                Some(snapshot(
                    EnterpriseLicenseStatus::Grace,
                    EnterpriseLicenseFeatures::All,
                )),
                true,
            ),
        ] {
            let features = server_features(true, false, holding(license.clone()));
            let expected = if available {
                Ok(())
            } else {
                Err(FeatureUnavailable::LicenseRequired)
            };
            assert_eq!(
                features.feature_availability(custom_channels),
                expected,
                "{license:?}"
            );
        }
        // Not read yet: the feature runs, and is not available to be configured or tried.
        let unread = server_features(true, false, LicensingRelay::new());
        assert!(unread.is_feature_active(custom_channels));
        assert_eq!(
            unread.feature_availability(custom_channels),
            Err(FeatureUnavailable::LicenseRequired)
        );
    }
}
