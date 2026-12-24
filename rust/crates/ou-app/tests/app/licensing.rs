//! The license as Community code reads it from the Enterprise Edition, and
//! `GET /api/global-config/license`, answered on either edition as Node's
//! `GlobalConfigAPI` answers it: whole to a master admin, what the edition
//! pill shows to anyone else, and 401 to a dashboard whose session ended.

use std::sync::Arc;

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::Router;
use chrono::{DateTime, Utc};
use ou_app::database::AppDatabase;
use ou_app::datastores::{clickhouse_client, Datastores, PostgresTlsInfo};
use ou_app::licensing::{
    build_license_response, is_update_available, license_snapshot, read_license_response_config,
    router, seat_usage, CloudMarketplace, EnterpriseLicenseEnvironment, EnterpriseLicenseFeatures,
    EnterpriseLicenseGraceReason, EnterpriseLicenseSnapshot, EnterpriseLicenseStatus,
    EnterpriseLicenseTokenSource, EnterpriseLicenseVerification, EnterpriseLicensing,
    EnterpriseMarketplaceBillingState, LicenseResponseAudience, LicenseResponseConfig,
    LicenseResponseData, LicenseResponseSettings, LicenseRoute, ReleaseChannel, SeatUsage,
    LICENSE_PATH, LICENSE_RESPONSE_CONFIG_SELECT, NO_LICENSE_MESSAGE,
};
use ou_auth::crypto_tokens::{JsonWebToken, UserSessionClaims};
use ou_auth::session_length::{SessionLengthSource, SessionLengths};
use ou_auth::store::{IdentityStore, UserRecord};
use ou_auth::AuthError;
use ou_base_api::{PgAuthResolver, PgAuthSettings, HEADER_PROJECT_ID};
use ou_config::{ClickHouseSettings, EnvSource};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow};
use serde_json::{json, Map, Value};
use sqlx::types::Uuid;
use sqlx::PgPool;

use crate::support::{
    closed_port, get, identity_store, logged, signing_key, unreachable_pool, Services, TestResult,
};

fn at(text: &str) -> TestResult<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

/// A current, verified license for 25 users.
fn licensed() -> TestResult<EnterpriseLicenseSnapshot> {
    Ok(EnterpriseLicenseSnapshot {
        status: EnterpriseLicenseStatus::Valid,
        verification: EnterpriseLicenseVerification::Verified,
        grace_reason: None,
        company_name: Some("Acme".into()),
        expires_at: Some(at("2027-06-30T12:00:00.123456+00:00")?),
        grace_ends_at: None,
        user_limit: Some(25),
        is_evaluation: false,
        features: EnterpriseLicenseFeatures::All,
        environment: Some(EnterpriseLicenseEnvironment::Production),
        token_source: Some(EnterpriseLicenseTokenSource::Database),
        message: Some("The license is valid.".into()),
        marketplace: None,
    })
}

/// Settings of a self-hosted installation on the release channel.
fn settings(app_version: &str) -> LicenseResponseSettings {
    LicenseResponseSettings {
        app_version: app_version.into(),
        update_check_disabled: false,
        update_channel: ReleaseChannel::Release,
        billing_enabled: false,
    }
}

fn object(value: Value) -> TestResult<Map<String, Value>> {
    match value {
        Value::Object(map) => Ok(map),
        other => Err(format!("not an object: {other}").into()),
    }
}

/// What everyone but a master admin is told on the Community Edition.
fn community_public() -> TestResult<Map<String, Value>> {
    object(json!({
        "edition": "community",
        "status": null,
        "verification": null,
        "graceReason": null,
        "licenseValid": false,
        "companyName": null,
        "expiresAt": null,
        "graceEndsAt": null,
        "isEvaluation": false,
        "isEvaluationLicense": false,
        "features": null,
        "marketplace": null,
    }))
}

/// The row's columns of an installation activated online, which has checked
/// for updates.
fn stored() -> TestResult<LicenseResponseConfig> {
    Ok(LicenseResponseConfig {
        license_key: Some(concat!("license-", "key-1").into()),
        license_token: Some(concat!("license-", "token-1").into()),
        current_user_count: Some(12),
        user_count_updated_at: Some(at("2026-12-01T08:00:00+00:00")?),
        instances: Some(json!([{"instanceId": "a", "userCount": 12}])),
        marketplace_billing: None,
        instance_id: Some("7f1e3c54-55a2-4f0e-9d65-3c1c7f4f1b2a".into()),
        latest_release_version: Some("7.1.0".into()),
        latest_release_published_at: Some(at("2026-12-10T00:00:00+00:00")?),
        latest_release_checked_at: Some(at("2026-12-12T00:00:00.5+00:00")?),
        latest_release_channel: Some("release".into()),
    })
}

