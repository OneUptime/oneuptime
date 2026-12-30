//! `invite_people` (Node's `SetupInviteTools`, #7242): invite people to this project by email,
//! as Users' Invite User does — on the project's default members team (when the caller may hand
//! on all of its permissions), through `TeamMember`'s service hooks as the person.

use std::collections::HashSet;

use async_trait::async_trait;
use ou_db_pg::grant_ceiling::{
    can_grant_every_permission_in, may_give_team_permission_in, team_rows,
};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, CreateBy, PlanType};
use ou_model_hooks::global_config::adds_without_invitation;
use ou_notifications::sending_settings::can_send_email;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::cards::{ActionCard, LinePart};
use super::reads::{
    is_valid_email, read_as_person, read_member_users, row_flag, row_id, LIMIT_PER_PROJECT,
};
use super::words::{list, plain_name, text, CardWords, Sentence};
use super::{
    arg_string, arg_string_array, create_permissions, ActionFailure, ActionResult, Prepared,
    SetupAction, SetupActionContext, SetupRefusal, ToolRefusal,
};

/// The tool's name (`INVITE_PEOPLE_TOOL_NAME`).
pub const INVITE_PEOPLE: &str = "invite_people";

/// Where it runs in a plan (`SETUP_PLAN_ORDER.invitation`).
const PLAN_ORDER: u32 = 5;

/// The most names or emails a setup action reads (`MAX_SETUP_NAMES`).
const MAX_SETUP_NAMES: usize = 25;

/// Default members team name (`MEMBERS_TEAM_NAME`).
const MEMBERS_TEAM_NAME: &str = "Members";

/// How many distinct people a Free plan project may hold (`ALLOWED_PEOPLE_IN_FREE_PLAN`).
const ALLOWED_PEOPLE_IN_FREE_PLAN: usize = 1;

/// Why nobody may be invited from OneUptime while SCIM Push Groups manages the teams
/// (`SCIM_PUSH_GROUPS_INVITE_MESSAGE`).
const SCIM_PUSH_GROUPS_INVITE_MESSAGE: &str = "Cannot invite team members while SCIM Push Groups is enabled for this project. Disable Push Groups to manage members from OneUptime.";

/// Enterprise feature identifier for SCIM (`EnterpriseFeature.SCIM`).
const SCIM_ENTERPRISE_FEATURE: &str = "scim";

/// Refusal when a project reaches its configured `seatLimit` (`Errors.TeamMemberService.LIMIT_REACHED`).
const TEAM_MEMBER_LIMIT_REACHED_MESSAGE: &str = "You have reached the user limit. You cannot invite any more users to this project. Please contact billing@oneuptime.com to increase your user limit.";

/// Refusal when a Free plan project tries to invite more than one person
/// (`Errors.TeamMemberService.LIMIT_REACHED_FOR_FREE_PLAN`).
const TEAM_MEMBER_LIMIT_REACHED_FOR_FREE_PLAN_MESSAGE: &str = "You have reached the user limit for the free plan. To invite more people, change the plan to Growth in Project Settings > Billing and Invoices > Billing.";

const NO_TEAM_TO_INVITE_TO: &str = "Nothing proposed: no team could be picked for them - the project's members team, which Invite User starts on, is not one the person may hand on. Tell them to invite people from Users, where they choose the team, and end with that page's citation (find_dashboard_page \"Users\").";

const DESCRIPTION: &str = "Invite people to this project by email, as Users' Invite User does: each joins the team Invite User starts on (the project's members team) and is emailed an invitation to accept. Use it for 'invite ana@acme.com', 'add ana@acme.com to the project'. To page someone invited in the same answer, name their address in set_up_paging's alsoPage or add_to_on_call_policy's: they are paged once they join. It always shows the person an approval card, in every mode.";

const TITLE_NAMED: &str = "Invite {{people}} to this project";
const TITLE_UNNAMED: &str = "Invite people to this project";

const INVITATIONS_TO_TEAM_LINE: &str =
    "They join the {{team}} team, and each gets an email to accept the invitation.";
const INVITATIONS_JOIN_TEAM_LINE: &str = "They join the {{team}} team.";
const INVITATIONS_WITHOUT_EMAIL_LINE: &str = "This server cannot send email yet, so they get no invitation email. The invitation is still created: ask your server's admin to set up email.";
const JOIN_AT_ONCE_LINE: &str =
    "They join the {{team}} team at once, and each gets an email that says so.";
