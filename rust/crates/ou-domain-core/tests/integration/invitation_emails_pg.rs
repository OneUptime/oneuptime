//! What somebody added to a project is emailed, and when (#17054), however they are added: by
//! the invite forms, the API or the Admin Dashboard, or by OneUptime itself. The emails are read
//! where the mail server would take them.

use super::account_emails_pg::{emails_sent, mail_through, Sent};
use super::leaving_a_project_pg::{Person, Scene, Server, TestResult, SECRET};
use super::team_memberships_pg::{memberships, object, owner, project_and_team};
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use ou_auth::invitation_email_window::InvitationEmailWindow;
use ou_auth::invitation_sso_sign_in::{confirm, InvitationSsoSignInOutcome, PickedProvider};
use ou_auth::message_limits::{MessageLimitConfig, MessageLimits};
use ou_auth::oidc::SsrfGuardedOidcHttpFetcher;
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::router::IdentityAppState;
use ou_auth::sso_consent::ProviderToConfirm;
use ou_auth::store::IdentityStore;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UserType,
};
use ou_domain_core::hooks::{TeamMemberHooks, SEND_INVITATION_EMAIL_KEY};
use ou_domain_core::CoreDomainState;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailTransports};
use ou_notifications::email_settings::{EmailServer, SendGridConfig};
use ou_security::{ClientIpResolver, InMemoryRateLimitStore};
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// How many invitations a project sends one address in an hour.
pub(super) const INVITATIONS_AN_HOUR: u64 = 3;
/// Where whoever has signed up signs in.
pub(super) const SIGN_IN: &str = "http://localhost/accounts";

/// What the mail server says to an email instead of taking it.
#[derive(Debug, Clone, Copy)]
pub(super) enum Refusal {
    NoSuchMailbox,
    /// It is given all of it, and says nothing.
    Silence,
}

/// The server's mail server.
#[derive(Debug, Clone, Default)]
pub(super) struct MailServer {
    taken: Sent,
    /// How many emails it did not take.
    refused: Arc<AtomicUsize>,
    pub(super) refusal: Arc<Mutex<Option<Refusal>>>,
}

#[async_trait]
impl MailTransport for MailServer {
    fn provider_name(&self) -> &'static str {
        "MailServer"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let Some(refusal) = *self.refusal.lock() else {
            self.taken.lock().push(message.clone());
            return Ok(None);
        };
        self.refused.fetch_add(1, Ordering::SeqCst);
        Err(match refusal {
            Refusal::NoSuchMailbox => EmailError::Smtp {
                response_code: Some(550),
                response: "550 5.1.1 No such mailbox".to_string(),
                message: "550 5.1.1 No such mailbox".to_string(),
                refused_inline_images: false,
            },
            Refusal::Silence => EmailError::Unanswered("no answer in time".to_string()),
        })
    }
}

#[async_trait]
impl MailTransports for MailServer {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

/// How a request says whom it adds.
#[derive(Debug, Clone, Copy)]
pub(super) enum Whom<'a> {
    /// By their address, as the invite forms do.
    Named(&'a str),
    /// By their account, as Add to Project does.
    Picked(Uuid),
}

/// The project Acme, which Olive owns, on a server that sends email.
pub(super) struct Acme {
    pub(super) scene: Scene,
    service: PgService,
    pub(super) mail: MailServer,
    /// Whom the project emailed within the hour.
    windows: Arc<InMemoryChallengeStore>,
    /// Whose invitation is being sent again.
    pub(super) locks: Arc<LocalCacheBackend>,
    pub(super) olive: Person,
}

impl Acme {
    pub(super) async fn start(pool: PgPool) -> TestResult<Self> {
        Self::start_on(pool, false).await
    }

