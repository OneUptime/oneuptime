//! Resend Invitation (Node's `TeamMemberService.resendInvitation`, #9519): the invitation of
//! somebody who has not joined yet is emailed again, by whoever may invite them to that team.
//! The answer waits for the mail server, and says why nothing went.

use super::*;
use crate::invitation_email::{Invitation, InvitationMailer, InvitationNotSent};
use crate::users::build_live_mail_service;
use ou_auth::invitation_email_window::{
    InvitationEmailWindow, DEFAULT_INVITATION_EMAIL_WINDOW_SECONDS,
};
use ou_config::EnvSource;
use ou_notifications::email_address::is_valid_email_address;
use std::time::Duration;

/// Said alike of a membership that is gone and of another project's: nobody is told which IDs
/// another project has.
const NOT_INVITED_MESSAGE: &str =
    "They are no longer invited to this team. Reload the page to see who is.";
const JOINED_MESSAGE: &str =
    "They have joined the project already, so there is no invitation to send again.";
const NO_EMAIL_MESSAGE: &str = "This server cannot send email yet, so their invitation cannot be sent again. Ask your server's admin to set up email.";
const NO_EMAIL_MASTER_ADMIN_MESSAGE: &str = "This server cannot send email yet, so their invitation cannot be sent again. Set up email in the Admin Dashboard, or send them their invitation link yourself.";
const BEING_SENT_MESSAGE: &str =
    "Their invitation is being sent again already. Wait a moment, then reload the page.";

/// How long the mail server is waited for: whoever pressed Resend Invitation waits with it.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one resend holds back the next to the same person, if its server stops meanwhile.
const HELD_FOR: Duration = Duration::from_secs(60);

pub(super) async fn resend_invitation(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_credential_can_write(&props)?;
    // The Admin Dashboard works in no project: there it is the membership's own.
    let project_id = if props.is_master_admin {
        props.normalized_tenant_id()
    } else {
        let project_id = assert_tenant_scoped(&props)?;
        assert_authenticated_project_principal(&props, &project_id)?;
        Some(project_id)
    };
    let member_id = parse_uuid(&id, "Name the invitation to send again by its ID.")?;
    let not_invited = || DomainError::NotFound(NOT_INVITED_MESSAGE.to_string());
    let member = state
        .store
        .get_team_member(&member_id)
        .await?
        .filter(|member| {
            project_id
                .as_deref()
                .is_none_or(|project_id| member.project_id.eq_ignore_ascii_case(project_id))
        })
        .ok_or_else(not_invited)?;
    let Some(pool) = state.store.pg_pool() else {
        return resend_without_database(&state, &props, member).await;
    };
    let user_id = member.user_id.clone().ok_or_else(not_invited)?;
    assert_may_invite(&state, pool, &props, &member, &user_id).await?;
    if has_joined(&state, &member, &user_id).await? {
        return Err(DomainError::BadData(JOINED_MESSAGE.to_string()));
    }
    let account = state.store.get_user(&user_id).await?;
    let account = account.ok_or_else(not_invited)?;
    // The address the project invited, as their row shows it. Where their account has moved to
    // since is not the project's to learn.
    let invited = invited_address(pool, &member_id).await?.unwrap_or_default();
    let email = [&invited, &account.email]
        .into_iter()
        .map(|address| address.trim().to_ascii_lowercase())
        .find(|address| is_valid_email_address(address))
        .ok_or_else(not_invited)?;
    let invitation = Invitation {
        project_id: member.project_id,
        user_id,
        email,
        invited_by: props.user_id.clone(),
        is_accepted: false,
    };
    let mailer = invitation_mailer(&state, pool)?;
    if mailer
        .accounts
        .is_email_known_not_set_up()
        .await
        .map_err(domain_error_from_auth)?
    {
        let message = if props.is_master_admin {
            NO_EMAIL_MASTER_ADMIN_MESSAGE
        } else {
            NO_EMAIL_MESSAGE
        };
        return Err(DomainError::BadData(message.to_string()));
    }
    send_once_at_a_time(&state, &mailer, &invitation).await?;
    Ok(answer(&member.id, &invitation.email))
}

fn answer(team_member_id: &str, email: &str) -> Response {
    no_cache_json(json!({
        "teamMemberId": team_member_id,
        "email": email,
        "sent": true,
    }))
}

/// The address the project invited them at: with the invitation `team_member_id`, or else with the
/// newest of its others that has one. Somebody picked from its people is invited to one more team
/// without an address.
async fn invited_address(
    pool: &PgPool,
    team_member_id: &str,
) -> Result<Option<String>, DomainError> {
    sqlx::query_scalar(
        r#"SELECT invitation."inviteeEmail"
           FROM "TeamMember" this
           JOIN "TeamMember" invitation ON invitation."projectId" = this."projectId"
             AND invitation."userId" = this."userId"
           WHERE this."_id" = $1::uuid AND invitation."deletedAt" IS NULL
             AND btrim(invitation."inviteeEmail") <> ''
           ORDER BY invitation."_id" = this."_id" DESC, invitation."createdAt" DESC
           LIMIT 1"#,
    )
    .bind(team_member_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| DomainError::Internal(error.to_string()))
}

