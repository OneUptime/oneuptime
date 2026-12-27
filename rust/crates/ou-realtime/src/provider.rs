//! The [`RealtimeAuthProvider`] a server runs with: Node's checks for a join
//! (`RealtimeJoinAccess.decide`), the reader a delivery reads as
//! (`RealtimeReaders.buildProps`), and who reads which record
//! (`DatabaseService.getRealtimeReadAccess`, `PostmortemCollaboration.decideAccess`).
//!
//! Each is made of the parts the API's own requests use, so a page hears what it could read:
//!
//! - the session is read by ou-auth: its access token verified for a session
//!   (`JsonWebToken::verify_for_purpose`), then the account and the session as the
//!   [`IdentityStore`] keeps them (`UserMiddleware.readRequestSession`);
//! - the project - whether there is one, whether it is blocked, its SSO requirement, the
//!   person's membership, permissions and teams - is answered by the API's [`AuthResolver`]
//!   (`getUserTenantAccessPermissionWithTenantId`);
//! - whether they may read a model is ou-db-pg's table check (`RbacEngine::check_table_permission`
//!   with what they hold, `HeldPermissionsUtil.holdsModelPermission`), and which records they
//!   read is the [`PgService`] read they would make (`findBy` with their props), or for a
//!   postmortem's edit the update they would make: its column
//!   (`RbacEngine::check_update_permission`) and its incident
//!   ([`PgService::find_one_updatable_by_id`]).

use crate::access::{
    AccessChange, AnalyticsReadScope, AnalyticsRealtimeAccess, AuthProviderError,
    HandshakeAuthResult, HandshakeCredentials, PostmortemAccess, RealtimeAuthProvider,
    RealtimeClock, RealtimeReader, RealtimeReaderIdentity, RealtimeReaders, RealtimeSocketSession,
    SessionFacts, SessionLengths, SystemRealtimeClock,
};
use async_trait::async_trait;
use chrono::DateTime;
use ou_auth::crypto_tokens::{
    DecodeOptions, JsonWebToken, JsonWebTokenPurpose, TokenSigningKey, UserSessionClaims,
};
use ou_auth::store::IdentityStore;
use ou_base_api::{AuthResolver, ProjectAuthState, SsoCheckStatus};
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, HeldPermissions, InteractionProps, PgService,
    UserTenantAccessPermission, OPERATIONAL_RESOURCE_WILDCARDS,
};
use ou_schema_ir::find_ch_table;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

use ou_db_pg::record_privacy::{service_narrowing, ServiceRequest};

/// The incidents' table: a postmortem document is an incident's postmortem note.
pub const INCIDENT_TABLE: &str = "Incident";

/// Where the server's session lengths come from (`EnterpriseEdition.getUserSessionLengths`):
/// `None` where none are set, as on the Community Edition.
#[async_trait]
pub trait SessionLengthsSource: Send + Sync + std::fmt::Debug {
    /// The session lengths in force now; an error when they cannot be read, never "none".
    async fn session_lengths(&self) -> Result<Option<SessionLengths>, AuthProviderError>;

    /// Drops any cached session lengths after an admin saves new rules
    /// (`AccessChange::SessionLengthsChanged`).
    fn forget_session_lengths(&self) {}
}

/// What [`PgRealtimeAuthProvider`] reads with: the same parts the API's requests are
/// answered with.
#[derive(Clone)]
pub struct RealtimeAuthSources {
    /// The key OneUptime signs its tokens with (`AuthConfig::token_signing_key`).
    pub signing_key: TokenSigningKey,
    /// Accounts and their sessions (`PgIdentityStore` over Node's tables).
    pub identities: Arc<dyn IdentityStore>,
    /// The API's resolver of projects, memberships, permissions, teams and SSO.
    pub resolver: Arc<dyn AuthResolver>,
    /// The database layer the API reads records through.
    pub service: Arc<PgService>,
}

/// Node's realtime checks over the API's own session, project and permission reads.
pub struct PgRealtimeAuthProvider {
    sources: RealtimeAuthSources,
    session_lengths: Option<Arc<dyn SessionLengthsSource>>,
    analytics_access: Option<Arc<dyn AnalyticsRealtimeAccess>>,
    clock: Arc<dyn RealtimeClock>,
}

impl std::fmt::Debug for RealtimeAuthSources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RealtimeAuthSources")
            .field("signing_key", &self.signing_key)
            .field("identities", &self.identities)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for PgRealtimeAuthProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgRealtimeAuthProvider")
            .field("sources", &self.sources)
            .field("session_lengths", &self.session_lengths)
            .finish_non_exhaustive()
    }
}

