//! Node's `ProductionReviewSensitiveData.test.ts` at `9d77202ce4e`, the parts that read what
//! production knows: the store a resource is, where the service's telemetry (or a front end's
//! RUM application) already held what a line writes and whether a scrub rule masks it, and the
//! store a migration's table is in. All of it kept apart from the point.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_ai::code_fix::telemetry_scope::{RepositoryServices, ScopedService};
use ou_ai::code_task::readiness::ResolvableRepository;
use ou_ai::production_review::runner::{RepositoryPrivacy, SensitiveDataInput};
use ou_ai::production_review::scope::{
    ProductionReviewScope, RumApplicationFacts, RumApplicationOfRepository, ScopeReads,
};
use ou_ai::production_review::sensitive_report::{
    ProductionReviewLeakJson, ProductionReviewLeakStoreJson, ProductionReviewLeakTableColumnJson,
    ProductionReviewLeakTableJson, SensitiveDataColumn, SensitiveDataLeakKind, SensitiveDataSink,
};
use ou_code_host::hosts::types::CodeHostChangedFile;
use ou_db_pg::DbError;
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::data_security::kinds::{environment, kind, telemetry_store_key};
use crate::data_security::risk::Sensitivity;
use crate::data_security::telemetry_scrub_coverage::{CoveringScrubRule, ScrubCoverage};
use crate::data_security::telemetry_scrub_target::ScrubRuleSignal;
use crate::production_review::sensitive_data::candidate::SensitiveDataCandidate;
use crate::production_review::sensitive_data::names::NamedDataType;

const SERVICE_ID: &str = "8b5b7f2e-2c3d-4c6a-9e1f-5a6b7c8d9e01";
const LOGS_STORE_ID: &str = "5d1c2b3a-0000-4000-8000-0000000000a1";
const BUCKET_STORE_ID: &str = "5d1c2b3a-0000-4000-8000-0000000000b1";

fn id(text: &str) -> Uuid {
    Uuid::parse_str(text).unwrap_or_default()
}