#[test]
fn the_snapshot_names_and_reads_as_nodes_does() -> TestResult {
    let names = [
        EnterpriseLicenseStatus::Missing.as_str(),
        EnterpriseLicenseStatus::Valid.as_str(),
        EnterpriseLicenseStatus::Grace.as_str(),
        EnterpriseLicenseStatus::Expired.as_str(),
        EnterpriseLicenseStatus::Invalid.as_str(),
        EnterpriseLicenseVerification::Verified.as_str(),
        EnterpriseLicenseVerification::Unverified.as_str(),
        EnterpriseLicenseVerification::None.as_str(),
        EnterpriseLicenseGraceReason::Expired.as_str(),
        EnterpriseLicenseGraceReason::Unlicensed.as_str(),
        EnterpriseLicenseEnvironment::Production.as_str(),
        EnterpriseLicenseEnvironment::NonProduction.as_str(),
        EnterpriseLicenseTokenSource::Database.as_str(),
        EnterpriseLicenseTokenSource::Env.as_str(),
        EnterpriseLicenseTokenSource::File.as_str(),
    ];
    assert_eq!(
        names,
        [
            "missing",
            "valid",
            "grace",
            "expired",
            "invalid",
            "verified",
            "unverified",
            "none",
            "expired",
            "unlicensed",
            "production",
            "non-production",
            "database",
            "env",
            "file"
        ]
    );
    assert!(!EnterpriseLicenseTokenSource::Database.is_declarative());
    assert!(EnterpriseLicenseTokenSource::Env.is_declarative());
    assert!(EnterpriseLicenseTokenSource::File.is_declarative());
    for (name, marketplace, display_name) in [
        ("AWS", CloudMarketplace::Aws, "AWS Marketplace"),
        ("Azure", CloudMarketplace::Azure, "Microsoft Marketplace"),
        (
            "GoogleCloud",
            CloudMarketplace::GoogleCloud,
            "Google Cloud Marketplace",
        ),
        ("Vercel", CloudMarketplace::Vercel, "Vercel Marketplace"),
    ] {
        assert_eq!(CloudMarketplace::parse(name), Some(marketplace));
        assert_eq!(marketplace.as_str(), name);
        assert_eq!(marketplace.display_name(), display_name);
    }
    assert_eq!(CloudMarketplace::parse("aws"), None);

    // createMissing, and isUsable: valid and grace only.
    let missing = EnterpriseLicenseSnapshot::missing(None);
    assert_eq!(missing.status, EnterpriseLicenseStatus::Missing);
    assert_eq!(missing.verification, EnterpriseLicenseVerification::None);
    assert_eq!(
        missing.features,
        EnterpriseLicenseFeatures::Listed(Vec::new())
    );
    assert_eq!(missing.message.as_deref(), Some(NO_LICENSE_MESSAGE));
    assert_eq!(
        EnterpriseLicenseSnapshot::missing(Some(""))
            .message
            .as_deref(),
        Some("No OneUptime Enterprise license is installed.")
    );
    let unread = EnterpriseLicenseSnapshot::missing(Some("could not be read"));
    assert_eq!(unread.message.as_deref(), Some("could not be read"));
    let mut snapshot = licensed()?;
    for (status, usable) in [
        (EnterpriseLicenseStatus::Valid, true),
        (EnterpriseLicenseStatus::Grace, true),
        (EnterpriseLicenseStatus::Expired, false),
        (EnterpriseLicenseStatus::Missing, false),
        (EnterpriseLicenseStatus::Invalid, false),
    ] {
        snapshot.status = status;
        assert_eq!(snapshot.is_usable(), usable, "{status:?}");
    }
    Ok(())
}

#[test]
fn the_release_followed_and_whether_a_newer_one_is_out() {
    for (setting, channel) in [
        (None, ReleaseChannel::Release),
        (Some(""), ReleaseChannel::Release),
        (Some("stable"), ReleaseChannel::Stable),
        (Some("  Enterprise-STABLE \n"), ReleaseChannel::Stable),
        (Some("enterprise-release"), ReleaseChannel::Release),
        (Some("stable-ish"), ReleaseChannel::Release),
    ] {
        assert_eq!(
            ReleaseChannel::from_setting(setting),
            channel,
            "{setting:?}"
        );
    }
    assert_eq!(ReleaseChannel::default(), ReleaseChannel::Release);
    // Only a self-hosted installation follows the stable channel.
    assert_eq!(
        ReleaseChannel::followed(ReleaseChannel::Stable, true),
        ReleaseChannel::Stable
    );
    assert_eq!(
        ReleaseChannel::followed(ReleaseChannel::Stable, false),
        ReleaseChannel::Release
    );
    assert_eq!(
        ReleaseChannel::followed(ReleaseChannel::Release, true),
        ReleaseChannel::Release
    );
    assert_eq!(
        ReleaseChannel::from_stored(Some("stable")),
        ReleaseChannel::Stable
    );
    assert_eq!(
        ReleaseChannel::from_stored(Some("Stable")),
        ReleaseChannel::Release
    );
    assert_eq!(ReleaseChannel::from_stored(None), ReleaseChannel::Release);
    // The newest release, when it was read for the channel followed.
    let release = ReleaseChannel::Release;
    assert_eq!(release.latest_version(None, Some("7.1.0")), Some("7.1.0"));
    assert_eq!(release.latest_version(Some("release"), Some("")), None);
    assert_eq!(release.latest_version(Some("stable"), Some("7.1.0")), None);
    assert_eq!(
        ReleaseChannel::Stable.latest_version(Some("stable"), Some("7.0.9")),
        Some("7.0.9")
    );

    let cut = format!("1.2.4-{}", "a".repeat(94));
    let long = format!("{cut}!");
    let split = format!("1.2.4-{}\u{1F600}", "a".repeat(93));
    for (current, latest, newer) in [
        (Some("7.0.3"), Some("7.1.0"), true),
        (Some("v7.0.3"), Some(" V7.0.4 "), true),
        (Some("7.0.3"), Some("7.0.3"), false),
        (Some("7.1.0"), Some("7.0.9"), false),
        // A release is newer than its own prerelease, never a prerelease.
        (Some("7.1.0-rc.1"), Some("7.1.0"), true),
        (Some("7.0.0"), Some("7.1.0-rc.1"), false),
        (Some("7.0.0"), Some("7.1.0+build.5"), true),
        (Some("7.0.0+build-x"), Some("7.0.1"), true),
        (Some("1.2.3-alpha-1.X"), Some("1.2.3"), true),
        (Some("1.2.3--"), Some("1.2.3"), true),
        // Not versions.
        (Some("unknown"), Some("7.1.0"), false),
        (None, Some("7.1.0"), false),
        (Some("7.0.0"), None, false),
        (Some("7.0.0"), Some(""), false),
        (Some("7.0"), Some("7.1"), false),
        (Some("7.0.0"), Some("7.1.0.1"), false),
        (Some("7.0.0"), Some("12345678901.0.0"), false),
        (Some("7.0.0"), Some("7.1.0-"), false),
        (Some("7.0.0"), Some("7.1.0+"), false),
        (Some("7.0.0"), Some("7.1.0+a+b"), false),
        (Some("7.0.0"), Some("7.1.0+a..b"), false),
        (Some("1.2.3-rc_1"), Some("1.2.3"), false),
        (Some("7.0.0"), Some("x7.1.0"), false),
        // The first 100 UTF-16 code units are read, the rest left out; a
        // character the cut splits leaves no version.
        (Some(long.as_str()), Some("1.2.4"), true),
        (Some(cut.as_str()), Some("1.2.4"), true),
        (Some(split.as_str()), Some("1.2.4"), false),
    ] {
        assert_eq!(
            is_update_available(current, latest),
            newer,
            "{current:?} -> {latest:?}"
        );
    }
}

