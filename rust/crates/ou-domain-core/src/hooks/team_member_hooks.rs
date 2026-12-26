//! TeamMemberHooks and membership/invitation lifecycle.

use super::invited_name::name_unclaimed_account;
use super::invited_phone::{add_invited_phone, read_invited_phone, InvitedPhone};
use super::*;
use ou_auth::joined_and_left::{joins_with, tell_who_left, Leaver, MemberJoined};
use ou_model_hooks::state_changes::in_background;

/// Set to `false` in the `miscDataProps` of OneUptime's own create of a pending membership: no
/// invitation email goes. SCIM invites somebody into several teams, and mails them once
/// (`ProjectSCIMAccountPolicy.addUserToTeam`).
pub const SEND_INVITATION_EMAIL_KEY: &str = "sendInvitationEmail";

/// SCIM, as a license names it (Node's `EnterpriseFeature.SCIM`).
pub(crate) const SCIM_FEATURE: &str = "scim";

/// Whether the membership `create_by` makes may be mailed about.
pub(super) fn may_send_invitation_email(create_by: &CreateBy) -> bool {
    let asked = create_by.misc_data_props.get(SEND_INVITATION_EMAIL_KEY);
    !create_by.props.ignore_hooks
        && !(create_by.props.is_root && asked == Some(&Value::Bool(false)))
}

/// `TeamMember`'s Community hooks (Node's `TeamMemberService`):
/// - Resolves `miscDataProps.email` (or `inviteeEmail`) to an existing or newly
///   created placeholder `User`, stamping `userId` before insert.
/// - Enforces duplicate `(userId, teamId)` rejection, `Project.seatLimit`, and
///   the Free-plan 1-seat cap when billing is enabled (#14332).
/// - Auto-accepts invitations for users who already hold an accepted membership
///   in the project; otherwise forces `hasAcceptedInvitation = false` for non-root
///   / non-master-admin callers.
/// - Refreshes cached user permissions via [`PermissionRefreshRelay`] on create,
///   update, and delete, and seeds all 55 default `UserNotificationSetting` rows
///   when a membership is created already accepted or transitions to accepted (#14336).
#[derive(Clone, Default)]
pub struct TeamMemberHooks {
    pub(super) billing_enabled: Option<bool>,
    pub(super) permissions: PermissionRefreshRelay,
    pub(super) mail_service: Option<Arc<MailService>>,
    pub(super) message_limits: Option<Arc<MessageLimits>>,
    pub(super) enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
    pub(super) public_note_approver_reconciler: PublicNoteApproverReconcilerRelay,
    pub(super) schedule_roster_refresher: ScheduleRosterRefresherRelay,
}

impl std::fmt::Debug for TeamMemberHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TeamMemberHooks")
            .field("billing_enabled", &self.billing_enabled)
            .field("has_mail_service", &self.mail_service.is_some())
            .field("has_message_limits", &self.message_limits.is_some())
            .field(
                "has_enterprise_features",
                &self.enterprise_features.is_some(),
            )
            .field(
                "public_note_approver_reconciler",
                &self.public_note_approver_reconciler,
            )
            .field("schedule_roster_refresher", &self.schedule_roster_refresher)
            .finish()
    }
}

impl TeamMemberHooks {
    /// Overrides the billing-enabled check (defaults to `ctx.service.rbac().is_billing_enabled`).
    pub fn with_billing_enabled(billing_enabled: bool) -> Self {
        Self {
            billing_enabled: Some(billing_enabled),
            ..Self::default()
        }
    }

    /// Attaches a `PermissionRefreshRelay` so membership changes immediately update
    /// cached permission snapshots.
    pub fn with_permissions(mut self, permissions: PermissionRefreshRelay) -> Self {
        self.permissions = permissions;
        self
    }

    /// Attaches an explicit [`MailService`] for sending team invitation emails (used by
    /// tests and callers wiring a custom transport).
    pub fn with_mail_service(mut self, mail_service: Arc<MailService>) -> Self {
        self.mail_service = Some(mail_service);
        self
    }

    /// Enforces Node's per-project and global invitation limits (`assertTeamMaySend`)
    /// before creating a pending membership that will email an invitee.
    pub fn with_message_limits(mut self, message_limits: Arc<MessageLimits>) -> Self {
        self.message_limits = Some(message_limits);
        self
    }

    /// Which Enterprise features work now: SCIM Push Groups holds a project's memberships only
    /// while SCIM works ([`is_scim_push_groups_enabled`]).
    pub fn with_enterprise_features(mut self, features: Arc<dyn EnterpriseFeatures>) -> Self {
        self.enterprise_features = Some(features);
        self
    }

    /// What follows up the public notes waiting for approval once who belongs to a team changes.
    pub fn with_public_note_approver_reconciler(
        mut self,
        reconciler: PublicNoteApproverReconcilerRelay,
    ) -> Self {
        self.public_note_approver_reconciler = reconciler;
        self
    }

    /// What works out who is on call in the schedules somebody who left the project was in.
    pub fn with_schedule_roster_refresher(
        mut self,
        refresher: ScheduleRosterRefresherRelay,
    ) -> Self {
        self.schedule_roster_refresher = refresher;
        self
    }

    /// Builds somebody's permissions in a project again after a membership of theirs changed, so
    /// what they may do there follows at once. When that fails, what is kept of them is dropped
    /// instead: their next request builds it from the memberships they have.
    async fn refresh_permissions(&self, user_id: &str, project_id: &str) {
        let Err(err) = self
            .permissions
            .refresh_permissions_in_project(user_id, project_id)
            .await
        else {
            return;
        };
        warn!(
            project_id = %project_id,
            user_id = %user_id,
            error = %err,
            "failed to refresh permissions after a team membership changed: dropping what is kept of them"
        );
        self.permissions
            .forget_permissions_in_projects(&[(user_id, project_id)])
            .await;
    }
}

pub(super) struct TeamMemberCreateCarry {
    pub(super) permit: Option<InvitationPermit>,
    pub(super) phone: Option<InvitedPhone>,
    /// The name typed for an account that was there already.
    pub(super) name: Option<String>,
}

pub(super) fn invitation_limit_refusal(error: AuthError) -> DbError {
    match error {
        AuthError::Thrown { error, .. } => invitation_limit_refusal(*error),
        AuthError::TooManyRequests(message) => DbError::TooManyRequests(message),
        AuthError::ServiceUnavailable(message) => DbError::ServiceUnavailable(message),
        other => DbError::BadData(other.to_string()),
    }
}

/// Where the emails hooks send link to: the server's own address.
pub(crate) fn hook_home_url(env: &EnvSource) -> String {
    let protocol = env.http_protocol();
    let host = env
        .get_non_empty("HOST")
        .unwrap_or_else(|| "localhost".to_string());
    format!("{protocol}://{}", host.trim_end_matches('/'))
}

/// What sends the emails of hooks, with the server's own email settings.
pub(crate) fn build_hook_mail_service(
    pool: &PgPool,
    encryption_secret: &str,
    billing_enabled: bool,
    env: &EnvSource,
    home_url: &str,
) -> Arc<MailService> {
    let pg_cfg = PgServiceConfig {
        encryption_secret: encryption_secret.to_string(),
        ..PgServiceConfig::without_key()
    };
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        pg_cfg,
    ));
    let store = Arc::new(PgEmailStore::new(pg_service));
    let transports = Arc::new(ProviderMailTransports::new(
        Arc::new(LocalCacheBackend::new(16)),
        EgressPolicy::new(true),
    ));
    let values: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
        .iter()
        .filter_map(|&name| Some((name.to_string(), env.get(name)?.to_string())))
        .collect();
    let env_reading = read_server_email_environment(&values);
    let render_settings = EmailRenderSettings {
        branding: None,
        is_billing_enabled: billing_enabled,
        server_support_email: None,
        year: None,
    };
    Arc::new(MailService::new(
        store,
        transports,
        env_reading,
        render_settings,
        format!("{home_url}/admin"),
    ))
}

