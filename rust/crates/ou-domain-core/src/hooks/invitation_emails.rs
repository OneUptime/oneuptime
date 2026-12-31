//! Who is emailed as somebody is added to a team, and when (Node's
//! `TeamMemberService.onBeforeCreate` and `sendPlannedInvitation`). What the email says is
//! [`crate::invitation_email`]'s.

use super::*;
use crate::invitation_email::{Invitation, InvitationMailer};
use ou_auth::invitation_email_window::{
    InvitationEmailWindow, InvitationEmailWindowClaim, DEFAULT_INVITATION_EMAIL_WINDOW_SECONDS,
};
use ou_auth::message_limits::write_refusal;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_model_hooks::state_changes::in_background;

/// Set in the `miscDataProps` of OneUptime's own create of a membership: `true` emails whoever
/// has to accept it, and `false` nobody. SCIM invites somebody into several teams, and mails them
/// once (`ProjectSCIMAccountPolicy.addUserToTeam`).
pub const SEND_INVITATION_EMAIL_KEY: &str = "sendInvitationEmail";

/// Whether the membership is made accepted: nobody has to accept it. Read as the write binds it.
pub(super) fn is_accepted(create_by: &CreateBy) -> bool {
    let said = create_by.data.get("hasAcceptedInvitation");
    said.and_then(ou_db_pg::query::written_boolean) == Some(true)
}

/// The account the request picked.
fn picked_account(data: &Map<String, Value>) -> Option<String> {
    ["userId", "user"]
        .iter()
        .find_map(|key| data.get(*key).and_then(relation_id::read))
}

/// The address the request named somebody by.
pub(super) fn named_address(create_by: &CreateBy) -> Option<String> {
    let named = extract_wrapped_text(create_by.misc_data_props.get("email")).or_else(|| {
        if picked_account(&create_by.data).is_some() {
            return None;
        }
        ["inviteeEmail", "userEmail"]
            .iter()
            .find_map(|key| extract_wrapped_text(create_by.data.get(*key)))
    });
    named.map(|address| address.to_ascii_lowercase())
}

/// Whether somebody is in the project: as a member, or only `or_invited`.
pub(super) async fn is_in_project(
    ctx: &HookContext<'_>,
    project_id: &str,
    user_id: &str,
    or_invited: bool,
) -> Result<bool, DbError> {
    let mut query = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("userId".to_string(), json!(user_id)),
    ]);
    if !or_invited {
        query.insert("hasAcceptedInvitation".to_string(), json!(true));
    }
    let root = InteractionProps::root();
    let memberships = ctx
        .service
        .count_by(ctx.table, query, Some(1), &root, false)
        .await?;
    Ok(memberships.count > 0)
}

/// Whom a membership is made for.
#[derive(Default)]
pub(super) struct Invitee {
    /// Their account: none where nobody has the address yet.
    pub(super) user_id: Option<String>,
    /// The address they were named by, else their account's.
    pub(super) address: Option<String>,
    /// They were named by the address, not picked from the accounts.
    is_named_by_address: bool,
    /// Their account has a password: they can sign in.
    has_signed_up: bool,
}

impl Invitee {
    /// Whoever has the address `named`, or without one whom `data` picked. An address wins over
    /// an account beside it.
    pub(super) async fn read(
        ctx: &HookContext<'_>,
        data: &Map<String, Value>,
        named: Option<&str>,
    ) -> Result<Self, DbError> {
        let users = find_table("User")
            .ok_or_else(|| DbError::Database("The User table is not in the schema.".to_string()))?;
        let select = ["_id", "email", "password"].map(|column| (column.to_string(), json!(true)));
        let select = Map::from_iter(select);
        let root = InteractionProps::root();
        let picked = picked_account(data);
        let account = match (named, picked.as_deref().map(Uuid::parse_str)) {
            (Some(address), _) => {
                let query = Map::from_iter([("email".to_string(), json!(address))]);
                ctx.service
                    .find_by(users, query, Some(&select), None, 0, 1, &root, false)
                    .await?
                    .rows
                    .into_iter()
                    .next()
            }
            (None, Some(Ok(id))) => {
                ctx.service
                    .find_one_by_id(users, id, Some(&select), &root)
                    .await?
            }
            (None, _) => None,
        };
        let account = account.unwrap_or_default();
        Ok(Self {
            user_id: match named {
                Some(_) => account.get("_id").and_then(relation_id::read),
                None => picked,
            },
            address: named.map(str::to_string).or_else(|| {
                extract_wrapped_text(account.get("email")).map(|email| email.to_ascii_lowercase())
            }),
            is_named_by_address: named.is_some(),
            has_signed_up: extract_wrapped_text(account.get("password")).is_some(),
        })
    }

