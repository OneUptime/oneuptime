//! The license, as Community code reads it from the Enterprise Edition
//! (Node's `Common/Server/Enterprise/EnterpriseLicenseSnapshot.ts`, and the
//! module's `licensing`, whose contract is `EnterpriseLicensingProvider`),
//! and `GET /api/global-config/license`, which answers with it on either
//! edition as Node's `GlobalConfigAPI` does ([`router`]).
//!
//! The Enterprise module hands out its license through
//! [`crate::enterprise::EnterpriseModule::licensing`]; the Community Edition
//! has none. [`license_snapshot`] and [`seat_usage`] read it as Node's
//! `EnterpriseEdition.getLicenseSnapshot` and `getSeatUsage` do: a failure is
//! logged and never reaches the caller.

mod edition_gate;
mod features;
pub mod health;
mod marketplace;
mod release;
mod response;
mod route;
mod watch;

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;

pub use edition_gate::{
    license_entitles, AppEditionWriteGate, LicensingRelay, COMMUNITY_EDITION_MESSAGE,
    LICENSE_REQUIRED_MESSAGE,
};
pub use features::{is_feature_active, server_features, LicensedFeatures};
pub use marketplace::EnterpriseMarketplaceBillingState;
pub use release::{is_update_available, ReleaseChannel};
pub use response::{
    build_license_response, read_license_response_config, LicenseResponseAudience,
    LicenseResponseConfig, LicenseResponseData, LicenseResponseSettings,
    LICENSE_RESPONSE_CONFIG_SELECT,
};
pub use route::{router, LicenseRoute, LICENSE_PATH};
pub(crate) use watch::watch;

/// Where a license stands (Node's `EnterpriseLicenseStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnterpriseLicenseStatus {
    /// None is installed, and no trial covers the installation.
    Missing,
    /// Current.
    Valid,
    /// Lapsed or not installed, inside the days that still change nothing.
    Grace,
    /// Lapsed, and its grace period is over.
    Expired,
    /// Not one this installation can use.
    Invalid,
}

impl EnterpriseLicenseStatus {
    /// Its name, as Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Valid => "valid",
            Self::Grace => "grace",
            Self::Expired => "expired",
            Self::Invalid => "invalid",
        }
    }
}

/// How far a license was checked (Node's `EnterpriseLicenseVerification`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnterpriseLicenseVerification {
    /// Signed by a key this build trusts.
    Verified,
    /// Taken on trust: a legacy license, or one signed by a key this build
    /// does not know.
    Unverified,
    /// Nothing to check.
    None,
}

impl EnterpriseLicenseVerification {
    /// Its name, as Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Unverified => "unverified",
            Self::None => "none",
        }
    }
}

/// Why a license is in its grace period (Node's `EnterpriseLicenseGraceReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnterpriseLicenseGraceReason {
    /// It expired.
    Expired,
    /// None is installed: the installation's trial.
    Unlicensed,
}

impl EnterpriseLicenseGraceReason {
    /// Its name, as Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::Unlicensed => "unlicensed",
        }
    }
}

/// What a license covers (Node's `EnterpriseLicenseFeatures`): every
/// enterprise feature, or the `EnterpriseFeature` values it lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnterpriseLicenseFeatures {
    /// `"all"`.
    All,
    /// The features listed, as Node names them.
    Listed(Vec<String>),
}

/// What a license was issued for (Node's `EnterpriseLicenseEnvironment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnterpriseLicenseEnvironment {
    /// `"production"`.
    Production,
    /// `"non-production"`.
    NonProduction,
}

impl EnterpriseLicenseEnvironment {
    /// Its name, as Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::NonProduction => "non-production",
        }
    }
}

/// Where the license token was read from (Node's `EnterpriseLicenseTokenSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnterpriseLicenseTokenSource {
    /// The `GlobalConfig` row: activated in the Admin Dashboard.
    Database,
    /// `ENTERPRISE_LICENSE_TOKEN`.
    Env,
    /// The file `ENTERPRISE_LICENSE_TOKEN_FILE` names.
    File,
}

impl EnterpriseLicenseTokenSource {
    /// Its name, as Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Database => "database",
            Self::Env => "env",
            Self::File => "file",
        }
    }

    /// Whether the token is declared (in the environment or a file) rather
    /// than activated: such an installation holds no license key.
    pub fn is_declarative(self) -> bool {
        matches!(self, Self::Env | Self::File)
    }
}

/// A marketplace the license was bought on (Node's `CloudMarketplace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloudMarketplace {
    /// `"AWS"`.
    Aws,
    /// `"Azure"`.
    Azure,
    /// `"GoogleCloud"`.
    GoogleCloud,
    /// `"Vercel"`.
    Vercel,
}

impl CloudMarketplace {
    /// Its name, as Node stores it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Aws => "AWS",
            Self::Azure => "Azure",
            Self::GoogleCloud => "GoogleCloud",
            Self::Vercel => "Vercel",
        }
    }

    /// The name people know it by (`CloudMarketplaceUtil.getDisplayName`).
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Aws => "AWS Marketplace",
            Self::Azure => "Microsoft Marketplace",
            Self::GoogleCloud => "Google Cloud Marketplace",
            Self::Vercel => "Vercel Marketplace",
        }
    }

    /// The marketplace `value` names exactly (`CloudMarketplaceUtil.isCloudMarketplace`).
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Aws, Self::Azure, Self::GoogleCloud, Self::Vercel]
            .into_iter()
            .find(|marketplace| marketplace.as_str() == value)
    }
}

