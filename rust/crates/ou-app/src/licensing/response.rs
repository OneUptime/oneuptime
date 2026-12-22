//! The body of `GET /api/global-config/license`, and of the Enterprise
//! license client's activation and refresh answers, so the three never
//! disagree on a field (Node's `GlobalConfigAPI.buildLicenseResponse`).

use std::fmt;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use sqlx::types::Uuid;

use super::{
    is_update_available, EnterpriseLicenseFeatures, EnterpriseLicenseSnapshot,
    EnterpriseLicenseTokenSource, EnterpriseMarketplaceBillingState, ReleaseChannel, SeatUsage,
};

/// Who a license answer is for (Node's `LicenseResponseAudience`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseResponseAudience {
    /// A master admin: the whole answer.
    MasterAdmin,
    /// Anyone else, signed in or not: what the edition pill shows.
    Public,
}

/// What a license answer reads from the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LicenseResponseSettings {
    /// The version this process runs (`AppVersion`: `APP_VERSION`, else
    /// `unknown`).
    pub app_version: String,
    /// Whether the daily update check is off (`DisableUpdateCheck`).
    pub update_check_disabled: bool,
    /// The channel `UPDATE_CHANNEL` names (`UpdateChannel`).
    pub update_channel: ReleaseChannel,
    /// Whether billing is on (`IsBillingEnabled`): the hosted installation.
    pub billing_enabled: bool,
}

impl LicenseResponseSettings {
    /// The settings `env` gives, as Node's `EnvironmentConfig` reads them.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let settings = Self {
            app_version: env
                .get("APP_VERSION")
                .filter(|version| !version.is_empty())
                .unwrap_or("unknown")
                .to_string(),
            update_check_disabled: env.parse_switch(
                "DISABLE_UPDATE_CHECK",
                false,
                false,
                &mut warnings,
            ),
            update_channel: ReleaseChannel::from_setting(env.get("UPDATE_CHANNEL")),
            billing_enabled: crate::billing_enabled(env),
        };
        for warning in &warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        settings
    }

    /// The channel the installation follows (`getUpdateChannel`).
    fn followed_channel(&self) -> ReleaseChannel {
        ReleaseChannel::followed(self.update_channel, !self.billing_enabled)
    }
}

/// The columns of the zero `GlobalConfig` row a master admin's answer reads
/// (Node's `LICENSE_RESPONSE_CONFIG_SELECT`).
pub const LICENSE_RESPONSE_CONFIG_SELECT: [&str; 11] = [
    "enterpriseLicenseKey",
    "enterpriseLicenseToken",
    "enterpriseLicenseCurrentUserCount",
    "enterpriseLicenseUserCountUpdatedAt",
    "enterpriseLicenseInstances",
    "enterpriseMarketplaceBilling",
    "instanceId",
    "latestReleaseVersion",
    "latestReleasePublishedAt",
    "latestReleaseCheckedAt",
    "latestReleaseChannel",
];

/// Those columns, as the row holds them.
#[derive(Clone, Default, PartialEq)]
pub struct LicenseResponseConfig {
    /// `enterpriseLicenseKey`, decrypted.
    pub license_key: Option<String>,
    /// `enterpriseLicenseToken`, decrypted.
    pub license_token: Option<String>,
    /// `enterpriseLicenseCurrentUserCount`: the users the license server
    /// last counted across the license's installations.
    pub current_user_count: Option<i64>,
    /// `enterpriseLicenseUserCountUpdatedAt`.
    pub user_count_updated_at: Option<DateTime<Utc>>,
    /// `enterpriseLicenseInstances`: the license's installations.
    pub instances: Option<Value>,
    /// `enterpriseMarketplaceBilling`.
    pub marketplace_billing: Option<Value>,
    /// `instanceId`.
    pub instance_id: Option<String>,
    /// `latestReleaseVersion`.
    pub latest_release_version: Option<String>,
    /// `latestReleasePublishedAt`.
    pub latest_release_published_at: Option<DateTime<Utc>>,
    /// `latestReleaseCheckedAt`.
    pub latest_release_checked_at: Option<DateTime<Utc>>,
    /// `latestReleaseChannel`.
    pub latest_release_channel: Option<String>,
}

/// Never prints the license key or token, only whether there is one: either
/// activates the license wherever it is presented.
impl fmt::Debug for LicenseResponseConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LicenseResponseConfig")
            .field("has_license_key", &self.license_key.is_some())
            .field("has_license_token", &self.license_token.is_some())
            .field("current_user_count", &self.current_user_count)
            .field("instance_id", &self.instance_id)
            .field("latest_release_version", &self.latest_release_version)
            .field("latest_release_channel", &self.latest_release_channel)
            .finish_non_exhaustive()
    }
}

/// A `timestamptz` as `row_to_json` writes it.
pub(crate) fn stored_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|moment| moment.with_timezone(&Utc))
}