const JOIN_WITHOUT_EMAIL_LINE: &str = "This server cannot send email yet, so they get no email about it. They are still added: ask your server's admin to set up email.";
const ALREADY_IN_PROJECT_LINE: &str = "Already in this project, so not invited: {{names}}.";

/// How a finished call is said on its citation and its card.
struct Outcome {
    title: &'static str,
    kind: &'static str,
    citation: &'static str,
    line: &'static str,
    line_without_email: &'static str,
}

/// They have an invitation to accept.
const INVITED: Outcome = Outcome {
    title: "People invited",
    kind: "Invitation",
    citation: "Invited to the {{team}} team",
    line: "Invited to the {{team}} team, email sent",
    line_without_email: "Invited to the {{team}} team, no email sent",
};

/// They are members already.
const ADDED: Outcome = Outcome {
    title: "People added",
    kind: "Member",
    citation: "Added to the {{team}} team",
    line: "Added to the {{team}} team, email sent",
    line_without_email: "Added to the {{team}} team, no email sent",
};

/// The Users page, where an invitation is seen, sent again, or its link read (`USERS_PAGE`).
fn users_page_target() -> Value {
    json!({
        "type": "DashboardPage",
        "params": { "path": "/dashboard/:projectId/users", "title": "Users" }
    })
}

/// The addresses a call names, and what it names that is not one (`InviteEmails`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InviteEmails {
    /// Each address once, in lower case, at most `MAX_SETUP_NAMES`.
    pub emails: Vec<String>,
    /// Values that were not valid email addresses, trimmed, each once.
    pub not_emails: Vec<String>,
}

/// Reads and validates the `emails` argument (`readInviteEmails`).
pub fn read_invite_emails(args: &Map<String, Value>) -> InviteEmails {
    let mut read = InviteEmails::default();
    let Some(values) = arg_string_array(args, "emails") else {
        return read;
    };
    for value in values {
        let trimmed = value.trim();
        let lower = trimmed.to_lowercase();
        if lower.is_empty() {
            continue;
        }
        if !is_valid_email(&lower) {
            if !read.not_emails.iter().any(|existing| existing == trimmed) {
                read.not_emails.push(trimmed.to_string());
            }
            continue;
        }
        if !read.emails.iter().any(|existing| existing == &lower) {
            read.emails.push(lower);
        }
        if read.emails.len() >= MAX_SETUP_NAMES {
            break;
        }
    }
    read
}

/// A candidate team for default invitation (`InviteTeam`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteTeam {
    /// Team UUID string.
    pub id: String,
    /// Team display name.
    pub name: String,
}

/// A team permission row as evaluated by [`pick_default_invite_team`] (`InviteTeamPermissionRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteTeamPermissionRow {
    /// Team UUID string.
    pub team_id: String,
    /// Permission name.
    pub permission: String,
    /// Whether this row blocks the permission.
    pub is_block_permission: bool,
    /// Permission scope string (`All`, `Owned`, `Labels`).
    pub scope: Option<String>,
}

fn is_members_name(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case(MEMBERS_TEAM_NAME)
}

/// Picks the default team for inviting people (`pickDefaultInviteTeam`):
/// a team holding unblocked `ProjectMember` at scope `All` (preferring one named `"Members"`),
/// falling back to a team named `"Members"`.
pub fn pick_default_invite_team(
    teams: &[InviteTeam],
    permission_rows: &[InviteTeamPermissionRow],
) -> Option<InviteTeam> {
    let is_members_team = |team: &InviteTeam| -> bool {
        let holds_project_member = permission_rows.iter().any(|row| {
            row.team_id.eq_ignore_ascii_case(&team.id)
                && !row.is_block_permission
                && row.permission == "ProjectMember"
                && row.scope.as_deref() == Some("All")
        });
        let blocks_project_member = permission_rows.iter().any(|row| {
            row.team_id.eq_ignore_ascii_case(&team.id)
                && row.is_block_permission
                && row.permission == "ProjectMember"
        });
        holds_project_member && !blocks_project_member
    };

    let members_teams: Vec<&InviteTeam> = teams.iter().filter(|t| is_members_team(t)).collect();
    let mut candidates: Vec<&InviteTeam> = members_teams
        .iter()
        .copied()
        .filter(|t| is_members_name(&t.name))
        .chain(
            members_teams
                .iter()
                .copied()
                .filter(|t| !is_members_name(&t.name)),
        )
        .collect();

    if candidates.is_empty() {
        candidates = teams.iter().filter(|t| is_members_name(&t.name)).collect();
    }

    candidates.into_iter().next().cloned()
}