    /// Whether the membership `create_by` makes for them is emailed to them.
    ///
    /// Whoever is named by their address is, as the form that names them says, except somebody
    /// who has signed up and `is_member` already: they have nothing to accept or to claim
    /// (#8568). Whoever is picked from the accounts is emailed once, with the membership that
    /// brings them into the project, unless they made it themselves (#8421). OneUptime itself
    /// says whom it emails.
    pub(super) async fn is_emailed(
        &self,
        ctx: &HookContext<'_>,
        create_by: &CreateBy,
        project_id: &str,
        is_member: bool,
    ) -> Result<bool, DbError> {
        let props = &create_by.props;
        if let (true, Some(asked)) = (
            props.is_root,
            create_by.misc_data_props.get(SEND_INVITATION_EMAIL_KEY),
        ) {
            return Ok(asked == &Value::Bool(true) && !is_accepted(create_by));
        }
        if self.is_named_by_address {
            return Ok(!(is_member && self.has_signed_up));
        }
        let Some(user_id) = self.user_id.as_deref().filter(|_| !props.is_root) else {
            return Ok(false);
        };
        let is_themself = props
            .user_id
            .as_deref()
            .is_some_and(|caller| caller.eq_ignore_ascii_case(user_id));
        Ok(!is_themself && !is_in_project(ctx, project_id, user_id, true).await?)
    }
}

/// An invitation that is emailed once its membership is written.
pub(super) struct PlannedInvitation {
    address: String,
    /// Nobody has to accept it: the email says that they were added.
    is_accepted: bool,
    /// It goes to them no more often than the project may email them.
    is_counted: bool,
    /// What it was counted as.
    permit: Option<InvitationPermit>,
    /// The project's hour for the person.
    window: Option<InvitationEmailWindowClaim>,
}

impl TeamMemberHooks {
    /// Keeps in `windows` whom each project emailed an invitation within the hour
    /// ([`InvitationEmailWindow`]). Without it, every invitation is emailed.
    pub fn with_invitation_windows(mut self, windows: Arc<dyn ChallengeStore>) -> Self {
        self.invitation_windows = Some(windows);
        self
    }

    /// Whether the server bills its projects.
    pub(super) fn is_billing_enabled(&self, ctx: &HookContext<'_>) -> bool {
        self.billing_enabled
            .unwrap_or_else(|| ctx.service.rbac().is_billing_enabled)
    }

    /// Counts the email of the membership `create_by` makes for `invitee`, before anything is
    /// written for it: a refused invitation leaves nothing behind. An invitation somebody has to
    /// accept is the project's to send (#10179): once an hour to the same person, however many
    /// teams it is for, and no more often to an address than [`MessageLimits`] allows. `None`
    /// within the hour: the email they had stands, and Resend Invitation sends another.
    ///
    /// Whoever the project adds without an invitation (`joins_at_once`) is told so just as often,
    /// and joins without waiting for an email: past what their address may be sent, they are told
    /// nothing more.
    pub(super) async fn plan_invitation(
        &self,
        create_by: &CreateBy,
        project_id: &str,
        invitee: &Invitee,
        joins_at_once: bool,
    ) -> Result<Option<PlannedInvitation>, DbError> {
        let Some(address) = invitee.address.clone() else {
            return Ok(None);
        };
        let is_accepted = is_accepted(create_by);
        let mut planned = PlannedInvitation {
            address,
            is_accepted,
            is_counted: joins_at_once || !is_accepted,
            permit: None,
            window: None,
        };
        if !planned.is_counted {
            return Ok(Some(planned));
        }
        if let Some(user_id) = &invitee.user_id {
            if !self.open_window(&mut planned, project_id, user_id).await {
                return Ok(None);
            }
        }
        if let Some(limits) = &self.message_limits {
            let counted = limits.assert_project_may_invite(project_id, &planned.address);
            match counted.await {
                Ok(permit) => planned.permit = Some(permit),
                Err(refusal) => {
                    self.take_back(planned).await;
                    if joins_at_once {
                        return Ok(None);
                    }
                    return Err(write_refusal(refusal));
                }
            }
        }
        Ok(Some(planned))
    }

