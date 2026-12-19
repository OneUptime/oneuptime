//! Whether a resource's and a project's telemetry retention overrides count (Node's
//! `OTelIngestService.applyRetentionOverrideEdition`).
//!
//! Retention by telemetry type (project-wide, and per service or resource) and per-resource
//! retention are an Enterprise feature (`telemetry-retention`). While it is not active - the
//! Community Edition, or a self-hosted license that lapsed or leaves it out - every row gets the
//! project's default retention, and the overrides are kept, unused, until it is active again.
//! Setting one is refused without the feature already (`ou-app`'s edition gate); this is what
//! stops one set while a license covered it from counting after.
//!
//! Asked each time a row's retention is worked out, never remembered, so a license change takes
//! effect on the next row. The app puts the server's features in place as it starts; a process
//! that puts none in place (a test, a tool) counts the overrides, as it did before.

use ou_db_pg::enterprise_features::EnterpriseFeatures;
use parking_lot::RwLock;
use serde_json::Value;
use std::sync::Arc;

/// The Enterprise feature the overrides are (`EnterpriseFeature.TelemetryRetention`).
pub const TELEMETRY_RETENTION_FEATURE: &str = "telemetry-retention";

/// The process's Enterprise features, as the app put them in place.
static FEATURES: RwLock<Option<Arc<dyn EnterpriseFeatures>>> = parking_lot::const_rwlock(None);

/// Puts the server's Enterprise `features` in place for the process, or takes them away with
/// `None`; the ones they replace.
pub fn install(
    features: Option<Arc<dyn EnterpriseFeatures>>,
) -> Option<Arc<dyn EnterpriseFeatures>> {
    std::mem::replace(&mut *FEATURES.write(), features)
}

/// Whether the retention overrides count now: while `telemetry-retention` is active, or where
/// the process put no features in place.
pub fn overrides_count() -> bool {
    FEATURES
        .read()
        .as_ref()
        .is_none_or(|features| features.is_feature_active(TELEMETRY_RETENTION_FEATURE))
}

/// A resource's and its project's retention overrides, as they count now
/// (`applyRetentionOverrideEdition`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RetentionOverrides<'a> {
    /// The resource's `telemetryRetentionConfig`.
    pub resource_config: Option<&'a Value>,
    /// The resource's `retainTelemetryDataForDays`.
    pub resource_days: Option<i64>,
    /// The project's `telemetryRetentionConfig`.
    pub project_config: Option<&'a Value>,
}

impl<'a> RetentionOverrides<'a> {
    /// The overrides as they count now: all of them while the feature is active ([`overrides_count`]),
    /// none while it is not, which leaves the project's default retention.
    pub fn counted(self) -> Self {
        self.counted_if(overrides_count())
    }

    /// The overrides as they count where the feature `is_active` or not.
    pub fn counted_if(self, is_active: bool) -> Self {
        if is_active {
            self
        } else {
            Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::enterprise_features::CommunityEditionFeatures;
    use serde_json::json;

    #[derive(Debug)]
    struct Licensed(bool);

    impl EnterpriseFeatures for Licensed {
        fn is_feature_active(&self, feature: &str) -> bool {
            self.0 && feature == TELEMETRY_RETENTION_FEATURE
        }
    }

    #[test]
    fn the_overrides_count_only_while_the_feature_is_active() {
        let config = json!({ "logs": { "default": 90 } });
        let overrides = RetentionOverrides {
            resource_config: Some(&config),
            resource_days: Some(30),
            project_config: Some(&config),
        };
        // Nothing put in place: they count, as before.
        assert!(overrides_count());
        assert_eq!(overrides.counted(), overrides);

        install(Some(Arc::new(Licensed(true))));
        assert_eq!(overrides.counted(), overrides);

        // A license that lapsed, or leaves the feature out, and the Community Edition.
        install(Some(Arc::new(Licensed(false))));
        assert!(!overrides_count());
        assert_eq!(overrides.counted(), RetentionOverrides::default());
        install(Some(Arc::new(CommunityEditionFeatures)));
        assert_eq!(overrides.counted(), RetentionOverrides::default());

        assert!(install(None).is_some());
        assert_eq!(overrides.counted(), overrides);
    }
}