    /// `is_hosted`: on OneUptime's cloud.
    pub(super) async fn start_on(pool: PgPool, is_hosted: bool) -> TestResult<Self> {
        let mail = MailServer::default();
        let emails = mail_through(mail.clone());
        let limits = Arc::new(MessageLimits::new(
            Arc::new(InMemoryRateLimitStore::new()),
            MessageLimitConfig {
                invitations_per_address_in_project: INVITATIONS_AN_HOUR,
                ..MessageLimitConfig::default()
            },
            ClientIpResolver::default(),
        ));
        let windows = Arc::new(InMemoryChallengeStore::new());
        let mut hooks = PgHookRegistry::new();
        hooks.register(
            "TeamMember",
            Arc::new(
                TeamMemberHooks::with_billing_enabled(is_hosted)
                    .with_mail_service(emails.clone())
                    .with_message_limits(limits.clone())
                    .with_invitation_windows(windows.clone()),
            ),
        )?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                encryption_secret: SECRET.to_string(),
                ..PgServiceConfig::default()
            },
        );
        let locks = Arc::new(LocalCacheBackend::new(100));
        let (its_windows, its_locks) = (windows.clone(), locks.clone());
        let own = move |state: &mut CoreDomainState| {
            state.config.billing_enabled = is_hosted;
            state.mail = Some(emails);
            state.message_limits = limits;
            state.challenges = its_windows;
            state.monitor_locks = its_locks;
        };
        let server = Server {
            own: Some(Box::new(own)),
            ..Server::default()
        };
        let scene = Scene::start_on(pool, server).await?;
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "emailServerType", "smtpHost",
                   "smtpPort", "smtpFromEmail", "smtpFromName")
               VALUES ($1, 1, 'Custom SMTP', 'smtp.example.com', 587, 'noreply@example.com',
                   'OneUptime')
               ON CONFLICT ("_id") DO UPDATE SET "emailServerType" = EXCLUDED."emailServerType",
                   "smtpHost" = EXCLUDED."smtpHost", "smtpPort" = EXCLUDED."smtpPort",
                   "smtpFromEmail" = EXCLUDED."smtpFromEmail",
                   "smtpFromName" = EXCLUDED."smtpFromName""#,
        )
        .bind(Uuid::nil())
        .execute(&scene.pool)
        .await?;
        let owners = scene.team("ProjectOwner").await?;
        let (olive, _) = scene.person(false, &[owners]).await?;
        let acme = Self {
            scene,
            service,
            mail,
            windows,
            locks,
            olive,
        };
        acme.name(acme.olive.id, "Olive").await?;
        Ok(acme)
    }

    pub(super) fn pool(&self) -> &PgPool {
        &self.scene.pool
    }

    /// Calls an account `name`: their address is `name` at example.com.
    pub(super) async fn name(&self, account: Uuid, name: &str) -> TestResult {
        sqlx::query(r#"UPDATE "User" SET "name" = $2, "email" = $3 WHERE "_id" = $1"#)
            .bind(account)
            .bind(name)
            .bind(address_of(name))
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// The account of `name`, which has a password once they have signed up.
    pub(super) async fn account(&self, name: &str, has_signed_up: bool) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "password")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(id)
        .bind(name)
        .bind(address_of(name))
        .bind(format!("user-{}", id.simple()))
        .bind(has_signed_up.then_some("a hash"))
        .execute(self.pool())
        .await?;
        Ok(id)
    }

    async fn reads(&self, account: Uuid, language: &str) -> TestResult {
        sqlx::query(r#"UPDATE "User" SET "language" = $2 WHERE "_id" = $1"#)
            .bind(account)
            .bind(language)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// The project manages its people's sign-in with a provider of its own.
    pub(super) async fn manage_sign_in(&self) -> TestResult {
        sqlx::query(
            r#"UPDATE "Project" SET "requireSsoForLogin" = true, "manageSignInWithSso" = true
               WHERE "_id" = $1"#,
        )
        .bind(self.scene.project)
        .execute(self.pool())
        .await?;
        sqlx::query(
            r#"INSERT INTO "ProjectSSO" ("_id", "version", "projectId", "name", "description",
                   "isEnabled", "signOnURL", "issuerURL", "publicCertificate", "signatureMethod",
                   "digestMethod")
               VALUES (gen_random_uuid(), 1, $1, 'Okta', 'For our staff', true,
                   'https://idp.example.com/sso', 'https://idp.example.com', 'CERT', 'RSA-SHA256',
                   'SHA256')"#,
        )
        .bind(self.scene.project)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    pub(super) fn olive(&self) -> InteractionProps {
        owner(self.olive.id, self.scene.project)
    }

    /// Adds somebody to `team` as `by` asks for it: their membership.
    pub(super) async fn add(
        &self,
        by: InteractionProps,
        team: Uuid,
        whom: Whom<'_>,
    ) -> TestResult<Result<Uuid, DbError>> {
        self.add_as(by, team, whom, false).await
    }

    pub(super) async fn add_as(
        &self,
        by: InteractionProps,
        team: Uuid,
        whom: Whom<'_>,
        is_accepted: bool,
    ) -> TestResult<Result<Uuid, DbError>> {
        let mut data = object(json!({
            "projectId": self.scene.project, "teamId": team, "hasAcceptedInvitation": is_accepted,
        }));
        if let Whom::Picked(account) = whom {
            data.insert("userId".to_string(), json!(account));
        }
        let mut create = CreateBy::new(data, by);
        if let Whom::Named(address) = whom {
            create.misc_data_props = object(json!({ "email": address }));
        }
        let created = match self.service.create_with(memberships()?, create).await {
            Ok(created) => created.record,
            Err(refused) => return Ok(Err(refused)),
        };
        let id = created["_id"].as_str().ok_or("no membership")?;
        Ok(Ok(id.parse()?))
    }

    /// Invites `whom` to a team of their own, as Olive.
    pub(super) async fn invite(&self, whom: Whom<'_>) -> TestResult<Uuid> {
        let team = self.scene.team("ProjectMember").await?;
        Ok(self.add(self.olive(), team, whom).await??)
    }

    /// A membership as it is kept, which nobody is emailed about.
    pub(super) async fn membership(
        &self,
        (project, team): (Uuid, Uuid),
        account: Uuid,
        is_accepted: bool,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(id)
        .bind(project)
        .bind(team)
        .bind(account)
        .bind(is_accepted)
        .execute(self.pool())
        .await?;
        Ok(id)
    }

    /// Takes a membership away, as `by` asks for it.
    pub(super) async fn remove(&self, by: InteractionProps, membership: Uuid) -> TestResult {
        let removed = self
            .service
            .delete_by(memberships()?, DeleteBy::by_id(membership, by))
            .await?;
        assert_eq!(removed, 1);
        Ok(())
    }

    /// The one email sent since the last were read.
    pub(super) async fn email(&self) -> TestResult<EmailMessage> {
        let mut sent = emails_sent(&self.mail.taken, 1).await;
        Ok(sent.pop().ok_or("no email")?)
    }

    /// Nothing was sent since the last were read: an email of before would come with the next.
    pub(super) async fn nothing_was_sent(&self) -> TestResult {
        let address = format!("{}@example.com", Uuid::new_v4().simple());
        self.invite(Whom::Named(&address)).await?;
        assert_eq!(self.email().await?.to, address);
        Ok(())
    }

    /// Waits until the project may email `account` an invitation, though it did within the hour.
    async fn hour_ends(&self, account: Uuid) -> TestResult {
        let (project, account) = (self.scene.project.to_string(), account.to_string());
        let windows = self.windows.as_ref();
        for _ in 0..200 {
            let mut hour = InvitationEmailWindow::claim(windows, &project, &account, 60).await;
            if hour.is_claimed {
                hour.release(windows).await;
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Err("the hour goes on".into())
    }

    /// Presses Resend Invitation of a membership as `person`.
    pub(super) async fn resend(
        &self,
        person: &Person,
        membership: Uuid,
    ) -> TestResult<(StatusCode, Value)> {
        let uri = resend_route(membership);
        self.scene.ask(person, Method::POST, &uri, None).await
    }
}

pub(super) fn resend_route(membership: Uuid) -> String {
    format!("/api/team-member/{membership}/resend-invitation")
}

pub(super) fn address_of(name: &str) -> String {
    format!("{}@example.com", name.to_lowercase())
}

/// Where the button of an invitation leads.
pub(super) fn link_of(email: &EmailMessage) -> TestResult<String> {
    let html = email.html.replace("&#x3D;", "=").replace("&amp;", "&");
    let link = html
        .split("href=\"")
        .find(|rest| rest.starts_with(SIGN_IN))
        .and_then(|rest| rest.split('"').next())
        .ok_or("the email leads nowhere")?;
    Ok(link.to_string())
}

/// Whoever has signed up signs in, and everybody else creates their account, whichever way the
/// request said whom it invites. The email names who invites, and a reply reaches them.
#[tokio::test]
async fn an_invitation_asks_for_what_its_reader_has_to_do() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    acme.account("Grace", true).await?;
    acme.account("Hugo", false).await?;
    let ivy = acme.account("Ivy", true).await?;
    let jo = acme.account("Jo", false).await?;
    for (whom, address, has_signed_up) in [
        (Whom::Named("new@example.com"), "new@example.com", false),
        (Whom::Named("Grace@example.com"), "grace@example.com", true),
        (Whom::Named("hugo@example.com"), "hugo@example.com", false),
        (Whom::Picked(ivy), "ivy@example.com", true),
        (Whom::Picked(jo), "jo@example.com", false),
    ] {
        acme.invite(whom).await?;
        let email = acme.email().await?;
        assert_eq!(email.to, address);
        assert_eq!(email.subject, "Olive invited you to Acme");
        assert_eq!(email.reply_to.as_deref(), Some("olive@example.com"));
        let link = link_of(&email)?;
        let (asked, button, other_button) = if has_signed_up {
            assert_eq!(link, SIGN_IN);
            (
                "Sign in to view and manage your invitations.",
                "Sign In to OneUptime",
                "Create Your Account",
            )
        } else {
            let their_own = format!("{SIGN_IN}/register?email={}", address.replace('@', "%40"));
            assert!(link.starts_with(&their_own), "{link}");
            (
                "Create your account to get started.",
                "Create Your Account",
                "Sign In to OneUptime",
            )
        };
        let by_olive = "Olive (olive@example.com) invited you to join Acme on OneUptime.";
        for expected in [by_olive, asked, button] {
            assert!(
                email.html.contains(expected),
                "{whom:?} {expected}: {}",
                email.html
            );
        }
        assert!(!email.html.contains(other_button), "{whom:?}");
    }
    Ok(())
}

/// Whoever is in the project at once is told so, and has nothing to accept. Somebody who is in
/// it already and signs in as ever is told nothing of another of its teams, nor is somebody who
/// adds themselves.
#[tokio::test]
async fn whoever_is_added_at_once_is_told_that_they_are_in() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let members = acme.scene.team("ProjectMember").await?;
    let (mira, _) = acme.scene.person(true, &[]).await?;
    acme.name(mira.id, "Mira").await?;
    let master_admin = || InteractionProps::master_admin(Some(mira.id.to_string()));

    // Added in the Admin Dashboard, with the invitation accepted for them.
    let grace = acme.account("Grace", true).await?;
    acme.add_as(master_admin(), members, Whom::Picked(grace), true)
        .await??;
    let email = acme.email().await?;
    assert_eq!(email.subject, "Mira added you to Acme");
    assert_eq!(link_of(&email)?, SIGN_IN);
    let told = "Mira (mira@example.com) added you to Acme on OneUptime. Sign in to get started - there is nothing for you to accept.";
    assert!(email.html.contains(told), "{}", email.html);

    // Joined before he created his account: the link to it he was sent lasts a week.
    let hugo = acme.account("Hugo", false).await?;
    acme.membership((acme.scene.project, members), hugo, true)
        .await?;
    acme.invite(Whom::Named("hugo@example.com")).await?;
    let email = acme.email().await?;
    assert_eq!(email.subject, "Olive added you to Acme");
    let register = format!("{SIGN_IN}/register?email=hugo%40example.com&token=");
    let link = link_of(&email)?;
    assert!(link.starts_with(&register), "{link}");
    let told = "Create your account to get started - your access is already waiting for you.";
    assert!(email.html.contains(told), "{}", email.html);

    // In the project already, and somebody who adds herself.
    acme.invite(Whom::Named("grace@example.com")).await?;
    acme.invite(Whom::Picked(grace)).await?;
    acme.add(master_admin(), members, Whom::Picked(mira.id))
        .await??;
    acme.nothing_was_sent().await
}

/// An API key invites in nobody's name. On OneUptime's cloud a reply goes to OneUptime.
#[tokio::test]
async fn an_invitation_names_who_made_it_and_only_a_server_of_ones_own_has_replies_go_to_them(
) -> TestResult {
    for is_hosted in [false, true] {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let acme = Acme::start_on(pool, is_hosted).await?;
        acme.invite(Whom::Named("grace@example.com")).await?;
        let email = acme.email().await?;
        assert_eq!(email.subject, "Olive invited you to Acme");
        let replies_to = (!is_hosted).then_some("olive@example.com");
        assert_eq!(email.reply_to.as_deref(), replies_to);

        let team = acme.scene.team("ProjectMember").await?;
        let api_key = InteractionProps {
            user_id: None,
            user_type: UserType::Api,
            api_key_id: Some(Uuid::new_v4().to_string()),
            ..acme.olive()
        };
        acme.add(api_key, team, Whom::Named("hugo@example.com"))
            .await??;
        let email = acme.email().await?;
        assert_eq!(email.subject, "You have been invited to Acme");
        assert_eq!(email.reply_to, None);
        assert!(!email.html.contains("olive@example.com"), "{}", email.html);
    }
    Ok(())
}

/// Six teams are one email. Resend Invitation still sends, and begins the hour again. Whoever
/// declined or had joined is emailed the next invitation; whoever somebody else took out is not.
#[tokio::test]
async fn a_project_emails_somebody_one_invitation_an_hour() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let grace = acme.account("Grace", true).await?;
    let by_address = Whom::Named("grace@example.com");
    let first = acme.invite(by_address).await?;
    for whom in [by_address, Whom::Picked(grace), by_address] {
        acme.invite(whom).await?;
    }
    assert_eq!(acme.email().await?.to, "grace@example.com");

    let (status, answer) = acme.resend(&acme.olive, first).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(acme.email().await?.to, "grace@example.com");
    let again = acme.invite(by_address).await?;
    acme.nothing_was_sent().await?;

    // Another project has an hour of its own.
    let (project, team) = project_and_team(acme.pool()).await?;
    let mut elsewhere = object(json!({ "projectId": project, "teamId": team }));
    elsewhere.insert("userId".to_string(), json!(grace));
    let create = CreateBy::new(elsewhere, owner(acme.olive.id, project));
    acme.service.create_with(memberships()?, create).await?;
    assert_eq!(acme.email().await?.to, "grace@example.com");

    // Olive takes one back: that is no word of Grace's.
    acme.remove(acme.olive(), again).await?;
    acme.invite(by_address).await?;
    acme.nothing_was_sent().await?;
    // She declines one herself.
    acme.remove(InteractionProps::root_for_person(grace), first)
        .await?;
    acme.invite(by_address).await?;
    assert_eq!(acme.email().await?.to, "grace@example.com");
    Ok(())
}