fn at(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

fn bucket_candidate() -> SensitiveDataCandidate {
    SensitiveDataCandidate {
        line: 3,
        line_text: "  acl    = \"public-read\"".to_string(),
        subject: "acl".to_string(),
        where_: Some("aws_s3_bucket.exports".to_string()),
        value: Some("\"public-read\"".to_string()),
        sensitivity: Sensitivity::Confidential,
        is_blocking: true,
        is_store_known: Some(false),
        text: "Sets `acl` to `public-read` on `aws_s3_bucket.exports` in Terraform, which makes the store readable by anyone on the internet.".to_string(),
        fix: "Set `acl` to `private`.".to_string(),
        resource_type: Some("aws_s3_bucket".to_string()),
        resource_names: Some(vec!["acme-card-exports".to_string()]),
        ..SensitiveDataCandidate::new(SensitiveDataLeakKind::Infrastructure, "public-read", "infra/s3.tf")
    }
}

fn email() -> NamedDataType {
    NamedDataType {
        id: "email-address".to_string(),
        name: "Email address".to_string(),
        sensitivity: Sensitivity::Confidential,
        category: None,
    }
}

fn email_candidate() -> SensitiveDataCandidate {
    SensitiveDataCandidate {
        sink: Some(SensitiveDataSink::Log),
        line: 11,
        line_text: "  logger.info(\"signup\", { email });".to_string(),
        subject: "email".to_string(),
        where_: Some("logger.info".to_string()),
        data_types: vec![email()],
        sensitivity: Sensitivity::Confidential,
        text: "Writes an email address to a log: `email`, in `logger.info`.".to_string(),
        fix: "Leave `email` out.".to_string(),
        location: Some("attributes.email".to_string()),
        ..SensitiveDataCandidate::new(
            SensitiveDataLeakKind::Telemetry,
            "sensitive-data-in-telemetry",
            "services/checkout/src/signup.ts",
        )
    }
}

fn store() -> StoreRow {
    StoreRow {
        id: id(BUCKET_STORE_ID),
        name: "acme-card-exports".to_string(),
        kind: kind::AWS_S3_BUCKET.to_string(),
        sensitivity: Some("Restricted".to_string()),
        data_type_ids: vec![
            "credit-card-number".to_string(),
            "email-address".to_string(),
        ],
        ..StoreRow::default()
    }
}

fn point_of(
    candidate: &SensitiveDataCandidate,
    stores: &[StoreRow],
    telemetry: &TelemetryKnowledge,
    is_fail_on: bool,
) -> Option<ProductionReviewLeakJson> {
    to_point(
        candidate,
        stores,
        telemetry,
        None,
        is_fail_on,
        &mut HashMap::new(),
    )
}

fn no_telemetry() -> TelemetryKnowledge {
    TelemetryKnowledge::default()
}

#[test]
fn a_store_of_restricted_data_its_severity_and_the_store_kept_apart() {
    let point = point_of(&bucket_candidate(), &[store()], &no_telemetry(), true);
    let point = point.as_ref();
    assert_eq!(
        point.map(|point| point.sensitivity.as_str()),
        Some("Confidential")
    );
    assert_eq!(point.map(|point| point.severity.as_str()), Some("Critical"));
    assert_eq!(
        point.map(|point| (point.is_blocking, point.fails_check)),
        Some((true, true))
    );
    assert_eq!(
        point
            .and_then(|point| point.production.as_ref())
            .and_then(|production| production.store.clone()),
        Some(ProductionReviewLeakStoreJson {
            data_store_id: BUCKET_STORE_ID.to_string(),
            name: "acme-card-exports".to_string(),
            sensitivity: "Restricted".to_string(),
            data_type_names: vec!["Card number".to_string(), "Email address".to_string()],
            exposure: None,
            is_not_encrypted_at_rest: None,
        })
    );
}

#[test]
fn a_store_marked_public_by_design_gets_no_point_for_being_public_but_one_for_the_rest() {
    let by_design = StoreRow {
        is_public_by_design: true,
        ..store()
    };
    assert_eq!(
        point_of(
            &bucket_candidate(),
            std::slice::from_ref(&by_design),
            &no_telemetry(),
            true
        ),
        None
    );
    let unencrypted = SensitiveDataCandidate {
        check_id: "not-encrypted-at-rest".to_string(),
        is_blocking: false,
        ..bucket_candidate()
    };
    assert!(point_of(&unencrypted, &[by_design], &no_telemetry(), true).is_some());
}

#[test]
fn a_store_that_holds_nothing_sensitive_gets_a_point_that_never_fails_and_none_its_check_does_not_raise(
) {
    let public = StoreRow {
        sensitivity: Some("Public".to_string()),
        ..store()
    };
    let point = point_of(
        &bucket_candidate(),
        std::slice::from_ref(&public),
        &no_telemetry(),
        true,
    );
    assert_eq!(
        point.map(|point| (point.is_blocking, point.fails_check, point.severity)),
        Some((false, false, "Low".to_string()))
    );
    let unencrypted = SensitiveDataCandidate {
        check_id: "not-encrypted-at-rest".to_string(),
        is_blocking: false,
        ..bucket_candidate()
    };
    assert_eq!(
        point_of(&unencrypted, &[public], &no_telemetry(), true),
        None
    );
}

#[test]
fn a_stores_own_sensitivity_override_is_the_one_read() {
    let overridden = StoreRow {
        sensitivity_override: Some("Internal".to_string()),
        ..store()
    };
    let point = point_of(&bucket_candidate(), &[overridden], &no_telemetry(), true);
    assert_eq!(
        point
            .as_ref()
            .and_then(|point| point.production.as_ref())
            .and_then(|production| production.store.as_ref())
            .map(|store| store.sensitivity.as_str()),
        Some("Internal")
    );
    assert_eq!(point.map(|point| point.is_blocking), Some(false));
}

#[test]
fn a_store_of_that_name_in_another_cloud_is_not_it() {
    let azure = StoreRow {
        kind: kind::AZURE_STORAGE_ACCOUNT.to_string(),
        ..store()
    };
    assert_eq!(find_store(&bucket_candidate(), &[azure]), None);
    assert!(find_store(&bucket_candidate(), &[store()]).is_some());
}

#[test]
fn no_store_known_the_rules_own_word_and_with_the_switch_off_nothing_fails() {
    let point = point_of(&bucket_candidate(), &[], &no_telemetry(), true);
    assert_eq!(
        point.map(|point| (point.is_blocking, point.fails_check, point.production)),
        Some((true, true, None))
    );
    assert_eq!(
        point_of(&bucket_candidate(), &[store()], &no_telemetry(), false)
            .map(|point| point.fails_check),
        Some(false)
    );
}

fn checkout_api() -> ScopedService {
    ScopedService {
        id: id(SERVICE_ID),
        name: "checkout-api".to_string(),
        method: "stack-trace",
        evidence: String::new(),
        path_in_repository: None,
    }
}

fn logs_store() -> StoreRow {
    StoreRow {
        id: id(LOGS_STORE_ID),
        kind: kind::TELEMETRY_LOGS.to_string(),
        service_id: Some(id(SERVICE_ID)),
        ..StoreRow::default()
    }
}

fn logs_finding(location: &str, is_scrubbed: bool) -> FindingRow {
    FindingRow {
        data_store_id: Some(id(LOGS_STORE_ID)),
        data_type_id: "email-address".to_string(),
        data_type_name: "Email address".to_string(),
        location: location.to_string(),
        last_seen_at: at("2026-10-21T10:00:00.000Z"),
        is_scrubbed,
        sensitivity: None,
    }
}

fn email_rule(service_id: Option<&str>) -> CoveringScrubRule {
    CoveringScrubRule {
        id: "rule-1".to_string(),
        name: "Mask emails".to_string(),
        signal: ScrubRuleSignal::Log,
        pattern_type: "email".to_string(),
        custom_regex: None,
        fields_to_scrub: "both".to_string(),
        attribute_key: None,
        service_id: service_id.map(str::to_string),
        filters: Vec::new(),
        attribute_keys: Vec::new(),
        proven_places: Vec::new(),
    }
}

fn service_telemetry(
    findings: Vec<FindingRow>,
    rules: Vec<CoveringScrubRule>,
) -> TelemetryKnowledge {
    TelemetryKnowledge {
        services_by_path: HashMap::from([(
            "services/checkout/src/signup.ts".to_string(),
            vec![checkout_api()],
        )]),
        applications_by_path: HashMap::new(),
        stores: vec![logs_store()],
        findings,
        coverage: ScrubCoverage { rules },
    }
}

fn held_of(point: Option<ProductionReviewLeakJson>) -> Option<ProductionReviewLeakProductionJson> {
    point.and_then(|point| point.production)
}

#[test]
fn what_the_services_telemetry_held_its_own_location_first_then_another_of_the_same_data_two_at_most(
) {
    let production = held_of(point_of(
        &email_candidate(),
        &[],
        &service_telemetry(
            vec![
                logs_finding("attributes.user.email", false),
                logs_finding("attributes.email", false),
                logs_finding("body", false),
            ],
            Vec::new(),
        ),
        true,
    ));
    assert_eq!(
        production
            .as_ref()
            .and_then(|production| production.held_before.as_ref())
            .map(|held| held
                .iter()
                .map(|place| (
                    place.location.as_str(),
                    place.service_name.as_str(),
                    place.store_kind.as_str()
                ))
                .collect::<Vec<_>>()),
        Some(vec![
            ("attributes.email", "checkout-api", kind::TELEMETRY_LOGS),
            (
                "attributes.user.email",
                "checkout-api",
                kind::TELEMETRY_LOGS
            ),
        ])
    );
    assert_eq!(
        production.and_then(|production| production.masked_at_ingest_by),
        None
    );
}

#[test]
fn masked_at_ingest_where_it_is_written_still_a_point_that_says_by_what() {
    let named = held_of(point_of(
        &email_candidate(),
        &[],
        &service_telemetry(
            vec![logs_finding("attributes.email", true)],
            vec![email_rule(None)],
        ),
        true,
    ));
    assert_eq!(
        named.and_then(|production| production.masked_at_ingest_by),
        Some("Mask emails".to_string())
    );
    // A finding masked there, with no rule of the service's to name: masked, by no name.
    let unnamed = held_of(point_of(
        &email_candidate(),
        &[],
        &service_telemetry(vec![logs_finding("attributes.email", true)], Vec::new()),
        true,
    ));
    assert_eq!(
        unnamed.and_then(|production| production.masked_at_ingest_by),
        Some(String::new())
    );
}

#[test]
fn a_store_of_another_kind_than_the_line_writes_to_is_not_where_it_held_it() {
    let span = SensitiveDataCandidate {
        sink: Some(SensitiveDataSink::Span),
        ..email_candidate()
    };
    let point = point_of(
        &span,
        &[],
        &service_telemetry(vec![logs_finding("attributes.email", false)], Vec::new()),
        true,
    );
    assert_eq!(point.map(|point| point.production), Some(None));
}

const RUM_APP_ID: &str = "7c8d9e0f-1a2b-4c3d-8e4f-5a6b7c8d9e0f";
const OTHER_APP_ID: &str = "7c8d9e0f-1a2b-4c3d-8e4f-00000000beef";
const REPLAYS_STORE_ID: &str = "5d1c2b3a-0000-4000-8000-0000000000c1";
const OTHER_REPLAYS_STORE_ID: &str = "5d1c2b3a-0000-4000-8000-0000000000c2";
const PAYMENT_PATH: &str = "web/src/checkout/payment.js";
const SESSION_PATH: &str = "web/src/session.js";

fn storefront() -> RumApplicationOfRepository {
    RumApplicationOfRepository {
        id: id(RUM_APP_ID),
        name: "storefront-web".to_string(),
        path_in_repository: None,
    }
}

fn replays_store(store_id: &str, application_id: &str) -> StoreRow {
    StoreRow {
        id: id(store_id),
        kind: kind::TELEMETRY_SESSION_REPLAYS.to_string(),
        store_key: Some(telemetry_store_key(
            application_id,
            kind::TELEMETRY_SESSION_REPLAYS,
        )),
        ..StoreRow::default()
    }
}

fn replay_finding(location: &str) -> FindingRow {
    FindingRow {
        data_store_id: Some(id(REPLAYS_STORE_ID)),
        ..logs_finding(location, false)
    }
}

fn browser_log() -> SensitiveDataCandidate {
    SensitiveDataCandidate {
        path: PAYMENT_PATH.to_string(),
        line_text: "    logger.warn(\"Payment declined\", { \"user.email\": customer.email });"
            .to_string(),
        subject: "user.email".to_string(),
        where_: Some("logger.warn".to_string()),
        location: Some("attributes.user.email".to_string()),
        ..email_candidate()
    }
}

fn session_user() -> SensitiveDataCandidate {
    SensitiveDataCandidate {
        sink: Some(SensitiveDataSink::Session),
        path: SESSION_PATH.to_string(),
        line_text: "  recorder.identify(customer.email, { plan: customer.plan });".to_string(),
        subject: "customer.email".to_string(),
        where_: Some("recorder.identify".to_string()),
        location: Some("sessions.identifiedUserLabel".to_string()),
        ..email_candidate()
    }
}

fn front_end(
    findings: Vec<FindingRow>,
    stores: Option<Vec<StoreRow>>,
    applications: Option<Vec<RumApplicationOfRepository>>,
    services: Vec<ScopedService>,
    rules: Vec<CoveringScrubRule>,
) -> TelemetryKnowledge {
    let applications = applications.unwrap_or_else(|| vec![storefront()]);
    TelemetryKnowledge {
        services_by_path: HashMap::from([
            (PAYMENT_PATH.to_string(), services.clone()),
            (SESSION_PATH.to_string(), services),
        ]),
        applications_by_path: HashMap::from([
            (PAYMENT_PATH.to_string(), applications.clone()),
            (SESSION_PATH.to_string(), applications),
        ]),
        stores: stores.unwrap_or_else(|| vec![replays_store(REPLAYS_STORE_ID, RUM_APP_ID)]),
        findings,
        coverage: ScrubCoverage { rules },
    }
}

fn locations_of(production: Option<ProductionReviewLeakProductionJson>) -> Option<Vec<String>> {
    production
        .and_then(|production| production.held_before)
        .map(|held| held.into_iter().map(|place| place.location).collect())
}

#[test]
fn a_browser_logs_point_the_applications_browser_logs_held_it_named_for_the_application() {
    let production = held_of(point_of(
        &browser_log(),
        &[],
        &front_end(
            vec![replay_finding("logs.attributes.user.email")],
            None,
            None,
            Vec::new(),
            Vec::new(),
        ),
        true,
    ));
    assert_eq!(
        production.and_then(|production| production.held_before),
        Some(vec![ProductionReviewLeakHeldBeforeJson {
            service_id: RUM_APP_ID.to_string(),
            service_name: "storefront-web".to_string(),
            owner_kind: Some("RumApplication".to_string()),
            store_kind: kind::TELEMETRY_SESSION_REPLAYS.to_string(),
            location: "logs.attributes.user.email".to_string(),
            data_type_name: "Email address".to_string(),
            last_seen_at: "2026-10-21T10:00:00.000Z".to_string(),
        }])
    );
}

#[test]
fn a_log_point_is_told_only_of_its_own_kind_of_record_and_a_session_point_of_the_sessions_user() {
    let log = point_of(
        &browser_log(),
        &[],
        &front_end(
            vec![
                replay_finding("sessions.identifiedUserLabel"),
                replay_finding("spans.attributes.user.email"),
            ],
            None,
            None,
            Vec::new(),
            Vec::new(),
        ),
        true,
    );
    assert_eq!(log.map(|point| point.production), Some(None));
    let session = held_of(point_of(
        &session_user(),
        &[],
        &front_end(
            vec![
                replay_finding("logs.attributes.user.email"),
                replay_finding("sessions.identifiedUserLabel"),
            ],
            None,
            None,
            Vec::new(),
            Vec::new(),
        ),
        true,
    ));
    assert_eq!(
        locations_of(session),
        Some(vec!["sessions.identifiedUserLabel".to_string()])
    );
}

#[test]
fn a_traits_point_its_own_trait_first_then_another_place_of_the_sessions_with_the_same_data() {
    let trait_point = SensitiveDataCandidate {
        subject: "email".to_string(),
        location: Some("sessions.identifiedUserTraits.email".to_string()),
        ..session_user()
    };
    let production = held_of(point_of(
        &trait_point,
        &[],
        &front_end(
            vec![
                replay_finding("sessions.identifiedUserLabel"),
                replay_finding("sessions.identifiedUserTraits.email"),
                replay_finding("sessions.attributes.contact"),
            ],
            None,
            None,
            Vec::new(),
            Vec::new(),
        ),
        true,
    ));
    assert_eq!(
        locations_of(production),
        Some(vec![
            "sessions.identifiedUserTraits.email".to_string(),
            "sessions.identifiedUserLabel".to_string(),
        ])
    );
}

#[test]
fn a_browser_spans_point_the_browser_spans_attribute_never_a_browser_logs() {
    let span = SensitiveDataCandidate {
        sink: Some(SensitiveDataSink::Span),
        where_: Some("span.setAttribute".to_string()),
        ..browser_log()
    };
    let production = held_of(point_of(
        &span,
        &[],
        &front_end(
            vec![
                replay_finding("logs.attributes.user.email"),
                replay_finding("spans.attributes.user.email"),
            ],
            None,
            None,
            Vec::new(),
            Vec::new(),
        ),
        true,
    ));
    assert_eq!(
        locations_of(production),
        Some(vec!["spans.attributes.user.email".to_string()])
    );
}

#[test]
fn a_file_that_may_be_either_the_services_logs_and_the_applications_browser_logs_each_named_for_its_own(
) {
    let production = held_of(point_of(
        &browser_log(),
        &[],
        &front_end(
            vec![
                replay_finding("logs.attributes.user.email"),
                logs_finding("attributes.user.email", false),
            ],
            Some(vec![
                logs_store(),
                replays_store(REPLAYS_STORE_ID, RUM_APP_ID),
            ]),
            None,
            vec![checkout_api()],
            Vec::new(),
        ),
        true,
    ));
    assert_eq!(
        production
            .and_then(|production| production.held_before)
            .map(|held| held
                .into_iter()
                .map(|place| (
                    place.service_name,
                    place.store_kind,
                    place.location,
                    place.owner_kind
                ))
                .collect::<Vec<_>>()),
        Some(vec![
            (
                "storefront-web".to_string(),
                kind::TELEMETRY_SESSION_REPLAYS.to_string(),
                "logs.attributes.user.email".to_string(),
                Some("RumApplication".to_string()),
            ),
            (
                "checkout-api".to_string(),
                kind::TELEMETRY_LOGS.to_string(),
                "attributes.user.email".to_string(),
                None,
            ),
        ])
    );
}

#[test]
fn no_front_end_or_another_applications_replays_tell_nothing() {
    let none = point_of(
        &browser_log(),
        &[],
        &front_end(
            vec![replay_finding("logs.attributes.user.email")],
            None,
            Some(Vec::new()),
            Vec::new(),
            Vec::new(),
        ),
        true,
    );
    assert_eq!(none.map(|point| point.production), Some(None));
    let other = point_of(
        &browser_log(),
        &[],
        &front_end(
            vec![FindingRow {
                data_store_id: Some(id(OTHER_REPLAYS_STORE_ID)),
                ..replay_finding("logs.attributes.user.email")
            }],
            Some(vec![replays_store(OTHER_REPLAYS_STORE_ID, OTHER_APP_ID)]),
            None,
            Vec::new(),
            Vec::new(),
        ),
        true,
    );
    assert_eq!(other.map(|point| point.production), Some(None));
}

#[test]
fn a_browser_logs_message_is_told_of_another_place_its_browser_logs_held_the_same_data() {
    let body = SensitiveDataCandidate {
        subject: "customer.email".to_string(),
        location: Some("body".to_string()),
        ..browser_log()
    };
    let production = held_of(point_of(
        &body,
        &[],
        &front_end(
            vec![replay_finding("logs.attributes.user.email")],
            None,
            None,
            Vec::new(),
            Vec::new(),
        ),
        true,
    ));
    assert_eq!(
        locations_of(production).and_then(|locations| locations.first().cloned()),
        Some("logs.attributes.user.email".to_string())
    );
}

#[test]
fn only_a_rule_of_every_service_masks_a_front_ends_records_and_none_a_sessions_user() {
    let every = held_of(point_of(
        &browser_log(),
        &[],
        &front_end(Vec::new(), None, None, Vec::new(), vec![email_rule(None)]),
        true,
    ));
    assert_eq!(
        every.and_then(|production| production.masked_at_ingest_by),
        Some("Mask emails".to_string())
    );
    let own = point_of(
        &browser_log(),
        &[],
        &front_end(
            Vec::new(),
            None,
            None,
            Vec::new(),
            vec![email_rule(Some(SERVICE_ID))],
        ),
        true,
    );
    assert_eq!(own.map(|point| point.production), Some(None));
    let user = point_of(
        &session_user(),
        &[],
        &front_end(Vec::new(), None, None, Vec::new(), vec![email_rule(None)]),
        true,
    );
    assert_eq!(user.map(|point| point.production), Some(None));
}

#[test]
fn a_columns_location_read_for_a_table() {
    for (location, table, named, column) in [
        (
            "public.customers.ssn_last4",
            "customers",
            "public.customers",
            "ssn_last4",
        ),
        ("customers.ssn", "customers", "customers", "ssn"),
        (
            "analytics.public.customers.email",
            "customers",
            "analytics.public.customers",
            "email",
        ),
        (
            "Public.Customers.SSN",
            "customers",
            "Public.Customers",
            "SSN",
        ),
        (
            "customers.address.city",
            "customers",
            "customers",
            "address.city",
        ),
    ] {
        assert_eq!(
            parse_column_location(location, table),
            Some(ParsedColumnLocation {
                table: named.to_string(),
                column: column.to_string(),
            }),
            "{location}"
        );
    }
    for location in [
        "public.customers_audit.ssn",
        "public.orders.customers",
        "customers",
        "a.b.c.customers.ssn",
        "",
    ] {
        assert_eq!(
            parse_column_location(location, "customers"),
            None,
            "{location}"
        );
    }
}

const ORDERS_DB_ID: &str = "5d1c2b3a-0000-4000-8000-0000000000c1";
const STAGING_DB_ID: &str = "5d1c2b3a-0000-4000-8000-0000000000c2";

fn ssn_column() -> SensitiveDataCandidate {
    SensitiveDataCandidate {
        column: Some(SensitiveDataColumn::PersonalData),
        line: 1,
        line_text: "ALTER TABLE customers ADD COLUMN customer_ssn VARCHAR(11);".to_string(),
        subject: "customer_ssn".to_string(),
        where_: Some("customers".to_string()),
        data_types: vec![NamedDataType {
            id: "us-ssn".to_string(),
            name: "US Social Security number".to_string(),
            sensitivity: Sensitivity::Restricted,
            category: None,
        }],
        sensitivity: Sensitivity::Restricted,
        text: "Adds the column `customer_ssn` to `customers`, whose name says it holds a US Social Security number.".to_string(),
        fix: "Store it only if you must, encrypted or tokenized, and say in your record of processing what it is for.".to_string(),
        ..SensitiveDataCandidate::new(
            SensitiveDataLeakKind::Migration,
            "new-personal-data-column",
            "db/migrations/20261124_add_customer_ssn.sql",
        )
    }
}

fn db_store() -> StoreRow {
    StoreRow {
        id: id(ORDERS_DB_ID),
        name: "orders-db".to_string(),
        kind: kind::AWS_RDS_INSTANCE.to_string(),
        sensitivity: Some("Restricted".to_string()),
        data_type_ids: vec!["us-ssn".to_string(), "email-address".to_string()],
        environment: Some(environment::PRODUCTION.to_string()),
        exposure: Some("Private".to_string()),
        ..StoreRow::default()
    }
}

fn staging_store() -> StoreRow {
    StoreRow {
        id: id(STAGING_DB_ID),
        name: "orders-db-staging".to_string(),
        environment: Some(environment::STAGING.to_string()),
        ..db_store()
    }
}

fn column_finding(location: &str) -> FindingRow {
    FindingRow {
        data_store_id: Some(id(ORDERS_DB_ID)),
        data_type_id: "us-ssn".to_string(),
        data_type_name: "US Social Security number".to_string(),
        location: location.to_string(),
        last_seen_at: at("2026-11-22T10:00:00.000Z"),
        is_scrubbed: false,
        sensitivity: Some("Restricted".to_string()),
    }
}

fn knowledge() -> TableKnowledge {
    TableKnowledge {
        stores: vec![db_store()],
        findings: vec![column_finding("public.customers.ssn_last4")],
        assets: Vec::new(),
    }
}

#[test]
fn a_point_is_told_the_store_the_table_is_in_what_it_holds_and_the_column_that_holds_the_same_data()
{
    assert_eq!(
        read_table_known(&ssn_column(), &knowledge()),
        Some((
            ProductionReviewLeakStoreJson {
                data_store_id: ORDERS_DB_ID.to_string(),
                name: "orders-db".to_string(),
                sensitivity: "Restricted".to_string(),
                data_type_names: vec![
                    "US Social Security number".to_string(),
                    "Email address".to_string(),
                ],
                exposure: None,
                is_not_encrypted_at_rest: None,
            },
            ProductionReviewLeakTableJson {
                name: "public.customers".to_string(),
                data_type_names: vec!["US Social Security number".to_string()],
                same_data: vec![ProductionReviewLeakTableColumnJson {
                    location: "public.customers.ssn_last4".to_string(),
                    data_type_name: "US Social Security number".to_string(),
                    last_seen_at: "2026-11-22T10:00:00.000Z".to_string(),
                }],
                other_store_count: 0,
            },
        ))
    );
}

#[test]
fn other_kinds_of_data_the_table_holds_are_named_never_as_the_same_data() {
    let with = |data_type_id: &str, name: &str, location: &str| FindingRow {
        data_type_id: data_type_id.to_string(),
        data_type_name: name.to_string(),
        sensitivity: Some("Confidential".to_string()),
        ..column_finding(location)
    };
    let known = read_table_known(
        &ssn_column(),
        &TableKnowledge {
            findings: vec![
                with("email-address", "Email address", "public.customers.email"),
                with("phone-number", "Phone number", "public.customers.phone"),
            ],
            ..knowledge()
        },
    );
    let table = known.map(|(_, table)| table);
    assert_eq!(table.as_ref().map(|table| table.same_data.len()), Some(0));
    let mut names = table.map(|table| table.data_type_names).unwrap_or_default();
    names.sort();
    assert_eq!(
        names,
        vec!["Email address".to_string(), "Phone number".to_string()]
    );
}

#[test]
fn the_most_sensitive_kinds_first_three_at_most_each_once() {
    let named = |name: &str, sensitivity: &str, location: &str| FindingRow {
        data_type_name: name.to_string(),
        sensitivity: Some(sensitivity.to_string()),
        ..column_finding(location)
    };
    let known = read_table_known(
        &SensitiveDataCandidate {
            data_types: Vec::new(),
            ..ssn_column()
        },
        &TableKnowledge {
            findings: vec![
                named("Email address", "Confidential", "public.customers.email"),
                named(
                    "Email address",
                    "Confidential",
                    "public.customers.backup_email",
                ),
                column_finding("public.customers.ssn"),
                named("City", "Internal", "public.customers.city"),
                named("Phone number", "Confidential", "public.customers.phone"),
            ],
            ..knowledge()
        },
    );
    let names = known
        .map(|(_, table)| table.data_type_names)
        .unwrap_or_default();
    assert_eq!(names.len(), 3);
    assert_eq!(names[0], "US Social Security number");
    assert!(!names.contains(&"City".to_string()));
}

#[test]
fn a_column_inherits_its_stores_exposure_when_it_is_one_a_column_inherits() {
    for (exposure, inherited) in [
        ("Public", Some("Public")),
        ("Other accounts", Some("Other accounts")),
        ("Internet reachable", Some("Internet reachable")),
        ("Private", None),
        ("Unknown", None),
    ] {
        let known = read_table_known(
            &ssn_column(),
            &TableKnowledge {
                stores: vec![StoreRow {
                    exposure: Some(exposure.to_string()),
                    ..db_store()
                }],
                ..knowledge()
            },
        );
        assert_eq!(
            known.and_then(|(store, _)| store.exposure),
            inherited.map(str::to_string),
            "{exposure}"
        );
    }
}

#[test]
fn a_store_not_encrypted_at_rest_says_so() {
    for (is_not_encrypted, said) in [(true, Some(true)), (false, None)] {
        let known = read_table_known(
            &ssn_column(),
            &TableKnowledge {
                stores: vec![StoreRow {
                    is_not_encrypted_at_rest: is_not_encrypted,
                    ..db_store()
                }],
                ..knowledge()
            },
        );
        assert_eq!(
            known.and_then(|(store, _)| store.is_not_encrypted_at_rest),
            said
        );
    }
}

#[test]
fn a_table_only_data_observability_watches_its_store_its_schema() {
    let known = read_table_known(
        &ssn_column(),
        &TableKnowledge {
            findings: Vec::new(),
            assets: vec![TableAsset {
                data_store_id: Some(id(ORDERS_DB_ID)),
                name: "customers".to_string(),
                schema_name: "billing".to_string(),
                is_used_by_repository: false,
            }],
            ..knowledge()
        },
    );
    assert_eq!(
        known.as_ref().map(|(store, _)| store.name.as_str()),
        Some("orders-db")
    );
    assert_eq!(
        known.map(|(_, table)| table),
        Some(ProductionReviewLeakTableJson {
            name: "billing.customers".to_string(),
            data_type_names: Vec::new(),
            same_data: Vec::new(),
            other_store_count: 0,
        })
    );
}

#[test]
fn of_several_stores_the_one_the_repositorys_services_use_then_productions_then_the_one_found_holding_data(
) {
    let used = read_table_known(
        &ssn_column(),
        &TableKnowledge {
            stores: vec![db_store(), staging_store()],
            findings: vec![column_finding("public.customers.ssn_last4")],
            assets: vec![TableAsset {
                data_store_id: Some(id(STAGING_DB_ID)),
                name: "customers".to_string(),
                schema_name: "public".to_string(),
                is_used_by_repository: true,
            }],
        },
    );
    assert_eq!(
        used.as_ref().map(|(store, _)| store.name.as_str()),
        Some("orders-db-staging")
    );
    assert_eq!(
        used.as_ref().map(|(_, table)| table.other_store_count),
        Some(1)
    );
    // Its own findings only: the other store's column is not this table's.
    assert_eq!(used.map(|(_, table)| table.same_data.len()), Some(0));
    let staging_finding = FindingRow {
        data_store_id: Some(id(STAGING_DB_ID)),
        ..column_finding("public.customers.ssn_last4")
    };
    let production = read_table_known(
        &ssn_column(),
        &TableKnowledge {
            stores: vec![staging_store(), db_store()],
            findings: vec![
                staging_finding.clone(),
                column_finding("public.customers.ssn_last4"),
            ],
            assets: Vec::new(),
        },
    );
    assert_eq!(
        production.map(|(store, _)| store.name),
        Some("orders-db".to_string())
    );
    let found = read_table_known(
        &ssn_column(),
        &TableKnowledge {
            stores: vec![
                staging_store(),
                StoreRow {
                    environment: Some(environment::UNKNOWN.to_string()),
                    ..db_store()
                },
            ],
            findings: vec![staging_finding],
            assets: vec![TableAsset {
                data_store_id: Some(id(ORDERS_DB_ID)),
                name: "customers".to_string(),
                schema_name: "public".to_string(),
                is_used_by_repository: false,
            }],
        },
    );
    assert_eq!(
        found.map(|(store, _)| store.name),
        Some("orders-db-staging".to_string())
    );
}

#[test]
fn nothing_known_no_table_named_another_tables_columns_no_store_holding_it_not_a_migration() {
    for candidate in [
        SensitiveDataCandidate {
            where_: None,
            ..ssn_column()
        },
        SensitiveDataCandidate {
            where_: Some("orders".to_string()),
            ..ssn_column()
        },
        SensitiveDataCandidate {
            kind: SensitiveDataLeakKind::Telemetry,
            ..ssn_column()
        },
    ] {
        assert_eq!(read_table_known(&candidate, &knowledge()), None);
    }
    assert_eq!(
        read_table_known(
            &ssn_column(),
            &TableKnowledge {
                stores: Vec::new(),
                ..knowledge()
            }
        ),
        None
    );
}

#[test]
fn on_the_point_production_knows_the_store_and_the_table_but_its_severity_and_failing_are_the_columns_own(
) {
    let tables = TableKnowledge {
        stores: vec![StoreRow {
            sensitivity: Some("Public".to_string()),
            ..db_store()
        }],
        ..knowledge()
    };
    let point = to_point(
        &ssn_column(),
        &[],
        &no_telemetry(),
        Some(&tables),
        true,
        &mut HashMap::new(),
    );
    let without = to_point(
        &ssn_column(),
        &[],
        &no_telemetry(),
        None,
        true,
        &mut HashMap::new(),
    );
    let production = point.as_ref().and_then(|point| point.production.as_ref());
    assert_eq!(
        production
            .and_then(|production| production.store.as_ref())
            .map(|store| store.name.as_str()),
        Some("orders-db")
    );
    assert_eq!(
        production
            .and_then(|production| production.table.as_ref())
            .map(|table| table.name.as_str()),
        Some("public.customers")
    );
    let facts = |point: &Option<ProductionReviewLeakJson>| {
        point.as_ref().map(|point| {
            (
                point.severity.clone(),
                point.is_blocking,
                point.fails_check,
                point.sensitivity.clone(),
                point.key.clone(),
            )
        })
    };
    assert_eq!(facts(&point), facts(&without));
    assert_eq!(without.map(|point| point.production), Some(None));
}

#[test]
fn the_tables_a_reviews_migrations_name_each_once() {
    let renamed = |table: &str| SensitiveDataCandidate {
        where_: Some(table.to_string()),
        ..ssn_column()
    };
    assert_eq!(
        table_names(&[
            renamed("customers"),
            renamed(" Customers "),
            renamed("orders"),
            email_candidate(),
        ]),
        vec!["customers".to_string(), "orders".to_string()]
    );
}

struct StubScopeReads {
    rum_apps: Vec<RumApplicationFacts>,
}

#[async_trait]
impl ScopeReads for StubScopeReads {
    async fn repository_services(
        &self,
        _project_id: Uuid,
        _code_repository_id: Uuid,
    ) -> Result<RepositoryServices, DbError> {
        Ok(RepositoryServices {
            repository: None,
            services: Vec::new(),
            gap: None,
        })
    }

    async fn resolvable_repositories(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<ResolvableRepository>, DbError> {
        Ok(Vec::new())
    }

    async fn rum_applications(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<RumApplicationFacts>, DbError> {
        Ok(self.rum_apps.clone())
    }
}

struct FixedPrivacy(bool);

#[async_trait]
impl RepositoryPrivacy for FixedPrivacy {
    async fn is_private(&self) -> bool {
        self.0
    }
}

#[tokio::test]
async fn live_pg_sensitive_data_section_reads_custom_types_stores_telemetry_rum_and_migrations(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let rum_app_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Review Co', $2)"#,
    )
    .bind(project_id)
    .bind(format!("rev-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'checkout-api', $3)"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(format!("checkout-{}", service_id.simple()))
    .execute(&pool)
    .await?;

    // 1. Custom data type with nameHints
    let custom_dt_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityCustomDataType"
             ("_id", "version", "projectId", "name", "sensitivity", "category", "nameHints", "isEnabled")
           VALUES ($1, 1, $2, 'Loyalty Token', 'Confidential', 'Auth', $3, TRUE)"#,
    )
    .bind(custom_dt_id)
    .bind(project_id)
    .bind(json!(["loyalty_token"]))
    .execute(&pool)
    .await?;

    // 2. DataStore rows: S3 bucket (infrastructure), telemetry logs, RUM session replays, and orders Postgres DB
    let bucket_id = Uuid::new_v4();
    let logs_id = Uuid::new_v4();
    let rum_store_id = Uuid::new_v4();
    let db_id = Uuid::new_v4();
    let rum_key = telemetry_store_key(&rum_app_id.to_string(), kind::TELEMETRY_SESSION_REPLAYS);

    for (sid, name, k, sens, svc, skey, exp, dts) in [
        (
            bucket_id,
            "acme-card-exports",
            kind::AWS_S3_BUCKET,
            "Restricted",
            None,
            "aws:s3:acme-card-exports",
            "Public",
            json!(["credit-card-number", "email-address"]),
        ),
        (
            logs_id,
            "checkout-api logs",
            kind::TELEMETRY_LOGS,
            "Confidential",
            Some(service_id),
            "telemetry:logs:checkout-api",
            "Private",
            json!(["email-address"]),
        ),
        (
            rum_store_id,
            "web-app replays",
            kind::TELEMETRY_SESSION_REPLAYS,
            "Confidential",
            None,
            rum_key.as_str(),
            "Private",
            json!(["email-address"]),
        ),
        (
            db_id,
            "orders-db",
            kind::POSTGRESQL,
            "Restricted",
            None,
            "postgres:orders-db",
            "Public",
            json!(["ssn"]),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStore"
                 ("_id", "version", "projectId", "name", "kind", "sensitivity",
                  "serviceId", "storeKey", "exposure", "dataTypeIds", "isPublicByDesign", "isArchived")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, FALSE, FALSE)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(k)
        .bind(sens)
        .bind(svc)
        .bind(skey)
        .bind(exp)
        .bind(dts)
        .execute(&pool)
        .await?;
    }

    // 3. Findings on telemetry logs, RUM replays, and database column
    for (ds_id, fkey, dt_id, dt_name, loc, loc_kind) in [
        (
            logs_id,
            "fk-logs-email",
            "email-address",
            "Email address",
            "attributes.email",
            "LogAttribute",
        ),
        (
            rum_store_id,
            "fk-rum-email",
            "email-address",
            "Email address",
            "logs.email",
            "SessionReplay",
        ),
        (
            db_id,
            "fk-db-email",
            "email-address",
            "Email address",
            "public.customers.email",
            "Column",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "DataStoreFinding"
                 ("_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "dataTypeName",
                  "location", "locationKind", "sensitivity", "lastSeenAt", "isScrubbed",
                  "isSuppressed", "matchCount", "isConfirmed", "isAiSuggested")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Confidential', $9, FALSE, FALSE, 5, TRUE, FALSE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ds_id)
        .bind(fkey)
        .bind(dt_id)
        .bind(dt_name)
        .bind(loc)
        .bind(loc_kind)
        .bind(now)
        .execute(&pool)
        .await?;
    }

    // 4. Watched DataAsset + DataAssetUsage linking `customers` to orders-db and checkout-api
    let asset_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataAsset"
             ("_id", "version", "projectId", "dataStoreId", "name", "schemaName",
              "assetKey", "dataStoreName", "isDropped")
           VALUES ($1, 1, $2, $3, 'customers', 'public', 'orders.public.customers', 'orders-db', FALSE)"#,
    )
    .bind(asset_id)
    .bind(project_id)
    .bind(db_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataAssetUsage"
             ("_id", "version", "projectId", "dataAssetId", "dataStoreId", "serviceId",
              "serviceName", "accessKind", "usageKey", "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, $3, $4, $5, 'checkout-api', 'Read', 'uk-cust-read', $6, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(asset_id)
    .bind(db_id)
    .bind(service_id)
    .bind(now)
    .execute(&pool)
    .await?;

    let scope = Arc::new(ProductionReviewScope::new(Arc::new(StubScopeReads {
        rum_apps: vec![RumApplicationFacts {
            id: rum_app_id,
            name: "web-app".into(),
            app_identifier: "web-app".into(),
        }],
    })));
    let sec = SensitiveDataSection::new(pool.clone(), scope);
    assert!(format!("{sec:?}").contains("SensitiveDataSection"));

    let scoped = vec![ScopedService {
        id: service_id,
        name: "checkout-api".into(),
        method: "stack-trace",
        evidence: String::new(),
        path_in_repository: None,
    }];
    let files = vec![
        CodeHostChangedFile {
            filename: "web/src/signup.tsx".into(),
            previous_filename: None,
            status: "modified".into(),
            additions: 1,
            deletions: 0,
            patch: Some("@@ -1,1 +1,2 @@\n+logger.info('signup', { email: user.email });".into()),
        },
        CodeHostChangedFile {
            filename: "infra/s3.tf".into(),
            previous_filename: None,
            status: "modified".into(),
            additions: 3,
            deletions: 0,
            patch: Some(
                "@@ -1,1 +1,4 @@\n+resource \"aws_s3_bucket\" \"exports\" {\n+  bucket = \"acme-card-exports\"\n+  acl    = \"public-read\"\n+}".into(),
            ),
        },
        CodeHostChangedFile {
            filename: "migrations/002_add_ssn.sql".into(),
            previous_filename: None,
            status: "added".into(),
            additions: 1,
            deletions: 0,
            patch: Some("@@ -0,0 +1 @@\n+ALTER TABLE public.customers ADD COLUMN ssn TEXT;".into()),
        },
    ];

    let private_privacy = FixedPrivacy(true);
    let out = sec
        .find(SensitiveDataInput {
            project_id,
            code_repository_id: repo_id,
            files: &files,
            services: &scoped,
            is_fail_on: true,
            privacy: &private_privacy,
            now,
        })
        .await?;
    assert!(
        out.points.len() >= 2,
        "expected points across telemetry/infra/migration: {out:?}"
    );
    assert!(
        out.points.iter().any(|l| l
            .production
            .as_ref()
            .and_then(|p| p.store.as_ref())
            .is_some()),
        "expected production store enrichment: {out:?}"
    );
    assert!(
        out.points.iter().any(|l| l
            .production
            .as_ref()
            .and_then(|p| p.held_before.as_ref())
            .is_some()),
        "expected telemetry held_before enrichment: {out:?}"
    );
    assert!(
        out.points.iter().any(|l| l
            .production
            .as_ref()
            .and_then(|p| p.table.as_ref())
            .is_some()),
        "expected migration table enrichment on private repo: {out:?}"
    );

    // Public repo skips table knowledge lookup!
    let public_privacy = FixedPrivacy(false);
    let pub_out = sec
        .find(SensitiveDataInput {
            project_id,
            code_repository_id: repo_id,
            files: &files[2..3],
            services: &scoped,
            is_fail_on: false,
            privacy: &public_privacy,
            now,
        })
        .await?;
    assert!(pub_out.points.iter().all(|l| l
        .production
        .as_ref()
        .and_then(|p| p.table.as_ref())
        .is_none()));
    Ok(())
}

#[test]
fn provider_of_resource_classifies_aws_azure_gcp_and_unknown_types() {
    assert_eq!(provider_of_resource("aws_s3_bucket"), Some(provider::AWS));
    assert_eq!(provider_of_resource("AWS::S3::Bucket"), Some(provider::AWS));
    assert_eq!(
        provider_of_resource("azurerm_storage_account"),
        Some(provider::AZURE)
    );
    assert_eq!(
        provider_of_resource("Microsoft.Storage/storageAccounts"),
        Some(provider::AZURE)
    );
    assert_eq!(
        provider_of_resource("azure_sql_server"),
        Some(provider::AZURE)
    );
    assert_eq!(
        provider_of_resource("google_storage_bucket"),
        Some(provider::GCP)
    );
    assert_eq!(provider_of_resource("gcp_sql_db"), Some(provider::GCP));
    assert_eq!(provider_of_resource("digitalocean_spaces"), None);
}