#[test]
fn a_marketplace_billing_state_is_read_and_summed_up_as_nodes_is() -> TestResult {
    let state = json!({
        "version": 1,
        "marketplace": "AWS",
        "observedHour": {"start": "2026-12-12T10:00:00.000Z", "maxUsers": 4},
        "pendingReports": [
            {"hourStart": "2026-12-12T09:00:00.000Z", "quantity": 3, "idempotencyKey": "k2", "attempts": 1},
            {"hourStart": "2026-12-12T08:00:00+01:00", "quantity": 2.9, "idempotencyKey": "k1"},
            {"hourStart": "2026-12-12T11:00:00", "quantity": -4, "idempotencyKey": "k3"},
            {"hourStart": "2026-12-13", "quantity": "5", "idempotencyKey": "k4"},
            {"hourStart": "not a date", "quantity": 7, "idempotencyKey": "k5"},
            {"hourStart": "2026-12-12T12:00:00.000Z", "quantity": 7},
            {"hourStart": "2026-12-12T12:00:00.000Z", "quantity": 7, "idempotencyKey": ""},
            {"hourStart": 5, "quantity": 7, "idempotencyKey": "k6"},
            "not an entry"
        ],
        "carriedUserHours": 10,
        "lastAcceptedReport": {
            "hourStart": "2026-12-11T23:00:00Z",
            "quantity": 6,
            "reportId": "r-9",
            "acceptedAt": "2026-12-12T00:01:02.345Z"
        },
        "verifiedAt": "2026-12-01T00:00:00Z",
        "refusedAt": "",
        "refusal": null,
        "lastProblem": "the marketplace did not answer",
        "lastProblemAt": "2026-12-12T00:05:00.000Z",
        "unbilledUserHours": 2
    });
    let read = EnterpriseMarketplaceBillingState::from_json(&state).ok_or("not read")?;
    assert_eq!(read.marketplace(), CloudMarketplace::Aws);
    assert_eq!(read.verified_at(), Some(at("2026-12-01T00:00:00Z")?));
    assert_eq!(read.refused_at(), None);
    assert_eq!(read.refusal(), None);
    assert_eq!(
        Value::Object(read.summarize()),
        json!({
            "marketplace": "AWS",
            "verifiedAt": "2026-12-01T00:00:00.000Z",
            "refusedAt": null,
            "refusal": null,
            "lastAcceptedReport": {
                "hourStart": "2026-12-11T23:00:00.000Z",
                "quantity": 6,
                "reportId": "r-9",
                "acceptedAt": "2026-12-12T00:01:02.345Z"
            },
            "pendingReportCount": 4,
            "pendingUserHours": 15,
            "lastProblem": "the marketplace did not answer",
            "lastProblemAt": "2026-12-12T00:05:00.000Z"
        })
    );

    // A report without its id, or an accepted report missing a part, is
    // left out; so is a state that is not version 1 of a known marketplace.
    let bare = json!({
        "version": 1,
        "marketplace": "GoogleCloud",
        "lastAcceptedReport": {"hourStart": "2026-12-11T23:00:00Z", "acceptedAt": "2026-12-12T00:00:00Z"},
        "refusedAt": "2026-12-02T00:00:00Z",
        "refusal": "the subscription was cancelled"
    });
    let read = EnterpriseMarketplaceBillingState::from_json(&bare).ok_or("not read")?;
    assert_eq!(read.verified_at(), None);
    assert_eq!(read.refused_at(), Some(at("2026-12-02T00:00:00Z")?));
    assert_eq!(read.refusal(), Some("the subscription was cancelled"));
    let summary = read.summarize();
    assert_eq!(summary["lastAcceptedReport"], Value::Null);
    assert_eq!(summary["pendingReportCount"], json!(0));
    assert_eq!(summary["pendingUserHours"], json!(0));
    assert_eq!(summary["refusedAt"], json!("2026-12-02T00:00:00.000Z"));
    assert_eq!(summary["refusal"], json!("the subscription was cancelled"));
    for unread in [
        json!(null),
        json!([1]),
        json!({"version": 2, "marketplace": "AWS"}),
        json!({"version": "1", "marketplace": "AWS"}),
        json!({"version": 1, "marketplace": "Heroku"}),
        json!({"version": 1, "marketplace": 3}),
        json!({"version": 1}),
    ] {
        assert!(
            EnterpriseMarketplaceBillingState::from_json(&unread).is_none(),
            "{unread}"
        );
    }
    Ok(())
}