/// Finds the default team to invite people onto, reading teams & permissions as the person
/// and filtering out any team whose permissions the caller cannot grant (`findInviteTeam`).
async fn find_invite_team(ctx: &SetupActionContext) -> Result<Option<InviteTeam>, String> {
    let team_rows_as_person = read_as_person(
        ctx,
        "Team",
        Map::new(),
        &["_id", "name", "createdAt"],
        Some(("createdAt", "ASC")),
        LIMIT_PER_PROJECT,
    )
    .await
    .map_err(|err| err.to_string())?;

    let mut teams = Vec::new();
    let mut team_ids = Vec::new();
    for row in &team_rows_as_person {
        let Some(id) = row_id(row, "_id") else {
            continue;
        };
        let id_str = id.to_string();
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        team_ids.push(id_str.clone());
        teams.push(InviteTeam { id: id_str, name });
    }

    let project_id_str = ctx.project_id.to_string();
    let mut refused_ids: HashSet<String> = HashSet::new();
    if !can_grant_every_permission_in(&ctx.props, &project_id_str) && !team_ids.is_empty() {
        let all_team_perm_rows = team_rows(&ctx.service, &team_ids, &project_id_str, false)
            .await
            .map_err(|err| err.to_string())?;
        for row in all_team_perm_rows {
            let team_key = row.team_id.to_ascii_lowercase();
            if refused_ids.contains(&team_key) {
                continue;
            }
            if !may_give_team_permission_in(
                &ctx.props,
                &project_id_str,
                &row.permission,
                row.scope,
                &row.label_ids,
                Some(&row.team_id),
            ) {
                refused_ids.insert(team_key);
            }
        }
    }

    let perm_rows_as_person = read_as_person(
        ctx,
        "TeamPermission",
        Map::new(),
        &["_id", "teamId", "permission", "isBlockPermission", "scope"],
        None,
        LIMIT_PER_PROJECT,
    )
    .await
    .map_err(|err| err.to_string())?;

    let permission_rows: Vec<InviteTeamPermissionRow> = perm_rows_as_person
        .iter()
        .filter_map(|row| {
            let team_id = row_id(row, "teamId")?.to_string();
            let permission = row.get("permission").and_then(Value::as_str)?.to_string();
            let is_block_permission = row_flag(row, "isBlockPermission");
            let scope = row.get("scope").and_then(Value::as_str).map(str::to_string);
            Some(InviteTeamPermissionRow {
                team_id,
                permission,
                is_block_permission,
                scope,
            })
        })
        .collect();

    let allowed_teams: Vec<InviteTeam> = teams
        .into_iter()
        .filter(|team| !refused_ids.contains(&team.id.to_ascii_lowercase()))
        .collect();

    Ok(pick_default_invite_team(&allowed_teams, &permission_rows))
}

/// The addresses among `emails` that have a membership in the project already, accepted or not,
/// as the person reads the project's people (`readAddressesInProject`).
async fn read_addresses_in_project(
    ctx: &SetupActionContext,
    emails: &[String],
) -> Result<Vec<String>, String> {
    if emails.is_empty() {
        return Ok(Vec::new());
    }
    let memberships = read_as_person(
        ctx,
        "TeamMember",
        Map::new(),
        &["_id", "userId"],
        None,
        LIMIT_PER_PROJECT,
    )
    .await
    .map_err(|err| err.to_string())?;
    let member_ids: Vec<Uuid> = memberships
        .iter()
        .filter_map(|row| row_id(row, "_id"))
        .collect();
    let users = read_member_users(ctx, &member_ids)
        .await
        .map_err(|err| err.to_string())?;

    let mut in_project = Vec::new();
    for member_id in member_ids {
        let Some(email) = users
            .get(&member_id)
            .and_then(|u| u.email.as_deref())
            .map(|e| e.trim().to_lowercase())
            .filter(|e| !e.is_empty())
        else {
            continue;
        };
        if emails.iter().any(|wanted| wanted == &email)
            && !in_project.iter().any(|existing| existing == &email)
        {
            in_project.push(email);
        }
    }
    Ok(in_project)
}

