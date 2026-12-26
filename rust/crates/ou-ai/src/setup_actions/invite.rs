//! `invite_people` (Node's `SetupInviteTools`, #7242): invite people to this project by email,
//! as Users' Invite User does — on the project's default members team (when the caller may hand
//! on all of its permissions), through `TeamMember`'s service hooks as the person.

use std::collections::HashSet;

use async_trait::async_trait;
use ou_config::EnvSource;
use ou_db_pg::grant_ceiling::{
    can_grant_every_permission_in, may_give_team_permission_in, team_rows,
};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, CreateBy, PlanType};
use serde_json::{json, Map, Value};
use sqlx::Row as _;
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
const ALREADY_IN_PROJECT_LINE: &str = "Already in this project, so not invited: {{names}}.";

const CITATION_INVITED: &str = "Invited to the {{team}} team";
const CARD_LINE_INVITED: &str = "Invited to the {{team}} team, email sent";
const CARD_LINE_INVITED_WITHOUT_EMAIL: &str = "Invited to the {{team}} team, no email sent";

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

/// Whether this server can send invitation email publicly (`ServerSendingStatus.canSendEmailPublicly`);
/// defaults to `true` when unreadable.
async fn can_send_invitation_email(ctx: &SetupActionContext) -> bool {
    let env = EnvSource::from_process_env().unwrap_or_else(|_| EnvSource::new());
    let row = match sqlx::query(
        r#"SELECT
            "emailServerType", "smtpTransportType", "smtpAuthType", "smtpHost", "smtpPort",
            "smtpUsername", "smtpPassword", "smtpFromEmail", "smtpFromName",
            "smtpClientId", "smtpClientSecret", "smtpTokenUrl", "smtpScope",
            "sendgridApiKey", "sendgridFromEmail", "sendgridFromName",
            "amazonSesAuthenticationType", "amazonSesAccessKeyId", "amazonSesSecretAccessKey",
            "amazonSesRegion", "amazonSesFromEmail",
            "mailgunApiKey", "mailgunDomain", "mailgunFromEmail",
            "postmarkServerToken", "postmarkFromEmail",
            "resendApiKey", "resendFromEmail",
            "serverSendingHealth"
           FROM "GlobalConfig"
           WHERE "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .fetch_optional(&ctx.pool)
    .await
    {
        Ok(row) => row,
        Err(_) => return true,
    };

    let has_env_override = env.get_non_empty("GLOBAL_EMAIL_SERVER_TYPE").is_some();
    let is_set_up = if has_env_override {
        env_email_is_set_up(&env)
    } else if let Some(ref row) = row {
        db_email_is_set_up(row)
    } else {
        false
    };
    if !is_set_up {
        return false;
    }
    let health: Option<Value> = row
        .as_ref()
        .and_then(|r| r.try_get::<Option<Value>, _>("serverSendingHealth").ok())
        .flatten();
    !health
        .as_ref()
        .and_then(|health| health.get("email"))
        .is_some_and(has_only_ever_failed)
}

/// Whether what the server remembers of its email says that it fails, and that nothing it sent
/// ever went out (`ServerSendingStatusUtil.canSendPublicly`). It fails while its sends are
/// refused, while what it sent is not delivered, and while the provider refuses its credentials.
fn has_only_ever_failed(email: &Value) -> bool {
    let says = |key: &str| {
        email
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
    };
    let is_failing = ["failingSince", "deliveryFailingSince", "credentialsProblem"]
        .into_iter()
        .any(says);
    // `lastSucceededAt` is what a server that came from Node has: `lastWorkedAt` is a copy that
    // this server writes beside it with each send that goes out.
    is_failing && !says("lastSucceededAt") && !says("lastWorkedAt")
}

fn row_non_empty(row: &sqlx::postgres::PgRow, col: &str) -> bool {
    row.try_get::<Option<String>, _>(col)
        .ok()
        .flatten()
        .is_some_and(|s| !s.trim().is_empty())
}

fn row_str(row: &sqlx::postgres::PgRow, col: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(col)
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn env_email_is_set_up(env: &EnvSource) -> bool {
    let Some(raw_type) = env.get_non_empty("GLOBAL_EMAIL_SERVER_TYPE") else {
        return false;
    };
    let from_email = env.get_non_empty("GLOBAL_EMAIL_FROM_EMAIL");
    let from_name = env.get_non_empty("GLOBAL_EMAIL_FROM_NAME");
    match raw_type.trim().to_ascii_lowercase().as_str() {
        "sendgrid" => {
            env.get_non_empty("GLOBAL_EMAIL_SENDGRID_API_KEY").is_some()
                && from_email.is_some()
                && from_name.is_some()
        }
        "amazon ses" | "amazon_ses" | "amazon-ses" | "ses" => {
            let uses_iam = env
                .get_non_empty("GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE")
                .is_some_and(|v| {
                    matches!(
                        v.trim().to_ascii_lowercase().as_str(),
                        "server iam role"
                            | "server_iam_role"
                            | "server-iam-role"
                            | "iam"
                            | "iam_role"
                    )
                });
            let creds_ok = uses_iam
                || (env
                    .get_non_empty("GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID")
                    .is_some()
                    && env
                        .get_non_empty("GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY")
                        .is_some());
            creds_ok
                && env
                    .get_non_empty("GLOBAL_EMAIL_AMAZON_SES_REGION")
                    .is_some()
                && from_email.is_some()
        }
        "mailgun" => {
            env.get_non_empty("GLOBAL_EMAIL_MAILGUN_API_KEY").is_some()
                && env.get_non_empty("GLOBAL_EMAIL_MAILGUN_DOMAIN").is_some()
                && from_email.is_some()
        }
        "postmark" => {
            env.get_non_empty("GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN")
                .is_some()
                && from_email.is_some()
        }
        "resend" => {
            env.get_non_empty("GLOBAL_EMAIL_RESEND_API_KEY").is_some() && from_email.is_some()
        }
        "custom smtp" | "smtp" | "custom_smtp" | "custom-smtp" => {
            let is_graph = env
                .get_non_empty("GLOBAL_EMAIL_SMTP_TRANSPORT")
                .is_some_and(|v| {
                    matches!(
                        v.trim().to_ascii_lowercase().as_str(),
                        "microsoft graph" | "microsoft_graph" | "microsoft-graph" | "graph"
                    )
                });
            if from_email.is_none() || from_name.is_none() {
                return false;
            }
            if is_graph {
                return env
                    .get_non_empty("GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID")
                    .is_some()
                    && env
                        .get_non_empty("GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET")
                        .is_some()
                    && env
                        .get_non_empty("GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL")
                        .is_some()
                    && env.get_non_empty("GLOBAL_EMAIL_SMTP_OAUTH_SCOPE").is_some();
            }
            let port_ok = env
                .get_non_empty("GLOBAL_EMAIL_SMTP_PORT")
                .and_then(|p| p.trim().parse::<i32>().ok())
                .is_some_and(|p| (1..=65535).contains(&p));
            if env.get_non_empty("GLOBAL_EMAIL_SMTP_HOST").is_none() || !port_ok {
                return false;
            }
            let is_oauth = env
                .get_non_empty("GLOBAL_EMAIL_SMTP_AUTH_TYPE")
                .is_some_and(|v| {
                    matches!(v.trim().to_ascii_lowercase().as_str(), "oauth" | "oauth2")
                });
            if is_oauth {
                return env.get_non_empty("GLOBAL_EMAIL_SMTP_USERNAME").is_some()
                    && env
                        .get_non_empty("GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID")
                        .is_some()
                    && env
                        .get_non_empty("GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET")
                        .is_some()
                    && env
                        .get_non_empty("GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL")
                        .is_some()
                    && env.get_non_empty("GLOBAL_EMAIL_SMTP_OAUTH_SCOPE").is_some();
            }
            true
        }
        _ => false,
    }
}

fn db_email_is_set_up(row: &sqlx::postgres::PgRow) -> bool {
    let server_type = row_str(row, "emailServerType").unwrap_or_else(|| "Custom SMTP".to_string());
    match server_type.as_str() {
        "Sendgrid" => {
            row_non_empty(row, "sendgridApiKey")
                && row_non_empty(row, "sendgridFromEmail")
                && row_non_empty(row, "sendgridFromName")
        }
        "Amazon SES" => {
            let uses_iam = row_str(row, "amazonSesAuthenticationType")
                .is_some_and(|v| v.eq_ignore_ascii_case("Server IAM Role"));
            (uses_iam
                || (row_non_empty(row, "amazonSesAccessKeyId")
                    && row_non_empty(row, "amazonSesSecretAccessKey")))
                && row_non_empty(row, "amazonSesRegion")
                && row_non_empty(row, "amazonSesFromEmail")
        }
        "Mailgun" => {
            row_non_empty(row, "mailgunApiKey")
                && row_non_empty(row, "mailgunDomain")
                && row_non_empty(row, "mailgunFromEmail")
        }
        "Postmark" => {
            row_non_empty(row, "postmarkServerToken") && row_non_empty(row, "postmarkFromEmail")
        }
        "Resend" => row_non_empty(row, "resendApiKey") && row_non_empty(row, "resendFromEmail"),
        _ => {
            let is_graph = row_str(row, "smtpTransportType")
                .is_some_and(|v| v.eq_ignore_ascii_case("Microsoft Graph"));
            if !row_non_empty(row, "smtpFromEmail") || !row_non_empty(row, "smtpFromName") {
                return false;
            }
            if is_graph {
                return row_non_empty(row, "smtpClientId")
                    && row_non_empty(row, "smtpClientSecret")
                    && row_non_empty(row, "smtpTokenUrl")
                    && row_non_empty(row, "smtpScope");
            }
            let smtp_port = row.try_get::<Option<i32>, _>("smtpPort").ok().flatten();
            if !row_non_empty(row, "smtpHost") || smtp_port.is_none_or(|p| p <= 0) {
                return false;
            }
            let is_oauth =
                row_str(row, "smtpAuthType").is_some_and(|v| v.eq_ignore_ascii_case("OAuth"));
            if is_oauth {
                return row_non_empty(row, "smtpUsername")
                    && row_non_empty(row, "smtpClientId")
                    && row_non_empty(row, "smtpClientSecret")
                    && row_non_empty(row, "smtpTokenUrl")
                    && row_non_empty(row, "smtpScope");
            }
            true
        }
    }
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

        let (team_res, in_project_res, can_email) = tokio::join!(
            find_invite_team(ctx),
            read_addresses_in_project(ctx, &asked.emails),
            can_send_invitation_email(ctx),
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
                if can_email {
                    description.push(Sentence::of(
                        INVITATIONS_TO_TEAM_LINE,
                        vec![("team", text(&team.name))],
                    ));
                } else {
                    description.push(Sentence::of(
                        INVITATIONS_JOIN_TEAM_LINE,
                        vec![("team", text(&team.name))],
                    ));
                    description.push(Sentence::plain(INVITATIONS_WITHOUT_EMAIL_LINE));
                }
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
                Ok(_) => invited.push(email.clone()),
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
        let email_clause = if can_email {
            " Each is emailed an invitation to accept."
        } else {
            " This server cannot send email yet, so no invitation email went: the invitations are created, and the server's admin can set up email, or share each invitation's link from Users."
        };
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
        let text_for_llm = format!(
            "Invited {} to this project, on the {} team.{email_clause} Until they accept, they are not paged: a policy that pages them reaches them once they join.{failed_clause}",
            invited.join(", "),
            invitation.team_name
        );

        let citation = Sentence::of(
            CITATION_INVITED,
            vec![("team", text(&invitation.team_name))],
        );
        let card = ActionCard {
            title: "People invited",
            heading: invited.join(", "),
            kind: "Invitation",
            line: vec![LinePart::Sentence(Sentence::of(
                if can_email {
                    CARD_LINE_INVITED
                } else {
                    CARD_LINE_INVITED_WITHOUT_EMAIL
                },
                vec![("team", text(&invitation.team_name))],
            ))],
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