#[test]
fn the_settings_are_read_from_the_environment_as_nodes_are() {
    let defaults = LicenseResponseSettings::from_env(&EnvSource::new());
    assert_eq!(defaults, settings("unknown"));
    let empty = LicenseResponseSettings::from_env(&EnvSource::from_pairs(vec![(
        "APP_VERSION".to_string(),
        String::new(),
    )]));
    assert_eq!(empty.app_version, "unknown");
    let set = LicenseResponseSettings::from_env(&EnvSource::from_pairs(
        [
            ("APP_VERSION", "7.0.3"),
            ("DISABLE_UPDATE_CHECK", " TRUE "),
            ("UPDATE_CHANNEL", "enterprise-stable"),
            ("BILLING_ENABLED", "true"),
        ]
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .to_vec(),
    ));
    assert_eq!(
        set,
        LicenseResponseSettings {
            app_version: "7.0.3".into(),
            update_check_disabled: true,
            update_channel: ReleaseChannel::Stable,
            billing_enabled: true,
        }
    );
    // A switch that is neither true nor false is its default, with Node's
    // warning.
    logged();
    let unread = LicenseResponseSettings::from_env(&EnvSource::from_pairs(vec![(
        "DISABLE_UPDATE_CHECK".to_string(),
        "maybe".to_string(),
    )]));
    assert!(!unread.update_check_disabled);
}

#[test]
fn the_community_edition_answers_as_nodes_does() -> TestResult {
    let snapshot = licensed()?;
    let config = stored()?;
    let settings = settings("7.0.3");
    // The license columns of an earlier Enterprise image license nothing
    // here: a master admin is told the version half only.
    let for_admin = build_license_response(&LicenseResponseData {
        audience: LicenseResponseAudience::MasterAdmin,
        is_enterprise: false,
        snapshot: Some(&snapshot),
        config: Some(&config),
        seat_usage: None,
        settings: &settings,
    });
    let mut expected = community_public()?;
    expected.extend(object(json!({
        "message": null,
        "licenseKey": null,
        "token": null,
        "tokenSource": "database",
        "environment": null,
        "activationMode": null,
        "userLimit": null,
        "currentUserCount": null,
        "userCountUpdatedAt": null,
        "instances": [],
        "instanceId": null,
        "marketplaceBilling": null,
        "currentVersion": "7.0.3",
        "latestVersion": "7.1.0",
        "latestVersionPublishedAt": "2026-12-10T00:00:00.000Z",
        "latestVersionCheckedAt": "2026-12-12T00:00:00.500Z",
        "isUpdateAvailable": true,
        "isUpdateCheckDisabled": false,
        "isSeatLimitEnforced": false,
        "seatsInUse": null,
        "seatsRemaining": null,
        "canAddMoreUsers": true,
    }))?);
    assert_eq!(for_admin, expected);
    let for_anyone = build_license_response(&LicenseResponseData {
        audience: LicenseResponseAudience::Public,
        is_enterprise: false,
        snapshot: None,
        config: None,
        seat_usage: None,
        settings: &settings,
    });
    assert_eq!(for_anyone, community_public()?);
    Ok(())
}

/// A master admin's answer on the Enterprise Edition.
fn for_admin<'a>(
    snapshot: Option<&'a EnterpriseLicenseSnapshot>,
    config: &'a LicenseResponseConfig,
    seats: Option<&'a SeatUsage>,
    settings: &'a LicenseResponseSettings,
) -> Map<String, Value> {
    build_license_response(&LicenseResponseData {
        audience: LicenseResponseAudience::MasterAdmin,
        is_enterprise: true,
        snapshot,
        config: Some(config),
        seat_usage: seats,
        settings,
    })
}

