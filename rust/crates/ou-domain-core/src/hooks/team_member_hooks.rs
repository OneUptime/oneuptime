//! TeamMemberHooks and membership/invitation lifecycle.

use super::invitation_emails::{
    is_accepted, is_in_project, named_address, Invitee, PlannedInvitation,
};
use super::invited_name::name_unclaimed_account;
use super::invited_phone::{add_invited_phone, read_invited_phone, InvitedPhone};
use super::required_team_member::KeptTeamMember;
use super::*;
use crate::project_defaults::WhoLeft;
use crate::set_up_with_record::MembershipSetUp;
use ou_auth::joined_and_left::TeamsLeft;
use ou_db_pg::hooks::people_limit::ProjectPeopleLimit;
use ou_db_pg::owned_scope::owned_only_team_ids_for_permissions;
use ou_db_pg::{effective_column_permissions, DatabaseRequestType, PostgresErrorTranslator};
use ou_model_hooks::account_addresses::cloud_account_refusal;
use ou_model_hooks::global_config::adds_without_invitation;
use ou_model_hooks::on_call_now::ON_CALL_FOR_RULES;
use ou_model_hooks::state_changes::in_background;
use sqlx::AssertSqlSafe;

/// Refusal when a caller whose `inviteeName` update grant is scoped to Owned tries to rename
/// an invitee on a team they do not own (Node's `TeamMemberService.onBeforeUpdate`).
const TEAM_MEMBER_UPDATE_REFUSED_MESSAGE: &str =
    "You do not have permission to update this team member.";

/// SCIM, as a license names it (Node's `EnterpriseFeature.SCIM`).
pub(crate) const SCIM_FEATURE: &str = "scim";

/// `TeamMember`'s Community hooks (Node's `TeamMemberService`):
/// - Resolves `miscDataProps.email` (or `inviteeEmail`) to an existing or newly
///   created placeholder `User`, stamping `userId` before insert.
/// - Enforces duplicate `(userId, teamId)` rejection, `Project.seatLimit`, and
///   the Free-plan 1-seat cap when billing is enabled (#14332).
/// - When billing is enabled, makes no account at an address that may not sign up either.
/// - Auto-accepts invitations for users who already hold an accepted membership
///   in the project, and everybody's while a self-hosted server adds people without an
///   invitation (#14611); otherwise forces `hasAcceptedInvitation = false` for non-root
///   / non-master-admin callers.
/// - Refreshes cached user permissions via [`PermissionRefreshRelay`] on create,
///   update, and delete.
/// - Sets whoever becomes a member of the project up to be paged, in the transaction
///   that writes the membership ([`MembershipSetUp`]).
#[derive(Clone, Default)]
pub struct TeamMemberHooks {
    pub(super) billing_enabled: Option<bool>,
    pub(super) permissions: PermissionRefreshRelay,
    pub(super) mail: HookMail,
    pub(super) message_limits: Option<Arc<MessageLimits>>,
    pub(super) invitation_windows: Option<Arc<dyn ChallengeStore>>,
    pub(super) enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
    pub(super) public_note_approver_reconciler: PublicNoteApproverReconcilerRelay,
    pub(super) schedule_roster_refresher: ScheduleRosterRefresherRelay,
}