pub(super) struct TeamMemberUpdateCarry {
    /// `(row_id, project_id, user_id, was_accepted)`
    pub(super) rows: Vec<(String, String, String, bool)>,
    pub(super) became_accepted: bool,
    pub(super) became_unaccepted: bool,
    pub(super) team_changed: bool,
}

pub(super) struct DeletedTeamMemberSnapshot {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) user_id: String,
    pub(super) team_id: Option<String>,
    pub(super) has_accepted_invitation: bool,
}

/// Taking someone out of a team lifts its blocks from them (Node's
/// `TeamMemberService.assertRemoverMayLiftBlocks`): a block on one team wins over an allow on
/// another, so once a person is out of a team that blocks a permission, what their other
/// teams allow reaches what the block took away. Whoever removes an accepted membership - the
/// person leaving included - could grant every block row of its team, or the removal is
/// refused before anything is removed. Asked only where a block is lifted from someone who
/// keeps another accepted membership of the project once these go; nothing is refused to
/// whoever may hand on every permission (OneUptime's own removals, a master admin, a Project
/// Owner).
pub(super) async fn assert_remover_may_lift_blocks(
    ctx: &HookContext<'_>,
    members: &[DeletedTeamMemberSnapshot],
    props: &InteractionProps,
) -> Result<(), DbError> {
    if grant_ceiling::can_grant_every_permission(props) {
        return Ok(());
    }
    let person = |member: &DeletedTeamMemberSnapshot| {
        (
            member.user_id.to_ascii_lowercase(),
            member.project_id.to_ascii_lowercase(),
        )
    };
    let mut removed_by_person: HashMap<(String, String), Vec<String>> = HashMap::new();
    for member in members {
        removed_by_person
            .entry(person(member))
            .or_default()
            .push(member.id.clone());
    }
    let members_table = find_table("TeamMember").ok_or_else(|| {
        DbError::Database("The TeamMember table is not in the schema.".to_string())
    })?;
    let mut keeps_membership: HashMap<(String, String), bool> = HashMap::new();
    // The teams whose blocks are lifted from someone, by project and by whether that someone
    // is the remover, leaving.
    let mut lifted: BTreeMap<(String, bool), Vec<String>> = BTreeMap::new();
    for member in members {
        let Some(team_id) = member.team_id.as_deref() else {
            continue;
        };
        if !member.has_accepted_invitation {
            continue;
        }
        let key = person(member);
        let keeps = match keeps_membership.get(&key) {
            Some(keeps) => *keeps,
            None => {
                let removed = removed_by_person.get(&key).cloned().unwrap_or_default();
                let query = json!({
                    "userId": member.user_id, "projectId": member.project_id,
                    "hasAcceptedInvitation": true,
                    "_id": { "_type": "IncludesNone", "value": removed },
                });
                let kept = ctx
                    .service
                    .count_by(
                        members_table,
                        query.as_object().cloned().unwrap_or_default(),
                        Some(1),
                        &InteractionProps::root(),
                        false,
                    )
                    .await?
                    .count
                    > 0;
                keeps_membership.insert(key, kept);
                kept
            }
        };
        if !keeps {
            continue;
        }
        let leaves = props
            .user_id
            .as_deref()
            .is_some_and(|user| user.eq_ignore_ascii_case(&member.user_id));
        let teams = lifted
            .entry((member.project_id.clone(), leaves))
            .or_default();
        if !teams
            .iter()
            .any(|known| known.eq_ignore_ascii_case(team_id))
        {
            teams.push(team_id.to_string());
        }
    }
    for ((project_id, leaves), team_ids) in lifted {
        grant_ceiling::assert_can_lift_team_blocks(
            ctx.service,
            &team_ids,
            &project_id,
            props,
            leaves,
        )
        .await?;
    }
    Ok(())
}

pub(super) struct TeamMemberDeleteCarry(Vec<DeletedTeamMemberSnapshot>);

pub(super) fn extract_wrapped_text(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        _ => None,
    }
}

pub(super) fn is_free_plan_for_team_member(project: &PgRow, props: &InteractionProps) -> bool {
    if props.is_master_admin {
        return false;
    }
    if props.current_plan == Some(PlanType::Free) {
        return true;
    }
    if project
        .get("planName")
        .and_then(Value::as_str)
        .is_some_and(|name| name.eq_ignore_ascii_case("Free"))
    {
        return true;
    }
    if let Some(plan_id) = project
        .get("paymentProviderPlanId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let plans = SubscriptionPlans::from_env(std::env::vars());
        if plans
            .by_id(plan_id)
            .is_some_and(|p| p.name().eq_ignore_ascii_case("Free"))
        {
            return true;
        }
    }
    false
}