#[test]
fn the_enterprise_edition_answers_as_nodes_does() -> TestResult {
    let snapshot = licensed()?;
    let mut config = stored()?;
    let settings = settings("7.1.0-rc.2");
    config.marketplace_billing = Some(json!({
        "version": 1, "marketplace": "Azure", "carriedUserHours": 3,
        "verifiedAt": "2026-12-01T00:00:00.000Z"
    }));
    let seats = SeatUsage {
        is_enforced: true,
        user_limit: Some(25),
        seats_in_use: 25,
        seats_remaining: Some(0),
        has_seat_for_new_user: false,
        seats_used_by_other_instances: 13,
    };
    let public = object(json!({
        "edition": "enterprise",
        "status": "valid",
        "verification": "verified",
        "graceReason": null,
        "licenseValid": true,
        "companyName": "Acme",
        "expiresAt": "2027-06-30T12:00:00.123Z",
        "graceEndsAt": null,
        "isEvaluation": false,
        "isEvaluationLicense": false,
        "features": "all",
        "marketplace": null,
    }))?;
    let mut expected = public.clone();
    expected.extend(object(json!({
        "message": "The license is valid.",
        "licenseKey": "license-key-1",
        "token": "license-token-1",
        "tokenSource": "database",
        "environment": "production",
        "activationMode": "online",
        "userLimit": 25,
        "currentUserCount": 12,
        "userCountUpdatedAt": "2026-12-01T08:00:00.000Z",
        "instances": [{"instanceId": "a", "userCount": 12}],
        "instanceId": "7f1e3c54-55a2-4f0e-9d65-3c1c7f4f1b2a",
        "marketplaceBilling": {
            "marketplace": "Azure",
            "verifiedAt": "2026-12-01T00:00:00.000Z",
            "refusedAt": null,
            "refusal": null,
            "lastAcceptedReport": null,
            "pendingReportCount": 0,
            "pendingUserHours": 3,
            "lastProblem": null,
            "lastProblemAt": null
        },
        "currentVersion": "7.1.0-rc.2",
        "latestVersion": "7.1.0",
        "latestVersionPublishedAt": "2026-12-10T00:00:00.000Z",
        "latestVersionCheckedAt": "2026-12-12T00:00:00.500Z",
        "isUpdateAvailable": true,
        "isUpdateCheckDisabled": false,
        "isSeatLimitEnforced": true,
        "seatsInUse": 25,
        "seatsRemaining": 0,
        "canAddMoreUsers": false,
    }))?);
    assert_eq!(
        for_admin(Some(&snapshot), &config, Some(&seats), &settings),
        expected
    );
    // Anyone else is told what the edition pill shows, nothing read from
    // the row.
    let for_anyone = build_license_response(&LicenseResponseData {
        audience: LicenseResponseAudience::Public,
        is_enterprise: true,
        snapshot: Some(&snapshot),
        config: None,
        seat_usage: None,
        settings: &settings,
    });
    assert_eq!(for_anyone, public);

    // A declared token: neither key nor token is told, and it is offline.
    let declared_license = EnterpriseLicenseSnapshot {
        token_source: Some(EnterpriseLicenseTokenSource::Env),
        status: EnterpriseLicenseStatus::Grace,
        grace_reason: Some(EnterpriseLicenseGraceReason::Expired),
        grace_ends_at: Some(at("2027-07-30T12:00:00Z")?),
        features: EnterpriseLicenseFeatures::Listed(vec!["scim".into()]),
        company_name: Some(String::new()),
        message: None,
        environment: Some(EnterpriseLicenseEnvironment::NonProduction),
        marketplace: Some(CloudMarketplace::GoogleCloud),
        is_evaluation: true,
        ..licensed()?
    };
    let unenforced = SeatUsage {
        is_enforced: false,
        user_limit: None,
        seats_in_use: 3,
        seats_remaining: None,
        has_seat_for_new_user: true,
        seats_used_by_other_instances: 0,
    };
    let declared = for_admin(
        Some(&declared_license),
        &config,
        Some(&unenforced),
        &settings,
    );
    for (field, value) in [
        ("status", json!("grace")),
        ("graceReason", json!("expired")),
        ("graceEndsAt", json!("2027-07-30T12:00:00.000Z")),
        ("licenseValid", json!(true)),
        ("companyName", Value::Null),
        ("isEvaluation", json!(true)),
        ("isEvaluationLicense", json!(true)),
        ("features", json!(["scim"])),
        ("marketplace", json!("GoogleCloud")),
        ("message", Value::Null),
        ("licenseKey", Value::Null),
        ("token", Value::Null),
        ("tokenSource", json!("env")),
        ("environment", json!("non-production")),
        ("activationMode", json!("offline")),
        ("isSeatLimitEnforced", json!(false)),
        ("seatsInUse", Value::Null),
        ("canAddMoreUsers", json!(true)),
    ] {
        assert_eq!(declared[field], value, "{field}");
    }

    // A pasted token without a key is offline; without a token, there is no
    // activation; instances that are not a list are none.
    let unsourced = EnterpriseLicenseSnapshot {
        token_source: None,
        ..licensed()?
    };
    let mut pasted = config.clone();
    pasted.license_key = Some(String::new());
    pasted.instances = Some(json!({"not": "a list"}));
    let offline = for_admin(Some(&unsourced), &pasted, None, &settings);
    assert_eq!(offline["tokenSource"], json!("database"));
    assert_eq!(offline["activationMode"], json!("offline"));
    assert_eq!(offline["licenseKey"], Value::Null);
    assert_eq!(offline["token"], json!("license-token-1"));
    assert_eq!(offline["instances"], json!([]));
    pasted.license_token = None;
    let unactivated = for_admin(Some(&unsourced), &pasted, None, &settings);
    assert_eq!(unactivated["activationMode"], Value::Null);

    // An Enterprise Edition whose license could not be read at all.
    let unread = for_admin(None, &config, Some(&seats), &settings);
    assert_eq!(unread["edition"], json!("enterprise"));
    assert_eq!(unread["status"], Value::Null);
    assert_eq!(unread["licenseKey"], Value::Null);
    assert_eq!(unread["isSeatLimitEnforced"], json!(false));

    // The stable channel, on a self-hosted installation that follows it,
    // and the hosted one, which follows every release.
    let stable = LicenseResponseSettings {
        update_channel: ReleaseChannel::Stable,
        update_check_disabled: true,
        ..settings.clone()
    };
    let followed = for_admin(Some(&snapshot), &config, None, &stable);
    assert_eq!(followed["latestVersion"], Value::Null);
    assert_eq!(followed["isUpdateAvailable"], json!(false));
    assert_eq!(followed["isUpdateCheckDisabled"], json!(true));
    let hosted = LicenseResponseSettings {
        billing_enabled: true,
        ..stable
    };
    let on_release = for_admin(Some(&snapshot), &config, None, &hosted);
    assert_eq!(on_release["latestVersion"], json!("7.1.0"));
    Ok(())
}

