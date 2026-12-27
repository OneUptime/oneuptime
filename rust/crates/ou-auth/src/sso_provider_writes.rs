//! What a write to an SSO or OIDC provider does beside the anti-lockout guards of
//! [`crate::sso_hooks`] (Node's `SsoSignInsEnded`, `SsoProviderTeamGrant` and the dashboard's,
//! form's and status page's provider services):
//!
//! - Turning a provider off writes when, in the same write (`signInsEndedAt`): the sign-ins it
//!   gave before then stop counting, and turning it on again does not bring them back - people
//!   sign in with it again. A project's and the server's providers' sign-ins are tokens the app
//!   issued, so their time is the app's clock; a status page's, a dashboard's and a form's
//!   sessions are compared in the database, so theirs is the database's.
//! - A dashboard's or a form's provider created without its usual settings gets them, as a
//!   project's does.
//! - The teams on a project's SAML or OIDC provider are teams the person saving it could add
//!   someone to: people who sign in with it join them.
//! - Every server hears at once of a provider turned off, turned on or deleted, and of a change
//!   to whom the server's own providers sign in.

use crate::sso_hooks::{fill_oidc_provider_defaults, fill_saml_provider_defaults};
use async_trait::async_trait;
use ou_db_pg::grant_ceiling::{
    assert_can_save_provider_teams, is_only_switching_off, SsoProviderKind,
};
use ou_db_pg::{
    relation_id, AccessChange, AccessChangeAnnouncer, AccessChangeRelay, CarryForward, CreateBy,
    DbError, DeleteBy, HookContext, HookRegistryError, ModelHooks, OnCreate, OnDelete, OnUpdate,
    PgHookRegistry, PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// Whose clock a provider's `signInsEndedAt` is written by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInsClock {
    /// The app's: the provider's sign-ins are tokens the app issued (their `iat`).
    App,
    /// The database's: the provider's sessions are rows the database stamped (`createdAt`).
    Database,
}

/// The providers whose sign-ins end when they are turned off, and whose clock says when.
pub const SIGN_INS_ENDED_TABLES: &[(&str, SignInsClock)] = &[
    ("DashboardOIDC", SignInsClock::Database),
    ("DashboardSSO", SignInsClock::Database),
    ("FormOIDC", SignInsClock::Database),
    ("FormSSO", SignInsClock::Database),
    ("GlobalOIDC", SignInsClock::App),
    ("GlobalSSO", SignInsClock::App),
    ("ProjectOIDC", SignInsClock::App),
    ("ProjectSSO", SignInsClock::App),
    ("StatusPageOIDC", SignInsClock::Database),
    ("StatusPageSSO", SignInsClock::Database),
];

/// Node's `SsoSignInsEnded.stampWhenTurnedOff` and `stampWhenTurnedOffByDatabase`: the last
/// step before a write that turns a provider off, which writes when in the same write. One that
/// was off already gets the time too: a provider that is off gives no sign-ins, so a later time
/// ends none an earlier one did not.
#[derive(Debug, Clone, Copy)]
pub struct SignInsEndedHooks {
    clock: SignInsClock,
}

impl SignInsEndedHooks {
    /// The hooks of a provider whose sign-ins are placed by `clock`.
    pub const fn new(clock: SignInsClock) -> Self {
        Self { clock }
    }
}

/// Whether a write turns a provider off: it writes `isEnabled` false (Node's
/// `getWrittenIsEnabled`).
fn turns_off(data: &Map<String, Value>) -> bool {
    data.get("isEnabled") == Some(&Value::Bool(false))
}

#[async_trait]
impl ModelHooks for SignInsEndedHooks {
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if !turns_off(&update_by.data) {
            return Ok(());
        }
        let ended_at = match (self.clock, ctx.service.primary_pool()) {
            (SignInsClock::Database, Some(pool)) => {
                sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>("SELECT now()")
                    .fetch_one(pool)
                    .await
                    .map_err(|err| DbError::Database(err.to_string()))?
            }
            _ => chrono::Utc::now(),
        };
        update_by.data.insert(
            "signInsEndedAt".to_string(),
            Value::String(ended_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        );
        Ok(())
    }
}

/// A dashboard's or a form's SAML or OIDC provider: created without a discovery address,
/// scopes, claims, signature or digest methods or a description, it gets the usual ones, as a
/// project's provider does (Node's `fillSamlProviderDefaults`, `fillOidcProviderDefaults`). What
/// the caller sent is kept.
#[derive(Debug, Clone, Copy)]
pub struct ResourceProviderDefaultsHooks {
    is_oidc: bool,
}