impl LicenseResponseConfig {
    /// The columns of `row`, as the shared service reads it.
    fn from_row(row: &PgRow) -> Self {
        let text = |name: &str| row.get(name).and_then(Value::as_str).map(str::to_string);
        let held = |name: &str| row.get(name).filter(|value| !value.is_null()).cloned();
        Self {
            license_key: text("enterpriseLicenseKey"),
            license_token: text("enterpriseLicenseToken"),
            current_user_count: row
                .get("enterpriseLicenseCurrentUserCount")
                .and_then(Value::as_i64),
            user_count_updated_at: stored_date(row.get("enterpriseLicenseUserCountUpdatedAt")),
            instances: held("enterpriseLicenseInstances"),
            marketplace_billing: held("enterpriseMarketplaceBilling"),
            instance_id: text("instanceId"),
            latest_release_version: text("latestReleaseVersion"),
            latest_release_published_at: stored_date(row.get("latestReleasePublishedAt")),
            latest_release_checked_at: stored_date(row.get("latestReleaseCheckedAt")),
            latest_release_channel: text("latestReleaseChannel"),
        }
    }
}

/// The zero `GlobalConfig` row's [`LICENSE_RESPONSE_CONFIG_SELECT`], as
/// `GlobalConfigService.findOneById` reads it as root; `None` when there is
/// no row.
pub async fn read_license_response_config(
    service: &PgService,
) -> Result<Option<LicenseResponseConfig>, DbError> {
    let table = find_table("GlobalConfig")
        .ok_or_else(|| DbError::Database("GlobalConfig is not a known table".to_string()))?;
    let select: Map<String, Value> = LICENSE_RESPONSE_CONFIG_SELECT
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect();
    let row = service
        .find_one_by_id(table, Uuid::nil(), Some(&select), &InteractionProps::root())
        .await?;
    Ok(row.as_ref().map(LicenseResponseConfig::from_row))
}

/// What a license answer is built from (Node's `BuildLicenseResponseData`).
#[derive(Debug, Clone, Copy)]
pub struct LicenseResponseData<'a> {
    /// Who it is for.
    pub audience: LicenseResponseAudience,
    /// Whether the Enterprise Edition runs (`EnterpriseEdition.isLoaded`).
    pub is_enterprise: bool,
    /// The license, where there is one.
    pub snapshot: Option<&'a EnterpriseLicenseSnapshot>,
    /// The row's columns, read for a master admin.
    pub config: Option<&'a LicenseResponseConfig>,
    /// The seats taken, counted for a master admin on the Enterprise Edition.
    pub seat_usage: Option<&'a SeatUsage>,
    /// What it reads from the environment.
    pub settings: &'a LicenseResponseSettings,
}

/// A moment as `Date.toISOString` writes it (`toIsoString`).
fn iso(moment: Option<DateTime<Utc>>) -> Value {
    json!(moment.map(|moment| moment.to_rfc3339_opts(SecondsFormat::Millis, true)))
}

/// A string, or `null` for none or an empty one (`value || null`).
fn text_or_null(text: Option<&str>) -> Option<&str> {
    text.filter(|text| !text.is_empty())
}

/// What the license covers (`toFeaturesResponse`): `"all"`, the list, or
/// `null` without a license.
fn features(snapshot: Option<&EnterpriseLicenseSnapshot>) -> Value {
    match snapshot.map(|snapshot| &snapshot.features) {
        None => Value::Null,
        Some(EnterpriseLicenseFeatures::All) => json!("all"),
        Some(EnterpriseLicenseFeatures::Listed(listed)) => json!(listed),
    }
}

/// The seats half of a master admin's answer (`getSeatUsageResponseFields`):
/// always the same keys, `isSeatLimitEnforced` telling whether there is a
/// limit at all.
fn seat_fields(body: &mut Map<String, Value>, usage: Option<&SeatUsage>) {
    let (enforced, in_use, remaining, can_add) = match usage.filter(|usage| usage.is_enforced) {
        None => (false, None, None, true),
        Some(usage) => (
            true,
            Some(usage.seats_in_use),
            usage.seats_remaining,
            usage.has_seat_for_new_user,
        ),
    };
    body.insert("isSeatLimitEnforced".to_string(), json!(enforced));
    body.insert("seatsInUse".to_string(), json!(in_use));
    body.insert("seatsRemaining".to_string(), json!(remaining));
    body.insert("canAddMoreUsers".to_string(), json!(can_add));
}