/// A session's access token, verified, and when it was issued and expires.
struct TokenSession {
    claims: UserSessionClaims,
    issued_at_ms: u64,
    expires_at_ms: u64,
}

impl PgRealtimeAuthProvider {
    /// A provider reading with `sources`, under no session lengths (the Community Edition's).
    pub fn new(sources: RealtimeAuthSources) -> Self {
        Self {
            sources,
            session_lengths: None,
            analytics_access: None,
            clock: Arc::new(SystemRealtimeClock),
        }
    }

    /// This provider, holding sessions to the lengths `source` gives.
    #[must_use]
    pub fn with_session_lengths(mut self, source: Arc<dyn SessionLengthsSource>) -> Self {
        self.session_lengths = Some(source);
        self
    }

    /// This provider, authorizing analytics (ClickHouse) model events through `access`.
    #[must_use]
    pub fn with_analytics_access(mut self, access: Arc<dyn AnalyticsRealtimeAccess>) -> Self {
        self.analytics_access = Some(access);
        self
    }

    /// This provider, telling the time by `clock` (for tests).
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn RealtimeClock>) -> Self {
        self.clock = clock;
        self
    }

    /// The access token the handshake carries, if it verifies as a session's
    /// (`JSONWebToken.decode(token, UserSession)`) and says when it was issued and expires.
    fn decode_token(&self, creds: &HandshakeCredentials) -> Option<TokenSession> {
        let token = creds.access_token()?;
        let now = i64::try_from(self.clock.now_ms())
            .ok()
            .and_then(DateTime::from_timestamp_millis);
        let options = DecodeOptions {
            accept_expired: false,
            now,
        };
        let decoded = JsonWebToken::verify_for_purpose(
            &self.sources.signing_key,
            token,
            JsonWebTokenPurpose::UserSession,
            options,
        )
        .ok()?;
        let issued_at_ms = u64::try_from(decoded.issued_at_ms?).ok()?;
        let expires_at_ms = u64::try_from(decoded.expires_at_ms?).ok()?;
        let claims: UserSessionClaims =
            serde_json::from_value(Value::Object(decoded.claims)).ok()?;
        (!claims.user_id.is_empty()).then_some(TokenSession {
            claims,
            issued_at_ms,
            expires_at_ms,
        })
    }

    /// The session the handshake carries, read as every API request reads one
    /// (`readRequestSession`), with when it ends: its token's expiry, or sooner under the
    /// server's session lengths. `None` for no session: none, one that does not verify, has
    /// ended or expired, or a blocked person's.
    async fn read_session(
        &self,
        creds: &HandshakeCredentials,
    ) -> Result<Option<RealtimeSocketSession>, AuthProviderError> {
        let Some(token) = self.decode_token(creds) else {
            return Ok(None);
        };
        let claims = &token.claims;
        let session_facts = session_facts_of(claims);
        let mut expires_at_ms = token.expires_at_ms;
        if let Some(facts) = session_facts {
            let lengths = self.session_lengths().await?.unwrap_or_default();
            expires_at_ms = expires_at_ms.min(lengths.session_end_ms(&facts));
        }
        if expires_at_ms <= self.clock.now_ms() {
            return Ok(None);
        }

        let identities = &self.sources.identities;
        let account = identities
            .find_user_by_id(&claims.user_id)
            .await
            .map_err(failed)?;
        // A person who does not exist is not blocked, and is no master admin.
        if account.as_ref().is_some_and(|user| user.is_blocked) {
            return Ok(None);
        }
        let session = identities
            .find_session_by_id(&claims.session_id)
            .await
            .map_err(failed)?;
        let is_live = session.is_some_and(|session| {
            !session.is_revoked && session.user_id.eq_ignore_ascii_case(&claims.user_id)
        });
        if !is_live {
            return Ok(None);
        }

        Ok(Some(RealtimeSocketSession {
            user_id: claims.user_id.clone(),
            // Only ever taken away: the token says what they were when it was signed.
            is_master_admin: claims.is_master_admin
                && account.is_some_and(|user| user.is_master_admin),
            session_id: Some(claims.session_id.clone()),
            issued_at_ms: token.issued_at_ms,
            expires_at_ms,
            session_facts,
        }))
    }

    /// Whether `reader` reads every record of `model_name` in their project: what the read
    /// they would make adds no condition beyond the project (`readsEveryRecordInProject`). A
    /// table with hooks of its own or with record-privacy filters for `reader` may narrow a read
    /// anywhere, so it never does here: its records are read one batch at a time instead.
    fn reads_whole_project(&self, reader: &RealtimeReader, model_name: &str) -> bool {
        let service = &self.sources.service;
        let Some(table) = find_table(model_name).filter(|table| {
            table.tenant_column.is_some()
                && service.hooks().get(table.table_name).is_none()
                && service_narrowing(table.table_name, reader.props(), ServiceRequest::Find)
                    .is_empty()
        }) else {
            return false;
        };
        let select = id_select();
        let narrowed = service.rbac().check_query_permissions(
            table,
            &Map::new(),
            Some(&select),
            None,
            reader.props(),
            DatabaseRequestType::Read,
            None,
        );
        narrowed.is_ok_and(|narrowed| {
            matches!(narrowed.branches.as_slice(), [branch]
                if branch.scope_predicates.is_empty()
                    && branch.query.len() == 1
                    && table.tenant_column.is_some_and(|column| branch.query.contains_key(column)))
        })
    }

    /// Whether `reader` may read the incident (`PostmortemCollaboration.decideAccess`'s read):
    /// the incident is among what their read finds. Always read, never answered by
    /// `reads_every_record`: the incident is the page's to name, and reading every record of
    /// one project says nothing of an incident of another.
    async fn may_read_incident(
        &self,
        reader: &RealtimeReader,
        incident_id: &str,
    ) -> Result<bool, AuthProviderError> {
        let ids = [incident_id.to_string()];
        let readable = self
            .get_readable_ids(reader, INCIDENT_TABLE, &ids, false)
            .await?;
        Ok(readable
            .iter()
            .any(|id| id.eq_ignore_ascii_case(incident_id)))
    }

    /// Whether the API would accept a change of the incident's postmortem note from `reader`: the
    /// note is a column they may change, and the data layer finds the incident among the records
    /// a change of theirs reaches, by labels, owners and the rule for private records.
    async fn may_change_postmortem(
        &self,
        reader: &RealtimeReader,
        incident_id: Uuid,
    ) -> Result<bool, AuthProviderError> {
        let Some(table) = find_table(INCIDENT_TABLE) else {
            return Ok(false);
        };
        let service = &self.sources.service;
        let query = Map::from_iter([("_id".to_string(), Value::from(incident_id.to_string()))]);
        let note = Map::from_iter([("postmortemNote".to_string(), Value::from(""))]);
        let columns = service
            .rbac()
            .check_update_permission(table, &query, &note, reader.props());
        if let Err(error) = columns {
            return no_if_refused(error);
        }
        match service
            .find_one_updatable_by_id(table, incident_id, &id_select(), reader.props())
            .await
        {
            Ok(found) => Ok(found.is_some()),
            Err(error) => no_if_refused(error),
        }
    }

    /// Loads and memoizes `reader`'s analytics read scope for `model_name`, returning `Ok(None)`
    /// when no analytics access resolver is configured or billing denies access. Errors are never
    /// memoized.
    async fn analytics_read_scope(
        &self,
        reader: &RealtimeReader,
        model_name: &str,
    ) -> Result<Option<AnalyticsReadScope>, AuthProviderError> {
        let Some(access) = &self.analytics_access else {
            return Ok(None);
        };
        let props = reader.props();
        if let Some(table) = find_ch_table(model_name) {
            if !self.ch_table_billing_allowed(
                props.is_root || props.is_master_admin,
                props.normalized_tenant_id().is_some(),
                props.current_plan,
                props.is_subscription_unpaid,
                table,
            ) {
                return Ok(None);
            }
        }
        let key = format!("analytics-read-scope:{model_name}");
        if let Some(scope) = reader.get_remembered_analytics_scope(&key) {
            return Ok(Some(scope));
        }
        let scope = access.read_scope(reader.props(), model_name).await?;
        reader.set_remembered_analytics_scope(key, scope.clone());
        Ok(Some(scope))
    }
}