#[async_trait]
impl ModelHooks for ResourceProviderDefaultsHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if self.is_oidc {
            fill_oidc_provider_defaults(&mut create_by.data);
        } else {
            fill_saml_provider_defaults(&mut create_by.data);
        }
        Ok(OnCreate::new(create_by))
    }
}

/// The columns of a provider that are relations, compared by the ids they name.
const PROVIDER_RELATIONS: &[&str] = &["teams", "project", "createdByUser", "deletedByUser"];

/// The teams of a project's SAML or OIDC provider are teams the person saving it could add
/// someone to (Node's `SsoProviderTeamGrant.assertCanCreate` and `checkUpdate`).
#[derive(Debug, Clone, Copy)]
pub struct ProviderTeamGrantHooks {
    kind: SsoProviderKind,
}

impl ProviderTeamGrantHooks {
    /// The hooks of a provider of `kind`.
    pub const fn new(kind: SsoProviderKind) -> Self {
        Self { kind }
    }
}

/// Node's `SsoProviderTeamGrant.assertCanCreate`: the row goes to the request's project
/// whatever the payload says, so that is the project whose teams count; without one, the
/// payload's own.
pub async fn assert_provider_create_may_hand_on_teams(
    ctx: &HookContext<'_>,
    kind: SsoProviderKind,
    create_by: &CreateBy,
) -> Result<(), DbError> {
    let project = create_by.props.normalized_tenant_id().or_else(|| {
        create_by
            .data
            .get("projectId")
            .or_else(|| create_by.data.get("project"))
            .and_then(relation_id::read)
    });
    let teams = create_by.data.get("teams").cloned().unwrap_or(Value::Null);
    assert_can_save_provider_teams(
        ctx.service,
        kind,
        project.as_deref(),
        &teams,
        &create_by.props,
    )
    .await
}

/// Node's `SsoProviderTeamGrant.checkUpdate`: the rows the update writes, held to them and read
/// with their teams and every column it writes; each row's teams after the save are weighed,
/// once per project and set of teams, unless the update only switches a SAML or OIDC provider
/// off - which anyone who may edit the provider may do, so a provider can be stopped at once.
/// OneUptime and a master admin are weighed only when the update writes teams.
pub async fn hold_provider_update_to_teams_it_may_hand_on(
    ctx: &HookContext<'_>,
    kind: SsoProviderKind,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let is_oneuptime = update_by.props.is_root || update_by.props.is_master_admin;
    let written_teams = update_by.data.get("teams").cloned();
    if is_oneuptime && written_teams.is_none() {
        return Ok(());
    }
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("projectId".to_string(), Value::Bool(true));
    select.insert("teams".to_string(), json!({ "_id": true }));
    for column in update_by.data.keys() {
        if select.contains_key(column) || ou_db_pg::find_column(ctx.table, column).is_none() {
            continue;
        }
        let shape = if PROVIDER_RELATIONS.contains(&column.as_str()) {
            json!({ "_id": true })
        } else {
            Value::Bool(true)
        };
        select.insert(column.clone(), shape);
    }
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let mut weighed: Vec<String> = Vec::new();
    for row in &rows {
        if !is_oneuptime
            && kind != SsoProviderKind::Scim
            && is_only_switching_off(row, &update_by.data, PROVIDER_RELATIONS)
        {
            continue;
        }
        let teams = written_teams
            .clone()
            .unwrap_or_else(|| row.get("teams").cloned().unwrap_or(Value::Null));
        let project = row.get("projectId").and_then(relation_id::read);
        let mut key = vec![project.clone().unwrap_or_default().to_ascii_lowercase()];
        key.extend(ou_db_pg::grant_ceiling::provider_team_ids(&teams)?);
        let key = key.join("|");
        if weighed.contains(&key) {
            continue;
        }
        weighed.push(key);
        assert_can_save_provider_teams(
            ctx.service,
            kind,
            project.as_deref(),
            &teams,
            &update_by.props,
        )
        .await?;
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for ProviderTeamGrantHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        assert_provider_create_may_hand_on_teams(&ctx, self.kind, &create_by).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        hold_provider_update_to_teams_it_may_hand_on(&ctx, self.kind, &mut update_by).await?;
        Ok(OnUpdate::new(update_by))
    }
}

/// Registers the hooks of this module beside each provider table's own.
pub fn register_sso_provider_write_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    for (table, clock) in SIGN_INS_ENDED_TABLES {
        registry.register_additional(table, Arc::new(SignInsEndedHooks::new(*clock)))?;
    }
    for (table, is_oidc) in [
        ("DashboardOIDC", true),
        ("DashboardSSO", false),
        ("FormOIDC", true),
        ("FormSSO", false),
    ] {
        registry.register_additional(table, Arc::new(ResourceProviderDefaultsHooks { is_oidc }))?;
    }
    registry.register_additional(
        "ProjectSSO",
        Arc::new(ProviderTeamGrantHooks::new(SsoProviderKind::Saml)),
    )?;
    registry.register_additional(
        "ProjectOIDC",
        Arc::new(ProviderTeamGrantHooks::new(SsoProviderKind::Oidc)),
    )?;
    Ok(())
}