/// Whether the server can send the invitation by email (`ServerSendingStatus.canSendEmailPublicly`):
/// as if it could while that cannot be read.
async fn can_send_invitation_email(ctx: &SetupActionContext) -> bool {
    match can_send_email(&ctx.pool).await {
        Ok(can_send) => can_send,
        Err(error) => {
            tracing::warn!("Could not read whether the server can send email: {error}");
            true
        }
    }
}

/// Whether whoever is invited joins at once, as a self-hosted server's master admin can have it
/// ([`adds_without_invitation`]): as if they had to accept while that cannot be read.
async fn joins_at_once(ctx: &SetupActionContext) -> bool {
    if ctx.billing_enabled {
        return false;
    }
    match adds_without_invitation(&ctx.service).await {
        Ok(at_once) => at_once,
        Err(error) => {
            tracing::warn!("Could not read whether people join without an invitation: {error}");
            false
        }
    }
}

/// What the approval card says will happen to them.
fn what_happens_to_them(team: &str, can_email: bool, joins_at_once: bool) -> Vec<Sentence> {
    let of_team = |template| Sentence::of(template, vec![("team", text(team))]);
    if can_email {
        return vec![of_team(if joins_at_once {
            JOIN_AT_ONCE_LINE
        } else {
            INVITATIONS_TO_TEAM_LINE
        })];
    }
    vec![
        of_team(INVITATIONS_JOIN_TEAM_LINE),
        Sentence::plain(if joins_at_once {
            JOIN_WITHOUT_EMAIL_LINE
        } else {
            INVITATIONS_WITHOUT_EMAIL_LINE
        }),
    ]
}

/// What the model is told of `people`, now on `team`.
fn told_of_them(people: &[String], team: &str, can_email: bool, have_joined: bool) -> String {
    let people = people.join(", ");
    if have_joined {
        let email_clause = if can_email {
            "Each is emailed that they were added."
        } else {
            "This server cannot send email yet, so nobody was emailed about it: the server's admin can set up email."
        };
        return format!(
            "Added {people} to this project, on the {team} team. This server adds people without an invitation: each is a member already, and there is nothing to accept. {email_clause}"
        );
    }
    let email_clause = if can_email {
        "Each is emailed an invitation to accept."
    } else {
        "This server cannot send email yet, so no invitation email went: the invitations are created, and the server's admin can set up email, or share each invitation's link from Users."
    };
    format!(
        "Invited {people} to this project, on the {team} team. {email_clause} Until they accept, they are not paged: a policy that pages them reaches them once they join."
    )
}