#[async_trait]
impl RealtimeAuthProvider for PgRealtimeAuthProvider {
    async fn authenticate_join(
        &self,
        creds: &HandshakeCredentials,
        tenant_id: &str,
        model_name: Option<&str>,
    ) -> Result<HandshakeAuthResult, AuthProviderError> {
        let Some(session) = self.read_session(creds).await? else {
            return Ok(HandshakeAuthResult::AuthenticationRequired);
        };

        // The project, and the person's place in it, as the API's request middleware asks.
        let resolver = &self.sources.resolver;
        let (project, tenant_permission) = tokio::try_join!(
            resolver.get_project(tenant_id),
            resolver.get_user_tenant_permissions(&session.user_id, tenant_id),
        )
        .map_err(failed)?;
        // A project that is gone.
        let Some(project) = project else {
            return Ok(HandshakeAuthResult::NotAuthorized);
        };
        // A server admin's requests pass a project's checks, member or not; anyone else must
        // be a member before project-specific policy (blocked status or SSO requirement) is
        // inspected, avoiding cross-tenant project-existence and SSO-requirement disclosure.
        if !session.is_master_admin && tenant_permission.is_none() {
            return Ok(HandshakeAuthResult::NotAuthorized);
        }
        // A blocked project refuses its members before its sign-in rules are asked.
        if project.is_blocked && !session.is_master_admin {
            return Ok(HandshakeAuthResult::NotAuthorized);
        }
        if project.requires_sso
            && resolver
                .check_project_sso(&session.user_id, tenant_id, &creds.headers)
                .await
                .map_err(failed)?
                == SsoCheckStatus::Awaited
        {
            return Ok(HandshakeAuthResult::SsoRequired);
        }

        let is_enterprise_edition = resolver.is_enterprise_edition().await;
        let can_read_model = match model_name {
            None => true,
            Some(model_name) => {
                session.is_master_admin
                    || tenant_permission.as_ref().is_some_and(|permission| {
                        self.holds_model_read(
                            &session.user_id,
                            tenant_id,
                            &project,
                            is_enterprise_edition,
                            permission,
                            model_name,
                        )
                    })
            }
        };
        Ok(HandshakeAuthResult::Allowed {
            session,
            can_read_model,
        })
    }