/// Which sign-in rules a write changes, for who hears of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignInRulesOf {
    /// A project's own provider: its project's.
    Project,
    /// One of the server's providers, or the projects attached to one: every project's.
    Server,
}

/// Every server hears at once of a provider turned off, on or deleted, and of a change to whom
/// the server's own providers sign in (Node's `ProjectSsoProviderChanges.announce` and
/// `announceGlobalSignInChange`): what each keeps of the providers is read again, so a page
/// signed in with a provider that was turned off is told to sign in again then, not a minute
/// later, and no server keeps answering "off" for one turned on.
#[derive(Debug, Clone)]
pub struct SignInRulesAnnounceHooks {
    access_changes: AccessChangeRelay,
    rules_of: SignInRulesOf,
}

/// The projects whose provider a write turns off or on, or deletes.
struct ChangedProjects(BTreeSet<String>);

/// The columns of the server's providers and their attachments that decide whom they sign in.
const SERVER_RULE_COLUMNS: &[&str] = &[
    "isEnabled",
    "restrictToAttachedProjects",
    "projectId",
    "globalSsoId",
    "globalOidcId",
];

impl SignInRulesAnnounceHooks {
    async fn announce(&self, project_id: Option<String>) {
        self.access_changes
            .announce(AccessChange::SignInRulesChanged { project_id })
            .await;
    }

    async fn announce_carried(&self, carried: &mut CarryForward) {
        if let Some(ChangedProjects(projects)) = carried.take::<ChangedProjects>() {
            for project in projects {
                self.announce(Some(project)).await;
            }
        }
    }
}

/// What is read of a project's providers before a write of them.
fn provider_standing_select() -> Map<String, Value> {
    ["_id", "projectId", "isEnabled"]
        .into_iter()
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect()
}

#[async_trait]
impl ModelHooks for SignInRulesAnnounceHooks {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if self.rules_of == SignInRulesOf::Server {
            self.announce(None).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let written = update_by.data.get("isEnabled").and_then(Value::as_bool);
        let (Some(written), SignInRulesOf::Project) = (written, self.rules_of) else {
            return Ok(OnUpdate::new(update_by));
        };
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &provider_standing_select(),
            )
            .await?;
        let changed = rows
            .iter()
            .filter(|row| row.get("isEnabled").and_then(Value::as_bool) != Some(written))
            .filter_map(|row| row.get("projectId").and_then(relation_id::read))
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(ChangedProjects(changed)),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.announce_carried(&mut on_update.carry_forward).await;
        let data = &on_update.update_by.data;
        let changes_rules = SERVER_RULE_COLUMNS
            .iter()
            .any(|column| data.contains_key(*column));
        if self.rules_of == SignInRulesOf::Server && changes_rules && !updated_ids.is_empty() {
            self.announce(None).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if self.rules_of == SignInRulesOf::Server {
            return Ok(OnDelete::new(delete_by));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &provider_standing_select(),
            )
            .await?;
        let changed = rows
            .iter()
            .filter(|row| row.get("isEnabled") == Some(&Value::Bool(true)))
            .filter_map(|row| row.get("projectId").and_then(relation_id::read))
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(ChangedProjects(changed)),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.announce_carried(&mut on_delete.carry_forward).await;
        if self.rules_of == SignInRulesOf::Server && !deleted_ids.is_empty() {
            self.announce(None).await;
        }
        Ok(())
    }

    /// A purge runs no `on_delete_success`.
    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// Registers the hooks telling every server, through `access_changes`, of a change to whom the
/// single sign-on providers sign in.
pub fn register_sign_in_rule_announcements(
    registry: &mut PgHookRegistry,
    access_changes: &AccessChangeRelay,
) -> Result<(), HookRegistryError> {
    for (table, rules_of) in [
        ("ProjectSSO", SignInRulesOf::Project),
        ("ProjectOIDC", SignInRulesOf::Project),
        ("GlobalSSO", SignInRulesOf::Server),
        ("GlobalOIDC", SignInRulesOf::Server),
        ("GlobalSSOProject", SignInRulesOf::Server),
        ("GlobalOIDCProject", SignInRulesOf::Server),
    ] {
        registry.register_additional(
            table,
            Arc::new(SignInRulesAnnounceHooks {
                access_changes: access_changes.clone(),
                rules_of,
            }),
        )?;
    }
    Ok(())
}