#[async_trait]
impl ModelHooks for TeamMemberHooks {
    fn relations_checked_by_service(
        &self,
        _write: ou_db_pg::ProjectReferenceWrite<'_>,
    ) -> Vec<&'static str> {
        vec!["user"]
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = create_by
            .data
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id());

        let team_id = create_by
            .data
            .get("teamId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| {
                create_by
                    .data
                    .get("team")
                    .and_then(ou_db_pg::relation_id::read)
            });

        // Node's `TeamMemberService.onBeforeCreate`: reject non-root invites when SCIM Push Groups
        // manages team membership for the project.
        if !create_by.props.is_root {
            if let Some(ref project) = project_id {
                if is_scim_push_groups_enabled(&ctx, project, self.enterprise_features.as_deref())
                    .await?
                {
                    return Err(DbError::BadData(
                        SCIM_PUSH_GROUPS_INVITE_MESSAGE.to_string(),
                    ));
                }
            }
        }

        // Node's `TeamMemberService.onBeforeCreate`, before anything is read or written for the
        // invitation: the membership is the request's project's, of a team of it, and the
        // inviter could grant every row of that team - joining a team hands a person all of
        // them (`TeamPermissionService.assertCanGrantTeamPermissions`).
        if !create_by.props.is_root && !create_by.props.is_master_admin {
            let project = project_id.clone().ok_or_else(|| {
                DbError::BadData(
                    "The request did not say which project to invite the member to.".to_string(),
                )
            })?;
            let team = team_id.clone().ok_or_else(|| {
                DbError::BadData(
                    "The request did not say which team to invite the member to.".to_string(),
                )
            })?;
            grant_ceiling::assert_project_is_tenant(
                &project,
                &create_by.props,
                "Team members can only be managed inside the current project.",
            )?;
            if team_of_project(&ctx, &team, &project).await?.is_none() {
                return Err(DbError::BadData(
                    "This team no longer exists in this project. Reload the page and pick another team."
                        .to_string(),
                ));
            }
            grant_ceiling::assert_can_grant_team_permissions(
                ctx.service,
                &team,
                &project,
                &create_by.props,
            )
            .await?;
        }

        let invited_email = extract_wrapped_text(create_by.misc_data_props.get("email"))
            .or_else(|| extract_wrapped_text(create_by.data.get("inviteeEmail")))
            .or_else(|| extract_wrapped_text(create_by.data.get("userEmail")))
            .map(|e| e.to_ascii_lowercase());

        let invited_name = extract_wrapped_text(create_by.misc_data_props.get("name"));
        if let Some(ref name) = invited_name {
            if !create_by
                .data
                .get("inviteeName")
                .is_some_and(|v| !v.is_null() && v.as_str().is_some_and(|s| !s.trim().is_empty()))
            {
                create_by
                    .data
                    .insert("inviteeName".to_string(), Value::String(name.clone()));
            }
        }

        let invited_phone = read_invited_phone(&create_by)?;

        // Look up existing user by email BEFORE seat-limit checks (so refused invites
        // never leave an orphan User row behind, matching `TeamMemberService.onBeforeCreate`).
        let (mut target_user_id, invitation_address) =
            resolve_invited_user_and_address(ctx, &create_by.data, invited_email.as_deref())
                .await?;

        let billing_enabled = self
            .billing_enabled
            .unwrap_or_else(|| ctx.service.rbac().is_billing_enabled);

        if billing_enabled {
            if let Some(ref project_id) = project_id {
                check_project_seat_limits(
                    ctx,
                    project_id,
                    target_user_id.as_deref(),
                    &create_by.props,
                )
                .await?;
            }
        }

        // Reject duplicate (userId, teamId) membership BEFORE counting or creating a user.
        if let (Some(ref uid), Some(ref tid)) = (&target_user_id, &team_id) {
            let mut dup_q = Map::new();
            dup_q.insert("userId".to_string(), Value::String(uid.clone()));
            dup_q.insert("teamId".to_string(), Value::String(tid.clone()));
            let mut dup_sel = Map::new();
            dup_sel.insert("_id".to_string(), Value::Bool(true));
            let dup = ctx
                .service
                .find_by(
                    ctx.table,
                    dup_q,
                    Some(&dup_sel),
                    None,
                    0,
                    1,
                    &InteractionProps::root(),
                    false,
                )
                .await?;
            if !dup.rows.is_empty() {
                return Err(DbError::BadData(
                    TEAM_MEMBER_ALREADY_INVITED_MESSAGE.to_string(),
                ));
            }
        }

        // Only root and master admins may create pre-accepted invitations for users not
        // yet in the project; anyone already accepted in the project is auto-accepted
        // into additional teams.
        let can_create_accepted = create_by.props.is_root || create_by.props.is_master_admin;
        if !can_create_accepted {
            create_by
                .data
                .insert("hasAcceptedInvitation".to_string(), Value::Bool(false));
        }
        if create_by.data.get("hasAcceptedInvitation") != Some(&Value::Bool(true)) {
            if let (Some(ref pid), Some(ref uid)) = (&project_id, &target_user_id) {
                let mut acc_q = Map::new();
                acc_q.insert("projectId".to_string(), Value::String(pid.clone()));
                acc_q.insert("userId".to_string(), Value::String(uid.clone()));
                acc_q.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
                let mut acc_sel = Map::new();
                acc_sel.insert("_id".to_string(), Value::Bool(true));
                let existing_accepted = ctx
                    .service
                    .find_by(
                        ctx.table,
                        acc_q,
                        Some(&acc_sel),
                        None,
                        0,
                        1,
                        &InteractionProps::root(),
                        false,
                    )
                    .await?;
                if !existing_accepted.rows.is_empty() {
                    create_by
                        .data
                        .insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
                }
            }
        }

        // Count the invitation BEFORE creating a placeholder User row, so a refused
        // invitation leaves no orphan account behind (`TeamMemberService.onBeforeCreate`).
        let will_be_accepted =
            create_by.data.get("hasAcceptedInvitation") == Some(&Value::Bool(true));
        let invitation_permit = if !will_be_accepted && may_send_invitation_email(&create_by) {
            if let (Some(ref limits), Some(ref pid), Some(ref addr)) =
                (&self.message_limits, &project_id, &invitation_address)
            {
                Some(
                    limits
                        .assert_project_may_invite(pid, addr)
                        .await
                        .map_err(invitation_limit_refusal)?,
                )
            } else {
                None
            }
        } else {
            None
        };

        // Create a placeholder User account if invited by email and no account exists yet.
        let mut is_new_account = false;
        if target_user_id.is_none() {
            if let Some(ref email) = invited_email {
                let invitee = NewAccount {
                    email,
                    name: invited_name.as_deref(),
                    phone: invited_phone.as_deref(),
                    invited_by: create_by.props.user_id.as_deref(),
                };
                match create_placeholder_invited_user(ctx, invitee).await {
                    Ok(created_id) => {
                        is_new_account = created_id.is_some();
                        target_user_id = created_id;
                    }
                    Err(err) => {
                        if let (Some(ref limits), Some(permit)) =
                            (&self.message_limits, invitation_permit)
                        {
                            limits.give_back_invitation(permit).await;
                        }
                        return Err(err);
                    }
                }
            }
        }

        if let Some(ref uid) = target_user_id {
            create_by
                .data
                .insert("userId".to_string(), Value::String(uid.clone()));
            create_by.data.remove("user");
        }

        if create_by.data.get("hasAcceptedInvitation") == Some(&Value::Bool(true))
            && create_by
                .data
                .get("invitationAcceptedAt")
                .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "invitationAcceptedAt".to_string(),
                Value::String(Utc::now().to_rfc3339()),
            );
        }

        // Keep the invited address on a pending membership (`TeamMemberService.onBeforeCreate`,
        // #10175) so pending invitees are identifiable by the address they were invited at.
        let is_accepted = create_by.data.get("hasAcceptedInvitation") == Some(&Value::Bool(true));
        if !is_accepted {
            if let Some(ref email) = invited_email {
                create_by
                    .data
                    .insert("inviteeEmail".to_string(), Value::String(email.clone()));
            } else {
                create_by.data.remove("inviteeEmail");
            }
        } else {
            create_by.data.remove("inviteeEmail");
        }

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(TeamMemberCreateCarry {
                permit: invitation_permit,
                phone: invited_phone.map(|number| InvitedPhone {
                    number,
                    is_new_account,
                }),
                name: invited_name.filter(|_| invited_email.is_some() && !is_new_account),
            }),
        ))
    }

    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_create: Option<&mut OnCreate>,
        _statement: FailedStatement,
    ) {
        if let Some(ref limits) = self.message_limits {
            if let Some(permit) = on_create
                .and_then(|c| c.carry_forward.take::<TeamMemberCreateCarry>())
                .and_then(|carry| carry.permit)
            {
                limits.give_back_invitation(permit).await;
            }
        }
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let (invitation_permit, invited_phone, invited_name) = on_create
            .carry_forward
            .take::<TeamMemberCreateCarry>()
            .map_or((None, None, None), |carry| {
                (carry.permit, carry.phone, carry.name)
            });
        let project_id = created
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read);
        let user_id = created.get("userId").and_then(ou_db_pg::relation_id::read);
        let is_accepted = created.get("hasAcceptedInvitation") == Some(&Value::Bool(true));

        if (is_accepted || !may_send_invitation_email(&on_create.create_by))
            && self.message_limits.is_some()
        {
            if let (Some(ref limits), Some(permit)) = (&self.message_limits, invitation_permit) {
                limits.give_back_invitation(permit).await;
            }
        }

        if let (Some(ref project_id), Some(ref user_id)) = (&project_id, &user_id) {
            let mut accepted_invitations = 0;
            if is_accepted {
                accepted_invitations =
                    accept_pending_invitations_in_project(&ctx, project_id, user_id).await;
            }
            self.refresh_permissions(user_id, project_id).await;
            if is_accepted {
                if let Err(err) =
                    seed_default_notification_settings_via_service(ctx.service, project_id, user_id)
                        .await
                {
                    warn!(
                        project_id = %project_id,
                        user_id = %user_id,
                        error = %err,
                        "failed to seed default notification settings for accepted team member"
                    );
                }
                open_on_call_time_logs_of_member(&ctx, project_id, user_id).await;
                // Whoever had only invitations until now was no member: they join the project.
                let membership = created
                    .get("_id")
                    .and_then(ou_db_pg::relation_id::read)
                    .filter(|_| accepted_invitations == 0);
                tell_who_joined(&ctx, project_id, user_id, membership.as_deref()).await;
                // A public note waiting for a step that names the team asks them too.
                if let Ok(project) = Uuid::parse_str(project_id.trim()) {
                    self.public_note_approver_reconciler
                        .after_team_members_changed(&[project])
                        .await;
                }
            }
            if let Some(phone) = invited_phone.filter(|it| it.is_new_account || is_accepted) {
                let inviter = &on_create.create_by.props;
                add_invited_phone(ctx, &phone, project_id, user_id, inviter).await;
            }
            if let (Some(name), Some(pool)) = (invited_name, ctx.service.primary_pool()) {
                in_background(name_unclaimed_account(pool.clone(), user_id.clone(), name)).await;
            }
        }

        // Send team invitation email when creating a pending (unaccepted) membership
        // and a live mailer/PG pool is configured (`#14452` F1).
        if !is_accepted && may_send_invitation_email(&on_create.create_by) {
            let env = EnvSource::from_process_env().unwrap_or_default();
            let home_url = hook_home_url(&env);
            let billing_enabled = self
                .billing_enabled
                .unwrap_or_else(|| ctx.service.rbac().is_billing_enabled);
            let live_mail = self.mail_service.clone().or_else(|| {
                ctx.service.primary_pool().map(|pool| {
                    build_hook_mail_service(
                        pool,
                        ctx.service.encryption_secret(),
                        billing_enabled,
                        &env,
                        &home_url,
                    )
                })
            });

            if let Some(mail) = live_mail {
                let mut to_email = extract_wrapped_text(created.get("inviteeEmail"))
                    .or_else(|| {
                        extract_wrapped_text(on_create.create_by.misc_data_props.get("email"))
                    })
                    .map(|e| e.to_ascii_lowercase());
                let mut is_registered = false;

                if let (Some(uid_str), Some(user_table)) = (user_id.as_deref(), find_table("User"))
                {
                    if let Ok(uid) = Uuid::parse_str(uid_str) {
                        let mut sel = Map::new();
                        sel.insert("email".to_string(), Value::Bool(true));
                        sel.insert("password".to_string(), Value::Bool(true));
                        if let Ok(Some(user_row)) = ctx
                            .service
                            .find_one_by_id(user_table, uid, Some(&sel), &InteractionProps::root())
                            .await
                        {
                            if to_email.is_none() {
                                to_email = extract_wrapped_text(user_row.get("email"))
                                    .map(|e| e.to_ascii_lowercase());
                            }
                            is_registered = user_row
                                .get("password")
                                .and_then(Value::as_str)
                                .is_some_and(|p| !p.trim().is_empty());
                        }
                    }
                }

                let sent = if let Some(ref recipient) = to_email {
                    let mut project_name = "OneUptime".to_string();
                    if let (Some(pid_str), Some(project_table)) =
                        (project_id.as_deref(), find_table("Project"))
                    {
                        if let Ok(pid) = Uuid::parse_str(pid_str) {
                            let mut sel = Map::new();
                            sel.insert("name".to_string(), Value::Bool(true));
                            if let Ok(Some(proj_row)) = ctx
                                .service
                                .find_one_by_id(
                                    project_table,
                                    pid,
                                    Some(&sel),
                                    &InteractionProps::root(),
                                )
                                .await
                            {
                                if let Some(name) = extract_wrapped_text(proj_row.get("name")) {
                                    project_name = name;
                                }
                            }
                        }
                    }

                    let inviter_user_id = on_create.create_by.props.user_id.clone().or_else(|| {
                        created
                            .get("createdByUserId")
                            .and_then(ou_db_pg::relation_id::read)
                    });
                    let mut invited_by_name: Option<String> = None;
                    if let (Some(inviter_str), Some(user_table)) =
                        (inviter_user_id.as_deref(), find_table("User"))
                    {
                        if let Ok(inviter_uid) = Uuid::parse_str(inviter_str) {
                            let mut sel = Map::new();
                            sel.insert("name".to_string(), Value::Bool(true));
                            if let Ok(Some(inviter_row)) = ctx
                                .service
                                .find_one_by_id(
                                    user_table,
                                    inviter_uid,
                                    Some(&sel),
                                    &InteractionProps::root(),
                                )
                                .await
                            {
                                invited_by_name = extract_wrapped_text(inviter_row.get("name"));
                            }
                        }
                    }

                    let register_link = if is_registered {
                        format!("{home_url}/accounts")
                    } else {
                        let token_uuid = Uuid::new_v4();
                        let token = token_uuid.to_string();
                        let expires_at =
                            Utc::now() + ChronoDuration::days(INVITATION_SSO_SIGN_IN_EXPIRY_DAYS);
                        if let (Some(pool), Some(uid_str)) =
                            (ctx.service.primary_pool(), user_id.as_deref())
                        {
                            if let Ok(uid) = Uuid::parse_str(uid_str) {
                                let _ = sqlx::query(
                                    r#"INSERT INTO "EmailVerificationToken"
                                       ("_id", "userId", "email", "token", "expires", "version",
                                        "createdByActorType", "createdAt", "updatedAt")
                                       VALUES ($1, $2, $3, $4, $5, 1, 'System', now(), now())"#,
                                )
                                .bind(Uuid::new_v4())
                                .bind(uid)
                                .bind(recipient)
                                .bind(token_uuid)
                                .bind(expires_at)
                                .execute(pool)
                                .await;
                            }
                        }
                        let expires_at_unix = expires_at.timestamp();
                        let secret = ctx.service.encryption_secret();
                        let signing_key = TokenSigningKey::from_encryption_secret(
                            (!secret.is_empty()).then_some(secret),
                        );
                        let signature = sign_expiring_invitation_token(
                            &signing_key,
                            &token,
                            project_id.as_deref().unwrap_or_default(),
                            expires_at_unix,
                        );
                        let encoded_email = utf8_percent_encode(recipient, NON_ALPHANUMERIC);
                        format!(
                            "{home_url}/accounts/register?email={encoded_email}&token={token}&expires={expires_at_unix}&signature={signature}"
                        )
                    };

                    let options = EmailSendOptions {
                        project_id: project_id.clone(),
                        about: EmailAbout {
                            user_id: user_id.clone(),
                            ..EmailAbout::default()
                        },
                        ..EmailSendOptions::default()
                    };
                    let params = TeamInvitationEmail {
                        to_email: recipient,
                        project_name: &project_name,
                        register_link: &register_link,
                        home_url: &home_url,
                        invited_by_name: invited_by_name.as_deref(),
                    };
                    match send_team_member_invitation(&mail, &params, &options).await {
                        Ok(()) => true,
                        Err(err) => {
                            warn!(
                                project_id = ?project_id,
                                user_id = ?user_id,
                                error = %err,
                                "failed to send team member invitation email on TeamMember creation"
                            );
                            false
                        }
                    }
                } else {
                    false
                };
                created.insert("invitationEmailSent".to_string(), Value::Bool(sent));
            }
        }

        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // What the write sets the flag to, read as the write binds it.
        let accepts = update_by
            .data
            .get("hasAcceptedInvitation")
            .and_then(ou_db_pg::query::written_boolean);
        if !update_by.props.is_root && !update_by.props.is_master_admin {
            check_acceptance_change(ctx, &mut update_by, accepts).await?;
        }
        let became_accepted = accepts == Some(true);
        let became_unaccepted = accepts == Some(false);
        let team_changed =
            update_by.data.contains_key("teamId") || update_by.data.contains_key("team");
        let affects_permissions =
            update_by.data.contains_key("hasAcceptedInvitation") || team_changed;
        if became_accepted || affects_permissions {
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            select.insert("projectId".to_string(), Value::Bool(true));
            select.insert("userId".to_string(), Value::Bool(true));
            select.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
            let matched = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let rows: Vec<(String, String, String, bool)> = matched
                .iter()
                .filter_map(|row| {
                    let row_id = row.get("_id").and_then(ou_db_pg::relation_id::read)?;
                    let project_id = row.get("projectId").and_then(ou_db_pg::relation_id::read)?;
                    let user_id = row.get("userId").and_then(ou_db_pg::relation_id::read)?;
                    let was_accepted = row
                        .get("hasAcceptedInvitation")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    Some((row_id, project_id, user_id, was_accepted))
                })
                .collect();
            if !rows.is_empty() {
                return Ok(OnUpdate::with_carry_forward(
                    update_by,
                    CarryForward::new(TeamMemberUpdateCarry {
                        rows,
                        became_accepted,
                        became_unaccepted,
                        team_changed,
                    }),
                ));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let Some(carry) = on_update.carry_forward.take::<TeamMemberUpdateCarry>() else {
            return Ok(());
        };
        let updated_set: HashSet<String> = updated_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        let mut approver_change_projects: BTreeSet<Uuid> = BTreeSet::new();
        for &(ref row_id, ref project_id, ref user_id, was_accepted) in &carry.rows {
            if !updated_set.contains(&row_id.to_ascii_lowercase()) {
                continue;
            }
            let eligibility_changed = (carry.became_accepted && !was_accepted)
                || (carry.became_unaccepted && was_accepted)
                || (carry.team_changed && (was_accepted || carry.became_accepted));
            if eligibility_changed {
                approver_change_projects.extend(Uuid::parse_str(project_id.trim()).ok());
            }
            let key = (
                project_id.to_ascii_lowercase(),
                user_id.to_ascii_lowercase(),
            );
            if !seen.insert(key) {
                continue;
            }
            let joins = carry.joins_project(&ctx, project_id, user_id).await;
            if carry.became_accepted {
                accept_pending_invitations_in_project(&ctx, project_id, user_id).await;
            }
            self.refresh_permissions(user_id, project_id).await;
            if carry.became_accepted {
                if let Err(err) =
                    seed_default_notification_settings_via_service(ctx.service, project_id, user_id)
                        .await
                {
                    warn!(
                        project_id = %project_id,
                        user_id = %user_id,
                        error = %err,
                        "failed to seed default notification settings on invitation acceptance"
                    );
                }
                open_on_call_time_logs_of_member(&ctx, project_id, user_id).await;
            }
            if joins {
                tell_who_joined(&ctx, project_id, user_id, None).await;
            }
        }
        // The notes waiting for a step that names one of these teams ask who is in it now.
        self.public_note_approver_reconciler
            .after_team_members_changed(&Vec::from_iter(approver_change_projects))
            .await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("userId".to_string(), Value::Bool(true));
        select.insert("teamId".to_string(), Value::Bool(true));
        select.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let snapshots: Vec<DeletedTeamMemberSnapshot> = rows
            .into_iter()
            .filter_map(|row| {
                let id = row.get("_id").and_then(ou_db_pg::relation_id::read)?;
                let project_id = row.get("projectId").and_then(ou_db_pg::relation_id::read)?;
                let user_id = row.get("userId").and_then(ou_db_pg::relation_id::read)?;
                let team_id = row.get("teamId").and_then(ou_db_pg::relation_id::read);
                let has_accepted_invitation = row
                    .get("hasAcceptedInvitation")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Some(DeletedTeamMemberSnapshot {
                    id,
                    project_id,
                    user_id,
                    team_id,
                    has_accepted_invitation,
                })
            })
            .collect();

        // Enforce SCIM Push Groups lock and `Team.shouldHaveAtLeastOneMember` (#14487 Finding 3).
        if !snapshots.is_empty() {
            let mut scim_cache: HashMap<String, bool> = HashMap::new();
            let mut project_ids: Vec<String> = Vec::new();
            for snap in &snapshots {
                let key = snap.project_id.to_ascii_lowercase();
                if let Entry::Vacant(entry) = scim_cache.entry(key) {
                    let enabled = is_scim_push_groups_enabled(
                        &ctx,
                        &snap.project_id,
                        self.enterprise_features.as_deref(),
                    )
                    .await?;
                    entry.insert(enabled);
                    project_ids.push(snap.project_id.clone());
                }
            }
            if !delete_by.props.is_root {
                for pid in &project_ids {
                    if scim_cache
                        .get(&pid.to_ascii_lowercase())
                        .copied()
                        .unwrap_or(false)
                    {
                        return Err(DbError::BadData(
                            SCIM_PUSH_GROUPS_DELETE_MEMBER_MESSAGE.to_string(),
                        ));
                    }
                }
            }
            // A removal lifts the team's blocks from whoever stays.
            assert_remover_may_lift_blocks(&ctx, &snapshots, &delete_by.props).await?;
            assert_teams_keep_required_member(&ctx, &snapshots, &scim_cache).await?;
        }

        if snapshots.is_empty() {
            Ok(OnDelete::new(delete_by))
        } else {
            Ok(OnDelete::with_carry_forward(
                delete_by,
                CarryForward::new(TeamMemberDeleteCarry(snapshots)),
            ))
        }
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(TeamMemberDeleteCarry(snapshots)) =
            on_delete.carry_forward.take::<TeamMemberDeleteCarry>()
        else {
            return Ok(());
        };
        // Only the memberships this delete removed: another may have taken some before it.
        let deleted: HashSet<String> = deleted_ids.iter().map(Uuid::to_string).collect();
        let removed: Vec<DeletedTeamMemberSnapshot> = snapshots
            .into_iter()
            .filter(|member| deleted.contains(&member.id.to_ascii_lowercase()))
            .collect();

        if let Some(pool) = ctx.service.primary_pool() {
            for member in &removed {
                if let Some(team_id) = member.team_id.as_deref() {
                    end_on_call_time_logs_for_team(
                        pool,
                        &member.project_id,
                        &member.user_id,
                        team_id,
                    )
                    .await;
                }
            }
        }

        // The notes waiting for a step that names one of these teams no longer ask them.
        let approver_projects: BTreeSet<Uuid> = removed
            .iter()
            .filter(|member| member.has_accepted_invitation)
            .filter_map(|member| Uuid::parse_str(member.project_id.trim()).ok())
            .collect();
        self.public_note_approver_reconciler
            .after_team_members_changed(&Vec::from_iter(approver_projects))
            .await;

        // Each person of each project once, however many of their memberships went, and whether
        // one of those was accepted.
        let mut leavers: BTreeMap<(String, String), bool> = BTreeMap::new();
        for member in &removed {
            let was_member = leavers
                .entry((
                    member.user_id.to_ascii_lowercase(),
                    member.project_id.to_ascii_lowercase(),
                ))
                .or_default();
            *was_member |= member.has_accepted_invitation;
        }
        // Everybody's permissions first: nothing in one person's cleanup below may leave another
        // with what the membership that went let them do.
        for (user_id, project_id) in leavers.keys() {
            self.refresh_permissions(user_id, project_id).await;
        }
        for ((user_id, project_id), had_accepted_membership) in &leavers {
            leave_project(
                ctx.service,
                &self.schedule_roster_refresher,
                user_id,
                project_id,
                *had_accepted_membership,
            )
            .await;
        }
        // Whoever stays in the project hears which on-call policies no longer page them.
        if let Some(pool) = ctx.service.primary_pool() {
            for (project, leavers) in leavers_of_teams(&removed) {
                tell_who_left(pool, project, leavers).await;
            }
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// Node's `TeamMemberService.onBeforeUpdate`, for a caller who is neither OneUptime itself nor a
/// master admin. A membership is left through its delete, which takes away what it gave - its
/// notification settings, its on-call places, calendar feeds and cached permissions - and a
/// write that marks it not accepted would skip all of that: refused, whether it was accepted or
/// not. And an invitation is accepted by the person invited alone, as an accepted membership is
/// created only for oneself: the inviter's permission to change memberships, and `CurrentUser`
/// on the column, which every signed-in person holds, would otherwise let anyone pull somebody
/// into the project, and into whatever its teams grant, without them ever agreeing. The rows
/// the acceptance writes are read as the caller may write them, and the update held to them.
pub(super) async fn check_acceptance_change(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    accepts: Option<bool>,
) -> Result<(), DbError> {
    if accepts == Some(false) {
        return Err(DbError::NotAuthorized(
            TEAM_MEMBER_LEAVE_THROUGH_DELETE_MESSAGE.to_string(),
        ));
    }
    if accepts != Some(true) && !update_by.data.contains_key("invitationAcceptedAt") {
        return Ok(());
    }
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("userId".to_string(), Value::Bool(true)),
    ]);
    let memberships = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let caller = update_by.props.user_id.as_deref();
    let accepts_for_another = memberships.iter().any(|membership| {
        let invited = membership.get("userId").and_then(relation_id::read);
        !matches!(
            (caller, invited.as_deref()),
            (Some(caller), Some(invited)) if caller.eq_ignore_ascii_case(invited)
        )
    });
    if accepts_for_another {
        return Err(DbError::NotAuthorized(
            TEAM_MEMBER_ONLY_INVITEE_ACCEPTS_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

impl TeamMemberUpdateCarry {
    /// Whether `user_id` joins `project_id` with the invitations this update accepts. Asked before
    /// the others they have there are accepted too.
    async fn joins_project(&self, ctx: &HookContext<'_>, project_id: &str, user_id: &str) -> bool {
        let (true, Some(pool), Ok(project), Ok(user)) = (
            self.became_accepted,
            ctx.service.primary_pool(),
            Uuid::parse_str(project_id.trim()),
            Uuid::parse_str(user_id.trim()),
        ) else {
            return false;
        };
        let accepted: Vec<Uuid> = self
            .rows
            .iter()
            .filter(|(_, of_project, of_user, was_accepted)| {
                !was_accepted
                    && of_project.eq_ignore_ascii_case(project_id)
                    && of_user.eq_ignore_ascii_case(user_id)
            })
            .filter_map(|(id, ..)| Uuid::parse_str(id.trim()).ok())
            .collect();
        joins_with(pool, project, user, &accepted).await
    }
}

/// Tells somebody who is a member now, through the settings they have by now, which on-call
/// policies page them from now on. `membership` is the one of a team that they were given without
/// an invitation.
async fn tell_who_joined(
    ctx: &HookContext<'_>,
    project_id: &str,
    user_id: &str,
    membership: Option<&str>,
) {
    if let (Some(pool), Ok(project_id), Ok(user_id)) = (
        ctx.service.primary_pool(),
        Uuid::parse_str(project_id.trim()),
        Uuid::parse_str(user_id.trim()),
    ) {
        let joined = MemberJoined {
            project_id,
            user_id,
            membership_id: membership.and_then(|id| Uuid::parse_str(id.trim()).ok()),
        };
        joined.queue(pool).await;
    }
}

/// Who left which teams of each project, of the memberships a delete `removed`: an invitation
/// that was taken back paged nobody.
fn leavers_of_teams(removed: &[DeletedTeamMemberSnapshot]) -> BTreeMap<Uuid, Vec<Leaver>> {
    let mut projects: BTreeMap<Uuid, Vec<Leaver>> = BTreeMap::new();
    for member in removed.iter().filter(|it| it.has_accepted_invitation) {
        let id = |text: &str| Uuid::parse_str(text.trim()).ok();
        let (Some(project), Some(user_id), Some(team)) = (
            id(&member.project_id),
            id(&member.user_id),
            member.team_id.as_deref().and_then(id),
        ) else {
            continue;
        };
        let leavers = projects.entry(project).or_default();
        match leavers.iter_mut().find(|leaver| leaver.user_id == user_id) {
            Some(leaver) => leaver.team_ids.push(team),
            None => leavers.push(Leaver {
                user_id,
                team_ids: vec![team],
            }),
        }
    }
    projects
}

/// Accepts every remaining pending `TeamMember` invitation for `(user_id, project_id)`
/// (`TeamMemberService.acceptPendingInvitationsInProject`): how many. Best effort: logs on error.
async fn accept_pending_invitations_in_project(
    ctx: &HookContext<'_>,
    project_id: &str,
    user_id: &str,
) -> u64 {
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    query.insert("userId".to_string(), Value::String(user_id.to_string()));
    query.insert("hasAcceptedInvitation".to_string(), Value::Bool(false));

    let mut data = Map::new();
    data.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
    data.insert(
        "invitationAcceptedAt".to_string(),
        Value::String(Utc::now().to_rfc3339()),
    );

    let mut update_by = UpdateBy::new(query, data, InteractionProps::root_no_hooks());
    update_by.limit = ou_wire::LIMIT_PER_PROJECT;
    match ctx.service.update_by(ctx.table, update_by).await {
        Ok(accepted) => accepted,
        Err(err) => {
            warn!(
                project_id = %project_id,
                user_id = %user_id,
                error = %err,
                "failed to accept sibling pending TeamMember invitations in project"
            );
            0
        }
    }
}

/// Opens missing `OnCallDutyPolicyTimeLog` entries for every escalation rule that now pages
/// `(project_id, user_id)` — by direct user, accepted team, or current roster schedule
/// (`EscalationRuleReach.openTimeLogsOfMember`). A rule of an archived policy pages nobody.
/// Best effort: logs on error.
async fn open_on_call_time_logs_of_member(ctx: &HookContext<'_>, project_id: &str, user_id: &str) {
    let Some(pool) = ctx.service.primary_pool() else {
        return;
    };
    let (Ok(pid), Ok(uid)) = (Uuid::parse_str(project_id), Uuid::parse_str(user_id)) else {
        return;
    };

    // 1. Accepted team memberships in this project (must be a member of the project).
    let accepted_teams: Vec<(Option<Uuid>,)> = match sqlx::query_as(
        r#"SELECT "teamId"
           FROM "TeamMember"
           WHERE "projectId" = $1
             AND "userId" = $2
             AND "hasAcceptedInvitation" = true
             AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            warn!(project_id = %project_id, user_id = %user_id, error = %err, "failed reading accepted memberships for on-call time logs");
            return;
        }
    };
    if accepted_teams.is_empty() {
        return;
    }
    let team_ids: Vec<Uuid> = accepted_teams.into_iter().filter_map(|(t,)| t).collect();

    // Collect (policy_id, rule_id, team_id, schedule_id) paths to ensure open.
    let mut paths: Vec<(Uuid, Uuid, Option<Uuid>, Option<Uuid>)> = Vec::new();

    // 2a. Direct user escalation rules.
    if let Ok(user_rules) = sqlx::query_as::<_, (Uuid, Uuid)>(
        r#"SELECT r."onCallDutyPolicyId", r."onCallDutyPolicyEscalationRuleId"
           FROM "OnCallDutyPolicyEscalationRuleUser" r
           JOIN "OnCallDutyPolicy" p
             ON p."_id" = r."onCallDutyPolicyId" AND NOT p."isArchived"
           WHERE r."projectId" = $1 AND r."userId" = $2 AND r."deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .fetch_all(pool)
    .await
    {
        for (policy_id, rule_id) in user_rules {
            paths.push((policy_id, rule_id, None, None));
        }
    }

    // 2b. Team escalation rules for accepted teams.
    if !team_ids.is_empty() {
        if let Ok(team_rules) = sqlx::query_as::<_, (Uuid, Uuid, Uuid)>(
            r#"SELECT r."onCallDutyPolicyId", r."onCallDutyPolicyEscalationRuleId", r."teamId"
               FROM "OnCallDutyPolicyEscalationRuleTeam" r
               JOIN "OnCallDutyPolicy" p
                 ON p."_id" = r."onCallDutyPolicyId" AND NOT p."isArchived"
               WHERE r."projectId" = $1
                 AND r."teamId" = ANY($2::uuid[])
                 AND r."deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(&team_ids)
        .fetch_all(pool)
        .await
        {
            for (policy_id, rule_id, team_id) in team_rules {
                paths.push((policy_id, rule_id, Some(team_id), None));
            }
        }
    }

    // 2c. Schedule escalation rules where user is currently on roster (and !pageNextInRotation).
    if let Ok(sched_rules) = sqlx::query_as::<_, (Uuid, Uuid, Uuid)>(
        r#"SELECT r."onCallDutyPolicyId",
                  r."onCallDutyPolicyEscalationRuleId",
                  r."onCallDutyPolicyScheduleId"
           FROM "OnCallDutyPolicyEscalationRuleSchedule" r
           JOIN "OnCallDutyPolicy" p
             ON p."_id" = r."onCallDutyPolicyId" AND NOT p."isArchived"
           JOIN "OnCallDutyPolicySchedule" s
             ON s."_id" = r."onCallDutyPolicyScheduleId"
           WHERE r."projectId" = $1
             AND s."projectId" = $1
             AND s."currentUserIdOnRoster" = $2
             AND COALESCE(r."pageNextInRotation", false) = false
             AND r."deletedAt" IS NULL
             AND s."deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .fetch_all(pool)
    .await
    {
        for (policy_id, rule_id, schedule_id) in sched_rules {
            paths.push((policy_id, rule_id, None, Some(schedule_id)));
        }
    }

    if paths.is_empty() {
        return;
    }

    let starts_at = Utc::now();
    let mut seen_paths: HashSet<(Uuid, Uuid, Option<Uuid>, Option<Uuid>)> = HashSet::new();
    for path in paths {
        if !seen_paths.insert(path) {
            continue;
        }
        let (policy_id, rule_id, team_id, schedule_id) = path;
        let already_open: Result<Option<(Uuid,)>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "_id"
               FROM "OnCallDutyPolicyTimeLog"
               WHERE "projectId" = $1
                 AND "onCallDutyPolicyId" = $2
                 AND "onCallDutyPolicyEscalationRuleId" = $3
                 AND "userId" = $4
                 AND "endsAt" IS NULL
                 AND "teamId" IS NOT DISTINCT FROM $5
                 AND "onCallDutyPolicyScheduleId" IS NOT DISTINCT FROM $6
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(policy_id)
        .bind(rule_id)
        .bind(uid)
        .bind(team_id)
        .bind(schedule_id)
        .fetch_optional(pool)
        .await;

        match already_open {
            Ok(Some(_)) => continue,
            Ok(None) => {
                let id = Uuid::new_v4();
                match sqlx::query(
                    r#"INSERT INTO "OnCallDutyPolicyTimeLog"
                       ("_id", "version", "projectId", "onCallDutyPolicyId",
                        "onCallDutyPolicyEscalationRuleId", "userId", "teamId",
                        "onCallDutyPolicyScheduleId", "startsAt", "createdByActorType",
                        "createdAt", "updatedAt")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'System', now(), now())"#,
                )
                .bind(id)
                .bind(pid)
                .bind(policy_id)
                .bind(rule_id)
                .bind(uid)
                .bind(team_id)
                .bind(schedule_id)
                .bind(starts_at)
                .execute(pool)
                .await
                {
                    Ok(_) => {
                        ctx.service
                            .announce_insert("OnCallDutyPolicyTimeLog", &[id])
                            .await;
                    }
                    Err(err) => warn!(
                        project_id = %project_id,
                        user_id = %user_id,
                        policy_id = %policy_id,
                        rule_id = %rule_id,
                        error = %err,
                        "failed to open OnCallDutyPolicyTimeLog on member join"
                    ),
                }
            }
            Err(err) => {
                warn!(
                    project_id = %project_id,
                    user_id = %user_id,
                    error = %err,
                    "failed checking existing OnCallDutyPolicyTimeLog on member join"
                );
            }
        }
    }
}

/// Whether SCIM Push Groups manages the project's teams now: a SCIM connection of it pushes
/// groups, and SCIM works on this server (`isSCIMPushGroupsEnabled`). On the Community Edition, or
/// once the license no longer covers SCIM, no identity provider can change the teams any more, and
/// they would stay as they are for good: people change them again. A license that could not be read
/// changes nothing (`EnterpriseFeatures::is_feature_active`), and neither does a caller that was
/// given no `enterprise_features`: the teams stay the identity provider's.
pub(super) async fn is_scim_push_groups_enabled(
    ctx: &HookContext<'_>,
    project_id: &str,
    enterprise_features: Option<&dyn EnterpriseFeatures>,
) -> Result<bool, DbError> {
    if enterprise_features.is_some_and(|features| !features.is_feature_active(SCIM_FEATURE)) {
        return Ok(false);
    }
    let Some(scim_table) = find_table("ProjectSCIM") else {
        return Ok(false);
    };
    let mut q = Map::new();
    q.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    q.insert("enablePushGroups".to_string(), Value::Bool(true));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let found = ctx
        .service
        .find_by(
            scim_table,
            q,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(!found.rows.is_empty())
}

/// Enforces `Team.shouldHaveAtLeastOneMember` across every team touched by `snapshots`
/// (matching Node's `TeamMemberService.onBeforeDelete` and `projects::enforce_team_minimum_member_invariant`).
pub(super) async fn assert_teams_keep_required_member(
    ctx: &HookContext<'_>,
    snapshots: &[DeletedTeamMemberSnapshot],
    scim_cache: &HashMap<String, bool>,
) -> Result<(), DbError> {
    let Some(team_table) = find_table("Team") else {
        return Ok(());
    };
    let mut accepted_removed_by_team: HashMap<String, (String, String, usize)> = HashMap::new();
    for snap in snapshots {
        if !snap.has_accepted_invitation {
            continue;
        }
        let Some(ref team_id) = snap.team_id else {
            continue;
        };
        let key = team_id.to_ascii_lowercase();
        let entry = accepted_removed_by_team
            .entry(key)
            .or_insert_with(|| (team_id.clone(), snap.project_id.clone(), 0));
        entry.2 += 1;
    }

    for (team_id, project_id, removed_count) in accepted_removed_by_team.into_values() {
        let mut tq = Map::new();
        tq.insert("_id".to_string(), Value::String(team_id.clone()));
        let mut tsel = Map::new();
        tsel.insert("_id".to_string(), Value::Bool(true));
        tsel.insert("shouldHaveAtLeastOneMember".to_string(), Value::Bool(true));
        let team_row = ctx
            .service
            .find_by(
                team_table,
                tq,
                Some(&tsel),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next();
        let requires_one = team_row
            .as_ref()
            .and_then(|r| r.get("shouldHaveAtLeastOneMember"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !requires_one {
            continue;
        }
        let managed_by_scim = scim_cache
            .get(&project_id.to_ascii_lowercase())
            .copied()
            .unwrap_or(false);
        if managed_by_scim {
            continue;
        }
        let mut mq = Map::new();
        mq.insert("teamId".to_string(), Value::String(team_id));
        mq.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
        let mut msel = Map::new();
        msel.insert("_id".to_string(), Value::Bool(true));
        let current_accepted = ctx
            .service
            .find_by(
                ctx.table,
                mq,
                Some(&msel),
                None,
                0,
                10_000,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows
            .len();
        if current_accepted.saturating_sub(removed_count) < 1 {
            return Err(DbError::BadData(
                TEAM_MEMBER_ONE_MEMBER_REQUIRED_MESSAGE.to_string(),
            ));
        }
    }
    Ok(())
}

async fn resolve_invited_user_and_address(
    ctx: HookContext<'_>,
    data: &Map<String, Value>,
    invited_email: Option<&str>,
) -> Result<(Option<String>, Option<String>), DbError> {
    let mut target_user_id = data
        .get("userId")
        .and_then(ou_db_pg::relation_id::read)
        .or_else(|| data.get("user").and_then(ou_db_pg::relation_id::read));

    let mut invitation_address = invited_email.map(ToString::to_string);
    if target_user_id.is_none() {
        if let Some(email) = invited_email {
            if let Some(user_table) = find_table("User") {
                let mut uq = Map::new();
                uq.insert("email".to_string(), Value::String(email.to_string()));
                let mut uselect = Map::new();
                uselect.insert("_id".to_string(), Value::Bool(true));
                if let Some(user_row) = ctx
                    .service
                    .find_by(
                        user_table,
                        uq,
                        Some(&uselect),
                        None,
                        0,
                        1,
                        &InteractionProps::root(),
                        false,
                    )
                    .await?
                    .rows
                    .into_iter()
                    .next()
                {
                    target_user_id = user_row.get("_id").and_then(ou_db_pg::relation_id::read);
                }
            }
        }
    } else if invitation_address.is_none() {
        // A person picked by id is counted by their account's address, the same way.
        if let (Some(uid_str), Some(user_table)) = (target_user_id.as_deref(), find_table("User")) {
            if let Ok(uid) = Uuid::parse_str(uid_str) {
                let mut uselect = Map::new();
                uselect.insert("email".to_string(), Value::Bool(true));
                if let Ok(Some(user_row)) = ctx
                    .service
                    .find_one_by_id(user_table, uid, Some(&uselect), &InteractionProps::root())
                    .await
                {
                    invitation_address =
                        extract_wrapped_text(user_row.get("email")).map(|e| e.to_ascii_lowercase());
                }
            }
        }
    }
    Ok((target_user_id, invitation_address))
}

async fn check_project_seat_limits(
    ctx: HookContext<'_>,
    project_id: &str,
    target_user_id: Option<&str>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let Some(project_table) = find_table("Project") else {
        return Ok(());
    };
    let mut pq = Map::new();
    pq.insert("_id".to_string(), Value::String(project_id.to_string()));
    let mut pselect = Map::new();
    pselect.insert("_id".to_string(), Value::Bool(true));
    pselect.insert("seatLimit".to_string(), Value::Bool(true));
    pselect.insert("planName".to_string(), Value::Bool(true));
    pselect.insert("paymentProviderPlanId".to_string(), Value::Bool(true));

    let project_opt = if let Ok(pid) = Uuid::parse_str(project_id) {
        ctx.service
            .find_one_by_id(
                project_table,
                pid,
                Some(&pselect),
                &InteractionProps::root(),
            )
            .await?
    } else {
        ctx.service
            .find_by(
                project_table,
                pq,
                Some(&pselect),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next()
    };
    let Some(project) = project_opt else {
        return Ok(());
    };
    let seat_limit = read_i64_field(&project, "seatLimit")
        .filter(|&n| n > 0)
        .and_then(|n| usize::try_from(n).ok());
    let is_free_plan = is_free_plan_for_team_member(&project, props);
    if seat_limit.is_none() && !is_free_plan {
        return Ok(());
    }

    let mut mq = Map::new();
    mq.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut mselect = Map::new();
    mselect.insert("_id".to_string(), Value::Bool(true));
    mselect.insert("userId".to_string(), Value::Bool(true));
    let existing = ctx
        .service
        .find_by(
            ctx.table,
            mq,
            Some(&mselect),
            None,
            0,
            10_000,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows;

    let mut distinct_users: HashSet<String> = HashSet::new();
    for row in &existing {
        if let Some(uid) = row.get("userId").and_then(ou_db_pg::relation_id::read) {
            distinct_users.insert(uid.to_ascii_lowercase());
        }
    }

    let already_counted =
        target_user_id.is_some_and(|uid| distinct_users.contains(&uid.to_ascii_lowercase()));

    if !already_counted {
        let people = distinct_users.len();
        if seat_limit.is_some_and(|limit| people >= limit) {
            return Err(DbError::BadData(
                TEAM_MEMBER_LIMIT_REACHED_MESSAGE.to_string(),
            ));
        }
        if is_free_plan && people >= ALLOWED_PEOPLE_IN_FREE_PLAN {
            return Err(DbError::BadData(
                TEAM_MEMBER_LIMIT_REACHED_FOR_FREE_PLAN_MESSAGE.to_string(),
            ));
        }
    }
    Ok(())
}

/// The account of an invited person who has none.
struct NewAccount<'a> {
    email: &'a str,
    name: Option<&'a str>,
    phone: Option<&'a str>,
    invited_by: Option<&'a str>,
}

async fn create_placeholder_invited_user(
    ctx: HookContext<'_>,
    account: NewAccount<'_>,
) -> Result<Option<String>, DbError> {
    let NewAccount { email, name, .. } = account;
    let Some(user_table) = find_table("User") else {
        return Ok(None);
    };
    let mut user_data = Map::new();
    user_data.insert("email".to_string(), Value::String(email.to_string()));
    user_data.insert("isEmailVerified".to_string(), Value::Bool(false));
    user_data.insert("isMasterAdmin".to_string(), Value::Bool(false));
    if let Some(name) = name {
        user_data.insert("name".to_string(), Value::String(name.to_string()));
    }
    if let Some(phone) = account.phone {
        user_data.insert("companyPhoneNumber".to_string(), json!(phone));
        let typed_by_admin = "isCompanyPhoneNumberAddedByAdmin".to_string();
        user_data.insert(typed_by_admin, Value::Bool(true));
    }
    if let Some(inviter) = account.invited_by {
        user_data.insert("createdByUserId".to_string(), json!(inviter));
    }
    let slug_base: String = name
        .unwrap_or_else(|| email.split('@').next().unwrap_or("user"))
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    let rand_suffix = Uuid::new_v4().simple().to_string();
    let slug = if slug_base.is_empty() {
        format!("user-{}", &rand_suffix[..10])
    } else {
        format!("{slug_base}-{}", &rand_suffix[..10])
    };
    user_data.insert("slug".to_string(), Value::String(slug));
    let created_user = ctx
        .service
        .create_with(
            user_table,
            CreateBy::new(user_data, InteractionProps::root()),
        )
        .await?
        .record;
    Ok(created_user
        .get("_id")
        .and_then(ou_db_pg::relation_id::read))
}