/// A license held as a test gives it.
#[derive(Debug)]
struct HeldLicense {
    snapshot: Result<EnterpriseLicenseSnapshot, DbError>,
    cached: Option<EnterpriseLicenseSnapshot>,
    seats: Result<Option<SeatUsage>, DbError>,
}

#[async_trait]
impl EnterpriseLicensing for HeldLicense {
    async fn snapshot(&self) -> Result<EnterpriseLicenseSnapshot, DbError> {
        self.snapshot.clone()
    }

    fn cached_snapshot(&self) -> Option<EnterpriseLicenseSnapshot> {
        self.cached.clone()
    }

    async fn seat_usage(&self) -> Result<Option<SeatUsage>, DbError> {
        self.seats.clone()
    }

    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
        match &self.seats {
            Ok(Some(seats)) if !seats.has_seat_for_new_user => {
                Err(DbError::BadData("no seat left".into()))
            }
            _ => Ok(()),
        }
    }
}

fn full_seats() -> SeatUsage {
    SeatUsage {
        is_enforced: true,
        user_limit: Some(2),
        seats_in_use: 2,
        seats_remaining: Some(0),
        has_seat_for_new_user: false,
        seats_used_by_other_instances: 0,
    }
}

#[tokio::test]
async fn a_failed_read_falls_back_as_nodes_enterprise_edition_does() -> TestResult {
    logged();
    let snapshot = licensed()?;
    let reads: Arc<dyn EnterpriseLicensing> = Arc::new(HeldLicense {
        snapshot: Ok(snapshot.clone()),
        cached: None,
        seats: Ok(Some(full_seats())),
    });
    assert_eq!(license_snapshot(Some(&reads)).await, Some(snapshot.clone()));
    assert_eq!(seat_usage(Some(&reads)).await, Some(full_seats()));
    assert_eq!(
        reads.assert_seat_available_for_new_user().await,
        Err(DbError::BadData("no seat left".into()))
    );
    // The snapshot computed last, then none; seats that cannot be counted
    // are none.
    let fails: Arc<dyn EnterpriseLicensing> = Arc::new(HeldLicense {
        snapshot: Err(DbError::Database("the database is down".into())),
        cached: Some(snapshot.clone()),
        seats: Err(DbError::Database("the database is down".into())),
    });
    assert_eq!(license_snapshot(Some(&fails)).await, Some(snapshot));
    assert_eq!(seat_usage(Some(&fails)).await, None);
    assert_eq!(fails.assert_seat_available_for_new_user().await, Ok(()));
    let never_read: Arc<dyn EnterpriseLicensing> = Arc::new(HeldLicense {
        snapshot: Err(DbError::Database("the database is down".into())),
        cached: None,
        seats: Ok(None),
    });
    assert_eq!(license_snapshot(Some(&never_read)).await, None);
    assert_eq!(seat_usage(Some(&never_read)).await, None);
    // The Community Edition has none.
    assert_eq!(license_snapshot(None).await, None);
    assert_eq!(seat_usage(None).await, None);
    Ok(())
}

/// The test database, the shared service on it and the resolver telling
/// callers apart.
struct Installation {
    _services: Services,
    pool: PgPool,
    database: AppDatabase,
    resolver: Arc<PgAuthResolver>,
}

async fn installation() -> TestResult<Option<Installation>> {
    let Some(services) = Services::start().await? else {
        return Ok(None);
    };
    let pool = PgPool::connect(services.db.url()).await?;
    let env = services.env(&[("ENCRYPTION_SECRET", concat!("license-", "test-secret"))]);
    let datastores = Datastores {
        postgres: pool.clone(),
        postgres_waiters: ou_db_pg::PgPoolWaiters::new(),
        postgres_tls: PostgresTlsInfo::default(),
        read_replica: None,
        clickhouse: clickhouse_client(&ClickHouseSettings {
            url: format!("http://127.0.0.1:{}", closed_port()?),
            username: "default".into(),
            password: String::new(),
            database: "default".into(),
            cluster: String::new(),
            sharding_key: None,
            tls: None,
        })?,
        cache: None,
        blob: ou_blob::BlobStore::from_config(&ou_blob::BlobBackendConfig::Memory)?,
        local_cache: Arc::new(ou_cache::LocalCacheBackend::new(1024)),
    };
    let database = AppDatabase::new(&env, &datastores)?;
    let resolver = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings::default(),
        signing_key().active_key().to_string(),
    ));
    Ok(Some(Installation {
        _services: services,
        pool,
        database,
        resolver,
    }))
}

impl Installation {
    fn license_route(&self, licensing: Option<Arc<dyn EnterpriseLicensing>>) -> LicenseRoute {
        LicenseRoute {
            resolver: self.resolver.clone(),
            service: self.database.service(),
            is_enterprise: licensing.is_some(),
            licensing,
            settings: settings("7.0.3"),
        }
    }

    fn route(&self, licensing: Option<Arc<dyn EnterpriseLicensing>>) -> Router {
        router(self.license_route(licensing))
    }