    async fn load_reader(
        &self,
        identity: &RealtimeReaderIdentity,
        project_id: &str,
    ) -> Result<Option<RealtimeReader>, AuthProviderError> {
        let account = self
            .sources
            .identities
            .find_user_by_id(&identity.user_id)
            .await
            .map_err(failed)?;
        // Refused on every request, so nothing to hear about either.
        if account.as_ref().is_some_and(|user| user.is_blocked) {
            return Ok(None);
        }

        let resolver = &self.sources.resolver;
        let key = RealtimeReaders::key_for(identity, project_id);
        let project_id = project_id.trim().to_ascii_lowercase();
        let is_enterprise_edition = resolver.is_enterprise_edition().await;

        // A server admin reads every project, blocked or not, while their account says so.
        if identity.is_master_admin && account.is_some_and(|user| user.is_master_admin) {
            let mut props = InteractionProps::master_admin(Some(identity.user_id.clone()));
            props.tenant_id = Some(project_id.clone());
            props.is_enterprise_edition = is_enterprise_edition;
            let reader = RealtimeReader::new(key, identity.clone(), project_id, true, Vec::new());
            return Ok(Some(reader.with_props(props)));
        }

        // A project that is gone or blocked by a master admin: refused to everyone else.
        let Some(project) = resolver.get_project(&project_id).await.map_err(failed)? else {
            return Ok(None);
        };
        if project.is_blocked {
            return Ok(None);
        }
        let (global, tenant, team_ids) = tokio::try_join!(
            resolver.get_user_global_permissions(&identity.user_id),
            resolver.get_user_tenant_permissions(&identity.user_id, &project_id),
            resolver.get_user_team_ids(&identity.user_id, &project_id),
        )
        .map_err(failed)?;
        // Not a member of the project (any more): nothing to read there.
        let Some(tenant) = tenant else {
            return Ok(None);
        };

        let mut props = InteractionProps::for_user(identity.user_id.clone(), Some(&project_id));
        props.user_global_access_permission = Some(global);
        props
            .user_tenant_access_permission
            .insert(project_id.clone(), tenant);
        props.user_team_ids.clone_from(&team_ids);
        props.current_plan = project.current_plan;
        props.is_subscription_unpaid = project.is_subscription_unpaid;
        props.is_enterprise_edition = is_enterprise_edition;
        let reader = RealtimeReader::new(key, identity.clone(), project_id, false, team_ids);
        Ok(Some(reader.with_props(props)))
    }

    async fn reads_every_record(&self, reader: &RealtimeReader, model_name: &str) -> bool {
        let key = format!("reads-every-record:{model_name}");
        if let Some(answer) = reader.get_remembered_answer(&key) {
            return answer;
        }
        if find_table(model_name).is_some() {
            let answer = self.reads_whole_project(reader, model_name);
            reader.set_remembered_answer(key, answer);
            return answer;
        }
        if find_ch_table(model_name).is_some() {
            // Match Node's AnalyticsDatabaseService.getRealtimeReadAccess: project-wide scope
            // answers without reading; errors fail closed without memoizing.
            return match self.analytics_read_scope(reader, model_name).await {
                Ok(Some(scope)) => {
                    let answer = scope.is_project_wide();
                    reader.set_remembered_answer(key, answer);
                    answer
                }
                Ok(None) | Err(_) => false,
            };
        }
        reader.set_remembered_answer(key, false);
        false
    }