/// The license answer for `data` (`buildLicenseResponse`). `licenseValid`
/// is true in the grace period too: nothing has changed yet, and no screen
/// may say the license is gone while everything still works.
pub fn build_license_response(data: &LicenseResponseData<'_>) -> Map<String, Value> {
    let snapshot = data.snapshot.filter(|_| data.is_enterprise);
    let is_evaluation = snapshot.is_some_and(|snapshot| snapshot.is_evaluation);
    let mut body = Map::from_iter([
        (
            "edition".to_string(),
            json!(if data.is_enterprise {
                "enterprise"
            } else {
                "community"
            }),
        ),
        (
            "status".to_string(),
            json!(snapshot.map(|snapshot| snapshot.status.as_str())),
        ),
        (
            "verification".to_string(),
            json!(snapshot.map(|snapshot| snapshot.verification.as_str())),
        ),
        (
            "graceReason".to_string(),
            json!(snapshot
                .and_then(|snapshot| snapshot.grace_reason)
                .map(|reason| reason.as_str())),
        ),
        (
            "licenseValid".to_string(),
            json!(snapshot.is_some_and(EnterpriseLicenseSnapshot::is_usable)),
        ),
        (
            "companyName".to_string(),
            json!(text_or_null(
                snapshot.and_then(|snapshot| snapshot.company_name.as_deref())
            )),
        ),
        (
            "expiresAt".to_string(),
            iso(snapshot.and_then(|snapshot| snapshot.expires_at)),
        ),
        (
            "graceEndsAt".to_string(),
            iso(snapshot.and_then(|snapshot| snapshot.grace_ends_at)),
        ),
        ("isEvaluation".to_string(), json!(is_evaluation)),
        ("isEvaluationLicense".to_string(), json!(is_evaluation)),
        ("features".to_string(), features(snapshot)),
        (
            "marketplace".to_string(),
            json!(snapshot
                .and_then(|snapshot| snapshot.marketplace)
                .map(|marketplace| marketplace.as_str())),
        ),
    ]);
    if data.audience != LicenseResponseAudience::MasterAdmin {
        return body;
    }
    let config = data.config;
    // The license columns license nothing on the Community Edition: only the
    // version half of the answer is filled in there.
    let license_config = config.filter(|_| snapshot.is_some());
    let token_source = snapshot
        .and_then(|snapshot| snapshot.token_source)
        .unwrap_or(EnterpriseLicenseTokenSource::Database);
    let declarative = token_source.is_declarative();
    let stored = |column: fn(&LicenseResponseConfig) -> Option<&str>| {
        if declarative {
            None
        } else {
            text_or_null(license_config.and_then(column))
        }
    };
    let license_token = stored(|config| config.license_token.as_deref());
    let license_key = stored(|config| config.license_key.as_deref());
    let activation_mode = match (declarative, license_token, license_key) {
        (true, _, _) | (false, Some(_), None) => Some("offline"),
        (false, Some(_), Some(_)) => Some("online"),
        (false, None, _) => None,
    };
    let instances = license_config
        .and_then(|config| config.instances.clone())
        .filter(Value::is_array)
        .unwrap_or_else(|| json!([]));
    let marketplace_billing = license_config
        .and_then(|config| config.marketplace_billing.as_ref())
        .and_then(EnterpriseMarketplaceBillingState::from_json)
        .map(|state| Value::Object(state.summarize()));
    let latest_version = data.settings.followed_channel().latest_version(
        config.and_then(|config| config.latest_release_channel.as_deref()),
        config.and_then(|config| config.latest_release_version.as_deref()),
    );
    let current_version = data.settings.app_version.as_str();
    body.extend([
        (
            "message".to_string(),
            json!(text_or_null(
                snapshot.and_then(|snapshot| snapshot.message.as_deref())
            )),
        ),
        ("licenseKey".to_string(), json!(license_key)),
        ("token".to_string(), json!(license_token)),
        ("tokenSource".to_string(), json!(token_source.as_str())),
        (
            "environment".to_string(),
            json!(snapshot
                .and_then(|snapshot| snapshot.environment)
                .map(|environment| environment.as_str())),
        ),
        ("activationMode".to_string(), json!(activation_mode)),
        (
            "userLimit".to_string(),
            json!(snapshot.and_then(|snapshot| snapshot.user_limit)),
        ),
        (
            "currentUserCount".to_string(),
            json!(license_config.and_then(|config| config.current_user_count)),
        ),
        (
            "userCountUpdatedAt".to_string(),
            iso(license_config.and_then(|config| config.user_count_updated_at)),
        ),
        ("instances".to_string(), instances),
        (
            "instanceId".to_string(),
            json!(text_or_null(
                license_config.and_then(|config| config.instance_id.as_deref())
            )),
        ),
        ("marketplaceBilling".to_string(), json!(marketplace_billing)),
        ("currentVersion".to_string(), json!(current_version)),
        ("latestVersion".to_string(), json!(latest_version)),
        (
            "latestVersionPublishedAt".to_string(),
            iso(config.and_then(|config| config.latest_release_published_at)),
        ),
        (
            "latestVersionCheckedAt".to_string(),
            iso(config.and_then(|config| config.latest_release_checked_at)),
        ),
        (
            "isUpdateAvailable".to_string(),
            json!(is_update_available(Some(current_version), latest_version)),
        ),
        (
            "isUpdateCheckDisabled".to_string(),
            json!(data.settings.update_check_disabled),
        ),
    ]);
    seat_fields(&mut body, data.seat_usage.filter(|_| snapshot.is_some()));
    body
}