/// An invitation the mail server refuses takes nothing from the hour, nor from what the address
/// may be sent. One that may have gone counts.
#[tokio::test]
async fn an_invitation_that_was_not_sent_does_not_count() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let grace = acme.account("Grace", true).await?;
    *acme.mail.refusal.lock() = Some(Refusal::NoSuchMailbox);
    // More often than the project may invite her.
    for _ in 0..=INVITATIONS_AN_HOUR {
        acme.invite(Whom::Picked(grace)).await?;
        acme.hour_ends(grace).await?;
        // She is not in the project meanwhile, nor invited to it.
        sqlx::query(r#"DELETE FROM "TeamMember" WHERE "userId" = $1"#)
            .bind(grace)
            .execute(acme.pool())
            .await?;
    }
    *acme.mail.refusal.lock() = None;
    acme.invite(Whom::Picked(grace)).await?;
    assert_eq!(acme.email().await?.to, "grace@example.com");

    acme.account("Hugo", true).await?;
    let hugo = Whom::Named("hugo@example.com");
    let refused = acme.mail.refused.load(Ordering::SeqCst);
    *acme.mail.refusal.lock() = Some(Refusal::Silence);
    acme.invite(hugo).await?;
    for _ in 0..200 {
        if acme.mail.refused.load(Ordering::SeqCst) > refused {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    *acme.mail.refusal.lock() = None;
    acme.invite(hugo).await?;
    acme.nothing_was_sent().await
}

/// A project whose single sign-on manages the sign-in offers it, whether they have an account or
/// not: neither has a password there. On OneUptime's cloud the link of whoever has one confirms
/// it for their address too, so that no second email asks for it.
#[tokio::test]
async fn an_invitation_offers_the_single_sign_on_that_manages_the_sign_in() -> TestResult {
    for is_hosted in [false, true] {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let acme = Acme::start_on(pool, is_hosted).await?;
        acme.manage_sign_in().await?;
        let project = acme.scene.project;

        acme.invite(Whom::Named("new@example.com")).await?;
        let email = acme.email().await?;
        for expected in ["so there is no password to create.", "Sign In with SSO"] {
            let html = &email.html;
            assert!(html.contains(expected), "{expected}: {html}");
        }
        let register = format!("{SIGN_IN}/register?email=new%40example.com&token=");
        let link = link_of(&email)?;
        assert!(link.starts_with(&register), "{link}");

        let grace = acme.account("Grace", true).await?;
        acme.invite(Whom::Picked(grace)).await?;
        let link = link_of(&acme.email().await?)?;
        let page = format!("{SIGN_IN}/sso/{project}");
        if !is_hosted {
            assert_eq!(link, page);
            continue;
        }
        let signed = link
            .strip_prefix(&format!("{page}?invitation="))
            .and_then(|rest| rest.split_once("&signature="));
        let (token, signature) = signed.ok_or(link.clone())?;
        let mut server = AuthConfig::new("localhost", HttpProtocol::Http, SECRET);
        server.is_billing_enabled = true;
        let accounts = Arc::new(PgIdentityStore::new(acme.pool().clone(), &server));
        let sign_in = IdentityAppState::new(
            server,
            accounts.clone(),
            Arc::new(InMemoryChallengeStore::new()),
            Arc::new(SsrfGuardedOidcHttpFetcher::default()),
        )?;
        let (project, grace) = (project.to_string(), grace.to_string());
        let okta: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "ProjectSSO""#)
            .fetch_one(acme.pool())
            .await?;
        let okta = okta.to_string();
        let provider = accounts.find_saml_provider(&okta).await?.ok_or("no Okta")?;
        let provider = ProviderToConfirm::from(&provider).consent;
        let consent = || accounts.find_project_sso_consent(&project, &grace, &provider);
        assert!(consent().await?.is_none());
        let picked = PickedProvider {
            provider_type: "ProjectSSO",
            id: &okta,
        };
        assert_eq!(
            confirm(&sign_in, token, signature, &project, picked).await,
            InvitationSsoSignInOutcome::Confirmed
        );
        assert!(consent().await?.is_some());
    }
    Ok(())
}

/// Where the server requires single sign-on of everybody, its own page signs them in.
#[tokio::test]
async fn an_invitation_leads_to_the_servers_own_single_sign_on() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "requireSsoForLogin" = true"#)
        .execute(acme.pool())
        .await?;
    acme.account("Grace", true).await?;
    acme.invite(Whom::Named("grace@example.com")).await?;
    let email = acme.email().await?;
    assert_eq!(link_of(&email)?, format!("{SIGN_IN}/sso"));
    assert!(email.html.contains("Sign In with SSO"), "{}", email.html);
    Ok(())
}

/// In the language of whoever is invited, else of whoever invites.
#[tokio::test]
async fn an_invitation_is_in_its_readers_language_else_in_the_inviters() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let grace = acme.account("Grace", true).await?;
    acme.reads(grace, "de").await?;
    acme.reads(acme.olive.id, "fr").await?;
    for (address, subject, button) in [
        (
            "grace@example.com",
            "Olive hat Sie zu Acme eingeladen",
            "Bei OneUptime anmelden",
        ),
        (
            "new@example.com",
            "Olive vous a invité à rejoindre Acme",
            "Créer votre compte",
        ),
    ] {
        acme.invite(Whom::Named(address)).await?;
        let email = acme.email().await?;
        assert_eq!(
            (email.to.as_str(), email.subject.as_str()),
            (address, subject)
        );
        assert!(email.html.contains(button), "{button}: {}", email.html);
    }
    Ok(())
}

/// OneUptime itself says whom it emails of a membership it makes.
#[tokio::test]
async fn oneuptimes_own_invitation_is_emailed_where_it_asks_for_that() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let project = acme.scene.project;
    for (name, asked, is_accepted, is_emailed) in [
        ("Grace", Some(true), false, true),
        ("Hugo", Some(true), true, false),
        ("Ivy", Some(false), false, false),
        ("Jo", None, false, false),
    ] {
        let account = acme.account(name, true).await?;
        let team = acme.scene.team("ProjectMember").await?;
        let membership = object(json!({
            "projectId": project, "teamId": team, "userId": account,
            "hasAcceptedInvitation": is_accepted,
        }));
        let mut create = CreateBy::new(membership, InteractionProps::root());
        if let Some(asked) = asked {
            create
                .misc_data_props
                .insert(SEND_INVITATION_EMAIL_KEY.to_string(), json!(asked));
        }
        acme.service.create_with(memberships()?, create).await?;
        if is_emailed {
            let email = acme.email().await?;
            assert_eq!(email.to, address_of(name));
            assert_eq!(email.subject, "You have been invited to Acme");
        } else {
            acme.nothing_was_sent().await?;
        }
    }
    Ok(())
}