/// Checks SCIM Push Groups and seat/Free-plan limits before showing the approval card
/// (`TeamMemberService.getInvitationRefusal`).
async fn get_invitation_refusal(
    ctx: &SetupActionContext,
    emails: &[String],
) -> Result<Option<&'static str>, sqlx::Error> {
    let scim_locks_enforced = ctx
        .enterprise_features
        .as_ref()
        .is_none_or(|features| features.is_feature_active(SCIM_ENTERPRISE_FEATURE));
    if !ctx.props.is_root && scim_locks_enforced {
        let scim_push_enabled: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                SELECT 1 FROM "ProjectSCIM"
                WHERE "projectId" = $1
                  AND "enablePushGroups" = TRUE
                  AND "deletedAt" IS NULL
            )"#,
        )
        .bind(ctx.project_id)
        .fetch_one(&ctx.pool)
        .await?;
        if scim_push_enabled {
            return Ok(Some(SCIM_PUSH_GROUPS_INVITE_MESSAGE));
        }
    }

    if !ctx.billing_enabled {
        return Ok(None);
    }

    let project_limits: Option<(Option<i32>, Option<String>)> = sqlx::query_as(
        r#"SELECT "seatLimit", "paymentProviderPlanId"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(ctx.project_id)
    .fetch_optional(&ctx.pool)
    .await?;
    let Some((seat_limit_raw, _plan_id)) = project_limits else {
        return Ok(None);
    };
    let seat_limit = seat_limit_raw
        .filter(|limit| *limit > 0)
        .and_then(|limit| usize::try_from(limit).ok());
    let is_free_plan = !ctx.props.is_master_admin && ctx.props.current_plan == Some(PlanType::Free);
    if seat_limit.is_none() && !is_free_plan {
        return Ok(None);
    }

    let mut new_people = 0usize;
    for email in emails {
        let user_id: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "User" WHERE LOWER("email") = LOWER($1) AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(email)
        .fetch_optional(&ctx.pool)
        .await?;
        if let Some(uid) = user_id {
            let has_membership: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                    SELECT 1 FROM "TeamMember"
                    WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
                )"#,
            )
            .bind(ctx.project_id)
            .bind(uid)
            .fetch_one(&ctx.pool)
            .await?;
            if has_membership {
                continue;
            }
        }
        new_people += 1;
    }

    if new_people == 0 {
        return Ok(None);
    }

    let existing_people: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(DISTINCT "userId")::bigint
           FROM "TeamMember"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(ctx.project_id)
    .fetch_one(&ctx.pool)
    .await?;
    let people = usize::try_from(existing_people)
        .unwrap_or(0)
        .saturating_add(new_people)
        .saturating_sub(1);

    if seat_limit.is_some_and(|limit| people >= limit) {
        return Ok(Some(TEAM_MEMBER_LIMIT_REACHED_MESSAGE));
    }
    if is_free_plan && people >= ALLOWED_PEOPLE_IN_FREE_PLAN {
        return Ok(Some(TEAM_MEMBER_LIMIT_REACHED_FOR_FREE_PLAN_MESSAGE));
    }
    Ok(None)
}

/// What a prepared `invite_people` call runs with (`PreparedInvitation`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PreparedInvitation {
    emails: Vec<String>,
    team_id: String,
    team_name: String,
}

fn read_prepared_invitation(args: &Map<String, Value>) -> PreparedInvitation {
    let team_id = arg_string(args, "teamId")
        .filter(|id| Uuid::parse_str(id).is_ok())
        .unwrap_or_default()
        .to_string();
    PreparedInvitation {
        emails: read_invite_emails(args).emails,
        team_id,
        team_name: arg_string(args, "teamName").unwrap_or_default().to_string(),
    }
}

fn read_addresses_in_project_already(args: &Map<String, Value>) -> Vec<String> {
    let mut temp = Map::new();
    if let Some(already) = args.get("alreadyInProject") {
        temp.insert("emails".to_string(), already.clone());
    }
    read_invite_emails(&temp).emails
}

fn everyone_in_project_already(emails: &[String]) -> String {
    format!(
        "Nothing proposed: {} {} in this project already, invited or a member, so nobody is invited again and no invitation email is sent. Say so in one sentence.",
        emails.join(", "),
        if emails.len() == 1 { "is" } else { "are" }
    )
}

/// Ask AI's `invite_people` setup action (`InvitePeopleTool`).
#[derive(Debug, Clone, Copy)]
pub struct InvitePeople;

