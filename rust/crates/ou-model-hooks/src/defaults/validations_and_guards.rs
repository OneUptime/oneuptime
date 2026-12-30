//! Monitor/notification/on-call/repository validations and Team/User protection hooks.

use super::*;
use crate::account_addresses::blocked_email_domains;
use crate::common::select_of;
use crate::probe_pending_work::{feature, mark_pending};
use crate::scim_team_locks::identity_provider_owns_teams;
use crate::service_references::table_named;
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::grant_ceiling;
use ou_db_pg::metadata::find_table;
use ou_db_pg::query::written_boolean;
use ou_db_pg::typed_values::email;
use ou_db_pg::{
    relation_id, unwrap_typed_wire_scalar, CarryForward, CreateBy, DbError, DeleteBy, HookContext,
    InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_monitor_text::totp_secret::{read_stored_totp_secret, read_totp_secret};
use ou_security::disposable_email::{self, DISPOSABLE_EMAIL_SIGN_UP_MESSAGE};
use ou_security::email_domain_blocklist::{self, BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

// ============================================================================
// Part C: Validation & Limit Hooks (#14405 Findings 5, 6, 7)
// ============================================================================

#[derive(Debug, Default)]
pub(super) struct MonitorStepLimitHooks;

#[async_trait]
impl ModelHooks for MonitorStepLimitHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        assert_monitor_step_limit(create_by.data.get("monitorSteps"))?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        assert_monitor_step_limit(update_by.data.get("monitorSteps"))?;
        Ok(OnUpdate::new(update_by))
    }
}

/// What a probe found when it ran a monitor test. It runs none that has one.
const TEST_RESULT: &str = "monitorStepProbeResponse";

/// `MonitorTest`: how large a test is and how many a project runs, and its probe told that it
/// waits.
#[derive(Clone)]
pub(super) struct MonitorTestHooks {
    pub(super) cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for MonitorTestHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonitorTestHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl MonitorTestHooks {
    /// Refuses `written`, of a test that is made or changed, where it has more steps than a
    /// monitor may have, or where one of the projects in `runs` would run more tests in the
    /// window than it may. A test that is run again counts as a new one does, and one that is
    /// deleted goes on counting.
    async fn assert_within_limits(
        &self,
        written: &PgRow,
        runs: &BTreeMap<String, u64>,
    ) -> Result<(), DbError> {
        assert_monitor_step_limit(written.get("monitorSteps"))?;
        let Some(cache) = self.cache.as_deref() else {
            return Ok(());
        };
        for (project, runs) in runs {
            let key = format!("monitor-test-runs-{}", project.to_ascii_lowercase());
            let window = Duration::from_secs(60 * MONITOR_TEST_WINDOW_IN_MINUTES);
            let limit = MAX_MONITOR_TESTS_PER_PROJECT_IN_WINDOW;
            match cache.increment_if_below(&key, *runs, limit, window).await {
                Ok(Some(_)) => {}
                Ok(None) => {
                    return Err(DbError::TooManyRequests(format!(
                        "This project has already run {limit} monitor tests in the last {MONITOR_TEST_WINDOW_IN_MINUTES} minutes. Wait a few minutes and try again."
                    )));
                }
                // Without the cache, people go on testing their monitors.
                Err(error) => {
                    tracing::warn!(project_id = %project, %error, "a monitor test could not be counted; it runs all the same");
                }
            }
        }
        Ok(())
    }
}

/// Whether an update by `data` may have a probe run the tests it changes: it puts them into the
/// queue, takes their results away, or gives them to a probe.
fn may_start_runs(data: &PgRow) -> bool {
    data.get("isInQueue").and_then(written_boolean) == Some(true)
        || [TEST_RESULT, "probeId", "probe"]
            .iter()
            .any(|column| data.contains_key(*column))
}

/// Whether `test` has no result once `data` is written to it.
fn is_without_result(test: &PgRow, data: &PgRow) -> bool {
    data.get(TEST_RESULT)
        .or_else(|| test.get(TEST_RESULT))
        .is_none_or(|result| unwrap_typed_wire_scalar(result).is_ok_and(|result| result.is_null()))
}

#[async_trait]
impl ModelHooks for MonitorTestHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        assert_monitor_step_limit(create_by.data.get("monitorSteps"))?;
        crate::monitor_steps::read_written_steps(&mut create_by.data)?;
        let project = project_id_of(&create_by.data, &create_by.props)
            .filter(|_| !create_by.props.is_root)
            .map(|project| (project, 1));
        self.assert_within_limits(&create_by.data, &project.into_iter().collect())
            .await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        assert_monitor_step_limit(update_by.data.get("monitorSteps"))?;
        crate::monitor_steps::read_written_steps(&mut update_by.data)?;
        let mut runs = BTreeMap::new();
        if !update_by.props.is_root && may_start_runs(&update_by.data) {
            let select = select_of(&["_id", "projectId", TEST_RESULT]);
            let tests = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for test in tests {
                if let Some(project) = test
                    .get("projectId")
                    .and_then(relation_id::read)
                    .filter(|_| is_without_result(&test, &update_by.data))
                {
                    *runs.entry(project).or_default() += 1;
                }
            }
        }
        self.assert_within_limits(&update_by.data, &runs).await?;
        Ok(OnUpdate::new(update_by))
    }

    /// The probe asks for the test within seconds, not at its next fallback poll up to a minute
    /// later (`MonitorTestService.onCreateSuccess`).
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let probe = created.get("probeId").and_then(relation_id::read);
        if let (Some(cache), Some(probe)) = (self.cache.as_deref(), probe) {
            mark_pending(cache, &probe, feature::MONITOR_TESTS).await;
        }
        Ok(created)
    }
}

