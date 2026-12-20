//! The Enterprise license, as OneUptime Health judges it (#14998, the Node
//! release's `enterpriseLicenseFindings`): the check `enterprise-license`.
//!
//! A self-hosted Enterprise server whose license expired, is invalid, or is
//! gone after its grace period restricts its Enterprise features: something
//! to fix. One in its grace period is too, saying how long is left, and one
//! that expires within [`ENTERPRISE_LICENSE_EXPIRY_WARN_DAYS`] is worth a
//! look. The Community Edition has no license to judge, and OneUptime Cloud
//! renews its own: neither says anything.
//!
//! The license is the Enterprise module's (`ou-app`'s licensing), which this
//! crate does not depend on: the server hands it a [`LicenseSource`].

use std::fmt::Debug;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check (`InstallationHealthCheck.EnterpriseLicense`).
pub const ENTERPRISE_LICENSE_CHECK: &str = "enterprise-license";
/// Its finding (`InstallationHealthFindingId.EnterpriseLicenseExpiring`).
pub const ENTERPRISE_LICENSE_FINDING: &str = "enterprise-license-expiring";
/// A valid license that expires within this many days is worth a look
/// (`ENTERPRISE_LICENSE_EXPIRY_WARN_DAYS`).
pub const ENTERPRISE_LICENSE_EXPIRY_WARN_DAYS: i64 = 14;

const MS_PER_DAY: i64 = 24 * 60 * 60 * 1000;

/// What an Enterprise license covers (`EnterpriseLicenseFeatures`): every
/// enterprise feature (`"all"`), or the features it lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnterpriseLicenseFeaturesFacts {
    /// `"all"`.
    All,
    /// The `EnterpriseFeature` names listed by the license.
    Listed(Vec<String>),
}

/// What OneUptime Health and the support bundle read of the license
/// (`InstallationHealthEnterpriseLicense`, `getSupportBundleLicense`).
/// Never holds the license key, raw token, or company name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnterpriseLicenseFacts {
    /// `missing`, `valid`, `grace`, `expired` or `invalid`.
    pub status: String,
    /// `verified`, `unverified` or `none`.
    pub verification: Option<String>,
    /// `expired` or `unlicensed` while in grace.
    pub grace_reason: Option<String>,
    /// When it expires.
    pub expires_at: Option<DateTime<Utc>>,
    /// When its grace period, or the installation's trial, ends.
    pub grace_ends_at: Option<DateTime<Utc>>,
    /// Whether it is an evaluation license.
    pub is_evaluation: Option<bool>,
    /// How many users it allows; `None` for unlimited or unknown.
    pub user_limit: Option<u64>,
    /// What enterprise features it covers.
    pub features: Option<EnterpriseLicenseFeaturesFacts>,
}

impl EnterpriseLicenseFacts {
    /// Whole days, at `now`, until it expires - or, in its grace period,
    /// until that ends; `None` when that is not known (`daysUntilExpiry`).
    pub fn days_until_expiry(&self, now: DateTime<Utc>) -> Option<i64> {
        let target = if self.status == "grace" {
            self.grace_ends_at
        } else {
            self.expires_at
        };
        target.map(|at| {
            at.signed_duration_since(now)
                .num_milliseconds()
                .div_euclid(MS_PER_DAY)
        })
    }
}

/// The license the Enterprise module holds, as OneUptime Health reads it.
#[async_trait]
pub trait LicenseSource: Debug + Send + Sync {
    /// The license now: `None` where there is none to judge - the Community
    /// Edition, OneUptime Cloud, or a license that cannot be read.
    async fn license(&self) -> Option<EnterpriseLicenseFacts>;
}