    async fn get_readable_ids(
        &self,
        reader: &RealtimeReader,
        model_name: &str,
        model_ids: &[String],
        include_deleted: bool,
    ) -> Result<Vec<String>, AuthProviderError> {
        let empty = HashMap::new();
        self.get_readable_ids_with_owners(reader, model_name, model_ids, &empty, include_deleted)
            .await
    }

    async fn get_readable_ids_with_owners(
        &self,
        reader: &RealtimeReader,
        model_name: &str,
        model_ids: &[String],
        owner_ids: &HashMap<String, String>,
        include_deleted: bool,
    ) -> Result<Vec<String>, AuthProviderError> {
        if let Some(table) = find_table(model_name) {
            let ids: Vec<String> = model_ids
                .iter()
                .filter_map(|id| Uuid::try_parse(id.trim()).ok())
                .map(|id| id.to_string())
                .collect();
            if ids.is_empty() {
                return Ok(Vec::new());
            }
            let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
            let query = Map::from_iter([(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids }),
            )]);
            let found = self
                .sources
                .service
                .find_by(
                    table,
                    query,
                    Some(&id_select()),
                    None,
                    0,
                    limit,
                    reader.props(),
                    include_deleted,
                )
                .await
                .map_err(failed)?;
            return Ok(found
                .rows
                .iter()
                .filter_map(|row| row.get("_id").and_then(Value::as_str))
                .map(str::to_string)
                .collect());
        }
        if find_ch_table(model_name).is_some() {
            let Some(scope) = self.analytics_read_scope(reader, model_name).await? else {
                return Ok(Vec::new());
            };
            return Ok(model_ids
                .iter()
                .filter(|id| {
                    let norm = id.trim().to_ascii_lowercase();
                    let owner = owner_ids
                        .get(&norm)
                        .or_else(|| owner_ids.get(id.as_str()))
                        .map(String::as_str)
                        .unwrap_or("");
                    scope.is_readable(owner)
                })
                .cloned()
                .collect());
        }
        Ok(Vec::new())
    }

    async fn check_postmortem_access(
        &self,
        reader: &RealtimeReader,
        incident_id: &str,
    ) -> Result<PostmortemAccess, AuthProviderError> {
        let Ok(incident) = Uuid::try_parse(incident_id.trim()) else {
            return Ok(PostmortemAccess::Denied);
        };
        let incident_id = incident.to_string();
        let may_read = self.may_read_incident(reader, &incident_id).await?;
        reader.set_remembered_answer(postmortem_read_key(&incident_id), may_read);
        if !may_read {
            return Ok(PostmortemAccess::Denied);
        }
        Ok(if self.may_change_postmortem(reader, incident).await? {
            PostmortemAccess::ReadWrite
        } else {
            PostmortemAccess::ReadOnly
        })
    }

    async fn may_read_postmortem(
        &self,
        reader: &RealtimeReader,
        incident_id: &str,
    ) -> Result<bool, AuthProviderError> {
        let incident_id = incident_id.trim().to_ascii_lowercase();
        let key = postmortem_read_key(&incident_id);
        if let Some(answer) = reader.get_remembered_answer(&key) {
            return Ok(answer);
        }
        let answer = self.may_read_incident(reader, &incident_id).await?;
        reader.set_remembered_answer(key, answer);
        Ok(answer)
    }

    async fn describe_person(&self, user_id: &str) -> crate::postmortem::AwarenessPerson {
        let display_name = self
            .sources
            .identities
            .find_user_by_id(user_id)
            .await
            .ok()
            .flatten()
            .and_then(|user| {
                let name = user.name.trim();
                if !name.is_empty() {
                    Some(name.to_string())
                } else {
                    let email = user.email.trim();
                    (!email.is_empty()).then(|| email.to_string())
                }
            });
        crate::postmortem::AwarenessPerson::from_user_id(user_id, display_name.as_deref())
    }

    async fn session_lengths(&self) -> Result<Option<SessionLengths>, AuthProviderError> {
        match &self.session_lengths {
            Some(source) => source.session_lengths().await,
            None => Ok(None),
        }
    }

    fn forget_session_lengths(&self) {
        if let Some(source) = &self.session_lengths {
            source.forget_session_lengths();
        }
    }

    fn access_changed(&self, change: &AccessChange) {
        self.sources.resolver.access_changed(&change.into());
    }
}