fn is_totp_secret_type(val: Option<&Value>) -> bool {
    val.and_then(Value::as_str) == Some("TOTP")
}

const TYPE_CHANGE_NEEDS_VALUE_MESSAGE: &str = "A secret's type changes only together with a new value, because the value it holds means something else in the other type. Enter the new value along with the type.";
const SETUP_KEY_AS_TEXT_MESSAGE: &str = "This is the setup key the secret holds now. A Text secret is sent as written, so the key itself would be sent where the one-time code went. Enter the new text value, or keep the type One-time code (TOTP).";
const ONE_VALUE_FOR_BOTH_TYPES_MESSAGE: &str = "This update gives one value to one-time code (TOTP) secrets and other secrets together. Update the one-time code secrets on their own.";

/// Holds a written type to the two a secret has (`readSecretType`).
fn check_secret_type(written: Option<&Value>) -> Result<(), DbError> {
    let is_known = |written: &Value| matches!(written.as_str(), Some("Text" | "TOTP"));
    if written.is_none_or(is_known) {
        return Ok(());
    }
    Err(DbError::BadData(
        "Secret type must be one of: Text, TOTP.".to_string(),
    ))
}

/// Writes the setup key or link that `data` gives a one-time code secret in the form it is stored
/// in, or refuses it with what is wrong with it (`readTotpSecretValue`).
fn settle_setup_key(data: &mut PgRow) -> Result<(), DbError> {
    let typed = extract_str(data.get("secretValue")).unwrap_or_default();
    let read = read_totp_secret(&typed).map_err(DbError::BadData)?;
    data.insert("secretValue".to_string(), Value::String(read.stored()));
    Ok(())
}

/// Refuses to make Text of one-time code secrets that hold `value` as their setup key: a Text
/// secret is sent as it is (`readTypeChange`).
async fn refuse_setup_key_as_text(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    value: &str,
) -> Result<(), DbError> {
    let Ok(as_setup_key) = read_totp_secret(value) else {
        return Ok(());
    };
    let select = select_of(&["_id", "secretType", "secretValue"]);
    let secrets = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let holds_it = |secret: &PgRow| {
        is_totp_secret_type(secret.get("secretType"))
            && extract_str(secret.get("secretValue"))
                .and_then(|held| read_stored_totp_secret(&held))
                .is_some_and(|held| held.secret == as_setup_key.secret)
    };
    if secrets.iter().any(holds_it) {
        return Err(DbError::BadData(SETUP_KEY_AS_TEXT_MESSAGE.to_string()));
    }
    Ok(())
}

/// `MonitorSecret`: its type, and the value of a one-time code (`MonitorSecretService`).
#[derive(Debug, Default)]
pub(super) struct MonitorSecretTotpHooks;