#[async_trait]
impl SetupAction for InvitePeople {
    fn name(&self) -> &'static str {
        INVITE_PEOPLE
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "emails": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "The email addresses to invite, as the person gave them."
                }
            },
            "required": ["emails"]
        })
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![create_permissions("TeamMember")]
    }

    fn products(&self) -> &'static [ProductKey] {
        &[]
    }

    fn plan_order(&self) -> u32 {
        PLAN_ORDER
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        let emails = read_invite_emails(args).emails;
        if emails.is_empty() {
            Sentence::plain(TITLE_UNNAMED)
        } else {
            Sentence::of(
                TITLE_NAMED,
                vec![(
                    "people",
                    list(emails.iter().map(|e| plain_name(e)).collect()),
                )],
            )
        }
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        let asked = read_invite_emails(&args);
        if asked.emails.is_empty() || !asked.not_emails.is_empty() {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
                not_run_without_approval: None,
            };
        }

        let (team_res, in_project_res, can_email, at_once) = tokio::join!(
            find_invite_team(ctx),
            read_addresses_in_project(ctx, &asked.emails),
            can_send_invitation_email(ctx),
            joins_at_once(ctx),
        );
        let (Ok(team), Ok(in_project)) = (team_res, in_project_res) else {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
                not_run_without_approval: None,
            };
        };

        let to_invite: Vec<String> = asked
            .emails
            .iter()
            .filter(|email| !in_project.iter().any(|existing| existing == *email))
            .cloned()
            .collect();

        let mut description = Vec::new();
        if let Some(ref team) = team {
            if !to_invite.is_empty() {
                description.extend(what_happens_to_them(&team.name, can_email, at_once));
            }
        }
        if !in_project.is_empty() {
            description.push(Sentence::of(
                ALREADY_IN_PROJECT_LINE,
                vec![(
                    "names",
                    list(in_project.iter().map(|e| plain_name(e)).collect()),
                )],
            ));
        }

        let mut prepared_args = args;
        prepared_args.insert("emails".to_string(), json!(to_invite));
        if let Some(team) = team {
            prepared_args.insert("teamId".to_string(), json!(team.id));
            prepared_args.insert("teamName".to_string(), json!(team.name));
        }
        prepared_args.insert("alreadyInProject".to_string(), json!(in_project));

        let title_emails = if !to_invite.is_empty() {
            &to_invite
        } else {
            &asked.emails
        };
        Prepared {
            arguments: prepared_args,
            words: CardWords {
                title: Some(Sentence::of(
                    TITLE_NAMED,
                    vec![(
                        "people",
                        list(title_emails.iter().map(|e| plain_name(e)).collect()),
                    )],
                )),
                description,
                named_arguments: vec!["emails".to_string()],
                described_arguments: vec![
                    "teamId".to_string(),
                    "teamName".to_string(),
                    "alreadyInProject".to_string(),
                ],
                ..CardWords::default()
            },
            not_run_without_approval: None,
        }
    }

    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        let asked = read_invite_emails(args);
        let in_project_already = read_addresses_in_project_already(args);

        if asked.not_emails.is_empty() && asked.emails.is_empty() && !in_project_already.is_empty()
        {
            return Some(SetupRefusal::told(everyone_in_project_already(
                &in_project_already,
            )));
        }

        if !asked.not_emails.is_empty() || asked.emails.is_empty() {
            let reason = if !asked.not_emails.is_empty() {
                let quoted = asked
                    .not_emails
                    .iter()
                    .map(|v| format!("\"{v}\""))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "{quoted} {}",
                    if asked.not_emails.len() == 1 {
                        "is not an email address"
                    } else {
                        "are not email addresses"
                    }
                )
            } else {
                "no email address was given".to_string()
            };
            return Some(SetupRefusal::told(format!(
                "Nothing proposed: {reason}. People are invited by their email address: ask for it, and propose it again."
            )));
        }

        let invitation = read_prepared_invitation(args);
        if invitation.team_id.is_empty() {
            return Some(SetupRefusal::told(NO_TEAM_TO_INVITE_TO));
        }

        if let Ok(Some(refusal)) = get_invitation_refusal(ctx, &invitation.emails).await {
            return Some(SetupRefusal {
                told_model: format!(
                    "Nothing proposed: the project does not allow it now. {refusal} Tell the person what is needed, in these words."
                ),
                refusal: if refusal == SCIM_PUSH_GROUPS_INVITE_MESSAGE {
                    None
                } else {
                    Some(ToolRefusal::Plan)
                },
            });
        }

        None
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        let invitation = read_prepared_invitation(args);
        if invitation.emails.is_empty() {
            return Err(ActionFailure::BadData(
                "Nobody was invited: no email address was given, or everyone named is in the project already.".to_string(),
            ));
        }
        if invitation.team_id.is_empty() {
            return Err(ActionFailure::BadData(NO_TEAM_TO_INVITE_TO.to_string()));
        }

        let descriptor = find_table("TeamMember").ok_or_else(|| {
            ActionFailure::Failed("the TeamMember table is not known".to_string())
        })?;

        let mut props = ctx.props.clone();
        props.tenant_id = Some(ctx.project_id.to_string());

        let mut invited = Vec::new();
        let mut have_joined = true;
        let mut failed: Vec<(String, String)> = Vec::new();

        for email in &invitation.emails {
            let mut data = Map::new();
            data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
            data.insert("teamId".to_string(), json!(invitation.team_id));
            let mut create = CreateBy::new(data, props.clone());
            create
                .misc_data_props
                .insert("email".to_string(), json!(email));
            match ctx.service.create_with(descriptor, create).await {
                Ok(created) => {
                    invited.push(email.clone());
                    have_joined &= row_flag(&created.record, "hasAcceptedInvitation");
                }
                Err(err) => failed.push((email.clone(), err.to_string())),
            }
        }

        if invited.is_empty() {
            let summary = failed
                .iter()
                .map(|(email, reason)| format!("{email}: {}", reason.trim_end_matches('.')))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(ActionFailure::BadData(format!(
                "Nobody was invited, as each invitation was refused ({summary})."
            )));
        }

        let can_email = can_send_invitation_email(ctx).await;
        let failed_clause = if failed.is_empty() {
            String::new()
        } else {
            let parts = failed
                .iter()
                .map(|(email, reason)| format!("{email} ({reason})"))
                .collect::<Vec<_>>()
                .join("; ");
            format!(" Not invited: {parts}. Say exactly who was not invited, and why.")
        };
        let said = told_of_them(&invited, &invitation.team_name, can_email, have_joined);
        let text_for_llm = format!("{said}{failed_clause}");

        let outcome = if have_joined { &ADDED } else { &INVITED };
        let of_team =
            |template| Sentence::of(template, vec![("team", text(&invitation.team_name))]);
        let citation = of_team(outcome.citation);
        let card = ActionCard {
            title: outcome.title,
            heading: invited.join(", "),
            kind: outcome.kind,
            line: vec![LinePart::Sentence(of_team(if can_email {
                outcome.line
            } else {
                outcome.line_without_email
            }))],
            facts: None,
            link: Some(users_page_target()),
            test_page: None,
        };

        Ok(ActionResult {
            text_for_llm,
            row_count: invited.len(),
            citation,
            citation_target: Some(users_page_target()),
            card: Some(card),
            record_seen: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn invite_emails_deduplicates_lowercases_and_separates_invalid() {
        let read = read_invite_emails(&obj(json!({
            "emails": [
                " Ana@Acme.COM ",
                "ana@acme.com",
                "not an email",
                "not an email",
                "ben@example.org",
                ""
            ]
        })));
        assert_eq!(read.emails, vec!["ana@acme.com", "ben@example.org"]);
        assert_eq!(read.not_emails, vec!["not an email"]);
    }

    #[test]
    fn pick_default_invite_team_prefers_unblocked_project_member_named_members() {
        let teams = vec![
            InviteTeam {
                id: "t-owners".to_string(),
                name: "Owners".to_string(),
            },
            InviteTeam {
                id: "t-narrow".to_string(),
                name: "Members".to_string(),
            },
            InviteTeam {
                id: "t-real".to_string(),
                name: "Engineers".to_string(),
            },
        ];
        let rows = vec![
            InviteTeamPermissionRow {
                team_id: "t-narrow".to_string(),
                permission: "ProjectMember".to_string(),
                is_block_permission: false,
                scope: Some("Labels".to_string()),
            },
            InviteTeamPermissionRow {
                team_id: "t-real".to_string(),
                permission: "ProjectMember".to_string(),
                is_block_permission: false,
                scope: Some("All".to_string()),
            },
        ];
        let picked = pick_default_invite_team(&teams, &rows);
        assert_eq!(picked.map(|t| t.id), Some("t-real".to_string()));
    }

    #[test]
    fn pick_default_invite_team_skips_blocked_project_member_and_falls_back_to_members_name() {
        let teams = vec![
            InviteTeam {
                id: "t-blocked".to_string(),
                name: "Other".to_string(),
            },
            InviteTeam {
                id: "t-fallback".to_string(),
                name: "Members".to_string(),
            },
        ];
        let rows = vec![
            InviteTeamPermissionRow {
                team_id: "t-blocked".to_string(),
                permission: "ProjectMember".to_string(),
                is_block_permission: false,
                scope: Some("All".to_string()),
            },
            InviteTeamPermissionRow {
                team_id: "t-blocked".to_string(),
                permission: "ProjectMember".to_string(),
                is_block_permission: true,
                scope: Some("All".to_string()),
            },
        ];
        let picked = pick_default_invite_team(&teams, &rows);
        assert_eq!(picked.map(|t| t.id), Some("t-fallback".to_string()));
    }
}

#[cfg(test)]
#[path = "invite_tests.rs"]
mod invite_tests;