impl PgRealtimeAuthProvider {
    /// Whether what a person holds in a project lets them read `model_name` at all
    /// (`Realtime.hasPermissionsByModelName`): the table half of the rule its read follows,
    /// the database's model first, else the analytics model of that name. Being in its room is
    /// not hearing about every record: each event goes only to whom its read finds it.
    fn holds_model_read(
        &self,
        user_id: &str,
        tenant_id: &str,
        project: &ProjectAuthState,
        is_enterprise_edition: bool,
        permission: &UserTenantAccessPermission,
        model_name: &str,
    ) -> bool {
        let held = HeldPermissions::from_rows(&permission.permissions, &[]);
        if let Some(table) = find_table(model_name) {
            let mut props = InteractionProps::for_user(user_id, Some(tenant_id));
            props.current_plan = project.current_plan;
            props.is_subscription_unpaid = project.is_subscription_unpaid;
            props.is_enterprise_edition = is_enterprise_edition;
            let rbac = self.sources.service.rbac();
            return rbac
                .check_edition_permissions(table, &props, DatabaseRequestType::Read, None)
                .is_ok()
                && rbac
                    .check_billing_permissions(table, &props, DatabaseRequestType::Read, None)
                    .is_ok()
                && rbac
                    .check_table_permission(table, &props, DatabaseRequestType::Read, &held)
                    .is_ok();
        }
        find_ch_table(model_name).is_some_and(|table| {
            if !self.ch_table_billing_allowed(
                false,
                true,
                project.current_plan,
                project.is_subscription_unpaid,
                table,
            ) {
                return false;
            }
            let accepted = table.read_permissions();
            let wildcard = OPERATIONAL_RESOURCE_WILDCARDS
                .iter()
                .find(|(_, op)| *op == DatabaseRequestType::Read)
                .map(|(name, _)| *name)
                .filter(|_| table.is_operational_resource);
            held.find_table_wide_block(accepted).is_none()
                && held.is_granted_any(accepted, wildcard)
        })
    }

    /// Enforces ClickHouse `TableBillingAccessControl` and unpaid-subscription lockout,
    /// mirroring `ou_analytics_api::scope::check_table_billing_permissions` and Node's
    /// `AnalyticsDatabase/ModelPermission.ts`.
    fn ch_table_billing_allowed(
        &self,
        is_root_or_master_admin: bool,
        has_tenant_id: bool,
        current_plan: Option<ou_db_pg::PlanType>,
        is_subscription_unpaid: bool,
        table: &ou_schema_ir::ChTableDescriptor,
    ) -> bool {
        if !self.sources.service.rbac().is_billing_enabled || is_root_or_master_admin {
            return true;
        }
        if is_subscription_unpaid && !table.allow_access_if_subscription_is_unpaid {
            return false;
        }
        let Some(required) = table
            .table_billing_access_control
            .and_then(|bac| bac.read)
            .and_then(ou_db_pg::PlanType::parse)
        else {
            return true;
        };
        match current_plan {
            Some(plan) => plan.satisfies(required),
            None => !(has_tenant_id && !ou_db_pg::PlanType::Free.satisfies(required)),
        }
    }
}

/// When a session's end under the server's session lengths is counted from, as its access
/// token says it (`RealtimeJoinAccess.getSessionFacts`), or `None` for a token that does not
/// say: it ends with its own expiry.
fn session_facts_of(claims: &UserSessionClaims) -> Option<SessionFacts> {
    let signed_in_at_ms = claims.signed_in_at.filter(|ms| *ms > 0)?;
    let last_active_at_ms = claims
        .last_active_at
        .filter(|ms| *ms > 0)
        .unwrap_or(signed_in_at_ms);
    Some(SessionFacts {
        signed_in_at_ms: signed_in_at_ms.unsigned_abs(),
        last_active_at_ms: last_active_at_ms.unsigned_abs(),
        is_sso_sign_in: !claims.is_global_login,
    })
}

/// A read of ids alone.
fn id_select() -> Map<String, Value> {
    Map::from_iter([("_id".to_string(), Value::Bool(true))])
}

/// What a reader remembers of whether they may read the incident's postmortem.
fn postmortem_read_key(incident_id: &str) -> String {
    format!("postmortem-document-read:{incident_id}")
}

/// A change that is refused is one they may not make; one that could not be asked about is an
/// error.
fn no_if_refused(error: DbError) -> Result<bool, AuthProviderError> {
    match error {
        DbError::BadData(_)
        | DbError::Forbidden(_)
        | DbError::NotAuthenticated(_)
        | DbError::NotAuthorized(_)
        | DbError::NotFound(_)
        | DbError::PaymentRequired(_)
        | DbError::SsoRequired(_)
        | DbError::TenantNotFound(_) => Ok(false),
        error => Err(failed(error)),
    }
}