    /// The token of a new session of a new user, saying when the session
    /// began when `signed_in_at` (ms) does.
    async fn signed_in(
        &self,
        user_id: &str,
        master_admin: bool,
        signed_in_at: Option<i64>,
    ) -> TestResult<String> {
        let store = identity_store(self.pool.clone());
        store
            .upsert_user(UserRecord {
                id: user_id.into(),
                email: format!("{user_id}@example.com"),
                name: "Someone".into(),
                timezone: None,
                clock_format: None,
                language: None,
                profile_pic_id: None,
                password_hash: String::new(),
                password_salt: None,
                is_password_generated: false,
                is_email_verified: true,
                is_blocked: false,
                is_master_admin: master_admin,
                enable_two_factor_auth: false,
                reset_password_token: None,
                reset_password_expires_at: None,
                magic_link_token: None,
                magic_link_expires_at: None,
            })
            .await?;
        let session = store.create_session(user_id, true, None, None).await?.id;
        let claims = UserSessionClaims {
            user_id: user_id.into(),
            email: format!("{user_id}@example.com"),
            name: "Someone".into(),
            timezone: None,
            is_master_admin: master_admin,
            is_global_login: true,
            session_id: session,
            signed_in_at,
            last_active_at: None,
        };
        Ok(JsonWebToken::sign_user_login_token(
            &signing_key(),
            &claims,
            900,
            None,
        )?)
    }

    /// Writes `columns` to the zero `GlobalConfig` row as Node's license
    /// store does: as root, without hooks, encrypting what is kept encrypted.
    async fn store(&self, columns: Value) -> TestResult {
        let table = find_table("GlobalConfig").ok_or("no GlobalConfig")?;
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let row: PgRow = object(columns)?;
        self.database
            .service()
            .update_one_by_id(table, Uuid::nil(), row, None, &root)
            .await?;
        Ok(())
    }
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

/// Session lengths that cannot be read now.
#[derive(Debug)]
struct LengthsUnread;

#[async_trait]
impl SessionLengthSource for LengthsUnread {
    async fn user_session_lengths(&self) -> Result<Option<SessionLengths>, AuthError> {
        Err(AuthError::ServiceUnavailable(
            "The session lengths cannot be read now.".into(),
        ))
    }
}

#[tokio::test]
async fn the_license_is_answered_as_nodes_global_config_api_answers_it() -> TestResult {
    let Some(installation) = installation().await? else {
        return Ok(());
    };
    logged();
    installation
        .store(json!({
            "enterpriseLicenseKey": concat!("license-", "key-1"),
            "enterpriseLicenseToken": concat!("license-", "token-1"),
            "enterpriseLicenseCurrentUserCount": 12,
            "enterpriseLicenseUserCountUpdatedAt": "2026-12-01T08:00:00.000Z",
            "enterpriseLicenseInstances": [{"instanceId": "a", "userCount": 12}],
            "latestReleaseVersion": "7.1.0",
            "latestReleaseChannel": "release",
            "latestReleaseCheckedAt": "2026-12-12T00:00:00.000Z",
        }))
        .await?;
    // The key and the token are kept encrypted, as Node keeps them.
    let (key, token): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "enterpriseLicenseKey", "enterpriseLicenseToken" FROM "GlobalConfig" WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .fetch_one(&installation.pool)
    .await?;
    for kept in [key, token] {
        let kept = kept.ok_or("not kept")?;
        assert!(!kept.contains("license-"), "kept in the clear");
    }
    let config = read_license_response_config(&installation.database.service())
        .await?
        .ok_or("no row")?;
    assert_eq!(config.license_key.as_deref(), Some("license-key-1"));
    assert_eq!(config.current_user_count, Some(12));
    let shown = format!("{config:?}");
    assert!(shown.contains("has_license_key: true") && !shown.contains("license-key-1"));
    assert_eq!(LICENSE_RESPONSE_CONFIG_SELECT.len(), 11);

    let admin = installation
        .signed_in("2b0f3c1e-6a4d-4e8b-9f2a-1c3d5e7f9a01", true, None)
        .await?;
    let member = installation
        .signed_in("2b0f3c1e-6a4d-4e8b-9f2a-1c3d5e7f9a02", false, None)
        .await?;
    let as_admin = bearer(&admin);
    let as_member = bearer(&member);
    let admin_headers = [("authorization", as_admin.as_str())];
    let member_headers = [("authorization", as_member.as_str())];

    // The Community Edition: the version half for a master admin.
    let community = installation.route(None);
    let answer = get(&community, LICENSE_PATH, &[]).await?;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.json()?, Value::Object(community_public()?));
    let answer = get(&community, LICENSE_PATH, &admin_headers)
        .await?
        .json()?;
    assert_eq!(answer["edition"], json!("community"));
    assert_eq!(answer["licenseKey"], Value::Null);
    assert_eq!(answer["latestVersion"], json!("7.1.0"));
    assert_eq!(answer["isUpdateAvailable"], json!(true));
    assert_eq!(
        answer["latestVersionCheckedAt"],
        json!("2026-12-12T00:00:00.000Z")
    );