impl std::fmt::Debug for TeamMemberHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TeamMemberHooks")
            .field("billing_enabled", &self.billing_enabled)
            .field("mail", &self.mail)
            .field("has_message_limits", &self.message_limits.is_some())
            .field("has_invitation_windows", &self.invitation_windows.is_some())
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
    #[cfg(any(test, feature = "testkit"))]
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
        self.mail = HookMail::given(mail_service);
        self
    }

    /// Sends invitations with what `mail` names.
    pub(super) fn with_hook_mail(mut self, mail: HookMail) -> Self {
        self.mail = mail;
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

    /// Whether whoever `props` adds to a team joins at once, without an invitation to accept
    /// ([`adds_without_invitation`]). OneUptime's own memberships say themselves who has joined.
    async fn joins_at_once(
        &self,
        ctx: &HookContext<'_>,
        props: &InteractionProps,
    ) -> Result<bool, DbError> {
        if props.is_root || self.is_billing_enabled(ctx) {
            return Ok(false);
        }
        adds_without_invitation(ctx.service).await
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

#[derive(Default)]
pub(super) struct TeamMemberCreateCarry {
    invitation: Option<PlannedInvitation>,
    pub(super) phone: Option<InvitedPhone>,
    /// The name typed for an account that was there already.
    pub(super) name: Option<String>,
}

/// Where the emails hooks send link to: the server's own address.
pub(crate) fn hook_home_url(env: &EnvSource) -> String {
    let protocol = env.http_protocol();
    let host = env
        .get_non_empty("HOST")
        .unwrap_or_else(|| "localhost".to_string());
    format!("{protocol}://{}", host.trim_end_matches('/'))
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

impl DeletedTeamMemberSnapshot {
    /// Whose it is, and of which project.
    fn person_and_project(&self) -> Option<(Uuid, Uuid)> {
        let id = |text: &str| Uuid::parse_str(text.trim()).ok();
        Some((id(&self.user_id)?, id(&self.project_id)?))
    }
}

/// Taking someone out of a team lifts its blocks from them (Node's
/// `TeamMemberService.assertRemoverMayLiftBlocks`): a block on one team wins over an allow on
/// another, so once a person is out of a team that blocks a permission, what their other
/// teams allow reaches what the block took away. Whoever removes a membership - the person
/// leaving included - could grant every block row of its team, or the removal is refused before
/// anything is removed. An invitation that waits weighs as much as a membership: whoever is rid
/// of the one that blocks would join through the other. Asked only where a block is lifted from
/// someone who keeps another row of the project once these go, or who was in it and comes back by
/// themselves ([`comes_back_without`]); nothing is refused to whoever may hand on every
/// permission (OneUptime's own removals, a master admin, a Project Owner).
pub(super) async fn assert_remover_may_lift_blocks(
    hooks: &TeamMemberHooks,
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
    let mut comes_back: HashMap<&str, bool> = HashMap::new();
    // The teams whose blocks are lifted from someone, by project and by whether that someone
    // is the remover, leaving.
    let mut lifted: BTreeMap<(String, bool), Vec<String>> = BTreeMap::new();
    for member in members {
        let Some(team_id) = member.team_id.as_deref() else {
            continue;
        };
        let key = person(member);
        let keeps = match keeps_membership.get(&key) {
            Some(keeps) => *keeps,
            None => {
                let removed = removed_by_person.get(&key).cloned().unwrap_or_default();
                let query = json!({
                    "userId": member.user_id, "projectId": member.project_id,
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
        let is_lifted = match comes_back.get(team_id) {
            _ if keeps => true,
            _ if !member.has_accepted_invitation => false,
            Some(comes_back) => *comes_back,
            None => {
                let is_back = comes_back_without(
                    ctx.service.primary_pool(),
                    &member.project_id,
                    team_id,
                    hooks.enterprise_features.as_deref(),
                    hooks.is_billing_enabled(ctx),
                )
                .await?;
                comes_back.insert(team_id, is_back);
                is_back
            }
        };
        if !is_lifted {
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

/// The memberships a delete removes, and who leaves a project with them.
pub(super) struct TeamMemberDeleteCarry(Vec<DeletedTeamMemberSnapshot>, Arc<WhoLeft>);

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

/// Cleans an invited person's name (`TeamMemberService.toInviteeName`): trims outer whitespace,
/// keeps at most 100 characters, trims any trailing whitespace left by the cut, and returns
/// `None` when nothing remains.
fn to_invitee_name(val: Option<&Value>) -> Option<String> {
    let raw = match val? {
        Value::String(s) => s.as_str(),
        Value::Object(obj) => obj.get("value").and_then(Value::as_str)?,
        _ => return None,
    };
    let cut: String = raw.trim().chars().take(100).collect();
    let cleaned = cut.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_string())
}

/// Whether the Free plan's one person holds a membership in `project`: it is on that plan, and the
/// caller is no server admin, whom no plan holds.
fn is_held_to_free_plan(project: &PgRow, props: &InteractionProps) -> bool {
    if props.is_master_admin {
        return false;
    }
    if props.current_plan == Some(PlanType::Free) {
        return true;
    }
    let text = |column| project.get(column).and_then(Value::as_str);
    SubscriptionPlans::from_env(std::env::vars())
        .is_on_free_plan(text("planName"), text("paymentProviderPlanId"))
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

        let invited_email = named_address(&create_by);

        let invited_name = extract_wrapped_text(create_by.misc_data_props.get("name"));
        let explicit_invitee_name = to_invitee_name(create_by.data.get("inviteeName"));
        let fallback_invitee_name = to_invitee_name(create_by.misc_data_props.get("name"));
        match explicit_invitee_name.or(fallback_invitee_name) {
            Some(clean) => {
                create_by
                    .data
                    .insert("inviteeName".to_string(), Value::String(clean));
            }
            None if create_by.data.contains_key("inviteeName") => {
                create_by
                    .data
                    .insert("inviteeName".to_string(), Value::Null);
            }
            None => {}
        }

        let invited_phone = read_invited_phone(&create_by)?;

        // Look up existing user by email BEFORE seat-limit checks (so refused invites
        // never leave an orphan User row behind, matching `TeamMemberService.onBeforeCreate`).
        let invitee = Invitee::read(&ctx, &create_by.data, invited_email.as_deref()).await?;
        let mut target_user_id = invitee.user_id.clone();

        if self.is_billing_enabled(&ctx) {
            // An invitation makes the account of an address that has none, and OneUptime Cloud
            // makes none that a sign-up would be refused.
            if let (None, Some(email)) = (&target_user_id, &invited_email) {
                if let Some(refusal) = cloud_account_refusal(ctx.service, email).await? {
                    return Err(DbError::BadData(refusal.to_string()));
                }
            }
            if let Some(ref project_id) = project_id {
                let person = target_user_id.as_deref();
                if let Some(limit) = people_limit(ctx, project_id, person, &create_by.props).await?
                {
                    limit.hold(ctx, &mut create_by).await?;
                }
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
        // into additional teams, and everybody is while the server adds people without an
        // invitation.
        let can_create_accepted = create_by.props.is_root || create_by.props.is_master_admin;
        if !can_create_accepted {
            create_by
                .data
                .insert("hasAcceptedInvitation".to_string(), Value::Bool(false));
        }
        let joins_at_once =
            !is_accepted(&create_by) && self.joins_at_once(&ctx, &create_by.props).await?;
        let is_member = match (&project_id, &target_user_id) {
            (Some(project), Some(user)) => is_in_project(&ctx, project, user, false).await?,
            _ => false,
        };
        if is_member || joins_at_once {
            create_by
                .data
                .insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
        }

        // Count the invitation BEFORE creating a placeholder User row, so a refused
        // invitation leaves no orphan account behind (`TeamMemberService.onBeforeCreate`).
        let mut is_emailed = false;
        let mut invitation = None;
        if let Some(project) = &project_id {
            is_emailed = invitee
                .is_emailed(&ctx, &create_by, project, is_member)
                .await?;
            if is_emailed {
                invitation = self
                    .plan_invitation(&create_by, project, &invitee, joins_at_once)
                    .await?;
            }
        }

        // Create a placeholder User account if invited by email and no account exists yet.
        let mut is_new_account = false;
        if target_user_id.is_none() {
            if let Some(ref email) = invited_email {
                let account = NewAccount {
                    email,
                    name: invited_name.as_deref(),
                    phone: invited_phone.as_deref(),
                    invited_by: create_by.props.user_id.as_deref(),
                    is_email_verified: crate::is_email_verified_for_new_account_by_email(
                        self.is_billing_enabled(&ctx),
                    ),
                };
                match create_placeholder_invited_user(ctx, account).await {
                    Ok(created_id) => {
                        is_new_account = created_id.is_some();
                        target_user_id = created_id;
                    }
                    Err(DbError::ValueTaken { .. } | DbError::NameTaken { .. }) => {
                        // Another concurrent invitation just created the account for this email:
                        // look it up so the advisory-locked membership limit decides cleanly.
                        let raced =
                            Invitee::read(&ctx, &create_by.data, Some(email.as_str())).await?;
                        if let Some(uid) = raced.user_id {
                            target_user_id = Some(uid);
                        } else {
                            if let Some(planned) = invitation {
                                self.take_back(planned).await;
                            }
                            return Err(DbError::BadData(
                                TEAM_MEMBER_ALREADY_INVITED_MESSAGE.to_string(),
                            ));
                        }
                    }
                    Err(err) => {
                        // A concurrent invitation for the same new address may have just
                        // created the User row; re-read by email before failing so the
                        // UniqueTeamMember lock can serialize cleanly.
                        let raced = Invitee::read(&ctx, &create_by.data, Some(email))
                            .await
                            .ok()
                            .and_then(|found| found.user_id);
                        if let Some(existing_id) = raced {
                            target_user_id = Some(existing_id);
                        } else {
                            if let Some(planned) = invitation {
                                self.take_back(planned).await;
                            }
                            return Err(err);
                        }
                    }
                }
                if let (Some(planned), Some(project), Some(user)) =
                    (&mut invitation, &project_id, &target_user_id)
                {
                    self.open_window(planned, project, user).await;
                }
            }
        }

        if let Some(ref uid) = target_user_id {
            create_by
                .data
                .insert("userId".to_string(), Value::String(uid.clone()));
            create_by.data.remove("user");
        }
        if let (Some(tid), Some(uid)) = (
            team_id
                .as_deref()
                .and_then(|s| Uuid::parse_str(s.trim()).ok()),
            target_user_id
                .as_deref()
                .and_then(|s| Uuid::parse_str(s.trim()).ok()),
        ) {
            create_by
                .limits
                .push(Arc::new(UniqueTeamMemberLimit::new(tid, uid)));
        }

        let is_accepted = is_accepted(&create_by);
        if is_accepted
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
        let invited_at = invitee
            .address
            .filter(|_| !is_accepted && (is_emailed || invited_email.is_some()));
        match invited_at {
            Some(address) => create_by
                .data
                .insert("inviteeEmail".to_string(), Value::String(address)),
            None => create_by.data.remove("inviteeEmail"),
        };
        create_by.writes.push(Arc::<MembershipSetUp>::default());

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(TeamMemberCreateCarry {
                invitation,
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
        if let Some(planned) = on_create
            .and_then(|create| create.carry_forward.take::<TeamMemberCreateCarry>())
            .and_then(|carry| carry.invitation)
        {
            self.take_back(planned).await;
        }
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let TeamMemberCreateCarry {
            invitation,
            phone: invited_phone,
            name: invited_name,
        } = on_create
            .carry_forward
            .take::<TeamMemberCreateCarry>()
            .unwrap_or_default();
        let project_id = created
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read);
        let user_id = created.get("userId").and_then(ou_db_pg::relation_id::read);
        let is_accepted = created.get("hasAcceptedInvitation") == Some(&Value::Bool(true));

        if let (Some(ref project_id), Some(ref user_id)) = (&project_id, &user_id) {
            if is_accepted {
                accept_pending_invitations_in_project(&ctx, project_id, user_id).await;
            }
            self.refresh_permissions(user_id, project_id).await;
            if is_accepted {
                open_on_call_time_logs_of_member(&ctx, project_id, user_id).await;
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

        if let Some(planned) = invitation {
            match (project_id, user_id) {
                (Some(project), Some(user)) => {
                    let create_by = &on_create.create_by;
                    self.send_invitation(&ctx, planned, create_by, project, user)
                        .await;
                }
                _ => self.take_back(planned).await,
            }
        }

        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_invitee_name_update(ctx, &mut update_by).await?;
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
            if became_accepted {
                let accepted = rows.iter().filter(|(.., was_accepted)| !was_accepted);
                let invitations = accepted
                    .filter_map(|(id, ..)| Uuid::parse_str(id.trim()).ok())
                    .collect();
                update_by
                    .writes
                    .push(Arc::new(MembershipSetUp { invitations }));
            }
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
            if carry.became_accepted {
                accept_pending_invitations_in_project(&ctx, project_id, user_id).await;
            }
            self.refresh_permissions(user_id, project_id).await;
            if carry.became_accepted {
                open_on_call_time_logs_of_member(&ctx, project_id, user_id).await;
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
        let mut snapshots: Vec<DeletedTeamMemberSnapshot> = rows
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

        // If duplicate memberships exist for the same (projectId, userId, teamId), removing one
        // removes all of them atomically so the person does not keep the team's rights via a
        // leftover duplicate row.
        expand_duplicate_team_memberships(&ctx, &mut delete_by, &mut snapshots).await?;

        // Enforce SCIM Push Groups lock and `Team.shouldHaveAtLeastOneMember` (#14487 Finding 3):
        // an identity provider alone decides who is in the teams it keeps.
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
            assert_remover_may_lift_blocks(self, &ctx, &snapshots, &delete_by.props).await?;
            let kept_by_people = snapshots.iter().filter(|member| {
                let project = member.project_id.to_ascii_lowercase();
                member.has_accepted_invitation && scim_cache.get(&project) != Some(&true)
            });
            let teams = kept_by_people.filter_map(|member| {
                let team = member.team_id.as_deref()?;
                Uuid::parse_str(team.trim()).ok()
            });
            delete_by.reads.push(Arc::new(KeptTeamMember::of(teams)));
        }

        if snapshots.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }
        let people = snapshots.iter();
        let who_left = Arc::new(WhoLeft::of(
            people.filter_map(DeletedTeamMemberSnapshot::person_and_project),
        ));
        delete_by.reads.push(who_left.clone());
        // Whoever stays in the project hears which on-call policies no longer page them.
        let memberships = snapshots.iter();
        let memberships = memberships.filter_map(|it| Uuid::parse_str(it.id.trim()).ok());
        delete_by.reads.push(Arc::new(TeamsLeft::with(memberships)));
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(TeamMemberDeleteCarry(snapshots, who_left)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(TeamMemberDeleteCarry(snapshots, who_left)) =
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

        self.end_windows(&removed, &on_delete.delete_by.props).await;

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

        // Everybody's permissions first, each person of each project once: nothing in one person's
        // cleanup below may leave another with what the membership that went let them do.
        let people: BTreeSet<(String, String)> = removed
            .iter()
            .map(|member| {
                (
                    member.user_id.to_ascii_lowercase(),
                    member.project_id.to_ascii_lowercase(),
                )
            })
            .collect();
        for (user_id, project_id) in &people {
            self.refresh_permissions(user_id, project_id).await;
        }
        who_left
            .clean_up(ctx.service, &self.schedule_roster_refresher)
            .await;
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

/// Normalizes `inviteeName` on update and enforces Owned-scoped `inviteeName` update grants
/// against team ownership (`TeamMemberService.onBeforeUpdate`). Because `TeamMember`'s
/// table-level update list includes `CurrentUser` (so invitees can accept), table-level
/// `OwnedScopePermission` does not narrow updates by team ownership; column-level owned grants
/// must therefore be enforced explicitly here.
async fn check_invitee_name_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let Some(raw) = update_by.data.get("inviteeName").cloned() else {
        return Ok(());
    };
    let normalized = to_invitee_name(Some(&raw)).map_or(Value::Null, Value::String);
    update_by.data.insert("inviteeName".to_string(), normalized);

    if update_by.props.is_root || update_by.props.is_master_admin {
        return Ok(());
    }
    let Some(column) = ctx.table.find_column("inviteeName") else {
        return Ok(());
    };
    let perms = effective_column_permissions(ctx.table, column, DatabaseRequestType::Update);
    let Some(owned_grant_team_ids) = owned_only_team_ids_for_permissions(
        ctx.table,
        &update_by.props,
        DatabaseRequestType::Update,
        &perms,
    ) else {
        return Ok(());
    };

    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("teamId".to_string(), Value::Bool(true)),
        ("projectId".to_string(), Value::Bool(true)),
    ]);
    let target_memberships = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    if target_memberships.is_empty() {
        return Ok(());
    }
    let mut team_ids: Vec<String> = Vec::with_capacity(target_memberships.len());
    for membership in &target_memberships {
        let Some(team_id) = membership.get("teamId").and_then(relation_id::read) else {
            return Err(DbError::NotAuthorized(
                TEAM_MEMBER_UPDATE_REFUSED_MESSAGE.to_string(),
            ));
        };
        team_ids.push(team_id);
    }
    if !ctx
        .service
        .are_all_owned_parents(
            ctx.table,
            &team_ids,
            &update_by.props,
            &owned_grant_team_ids,
        )
        .await?
    {
        return Err(DbError::NotAuthorized(
            TEAM_MEMBER_UPDATE_REFUSED_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Finds any sibling duplicate `TeamMember` rows sharing `(projectId, userId, teamId)` with
/// `snapshots`, adds them to `snapshots`, and widens `delete_by` to remove all of them in the
/// same delete transaction.
async fn expand_duplicate_team_memberships(
    ctx: &HookContext<'_>,
    delete_by: &mut DeleteBy,
    snapshots: &mut Vec<DeletedTeamMemberSnapshot>,
) -> Result<(), DbError> {
    if snapshots.is_empty() {
        return Ok(());
    }
    let mut seen_ids: HashSet<String> = snapshots
        .iter()
        .map(|s| s.id.to_ascii_lowercase())
        .collect();
    let mut pairs: BTreeSet<(String, String, String)> = BTreeSet::new();
    for snap in snapshots.iter() {
        if let Some(ref tid) = snap.team_id {
            pairs.insert((
                snap.project_id.to_ascii_lowercase(),
                snap.user_id.to_ascii_lowercase(),
                tid.to_ascii_lowercase(),
            ));
        }
    }
    if pairs.is_empty() {
        return Ok(());
    }

    let mut added = false;
    if let Some(pool) = ctx.service.primary_pool() {
        let mut proj_ids = Vec::with_capacity(pairs.len());
        let mut user_ids = Vec::with_capacity(pairs.len());
        let mut team_ids = Vec::with_capacity(pairs.len());
        for (p, u, t) in &pairs {
            if let (Ok(pu), Ok(uu), Ok(tu)) =
                (Uuid::parse_str(p), Uuid::parse_str(u), Uuid::parse_str(t))
            {
                proj_ids.push(pu);
                user_ids.push(uu);
                team_ids.push(tu);
            }
        }
        if !proj_ids.is_empty() {
            let siblings: Vec<(String, String, String, Option<String>, bool)> = sqlx::query_as(
                r#"SELECT "_id"::text, "projectId"::text, "userId"::text, "teamId"::text,
                          COALESCE("hasAcceptedInvitation", false)
                   FROM "TeamMember"
                   WHERE "deletedAt" IS NULL
                     AND ("projectId", "userId", "teamId") IN (
                         SELECT * FROM unnest($1::uuid[], $2::uuid[], $3::uuid[])
                     )"#,
            )
            .bind(&proj_ids)
            .bind(&user_ids)
            .bind(&team_ids)
            .fetch_all(pool)
            .await
            .map_err(|err| PostgresErrorTranslator::translate_sqlx(&err, Some("TeamMember")))?;
            for (id, project_id, user_id, team_id, has_accepted_invitation) in siblings {
                if seen_ids.insert(id.to_ascii_lowercase()) {
                    snapshots.push(DeletedTeamMemberSnapshot {
                        id,
                        project_id,
                        user_id,
                        team_id,
                        has_accepted_invitation,
                    });
                    added = true;
                }
            }
        }
    }

    if added {
        let all_ids: Vec<Value> = snapshots
            .iter()
            .map(|s| Value::String(s.id.clone()))
            .collect();
        let kept_project = delete_by.query.get("projectId").cloned();
        delete_by.query.clear();
        if let Some(project_val) = kept_project {
            delete_by.query.insert("projectId".to_string(), project_val);
        }
        delete_by.query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": all_ids }),
        );
        delete_by.limit = u32::try_from(snapshots.len().max(1)).unwrap_or(u32::MAX);
    }
    Ok(())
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

/// Accepts every remaining pending `TeamMember` invitation for `(user_id, project_id)`
/// (`TeamMemberService.acceptPendingInvitationsInProject`). Best effort: logs on error.
async fn accept_pending_invitations_in_project(
    ctx: &HookContext<'_>,
    project_id: &str,
    user_id: &str,
) {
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
    if let Err(err) = ctx.service.update_by(ctx.table, update_by).await {
        warn!(
            project_id = %project_id,
            user_id = %user_id,
            error = %err,
            "failed to accept sibling pending TeamMember invitations in project"
        );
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
             ON p."_id" = r."onCallDutyPolicyId" AND p."deletedAt" IS NULL AND NOT p."isArchived"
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
                 ON p."_id" = r."onCallDutyPolicyId" AND p."deletedAt" IS NULL AND NOT p."isArchived"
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
    if let Ok(sched_rules) = sqlx::query_as::<_, (Uuid, Uuid, Uuid)>(AssertSqlSafe(format!(
        r#"SELECT on_call.policy_id, on_call.rule_id, on_call.schedule_id
           FROM ({ON_CALL_FOR_RULES}) on_call
           JOIN "OnCallDutyPolicy" p
             ON p."_id" = on_call.policy_id AND p."deletedAt" IS NULL AND NOT p."isArchived"
           WHERE on_call.project_id = $1 AND on_call.user_id = $2"#
    )))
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
                let id = Uuid::now_v7();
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

/// How many people the plan of the project `project_id` has room for, asked for the account
/// `person`: none when it has room for any number.
async fn people_limit(
    ctx: HookContext<'_>,
    project_id: &str,
    person: Option<&str>,
    props: &InteractionProps,
) -> Result<Option<ProjectPeopleLimit>, DbError> {
    let (Some(table), Ok(id)) = (find_table("Project"), Uuid::parse_str(project_id.trim())) else {
        return Ok(None);
    };
    let select: Map<String, Value> = ["_id", "seatLimit", "planName", "paymentProviderPlanId"]
        .map(|column| (column.to_string(), Value::Bool(true)))
        .into_iter()
        .collect();
    let root = InteractionProps::root();
    let project = ctx
        .service
        .find_one_by_id(table, id, Some(&select), &root)
        .await?;
    Ok(project.and_then(|project| {
        ProjectPeopleLimit::new(
            id,
            person.and_then(|person| Uuid::parse_str(person.trim()).ok()),
            read_i64_field(&project, "seatLimit"),
            is_held_to_free_plan(&project, props),
        )
    }))
}

/// The account of an invited person who has none.
struct NewAccount<'a> {
    email: &'a str,
    name: Option<&'a str>,
    phone: Option<&'a str>,
    invited_by: Option<&'a str>,
    is_email_verified: bool,
}

async fn create_placeholder_invited_user(
    ctx: HookContext<'_>,
    account: NewAccount<'_>,
) -> Result<Option<String>, DbError> {
    let NewAccount {
        email,
        name,
        is_email_verified,
        ..
    } = account;
    let Some(user_table) = find_table("User") else {
        return Ok(None);
    };
    let mut user_data = Map::new();
    user_data.insert("email".to_string(), Value::String(email.to_string()));
    user_data.insert(
        "isEmailVerified".to_string(),
        Value::Bool(is_email_verified),
    );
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

/// Advisory-locked transactional uniqueness check for `(teamId, userId)` on `TeamMember` (#21704).
#[derive(Debug)]
struct UniqueTeamMemberLimit {
    team_id: Uuid,
    user_id: Uuid,
    lock_key: String,
}

impl UniqueTeamMemberLimit {
    fn new(team_id: Uuid, user_id: Uuid) -> Self {
        Self {
            team_id,
            user_id,
            lock_key: format!("team-member:{team_id}:{user_id}"),
        }
    }
}

#[async_trait]
impl ou_db_pg::hooks::create_limit::CreateLimit for UniqueTeamMemberLimit {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    async fn check(&self, connection: &mut sqlx::PgConnection) -> Result<(), DbError> {
        let exists: Option<i32> = sqlx::query_scalar(
            r#"SELECT 1 FROM "TeamMember"
               WHERE "teamId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(self.team_id)
        .bind(self.user_id)
        .fetch_optional(connection)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if exists.is_some() {
            return Err(DbError::BadData(
                TEAM_MEMBER_ALREADY_INVITED_MESSAGE.to_string(),
            ));
        }
        Ok(())
    }
}