/// A lookup that failed: an error, never an answer.
fn failed(error: impl std::fmt::Display) -> AuthProviderError {
    AuthProviderError(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::{HeaderMap, HeaderValue};
    use ou_auth::store::{InMemoryIdentityStore, UserRecord};
    use ou_base_api::InMemoryAuthResolver;
    use ou_db_pg::{InMemoryPgExecutor, PgServiceConfig, PlanType, RbacEngine, UserPermission};

    #[derive(Debug)]
    struct ProjectWideAnalyticsAccess;

    #[async_trait]
    impl AnalyticsRealtimeAccess for ProjectWideAnalyticsAccess {
        async fn read_scope(
            &self,
            _props: &InteractionProps,
            _table_name: &str,
        ) -> Result<AnalyticsReadScope, AuthProviderError> {
            Ok(AnalyticsReadScope::project_wide())
        }
    }

    async fn make_provider(
        billing_enabled: bool,
        project_id: &str,
        user_id: &str,
        is_master_admin: bool,
        plan: Option<PlanType>,
        unpaid: bool,
    ) -> Result<(PgRealtimeAuthProvider, HandshakeCredentials), Box<dyn std::error::Error>> {
        let signing_key =
            TokenSigningKey::from_encryption_secret(Some("test-signing-key-for-ch-billing"));
        let identities = Arc::new(InMemoryIdentityStore::new());
        identities
            .upsert_user(UserRecord {
                id: user_id.to_string(),
                email: "member@example.com".to_string(),
                name: "Member".to_string(),
                timezone: None,
                clock_format: None,
                language: None,
                profile_pic_id: None,
                password_hash: format!("unused-{}", Uuid::new_v4()),
                password_salt: None,
                is_password_generated: false,
                is_email_verified: true,
                is_blocked: false,
                is_master_admin,
                enable_two_factor_auth: false,
                reset_password_token: None,
                reset_password_expires_at: None,
                magic_link_token: None,
                magic_link_expires_at: None,
            })
            .await?;
        let session = identities.create_session(user_id, true, None, None).await?;
        let resolver = Arc::new(InMemoryAuthResolver::new(format!(
            "unused-{}",
            Uuid::new_v4()
        )));
        resolver.add_project(ProjectAuthState {
            project_id: project_id.to_string(),
            is_blocked: false,
            requires_sso: false,
            current_plan: plan,
            is_subscription_unpaid: unpaid,
        });
        resolver.set_user_tenant_permissions(
            user_id,
            project_id,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let service = Arc::new(PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig {
                rbac: RbacEngine::new().with_billing_enabled(billing_enabled),
                ..PgServiceConfig::default()
            },
        ));
        let provider = PgRealtimeAuthProvider::new(RealtimeAuthSources {
            signing_key: signing_key.clone(),
            identities,
            resolver,
            service,
        })
        .with_analytics_access(Arc::new(ProjectWideAnalyticsAccess));

        let token = JsonWebToken::sign_user_login_token(
            &signing_key,
            &UserSessionClaims {
                user_id: user_id.to_string(),
                email: "member@example.com".to_string(),
                name: "Member".to_string(),
                timezone: None,
                is_master_admin,
                is_global_login: true,
                session_id: session.id,
                signed_in_at: None,
                last_active_at: None,
            },
            3600,
            None,
        )?;
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::COOKIE,
            HeaderValue::from_str(&format!("user-token={token}"))?,
        );
        Ok((provider, HandshakeCredentials::from_headers(&headers)))
    }

    async fn can_join_model(
        provider: &PgRealtimeAuthProvider,
        creds: &HandshakeCredentials,
        project_id: &str,
        model_name: &str,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        match provider
            .authenticate_join(creds, project_id, Some(model_name))
            .await?
        {
            HandshakeAuthResult::Allowed { can_read_model, .. } => Ok(can_read_model),
            other => Err(format!("expected Allowed, got {other:?}").into()),
        }
    }

    #[tokio::test]
    async fn clickhouse_realtime_enforces_unpaid_lockout_and_plan_gates(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let project_id = Uuid::new_v4().to_string();
        let user_id = Uuid::new_v4().to_string();
        let identity = RealtimeReaderIdentity {
            user_id: user_id.clone(),
            is_master_admin: false,
        };
        let ids = vec!["rec-1".to_string()];
        let owners = HashMap::from([("rec-1".to_string(), "svc-1".to_string())]);

        // Unpaid subscription: denied on ExceptionItemV3 when billing is enabled.
        let (unpaid_provider, creds) = make_provider(
            true,
            &project_id,
            &user_id,
            false,
            Some(PlanType::Enterprise),
            true,
        )
        .await?;
        assert!(!can_join_model(&unpaid_provider, &creds, &project_id, "ExceptionItemV3").await?);
        let reader = unpaid_provider
            .load_reader(&identity, &project_id)
            .await?
            .ok_or("reader")?;
        assert!(
            !unpaid_provider
                .reads_every_record(&reader, "ExceptionItemV3")
                .await
        );
        assert!(unpaid_provider
            .get_readable_ids_with_owners(&reader, "ExceptionItemV3", &ids, &owners, false)
            .await?
            .is_empty());

        // Free plan (paid): ExceptionItemV3 allowed, Growth/Enterprise tables denied.
        let (free_provider, creds) = make_provider(
            true,
            &project_id,
            &user_id,
            false,
            Some(PlanType::Free),
            false,
        )
        .await?;
        assert!(can_join_model(&free_provider, &creds, &project_id, "ExceptionItemV3").await?);
        assert!(!can_join_model(&free_provider, &creds, &project_id, "RumSessionV1").await?);
        assert!(!can_join_model(&free_provider, &creds, &project_id, "AuditLogV2").await?);
        let reader = free_provider
            .load_reader(&identity, &project_id)
            .await?
            .ok_or("reader")?;
        assert!(
            free_provider
                .reads_every_record(&reader, "ExceptionItemV3")
                .await
        );
        assert!(
            !free_provider
                .reads_every_record(&reader, "AuditLogV2")
                .await
        );
        assert!(free_provider
            .get_readable_ids_with_owners(&reader, "AuditLogV2", &ids, &owners, false)
            .await?
            .is_empty());

        // Unknown plan (None) with tenant: fails closed on plan-gated tables.
        let (unknown_plan_provider, creds) =
            make_provider(true, &project_id, &user_id, false, None, false).await?;
        assert!(
            can_join_model(
                &unknown_plan_provider,
                &creds,
                &project_id,
                "ExceptionItemV3"
            )
            .await?
        );
        assert!(!can_join_model(&unknown_plan_provider, &creds, &project_id, "AuditLogV2").await?);

        // Growth plan: RumSessionV1 allowed, AuditLogV2 (Enterprise) denied.
        let (growth_provider, creds) = make_provider(
            true,
            &project_id,
            &user_id,
            false,
            Some(PlanType::Growth),
            false,
        )
        .await?;
        assert!(can_join_model(&growth_provider, &creds, &project_id, "RumSessionV1").await?);
        assert!(!can_join_model(&growth_provider, &creds, &project_id, "AuditLogV2").await?);

        // Enterprise plan (paid): AuditLogV2 allowed at join and delivery.
        let (enterprise_provider, creds) = make_provider(
            true,
            &project_id,
            &user_id,
            false,
            Some(PlanType::Enterprise),
            false,
        )
        .await?;
        assert!(can_join_model(&enterprise_provider, &creds, &project_id, "AuditLogV2").await?);
        let reader = enterprise_provider
            .load_reader(&identity, &project_id)
            .await?
            .ok_or("reader")?;
        assert!(
            enterprise_provider
                .reads_every_record(&reader, "AuditLogV2")
                .await
        );
        assert_eq!(
            enterprise_provider
                .get_readable_ids_with_owners(&reader, "AuditLogV2", &ids, &owners, false)
                .await?,
            ids
        );

        // Master admin bypasses unpaid lockout and plan gates.
        let admin_identity = RealtimeReaderIdentity {
            user_id: user_id.clone(),
            is_master_admin: true,
        };
        let (admin_provider, admin_creds) = make_provider(
            true,
            &project_id,
            &user_id,
            true,
            Some(PlanType::Free),
            true,
        )
        .await?;
        assert!(can_join_model(&admin_provider, &admin_creds, &project_id, "AuditLogV2").await?);
        let admin_reader = admin_provider
            .load_reader(&admin_identity, &project_id)
            .await?
            .ok_or("admin reader")?;
        assert!(
            admin_provider
                .reads_every_record(&admin_reader, "AuditLogV2")
                .await
        );

        // Billing disabled (self-hosted): unpaid flag and Free plan do not block access.
        let (self_hosted_provider, creds) = make_provider(
            false,
            &project_id,
            &user_id,
            false,
            Some(PlanType::Free),
            true,
        )
        .await?;
        assert!(
            can_join_model(
                &self_hosted_provider,
                &creds,
                &project_id,
                "ExceptionItemV3"
            )
            .await?
        );
        assert!(can_join_model(&self_hosted_provider, &creds, &project_id, "AuditLogV2").await?);
        let reader = self_hosted_provider
            .load_reader(&identity, &project_id)
            .await?
            .ok_or("reader")?;
        assert!(
            self_hosted_provider
                .reads_every_record(&reader, "AuditLogV2")
                .await
        );
        Ok(())
    }
}
