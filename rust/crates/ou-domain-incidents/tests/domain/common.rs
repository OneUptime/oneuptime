//! Fixtures shared by the behaviour tests: ids, times, callers and records.

#![allow(dead_code)]

use chrono::{DateTime, TimeZone, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_db_pg::{InteractionProps, UserPermission, UserTenantAccessPermission, UserType};
use ou_domain_incidents::state::{
    AlertRecord, EpisodeKind, EpisodeRecord, IncidentRecord, PrivacyScope, StateDefinition,
};
use ou_domain_incidents::testing::TwinBundle;
use std::sync::Arc;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;
pub type AnyError = Box<dyn std::error::Error>;

pub const PROJ: &str = "11111111-1111-4111-8111-111111111111";
pub const OTHER_PROJ: &str = "22222222-2222-4222-8222-222222222222";
pub const USER_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
pub const USER_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
pub const USER_C: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
pub const TEAM_1: &str = "7eae0001-0000-4000-8000-000000000001";
pub const TEAM_2: &str = "7eae0002-0000-4000-8000-000000000002";

/// A severity, as every incident and alert in Node's tables has one.
pub const SEV_1: &str = "5e7e0001-0000-4000-8000-000000000001";
pub const ST_CREATED: &str = "c1111111-1111-4111-8111-111111111111";
pub const ST_ACK: &str = "c2222222-2222-4222-8222-222222222222";
pub const ST_RES: &str = "c3333333-3333-4333-8333-333333333333";
pub const ST_CLOSED: &str = "c4444444-4444-4444-8444-444444444444";

/// A UTC instant, or an error when the fields name none.
pub fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> Result<DateTime<Utc>, AnyError> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0)
        .single()
        .ok_or_else(|| format!("no such time {y}-{mo}-{d} {h}:{mi}").into())
}

/// A signed-in user of `project` holding `perms` there.
pub fn user_in(user: &str, project: &str, perms: &[&str]) -> InteractionProps {
    let mut props = InteractionProps::for_user(user, Some(project));
    props.user_tenant_access_permission.insert(
        project.to_string(),
        UserTenantAccessPermission {
            permissions: perms.iter().map(|p| UserPermission::allow(*p)).collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// The same caller with extra rows (allow or block) in `project`.
pub fn with_rows(
    mut props: InteractionProps,
    project: &str,
    rows: Vec<UserPermission>,
) -> InteractionProps {
    props
        .user_tenant_access_permission
        .entry(project.to_string())
        .or_default()
        .permissions
        .extend(rows);
    props
}

/// An internal server call.
pub fn root() -> InteractionProps {
    InteractionProps::root()
}

/// A project API key of `project` holding `perms`.
pub fn api_key_in(project: &str, perms: &[&str]) -> InteractionProps {
    let mut props = InteractionProps::for_api_key(project, USER_C, Some("key"));
    props.user_type = UserType::Api;
    props.user_tenant_access_permission.insert(
        project.to_string(),
        UserTenantAccessPermission {
            permissions: perms.iter().map(|p| UserPermission::allow(*p)).collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

pub fn state(
    id: &str,
    name: &str,
    order: Option<i32>,
    created: bool,
    resolved: bool,
) -> StateDefinition {
    StateDefinition {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        name: name.to_string(),
        order,
        is_created_state: created,
        is_acknowledged_state: false,
        is_resolved_state: resolved,
    }
}

/// Investigating (created, 1) -> Acknowledged (2) -> Resolved (resolved, 3).
pub fn three_states() -> Vec<StateDefinition> {
    vec![
        state(ST_CREATED, "Investigating", Some(1), true, false),
        state(ST_ACK, "Acknowledged", Some(2), false, false),
        state(ST_RES, "Resolved", Some(3), false, true),
    ]
}

pub fn incident(id: &str, created_at: DateTime<Utc>) -> IncidentRecord {
    IncidentRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        title: "Checkout is down".to_string(),
        description: "Customers cannot pay.".to_string(),
        current_incident_state_id: ST_CREATED.to_string(),
        incident_severity_id: Some(SEV_1.to_string()),
        incident_number: 1,
        incident_number_with_prefix: "INC-1".to_string(),
        declared_at: Some(created_at),
        created_at,
        root_cause: None,
        postmortem_note: String::new(),
        postmortem_attachment_ids: Vec::new(),
        monitor_ids: Vec::new(),
        label_ids: Vec::new(),
        service_ids: Vec::new(),
        status_page_ids: Vec::new(),
        status_pages_notified_on_creation: Vec::new(),
        privacy: PrivacyScope::default(),
        is_visible_on_status_page: true,
    }
}

pub fn alert(id: &str, created_at: DateTime<Utc>) -> AlertRecord {
    AlertRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        title: "CPU 91% on web-1".to_string(),
        description: String::new(),
        current_alert_state_id: ST_CREATED.to_string(),
        alert_severity_id: Some(SEV_1.to_string()),
        alert_number: 1,
        alert_number_with_prefix: "ALT-1".to_string(),
        created_at,
        monitor_id: None,
        label_ids: Vec::new(),
        service_ids: Vec::new(),
        affected_resource_id: None,
        series_fingerprint: None,
        privacy: PrivacyScope::default(),
    }
}

pub fn episode(id: &str, kind: EpisodeKind, created_at: DateTime<Utc>) -> EpisodeRecord {
    EpisodeRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        kind,
        title: "Episode".to_string(),
        description: None,
        title_template: None,
        description_template: None,
        current_state_id: ST_CREATED.to_string(),
        grouping_rule_id: None,
        grouping_key: None,
        episode_number: 1,
        episode_number_with_prefix: "IE-1".to_string(),
        postmortem_note: String::new(),
        status_page_ids: Vec::new(),
        is_visible_on_status_page: false,
        created_at,
        last_activity_at: created_at,
        resolved_at: None,
        reopen_timestamps: Vec::new(),
        is_flapping: false,
        privacy: PrivacyScope::default(),
    }
}

/// The domain over the stores of the run, with an auth resolver that knows nobody.
pub fn in_memory() -> TwinBundle {
    ou_domain_incidents::testing::bundle(
        Arc::new(InMemoryAuthResolver::new("test-jwt-secret")),
        "test-encryption-secret",
    )
}