#[async_trait]
impl ModelHooks for MonitorSecretTotpHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let secret_type = create_by.data.get("secretType");
        check_secret_type(secret_type.filter(|written| !written.is_null()))?;
        if is_totp_secret_type(secret_type) {
            settle_setup_key(&mut create_by.data)?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let written_type = update_by.data.get("secretType");
        let value = update_by.data.get("secretValue");
        if written_type.is_some() {
            check_secret_type(written_type)?;
            if value.is_none() {
                return Err(DbError::BadData(
                    TYPE_CHANGE_NEEDS_VALUE_MESSAGE.to_string(),
                ));
            }
            if is_totp_secret_type(written_type) {
                settle_setup_key(&mut update_by.data)?;
                return Ok(OnUpdate::new(update_by));
            }
            let text = extract_str(value).filter(|text| !text.trim().is_empty());
            let text =
                text.ok_or_else(|| DbError::BadData(TYPE_CHANGE_NEEDS_VALUE_MESSAGE.to_string()))?;
            refuse_setup_key_as_text(ctx, &mut update_by, &text).await?;
        } else if value.is_some() {
            let select = select_of(&["_id", "secretType"]);
            let secrets = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let is_totp = |secret: &PgRow| is_totp_secret_type(secret.get("secretType"));
            if secrets.iter().any(is_totp) {
                if !secrets.iter().all(is_totp) {
                    return Err(DbError::BadData(
                        ONE_VALUE_FOR_BOTH_TYPES_MESSAGE.to_string(),
                    ));
                }
                settle_setup_key(&mut update_by.data)?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// The one event whose setting says which priority to be told from
/// (`NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION`).
const SECURITY_CASE_OPENED: &str =
    "Send notification when a security case opens or rises to my chosen priority";

/// The two names a write gives the priority a setting tells from.
const MINIMUM_PRIORITY_KEYS: [&str; 2] = [
    "minimumSecurityCasePriorityId",
    "minimumSecurityCasePriority",
];
const MINIMUM_PRIORITY_TITLE: &str = "Minimum Security Case Priority";

fn check_event_has_a_priority(event_type: Option<&Value>) -> Result<(), DbError> {
    if extract_str(event_type).as_deref() == Some(SECURITY_CASE_OPENED) {
        return Ok(());
    }
    Err(DbError::BadData(
        "Only the New Security Case setting has a priority to choose.".to_string(),
    ))
}

/// Holds the priority a setting tells from to those of each of `project_ids`, archived ones
/// among them.
async fn check_is_a_priority_of(
    ctx: HookContext<'_>,
    priority_id: &str,
    project_ids: &[String],
) -> Result<(), DbError> {
    if project_ids.is_empty() {
        return Ok(());
    }
    let query = Map::from_iter([("_id".to_string(), Value::String(priority_id.to_string()))]);
    let select = Map::from_iter([("projectId".to_string(), Value::Bool(true))]);
    let found = ctx
        .service
        .find_by(
            table_named("SecurityCasePriority")?,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    let its_project = found
        .rows
        .first()
        .and_then(|priority| priority.get("projectId"))
        .and_then(relation_id::read);
    let is_of = |project: &String| {
        let its_project = its_project.as_deref();
        its_project.is_some_and(|its_project| its_project.eq_ignore_ascii_case(project))
    };
    if project_ids.iter().all(is_of) {
        return Ok(());
    }
    Err(DbError::BadData(
        "Choose one of this project's security case priorities.".to_string(),
    ))
}

#[derive(Debug, Default)]
pub(super) struct UserNotificationSettingHooks;

#[async_trait]
impl ModelHooks for UserNotificationSettingHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = project_id_of(&create_by.data, &create_by.props);
        let user_id = create_by
            .data
            .get("userId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.user_id.clone());
        let event_type = extract_str(create_by.data.get("eventType"));
        if let (Some(pid), Some(uid), Some(evt)) = (
            project_id.as_deref(),
            user_id.as_deref(),
            event_type.as_deref(),
        ) {
            if !evt.trim().is_empty() {
                let mut q = Map::new();
                q.insert("projectId".to_string(), Value::String(pid.to_string()));
                q.insert("userId".to_string(), Value::String(uid.to_string()));
                q.insert("eventType".to_string(), Value::String(evt.to_string()));
                let mut sel = Map::new();
                sel.insert("_id".to_string(), Value::Bool(true));
                let mut root = InteractionProps::root();
                root.ignore_hooks = true;
                let existing = ctx
                    .service
                    .find_by(ctx.table, q, Some(&sel), None, 0, 1, &root, false)
                    .await?;
                if !existing.rows.is_empty() {
                    return Err(DbError::BadData(format!(
                        "Notification setting for {evt} already exists for this user."
                    )));
                }
            }
        }
        let priority_id = relation_id::read_into_id_column(
            &mut create_by.data,
            &MINIMUM_PRIORITY_KEYS,
            MINIMUM_PRIORITY_TITLE,
        )?;
        if let Some(priority_id) = priority_id {
            check_event_has_a_priority(create_by.data.get("eventType"))?;
            let project_ids: Vec<String> = project_id.into_iter().collect();
            check_is_a_priority_of(ctx, &priority_id, &project_ids).await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let priority_id = relation_id::read_into_id_column(
            &mut update_by.data,
            &MINIMUM_PRIORITY_KEYS,
            MINIMUM_PRIORITY_TITLE,
        )?;
        // A setting stays with the event it was made for, so the priority is judged by the
        // settings it lands on.
        if let Some(priority_id) = priority_id {
            let select = Map::from_iter(
                ["eventType", "projectId"].map(|column| (column.to_string(), Value::Bool(true))),
            );
            let settings = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let project_ids: Vec<String> = settings
                .iter()
                .filter_map(|setting| setting.get("projectId").and_then(relation_id::read))
                .collect();
            check_is_a_priority_of(ctx, &priority_id, &project_ids).await?;
            for setting in &settings {
                check_event_has_a_priority(setting.get("eventType"))?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[derive(Debug, Default)]
pub(super) struct CodeRepositoryHooks;

fn normalize_code_repository(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(org) = extract_str(data.get("organizationName")) {
        let trimmed = org.trim().to_string();
        if trimmed.is_empty() {
            return Err(DbError::BadData(
                "Organization name cannot be blank.".to_string(),
            ));
        }
        data.insert("organizationName".to_string(), Value::String(trimmed));
    }
    if let Some(repo) = extract_str(data.get("repositoryName")) {
        let trimmed = repo.trim().to_string();
        if trimmed.is_empty() {
            return Err(DbError::BadData(
                "Repository name cannot be blank.".to_string(),
            ));
        }
        data.insert("repositoryName".to_string(), Value::String(trimmed));
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for CodeRepositoryHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        normalize_code_repository(&mut create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        normalize_code_repository(&mut update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }
}

// ============================================================================
// Part D: Built-in Team Protection (#14487) & User Email Change Hold (#14490)
// ============================================================================

/// Refusal when deleting a built-in project team (`BuiltInTeam.BUILT_IN_TEAM_DELETE_MESSAGE`).
pub(super) const BUILT_IN_TEAM_DELETE_MESSAGE: &str =
    "This team comes with every project and can't be deleted.";

/// Refusal when adding owners to a built-in project team (`BuiltInTeam.BUILT_IN_TEAM_OWNERS_MESSAGE`).
pub(super) const BUILT_IN_TEAM_OWNERS_MESSAGE: &str =
    "This team comes with every project and can't have owners.";

/// Refusal when mutating teams while SCIM Push Groups manages the project.
pub(super) const SCIM_PUSH_GROUPS_CREATE_TEAM_MESSAGE: &str =
    "Cannot create teams while SCIM Push Groups is enabled for this project. Disable Push Groups to manage teams from OneUptime.";

/// Refusal when deleting teams while SCIM Push Groups manages the project.
pub(super) const SCIM_PUSH_GROUPS_DELETE_TEAM_MESSAGE: &str =
    "Cannot delete teams while SCIM Push Groups is enabled for this project. Disable Push Groups to manage teams from OneUptime.";

/// Refusal when a non-root caller attempts to set `User.newUnverifiedTemporaryEmail` directly.
pub(super) const PENDING_EMAIL_NOT_WRITABLE_MESSAGE: &str = "A new email address waits until it is confirmed, so it cannot be set directly. Change your email address to send a new address a link.";

/// Refusal when a non-root, non-master-admin caller tries to change another user's email address.
pub(super) const OWN_EMAIL_ONLY_MESSAGE: &str = "You can only change your own email address.";

#[derive(Debug, Default)]
pub(super) struct TeamBuiltInProtectionHooks {
    pub(super) enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
}

#[async_trait]
impl ModelHooks for TeamBuiltInProtectionHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = project_id_of(&create_by.data, &create_by.props)
            .ok_or_else(|| DbError::BadData("Project ID cannot be null".to_string()))?;
        create_by
            .data
            .insert("projectId".to_string(), Value::String(project_id.clone()));
        if !create_by.props.is_root
            && identity_provider_owns_teams(
                ctx.service,
                self.enterprise_features.as_deref(),
                &project_id,
            )
            .await?
        {
            return Err(DbError::BadData(
                SCIM_PUSH_GROUPS_CREATE_TEAM_MESSAGE.to_string(),
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("name".to_string(), Value::Bool(true));
        select.insert("isTeamEditable".to_string(), Value::Bool(true));
        let teams = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        for team in &teams {
            if team.get("isTeamEditable").and_then(Value::as_bool) == Some(false) {
                let name = team
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("This");
                return Err(DbError::BadData(format!(
                    "{name} team cannot be updated because its a critical team for this project."
                )));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("name".to_string(), Value::Bool(true));
        select.insert("isTeamDeleteable".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        let teams = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        if !delete_by.props.is_root {
            let mut checked = HashSet::new();
            for team in &teams {
                if let Some(pid) = team.get("projectId").and_then(relation_id::read) {
                    if checked.insert(pid.to_ascii_lowercase())
                        && identity_provider_owns_teams(
                            ctx.service,
                            self.enterprise_features.as_deref(),
                            &pid,
                        )
                        .await?
                    {
                        return Err(DbError::BadData(
                            SCIM_PUSH_GROUPS_DELETE_TEAM_MESSAGE.to_string(),
                        ));
                    }
                }
            }
        }

        let mut deletable_ids = Vec::new();
        let mut teams_by_project: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for team in &teams {
            if team.get("isTeamDeleteable").and_then(Value::as_bool) == Some(false) {
                return Err(DbError::BadData(BUILT_IN_TEAM_DELETE_MESSAGE.to_string()));
            }
            if let Some(tid) = team.get("_id").and_then(relation_id::read) {
                if !delete_by.props.is_root && !delete_by.props.is_master_admin {
                    let pid = team
                        .get("projectId")
                        .and_then(relation_id::read)
                        .ok_or_else(|| {
                            DbError::NotAuthorized(
                                grant_ceiling::TEAM_PERMISSIONS_OUTSIDE_PROJECT_MESSAGE.to_string(),
                            )
                        })?;
                    teams_by_project.entry(pid).or_default().push(tid.clone());
                }
                deletable_ids.push(tid);
            }
        }
        if !delete_by.props.is_root && !delete_by.props.is_master_admin {
            for (project_id, team_ids) in &teams_by_project {
                grant_ceiling::assert_can_delete_teams_with_blocks(
                    ctx.service,
                    team_ids,
                    project_id,
                    &delete_by.props,
                )
                .await?;
            }
        }
        if !deletable_ids.is_empty() {
            if let Some(tm_table) = find_table("TeamMember") {
                for tid in &deletable_ids {
                    let mut dq = Map::new();
                    dq.insert("teamId".to_string(), Value::String(tid.clone()));
                    let _ = ctx
                        .service
                        .delete_by(tm_table, DeleteBy::new(dq, InteractionProps::root()))
                        .await?;
                }
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

#[derive(Debug, Default)]
pub(super) struct TeamOwnerBuiltInGuardHooks;

#[async_trait]
impl ModelHooks for TeamOwnerBuiltInGuardHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let team_id = create_by
            .data
            .get("ownedTeamId")
            .and_then(relation_id::read)
            .or_else(|| create_by.data.get("teamId").and_then(relation_id::read))
            .or_else(|| create_by.data.get("team").and_then(relation_id::read));
        if let (Some(team_table), Some(tid)) = (find_table("Team"), team_id) {
            let mut tq = Map::new();
            tq.insert("_id".to_string(), Value::String(tid));
            let mut tsel = Map::new();
            tsel.insert("isTeamEditable".to_string(), Value::Bool(true));
            let mut root = InteractionProps::root();
            root.ignore_hooks = true;
            if let Some(team) = ctx
                .service
                .find_by(team_table, tq, Some(&tsel), None, 0, 1, &root, false)
                .await?
                .rows
                .into_iter()
                .next()
            {
                if team.get("isTeamEditable").and_then(Value::as_bool) == Some(false) {
                    return Err(DbError::BadData(BUILT_IN_TEAM_OWNERS_MESSAGE.to_string()));
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }
}

/// The address an account moves to once the link sent there is opened.
pub(crate) const PENDING_EMAIL: &str = "newUnverifiedTemporaryEmail";

/// When that link stops working, for User Profile to say so.
pub(crate) const PENDING_EMAIL_EXPIRES: &str = "newUnverifiedTemporaryEmailExpires";

struct PendingEmailChangeCarry {
    user_id: String,
    new_email: String,
    link_expires: String,
}

fn read_email_field(val: &Value) -> Option<String> {
    let raw = match val {
        Value::String(s) => Some(s.as_str()),
        Value::Object(map) => map.get("value").and_then(Value::as_str),
        _ => None,
    }?;
    let trimmed = raw.trim().to_ascii_lowercase();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Where [`UserEmailChangeHooks`] reads the email domains a master admin
/// blocked: `GlobalConfig.blockedEmailDomains` on a server, a list of its own
/// in tests.
#[derive(Debug, Default)]
pub(super) enum BlockedEmailDomains {
    /// `GlobalConfig.blockedEmailDomains`, read when an address changes.
    #[default]
    GlobalConfig,
    /// A list as a master admin types it.
    #[cfg(test)]
    Listed(Option<String>),
}

impl BlockedEmailDomains {
    /// The list as typed (`GlobalConfig.blockedEmailDomains`), `None` when
    /// none is.
    async fn read(&self, ctx: HookContext<'_>) -> Result<Option<String>, DbError> {
        match self {
            Self::GlobalConfig => blocked_email_domains(ctx.service).await,
            #[cfg(test)]
            Self::Listed(list) => Ok(list.clone()),
        }
    }
}

/// Changes of address one account may ask for, and one address may be asked for, in an hour
/// (Node's `EMAIL_CHANGES_PER_HOUR`).
const EMAIL_CHANGES_PER_HOUR: u64 = 5;

/// Node's `EMAIL_CHANGE_TOO_MANY_MESSAGE`.
const EMAIL_CHANGE_TOO_MANY_MESSAGE: &str =
    "You have asked to change your email address too many times in the last hour. Please try again later.";

/// Node's `EMAIL_CHANGE_UNAVAILABLE_MESSAGE`.
const EMAIL_CHANGE_UNAVAILABLE_MESSAGE: &str =
    "Unable to change your email address right now. Please try again shortly.";

/// A person's own new address waits until its link is opened, and is asked for a few times an hour
/// (Node's `UserService.holdOwnEmailChangeForConfirmation`).
pub(super) struct UserEmailChangeHooks {
    /// Where the changes asked for are counted, for every server alike.
    pub(super) cache: Option<Arc<dyn HookCache>>,
    pub(super) blocked_email_domains: BlockedEmailDomains,
}

impl std::fmt::Debug for UserEmailChangeHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserEmailChangeHooks")
            .field("cache", &self.cache.is_some())
            .field("blocked_email_domains", &self.blocked_email_domains)
            .finish()
    }
}

impl UserEmailChangeHooks {
    /// Counts one more change to `new_email`, and refuses it once the account or the address was
    /// asked for too often this hour (`EmailChangeConfirmation.assertMayAsk`), before anything of
    /// the address is read: a refusal is the same whoever has it. The account is counted first,
    /// and the address only while the account may still ask, so a refused account keeps nobody
    /// from moving to it. Without the cache nothing bounds the asking, so it is refused.
    async fn count_change(&self, user_id: &str, new_email: &str) -> Result<(), DbError> {
        let unavailable =
            || DbError::ServiceUnavailable(EMAIL_CHANGE_UNAVAILABLE_MESSAGE.to_string());
        let cache = self.cache.as_deref().ok_or_else(unavailable)?;
        // Its hash, so the cache keeps no address.
        let address = hex::encode(Sha256::digest(new_email.as_bytes()));
        for key in [
            format!("email-change-account-{}", user_id.to_ascii_lowercase()),
            format!("email-change-address-{address}"),
        ] {
            let counted = cache
                .increment_if_below(&key, 1, EMAIL_CHANGES_PER_HOUR, Duration::from_secs(60 * 60))
                .await
                .map_err(|err| {
                    tracing::warn!(error = %err, "a change of address could not be counted, so it is refused");
                    unavailable()
                })?;
            if counted.is_none() {
                return Err(DbError::TooManyRequests(
                    EMAIL_CHANGE_TOO_MANY_MESSAGE.to_string(),
                ));
            }
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for UserEmailChangeHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(pending) = update_by.data.get(PENDING_EMAIL) {
            let is_empty = pending.is_null()
                || pending.as_str().is_some_and(|s| s.trim().is_empty())
                || pending
                    .as_object()
                    .and_then(|o| o.get("value"))
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.trim().is_empty());
            if !is_empty && !update_by.props.is_root {
                return Err(DbError::BadData(
                    PENDING_EMAIL_NOT_WRITABLE_MESSAGE.to_string(),
                ));
            }
            // An address that waits no more has no link to stop working.
            if is_empty {
                update_by
                    .server_set_columns
                    .insert(PENDING_EMAIL_EXPIRES.to_string(), Value::Null);
            }
        }
        // OneUptime Cloud keeps no account at a disposable email service
        // (`ou_security::disposable_email`), and no server one at a domain
        // its master admin blocked (`ou_security::email_domain_blocklist`):
        // an account's address is not changed to one, as no account signs up
        // with one. OneUptime's own writes (root) are not asked; a master
        // admin's are.
        if !update_by.props.is_root {
            if let Some(requested) = update_by.data.get("email").and_then(read_email_field) {
                if disposable_email::is_refused_for_account(
                    &requested,
                    ctx.service.rbac().is_billing_enabled,
                ) {
                    return Err(DbError::BadData(
                        DISPOSABLE_EMAIL_SIGN_UP_MESSAGE.to_string(),
                    ));
                }
                let blocked = self.blocked_email_domains.read(ctx).await?;
                if email_domain_blocklist::is_listed(
                    &requested,
                    &email_domain_blocklist::parse(blocked.as_deref()),
                ) {
                    return Err(DbError::BadData(
                        BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE.to_string(),
                    ));
                }
            }
        }
        // Nobody signs in to an account without an address again, nor to one whose address is
        // none: refused, whoever writes it.
        if let Some(sent) = update_by.data.get("email") {
            email(&read_email_field(sent).unwrap_or_default()).map_err(DbError::BadData)?;
        }
        if update_by.props.is_root || update_by.props.is_master_admin {
            return Ok(OnUpdate::new(update_by));
        }
        let Some(requested) = update_by.data.get("email").and_then(read_email_field) else {
            return Ok(OnUpdate::new(update_by));
        };
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("email".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let changing: Vec<(String, String)> = rows
            .into_iter()
            .filter_map(|row| {
                let id = row.get("_id").and_then(Value::as_str)?.to_string();
                let current = row
                    .get("email")
                    .and_then(read_email_field)
                    .unwrap_or_default();
                (!current.eq_ignore_ascii_case(&requested)).then_some((id, current))
            })
            .collect();
        if changing.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        let caller_user_id = update_by.props.user_id.as_deref().unwrap_or("");
        if changing.len() != 1 || !changing[0].0.eq_ignore_ascii_case(caller_user_id) {
            return Err(DbError::BadData(OWN_EMAIL_ONLY_MESSAGE.to_string()));
        }
        let user_id = changing[0].0.clone();
        self.count_change(&user_id, &requested).await?;
        let link_expires = (Utc::now() + ChronoDuration::hours(24)).to_rfc3339();
        update_by.data.remove("email");
        update_by
            .data
            .insert(PENDING_EMAIL.to_string(), Value::String(requested.clone()));
        // The same whether another account has the address or not, as the rest of the answer is.
        update_by.server_set_columns.insert(
            PENDING_EMAIL_EXPIRES.to_string(),
            Value::String(link_expires.clone()),
        );
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(PendingEmailChangeCarry {
                user_id,
                new_email: requested,
                link_expires,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pending) = on_update.carry_forward.take::<PendingEmailChangeCarry>() else {
            return Ok(());
        };
        let mut root_no_hooks = InteractionProps::root();
        root_no_hooks.ignore_hooks = true;
        let mut email_q = Map::new();
        email_q.insert(
            "email".to_string(),
            Value::String(pending.new_email.clone()),
        );
        let mut email_sel = Map::new();
        email_sel.insert("_id".to_string(), Value::Bool(true));
        let found = ctx
            .service
            .find_by(
                ctx.table,
                email_q,
                Some(&email_sel),
                None,
                0,
                1,
                &root_no_hooks,
                false,
            )
            .await?;
        if let Some(holder_id) = found
            .rows
            .first()
            .and_then(|r| r.get("_id"))
            .and_then(relation_id::read)
        {
            if !holder_id.eq_ignore_ascii_case(&pending.user_id) {
                return Ok(());
            }
        }
        if let Some(evt_table) = find_table("EmailVerificationToken") {
            let mut row = Map::new();
            row.insert("userId".to_string(), Value::String(pending.user_id));
            row.insert("email".to_string(), Value::String(pending.new_email));
            row.insert(
                "token".to_string(),
                Value::String(Uuid::new_v4().to_string()),
            );
            row.insert("expires".to_string(), Value::String(pending.link_expires));
            let _ = ctx
                .service
                .create(evt_table, row, &InteractionProps::root(), Vec::new())
                .await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_update_that_has_a_probe_run_a_test_is_told_from_one_that_does_not() {
        let (none, some) = (json!(null), json!({"step": {"isOnline": true}}));
        for (result, data, runs) in [
            (&none, json!({"isInQueue": true}), true),
            (&none, json!({"isInQueue": "true"}), true),
            (&none, json!({"isInQueue": false}), false),
            (&none, json!({"probeId": "p2"}), true),
            (&none, json!({"probe": {"_id": "p2"}}), true),
            (
                &none,
                json!({"testedAt": "2026-12-27T00:00:00.000Z"}),
                false,
            ),
            (&none, json!({"monitorSteps": {"value": {}}}), false),
            (&some, json!({ (TEST_RESULT): null }), true),
            (
                &some,
                json!({ (TEST_RESULT): {"_type": "Name", "value": null} }),
                true,
            ),
            // "JSON" is not a wire scalar envelope: Postgres stores that object, not NULL.
            (
                &some,
                json!({ (TEST_RESULT): {"_type": "JSON", "value": null} }),
                false,
            ),
            (&some, json!({"isInQueue": true, (TEST_RESULT): null}), true),
            // It has its result, so no probe runs it.
            (&some, json!({"isInQueue": true}), false),
            (&some, json!({"probeId": "p2"}), false),
            (
                &none,
                json!({"isInQueue": true, (TEST_RESULT): {"step": {}}}),
                false,
            ),
        ] {
            let row = |value: &Value| value.as_object().cloned().unwrap_or_default();
            let (test, data) = (row(&json!({ (TEST_RESULT): result })), row(&data));
            assert_eq!(
                may_start_runs(&data) && is_without_result(&test, &data),
                runs,
                "{data:?} written to a test with the result {result}"
            );
        }
    }

    /// Nothing but the cache bounds how often an address is emailed.
    #[tokio::test]
    async fn a_change_of_address_that_cannot_be_counted_is_refused() {
        let hooks = UserEmailChangeHooks {
            cache: None,
            blocked_email_domains: BlockedEmailDomains::default(),
        };
        assert_eq!(
            hooks.count_change("somebody", "new@example.com").await,
            Err(DbError::ServiceUnavailable(
                "Unable to change your email address right now. Please try again shortly."
                    .to_string()
            ))
        );
    }
}