/// Whoever sends an invitation again may make it: they may add people to that team, and could
/// give every permission it has.
async fn assert_may_invite(
    state: &CoreDomainState,
    pool: &PgPool,
    props: &InteractionProps,
    member: &TeamMemberRecord,
    user_id: &str,
) -> Result<(), DomainError> {
    let table = find_table("TeamMember").ok_or_else(|| {
        DomainError::Internal("TeamMember table missing from schema.".to_string())
    })?;
    let service = pg_service_for_team_member(state, pool);
    let props = enrich_props_for_project(pool, props, &member.project_id).await?;
    let invitation = Map::from_iter([
        ("projectId".to_string(), json!(member.project_id)),
        ("teamId".to_string(), json!(member.team_id)),
        ("userId".to_string(), json!(user_id)),
    ]);
    service
        .check_caller_may_create(table, invitation, &props)
        .await?;
    ou_db_pg::grant_ceiling::assert_can_grant_team_permissions(
        &service,
        &member.team_id,
        &member.project_id,
        &props,
    )
    .await?;
    Ok(())
}

/// Whether they are in the project already, through this team or another.
async fn has_joined(
    state: &CoreDomainState,
    member: &TeamMemberRecord,
    user_id: &str,
) -> Result<bool, DomainError> {
    if member.has_accepted_invitation {
        return Ok(true);
    }
    let theirs = state.store.list_team_members_for_user(user_id).await?;
    Ok(theirs.iter().any(|other| {
        other.has_accepted_invitation && other.project_id.eq_ignore_ascii_case(&member.project_id)
    }))
}

fn invitation_mailer(
    state: &CoreDomainState,
    pool: &PgPool,
) -> Result<InvitationMailer, DomainError> {
    let accounts = state.identities.clone().ok_or_else(|| {
        DomainError::Internal("No accounts to write an invitation from.".to_string())
    })?;
    let server = state.config.server();
    let mail = state.mail.clone().unwrap_or_else(|| {
        let env = EnvSource::from_process_env().unwrap_or_default();
        build_live_mail_service(state, pool, &env, &server.server_address())
    });
    Ok(InvitationMailer {
        mail,
        accounts,
        server,
        timeout: Some(SEND_TIMEOUT),
    })
}

/// Sends `invitation`, unless it is being sent already: a second press sends nothing more. It
/// goes out all the same where nothing can be held.
async fn send_once_at_a_time(
    state: &CoreDomainState,
    mailer: &InvitationMailer,
    invitation: &Invitation,
) -> Result<(), DomainError> {
    let Invitation {
        project_id,
        user_id,
        ..
    } = invitation;
    let key = format!("TeamMemberService.resendInvitation:{project_id}-{user_id}");
    let held = match state.monitor_locks.acquire(&key, HELD_FOR).await {
        Ok(Some(held)) => Some(held),
        Ok(None) => return Err(DomainError::BadData(BEING_SENT_MESSAGE.to_string())),
        Err(error) => {
            tracing::warn!(%project_id, %user_id, %error, "an invitation is sent again without holding back another press");
            None
        }
    };
    let sent = send_counted(state, mailer, invitation).await;
    if let Some(held) = held {
        if let Err(error) = state.monitor_locks.release(&held).await {
            tracing::warn!(%project_id, %user_id, %error, "a resent invitation holds back the next for a minute");
        }
    }
    sent
}

/// Counts `invitation` and sends it. Its address gets the count back when nothing went.
async fn send_counted(
    state: &CoreDomainState,
    mailer: &InvitationMailer,
    invitation: &Invitation,
) -> Result<(), DomainError> {
    let Invitation {
        project_id,
        user_id,
        email,
        ..
    } = invitation;
    let permit = state
        .message_limits
        .assert_project_may_invite(project_id, email)
        .await
        .map_err(domain_error_from_auth)?;
    let Err(error) = mailer.send(invitation).await else {
        // An invitation to another team within the hour emails them nothing more.
        let (windows, hour) = (
            state.challenges.as_ref(),
            DEFAULT_INVITATION_EMAIL_WINDOW_SECONDS,
        );
        InvitationEmailWindow::renew(windows, project_id, user_id, hour).await;
        return Ok(());
    };
    tracing::warn!(%project_id, %user_id, %error, "an invitation was not sent again");
    if error.may_have_gone() {
        return Err(DomainError::BadData(format!("The invitation email to {email} may not have been sent: the mail service did not answer in time. Check the Email tab of the project's Notification Logs before you send it again.")));
    }
    state.message_limits.give_back_invitation(permit).await;
    let reason = error.reason().unwrap_or_else(|| {
        "Check the Email tab of the project's Notification Logs to see why.".to_string()
    });
    Err(match error {
        InvitationNotSent::Gone => DomainError::NotFound(NOT_INVITED_MESSAGE.to_string()),
        InvitationNotSent::NotRead(error) => domain_error_from_auth(error),
        InvitationNotSent::Refused(_) => DomainError::BadData(format!(
            "The invitation email to {email} was not sent. {reason}"
        )),
    })
}

/// A state without a database only notes that the invitation went.
async fn resend_without_database(
    state: &CoreDomainState,
    props: &InteractionProps,
    mut member: TeamMemberRecord,
) -> Result<Response, DomainError> {
    assert_permitted_in_project(
        props,
        &member.project_id,
        TEAM_MEMBER_CREATE_PERMISSIONS,
        "You do not have permission to resend team invitations.",
    )?;
    if member.has_accepted_invitation {
        return Err(DomainError::BadData(JOINED_MESSAGE.to_string()));
    }
    state
        .message_limits
        .assert_project_may_invite(&member.project_id, &member.email)
        .await
        .map_err(domain_error_from_auth)?;
    member.invitation_email_sent = true;
    state.store.upsert_team_member(member.clone()).await?;
    Ok(answer(&member.id, &member.email))
}