/// What the license says is wrong, at `now` (`enterpriseLicenseFindings`).
pub fn enterprise_license_findings(
    license: Option<&EnterpriseLicenseFacts>,
    now: DateTime<Utc>,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let Some(license) = license else {
        return Vec::new();
    };
    let catalogue = catalogue();
    let license_path = catalogue.admin_path("license");
    let restricted = || {
        finding(
            ENTERPRISE_LICENSE_FINDING,
            InstallationHealthLevel::Fix,
            install_kind,
        )
        .admin_path(license_path)
        .build()
    };
    let days = license.days_until_expiry(now);
    let expires_in =
        |days: i64| catalogue.plural("days", u64::try_from(days.max(1)).unwrap_or(u64::MAX));
    match license.status.as_str() {
        "expired" | "invalid" => vec![restricted()],
        "missing" if license.grace_ends_at.is_some() => vec![restricted()],
        "grace" => match days {
            Some(days) => vec![finding(
                ENTERPRISE_LICENSE_FINDING,
                InstallationHealthLevel::Fix,
                install_kind,
            )
            .words(catalogue.word("enterpriseLicense.grace"))
            .plural("expiresIn", expires_in(days))
            .admin_path(license_path)
            .build()],
            None => vec![restricted()],
        },
        "valid" => match days {
            Some(days) if (0..=ENTERPRISE_LICENSE_EXPIRY_WARN_DAYS).contains(&days) => {
                vec![finding(
                    ENTERPRISE_LICENSE_FINDING,
                    InstallationHealthLevel::Warn,
                    install_kind,
                )
                .words(catalogue.word("enterpriseLicense.expiring"))
                .plural("expiresIn", expires_in(days))
                .admin_path(license_path)
                .build()]
            }
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-17T12:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn license(
        status: &str,
        expires_in: Option<Duration>,
        grace_in: Option<Duration>,
    ) -> EnterpriseLicenseFacts {
        EnterpriseLicenseFacts {
            status: status.to_string(),
            expires_at: expires_in.map(|left| now() + left),
            grace_ends_at: grace_in.map(|left| now() + left),
            ..EnterpriseLicenseFacts::default()
        }
    }

    fn said(license: &EnterpriseLicenseFacts) -> Vec<HealthFinding> {
        enterprise_license_findings(Some(license), now(), InstallKind::DockerCompose)
    }

    #[test]
    fn an_expired_or_invalid_license_or_one_gone_after_its_grace_is_to_fix() {
        for gone in [
            license("expired", Some(Duration::days(-3)), None),
            license("invalid", None, None),
            license("missing", None, Some(Duration::days(-1))),
        ] {
            let found = said(&gone);
            assert_eq!(found.len(), 1, "{gone:?}");
            assert_eq!(found[0].id, "enterprise-license-expiring");
            assert_eq!(found[0].level, InstallationHealthLevel::Fix);
            assert_eq!(
                found[0].sentence,
                "The OneUptime Enterprise license has expired or is invalid, so Enterprise features are restricted."
            );
            assert_eq!(
                found[0].admin_path.as_deref(),
                Some("/admin/settings/license")
            );
        }
        // None installed and no trial: nothing to say (the Community features work).
        assert!(said(&license("missing", None, None)).is_empty());
    }

    #[test]
    fn a_license_in_its_grace_period_says_how_long_is_left() {
        let found = said(&license(
            "grace",
            Some(Duration::days(-2)),
            Some(Duration::hours(80)),
        ));
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert_eq!(
            found[0].sentence,
            "The OneUptime Enterprise license is in its grace period and expires in 3 days."
        );
        // Under a day is said as one.
        let last = said(&license("grace", None, Some(Duration::hours(5))));
        assert!(
            last[0].sentence.ends_with("expires in 1 day."),
            "{}",
            last[0].sentence
        );
        // A grace period of no known end: the catalogue's words.
        let unknown = said(&license("grace", None, None));
        assert!(unknown[0]
            .sentence
            .starts_with("The OneUptime Enterprise license has expired"));
    }

    #[test]
    fn a_valid_license_is_worth_a_look_within_fourteen_days_of_expiring() {
        let soon = said(&license(
            "valid",
            Some(Duration::days(10) + Duration::hours(3)),
            None,
        ));
        assert_eq!(soon[0].level, InstallationHealthLevel::Warn);
        assert_eq!(
            soon[0].sentence,
            "The OneUptime Enterprise license expires in 10 days."
        );
        assert_eq!(
            said(&license("valid", Some(Duration::hours(2)), None))[0].sentence,
            "The OneUptime Enterprise license expires in 1 day."
        );
        assert!(said(&license("valid", Some(Duration::days(15)), None)).is_empty());
        assert!(said(&license("valid", None, None)).is_empty());
        // Nothing to judge: the Community Edition, or OneUptime Cloud.
        assert!(enterprise_license_findings(None, now(), InstallKind::Kubernetes).is_empty());
    }

    #[test]
    fn days_are_whole_and_counted_down_as_the_node_release_counted_them() {
        let facts = license("valid", Some(Duration::hours(47)), None);
        assert_eq!(facts.days_until_expiry(now()), Some(1));
        let past = license("valid", Some(Duration::hours(-1)), None);
        assert_eq!(past.days_until_expiry(now()), Some(-1));
        let grace = license("grace", Some(Duration::days(-5)), Some(Duration::days(2)));
        assert_eq!(grace.days_until_expiry(now()), Some(2));
    }
}