    /// Begins the project's hour for whoever `planned` goes to: `false` within one that has begun.
    pub(super) async fn open_window(
        &self,
        planned: &mut PlannedInvitation,
        project_id: &str,
        user_id: &str,
    ) -> bool {
        let Some(windows) = self
            .invitation_windows
            .as_deref()
            .filter(|_| planned.is_counted)
        else {
            return true;
        };
        let hour = DEFAULT_INVITATION_EMAIL_WINDOW_SECONDS;
        let claim = InvitationEmailWindow::claim(windows, project_id, user_id, hour).await;
        let is_claimed = claim.is_claimed;
        planned.window = Some(claim);
        is_claimed
    }

    /// Nothing went: the address gets its count back, and the project's next invitation is
    /// emailed.
    pub(super) async fn take_back(&self, planned: PlannedInvitation) {
        if let (Some(limits), Some(permit)) = (&self.message_limits, planned.permit) {
            limits.give_back_invitation(permit).await;
        }
        if let (Some(windows), Some(mut window)) = (&self.invitation_windows, planned.window) {
            window.release(windows.as_ref()).await;
        }
    }

    /// Emails the invitation of the membership `create_by` made, once the request has gone on: how
    /// long that takes tells nobody whether the address has an account (#10180).
    pub(super) async fn send_invitation(
        &self,
        ctx: &HookContext<'_>,
        planned: PlannedInvitation,
        create_by: &CreateBy,
        project_id: String,
        user_id: String,
    ) {
        let Some(mailer) = self.invitation_mailer(ctx) else {
            return self.take_back(planned).await;
        };
        let invitation = Invitation {
            project_id,
            user_id,
            email: planned.address.clone(),
            invited_by: create_by.props.user_id.clone(),
            is_accepted: planned.is_accepted,
        };
        let hooks = self.clone();
        in_background(async move {
            let Err(error) = mailer.send(&invitation).await else {
                return;
            };
            let Invitation {
                project_id,
                user_id,
                ..
            } = &invitation;
            warn!(%project_id, %user_id, %error, "an invitation to a project was not emailed");
            if !error.may_have_gone() {
                hooks.take_back(planned).await;
            }
        })
        .await;
    }

    /// What writes and sends invitations: nothing where the service has no database.
    fn invitation_mailer(&self, ctx: &HookContext<'_>) -> Option<InvitationMailer> {
        let pool = ctx.service.primary_pool()?;
        let env = EnvSource::from_process_env().unwrap_or_default();
        let host = env.get_non_empty("HOST");
        let host = host.as_deref().unwrap_or("localhost").trim_end_matches('/');
        let protocol = match env.http_protocol() {
            "https" => HttpProtocol::Https,
            _ => HttpProtocol::Http,
        };
        let (secret, previous_secret) = ctx.service.encryption_secrets();
        let mut server = AuthConfig::new(host, protocol, secret);
        server.previous_encryption_secret = previous_secret.map(str::to_string);
        server.is_billing_enabled = self.is_billing_enabled(ctx);
        let address = server.server_address();
        let is_billing_enabled = server.is_billing_enabled;
        let mail = self
            .mail
            .service(ctx.service, is_billing_enabled, &env, &address)?;
        Some(InvitationMailer {
            mail,
            accounts: Arc::new(PgIdentityStore::new(pool.clone(), &server)),
            server,
            timeout: None,
        })
    }

    /// Ends the hour of whoever had joined, and of whoever declined: another invitation is
    /// emailed. An invitation somebody else took back is neither, so a SCIM connection that takes
    /// people out and puts them back still mails them once an hour.
    pub(super) async fn end_windows(
        &self,
        removed: &[DeletedTeamMemberSnapshot],
        props: &InteractionProps,
    ) {
        let Some(windows) = self.invitation_windows.as_deref() else {
            return;
        };
        for member in removed {
            let is_themself = props
                .user_id
                .as_deref()
                .is_some_and(|caller| caller.eq_ignore_ascii_case(&member.user_id));
            if member.has_accepted_invitation || is_themself {
                let user = [member.user_id.as_str()];
                InvitationEmailWindow::end(windows, &member.project_id, &user).await;
            }
        }
    }
}