    // The Enterprise Edition: the whole of it for a master admin.
    let enterprise = installation.route(Some(Arc::new(HeldLicense {
        snapshot: Ok(licensed()?),
        cached: None,
        seats: Ok(Some(full_seats())),
    })));
    let answer = get(&enterprise, LICENSE_PATH, &admin_headers)
        .await?
        .json()?;
    assert_eq!(answer["edition"], json!("enterprise"));
    assert_eq!(answer["status"], json!("valid"));
    assert_eq!(answer["licenseKey"], json!("license-key-1"));
    assert_eq!(answer["token"], json!("license-token-1"));
    assert_eq!(answer["activationMode"], json!("online"));
    assert_eq!(answer["currentUserCount"], json!(12));
    assert_eq!(
        answer["userCountUpdatedAt"],
        json!("2026-12-01T08:00:00.000Z")
    );
    assert_eq!(
        answer["instances"],
        json!([{"instanceId": "a", "userCount": 12}])
    );
    assert_eq!(answer["isSeatLimitEnforced"], json!(true));
    assert_eq!(answer["canAddMoreUsers"], json!(false));
    // A member is told what the edition pill shows.
    let answer = get(&enterprise, LICENSE_PATH, &member_headers)
        .await?
        .json()?;
    assert_eq!(answer["status"], json!("valid"));
    assert!(answer.get("licenseKey").is_none());
    assert!(answer.get("currentVersion").is_none());

    // A dashboard that says it is signed in, without a session: 401, so it
    // renews it.
    let expired = get(&enterprise, &format!("{LICENSE_PATH}?signedIn=true"), &[]).await?;
    assert_eq!(expired.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        expired.json()?["error"],
        json!("Authentication required. Please sign in to access this resource.")
    );
    let signed_in = get(
        &enterprise,
        &format!("{LICENSE_PATH}?signedIn=true"),
        &member_headers,
    )
    .await?;
    assert_eq!(signed_in.status, StatusCode::OK);
    // Only `true`, once, says so.
    for query in [
        "?signedIn=TRUE",
        "?signedIn=true&signedIn=true",
        "?signedIn",
    ] {
        let anonymous = get(&enterprise, &format!("{LICENSE_PATH}{query}"), &[]).await?;
        assert_eq!(anonymous.status, StatusCode::OK, "{query}");
    }
    // Behind the middleware alone: the project a request made by no one
    // names is never read, so one that is not there refuses nothing.
    let in_a_project = [(HEADER_PROJECT_ID, "5f9d2b1e-0c4a-4d7e-8b3f-2a6c9e1d7b40")];
    let anonymous = get(&enterprise, LICENSE_PATH, &in_a_project).await?;
    assert_eq!(anonymous.status, StatusCode::OK);
    assert_eq!(anonymous.json()?["status"], json!("valid"));
    // A token that does not verify is refused by the middleware.
    let refused = get(
        &enterprise,
        LICENSE_PATH,
        &[("authorization", "Bearer not-a-token")],
    )
    .await?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert!(refused.json()?.get("message").is_some());
    // Session lengths that cannot be read now, for a session that says when
    // it began, which the lengths are counted from: the middleware's 503,
    // saying when to ask again.
    let lengths_unread = router(LicenseRoute {
        resolver: Arc::new(
            PgAuthResolver::with_signing_key(
                installation.pool.clone(),
                PgAuthSettings::default(),
                signing_key().active_key().to_string(),
            )
            .with_session_lengths(Arc::new(LengthsUnread)),
        ),
        ..installation.license_route(None)
    });
    let timed = installation
        .signed_in(
            "2b0f3c1e-6a4d-4e8b-9f2a-1c3d5e7f9a03",
            true,
            Some(Utc::now().timestamp_millis()),
        )
        .await?;
    let as_timed = bearer(&timed);
    let busy = get(
        &lengths_unread,
        LICENSE_PATH,
        &[("authorization", as_timed.as_str())],
    )
    .await?;
    assert_eq!(
        (busy.status, busy.header("retry-after")),
        (StatusCode::SERVICE_UNAVAILABLE, "5")
    );

    // A license that cannot be read now is the one read last; seats that
    // cannot be counted are not enforced.
    let unread = installation.route(Some(Arc::new(HeldLicense {
        snapshot: Err(DbError::Database("down".into())),
        cached: Some(licensed()?),
        seats: Err(DbError::Database("down".into())),
    })));
    let answer = get(&unread, LICENSE_PATH, &admin_headers).await?.json()?;
    assert_eq!(answer["status"], json!("valid"));
    assert_eq!(answer["isSeatLimitEnforced"], json!(false));

    // The row cannot be read: Node's answer to an unexplained failure.
    let broken = router(LicenseRoute {
        resolver: installation.resolver.clone(),
        service: AppDatabase::new(
            &EnvSource::new(),
            &Datastores {
                postgres: unreachable_pool()?,
                postgres_waiters: ou_db_pg::PgPoolWaiters::new(),
                postgres_tls: PostgresTlsInfo::default(),
                read_replica: None,
                clickhouse: clickhouse_client(&ClickHouseSettings {
                    url: format!("http://127.0.0.1:{}", closed_port()?),
                    username: "default".into(),
                    password: String::new(),
                    database: "default".into(),
                    cluster: String::new(),
                    sharding_key: None,
                    tls: None,
                })?,
                cache: None,
                blob: ou_blob::BlobStore::from_config(&ou_blob::BlobBackendConfig::Memory)?,
                local_cache: Arc::new(ou_cache::LocalCacheBackend::new(1024)),
            },
        )?
        .service(),
        is_enterprise: false,
        licensing: None,
        settings: settings("7.0.3"),
    });
    let failed = get(&broken, LICENSE_PATH, &admin_headers).await?;
    assert_eq!(failed.status, StatusCode::INTERNAL_SERVER_ERROR);
    let anyone = get(&broken, LICENSE_PATH, &[]).await?;
    assert_eq!(anyone.status, StatusCode::OK);
    let shown = format!("{:?}", installation.license_route(None));
    assert!(shown.starts_with("LicenseRoute { is_enterprise: false, licensing: None"));
    Ok(())
}