/// The license as the product acts on it (Node's `EnterpriseLicenseSnapshot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnterpriseLicenseSnapshot {
    /// Where it stands.
    pub status: EnterpriseLicenseStatus,
    /// How far it was checked.
    pub verification: EnterpriseLicenseVerification,
    /// Why it is in its grace period, when it is.
    pub grace_reason: Option<EnterpriseLicenseGraceReason>,
    /// Who it was issued to.
    pub company_name: Option<String>,
    /// When it expires.
    pub expires_at: Option<DateTime<Utc>>,
    /// When its grace period, or the installation's trial, ends.
    pub grace_ends_at: Option<DateTime<Utc>>,
    /// How many users it allows; `None` for no limit.
    pub user_limit: Option<u64>,
    /// Whether it is an evaluation license.
    pub is_evaluation: bool,
    /// What it covers.
    pub features: EnterpriseLicenseFeatures,
    /// What it was issued for, when it says.
    pub environment: Option<EnterpriseLicenseEnvironment>,
    /// Where its token was read from.
    pub token_source: Option<EnterpriseLicenseTokenSource>,
    /// What an administrator is told about it.
    pub message: Option<String>,
    /// The marketplace it was bought on, when it is a marketplace subscription.
    pub marketplace: Option<CloudMarketplace>,
}

/// What Node says when no license is installed (`createMissing`).
pub const NO_LICENSE_MESSAGE: &str = "No OneUptime Enterprise license is installed.";

impl EnterpriseLicenseSnapshot {
    /// No license, saying `message`, or [`NO_LICENSE_MESSAGE`] (`createMissing`).
    pub fn missing(message: Option<&str>) -> Self {
        Self {
            status: EnterpriseLicenseStatus::Missing,
            verification: EnterpriseLicenseVerification::None,
            grace_reason: None,
            company_name: None,
            expires_at: None,
            grace_ends_at: None,
            user_limit: None,
            is_evaluation: false,
            features: EnterpriseLicenseFeatures::Listed(Vec::new()),
            environment: None,
            token_source: None,
            message: Some(
                message
                    .filter(|message| !message.is_empty())
                    .unwrap_or(NO_LICENSE_MESSAGE)
                    .to_string(),
            ),
            marketplace: None,
        }
    }

    /// Whether enterprise features run on it: valid, or in its grace period
    /// (`EnterpriseLicenseSnapshotUtil.isUsable`).
    pub fn is_usable(&self) -> bool {
        matches!(
            self.status,
            EnterpriseLicenseStatus::Valid | EnterpriseLicenseStatus::Grace
        )
    }
}

/// How many of a license's seats are taken (Node's `SeatUsage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeatUsage {
    /// Whether the license limits seats at all.
    pub is_enforced: bool,
    /// The limit; `None` when there is none.
    pub user_limit: Option<u64>,
    /// The seats taken, on this installation and the others the license covers.
    pub seats_in_use: u64,
    /// The seats left; `None` when there is no limit.
    pub seats_remaining: Option<u64>,
    /// Whether one more user fits.
    pub has_seat_for_new_user: bool,
    /// The seats the license's other installations take.
    pub seats_used_by_other_instances: u64,
}

/// The license the Enterprise module keeps, as Community code asks it (Node's
/// `EnterpriseLicensingProvider`). The module gives the same one to everyone
/// who asks, so what one caller loads, every other reads. Node's contract
/// also has `refresh` and `invalidate`, which only the module's own code
/// calls: they stay the module's.
#[async_trait]
pub trait EnterpriseLicensing: Send + Sync + fmt::Debug {
    /// The license now (Node's `getSnapshot`): recomputed from the inputs it
    /// last read and the time, so an expiry or the end of a grace period is
    /// exact. A failed read keeps the inputs read before.
    async fn snapshot(&self) -> Result<EnterpriseLicenseSnapshot, DbError>;

    /// The license as last computed, without waiting (Node's
    /// `getCachedSnapshot`); `None` until it was first read.
    fn cached_snapshot(&self) -> Option<EnterpriseLicenseSnapshot>;

    /// The seats taken (Node's `getSeatUsage`); `None` where seats are not
    /// limited: with billing on, or without a usable license.
    async fn seat_usage(&self) -> Result<Option<SeatUsage>, DbError>;

    /// Refuses one more user when the license has no seat left for them
    /// (Node's `assertSeatAvailableForNewUser`), as `DbError::BadData`.
    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError>;
}

/// The license `licensing` holds (`EnterpriseEdition.getLicenseSnapshot`):
/// `None` on the Community Edition. A failed read falls back to the one
/// computed last, then to `None`.
pub async fn license_snapshot(
    licensing: Option<&Arc<dyn EnterpriseLicensing>>,
) -> Option<EnterpriseLicenseSnapshot> {
    let licensing = licensing?;
    match licensing.snapshot().await {
        Ok(snapshot) => Some(snapshot),
        Err(error) => {
            tracing::warn!(
                %error,
                "EnterpriseEdition: could not load the license snapshot; falling back to the cached one."
            );
            licensing.cached_snapshot()
        }
    }
}

/// The seats `licensing` counts (`EnterpriseEdition.getSeatUsage`): `None` on
/// the Community Edition, or when they cannot be counted.
pub async fn seat_usage(licensing: Option<&Arc<dyn EnterpriseLicensing>>) -> Option<SeatUsage> {
    match licensing?.seat_usage().await {
        Ok(usage) => usage,
        Err(error) => {
            tracing::warn!(%error, "EnterpriseEdition: could not compute seat usage.");
            None
        }
    }
}
