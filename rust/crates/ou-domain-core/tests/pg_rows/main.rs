//! The rows both releases share. A row written as Node's services write it
//! (`ProjectService`, `ProjectUserPreferenceService`, `TeamMemberService`,
//! `UserService`, `UserSessionService`, `ApiKeyService`; in `monitors`
//! `MonitorService` and the services of what hangs off a monitor; in
//! `channels` the services of a person's notification channels; in
//! `settings` those of files, custom fields and domains; in `network`
//! those of the network inventory, hosts and clouds; the columns of
//! their entities in `Common/Models/DatabaseModels`) is read by
//! `PgCoreStore`, and what `PgCoreStore` writes is in the columns, and the
//! JSON shapes, Node reads; the `User` table ou-auth's `PgIdentityStore`
//! keeps too.

mod accounts;
mod channels;
mod monitors;
mod network;
mod settings;

use chrono::{DateTime, Utc};
use ou_auth::account_links::hash_link_token;
use ou_auth::crypto_tokens::{hash_backup_code, totp_otp_url};
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::router::IdentityStore;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_db_pg::{AccessChange, AccessChangeAnnouncer, PlanType, RehashOnUse};
use ou_domain_core::pg_store::{
    hidden_products_of, onboarding_state_json, onboarding_state_of, visible_products_of,
    PgCoreStore, API_KEY_WITHOUT_END_MS, REFERS_TO_NOTHING_MESSAGE, SIGNED_IN_WITHOUT_SSO_REASON,
    SIGN_IN_SETTINGS_CLEARED_REASON, STORE_UNAVAILABLE_MESSAGE,
};
use ou_domain_core::{
    ApiKeyRecord, DomainError, GlobalConfigStore, MemberOnboardingState, PasswordRehash,
    ProjectRecord, ProjectStore, TeamMemberRecord, UserRecord, UserStore, UserTotpAuthenticator,
    UserWebAuthnCredential,
};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "pg-rows-secret";
const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const USER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const TEAM: &str = "0e000000-0000-4000-8000-000000000001";

/// A user as Node's `UserService.create` leaves one who signed up.
async fn node_user(pool: &PgPool, id: &str, email: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "password", "isEmailVerified",
           "isMasterAdmin", "isBlocked", "enableTwoFactorAuth", "version", "timezone")
           VALUES ($1, $2, 'Olive Owner', 'olive-owner-1234567890', 'node-hash', true, false,
           false, false, 1, 'Europe/London')"#,
    )
    .bind(Uuid::parse_str(id)?)
    .bind(email)
    .execute(pool)
    .await?;
    Ok(())
}

/// A project as Node's `ProjectService.create` leaves one, with its plan
/// and a choice of products made on Project Settings > Products.
async fn node_project(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "planName", "trialEndsAt",
           "smsOrCallCurrentBalanceInUSDCents", "requireSsoForLogin", "manageSignInWithSso",
           "incidentCounter", "alertCounter", "incidentNumberPrefix", "alertNumberPrefix",
           "scheduledMaintenanceNumberPrefix", "incidentRetentionInDays", "alertRetentionInDays",
           "productSettings", "memberOnboardingConfig", "version")
           VALUES ($1, 'Acme Prod', 'acme-prod-1234567890', 'Scale', '2026-02-01T00:00:00Z', 1234,
           true, true, 41, 7, 'INC-', NULL, 'SM-', 30, 0,
           '{"hidden": ["logs", "traces"], "keptHiddenWithData": ["logs"], "chosenBy": "member"}',
           '{"isEnabled": false, "welcomeTitle": "Hi"}', 3)"#,
    )
    .bind(Uuid::parse_str(PROJECT)?)
    .execute(pool)
    .await?;
    Ok(())
}

async fn pool() -> Result<Option<(ou_testkit::TestPgDatabase, PgPool)>, Box<dyn std::error::Error>>
{
    Ok(ou_db_pg::testing::fresh_pool().await?)
}

fn auth(pool: &PgPool) -> PgIdentityStore {
    PgIdentityStore::new(
        pool.clone(),
        &AuthConfig::new("oneuptime.example.com", HttpProtocol::Http, SECRET),
    )
}

/// What every server was told, in order: what `PgAuthResolver` announces.
#[derive(Debug, Default)]
struct Announced(parking_lot::Mutex<Vec<AccessChange>>);

#[async_trait::async_trait]
impl AccessChangeAnnouncer for Announced {
    async fn announce(&self, change: AccessChange) {
        self.0.lock().push(change);
    }
}

impl Announced {
    /// What was announced since this was last asked.
    fn taken(&self) -> Vec<AccessChange> {
        std::mem::take(&mut *self.0.lock())
    }
}

/// These sessions ended, as Node's `UserSessionService` announces them.
fn sessions_ended(ids: &[&str]) -> AccessChange {
    AccessChange::SessionsEnded {
        user_id: None,
        session_ids: Some(ids.iter().map(ToString::to_string).collect()),
    }
}

async fn column<T>(pool: &PgPool, sql: &str) -> Result<T, Box<dyn std::error::Error>>
where
    T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
{
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_one(pool)
        .await?)
}

#[tokio::test]
async fn a_project_node_wrote_is_read_with_its_people_and_providers() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    node_user(&pool, USER, "owner@acme.test").await?;
    node_project(&pool).await?;
    // `ProjectUserPreferenceService.setPinnedProducts` and `markCompleted`.
    sqlx::query(
        r#"INSERT INTO "ProjectUserPreference" ("projectId", "userId", "pinnedProducts",
           "memberOnboardingState", "version") VALUES ($1, $2, '["monitors", "logs"]',
           '{"completedAt": "2026-01-02T03:04:05.000Z", "deferredAt": null}', 1)"#,
    )
    .bind(Uuid::parse_str(PROJECT)?)
    .bind(Uuid::parse_str(USER)?)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectSSO" ("_id", "projectId", "name", "description", "isEnabled",
           "signatureMethod", "digestMethod", "signOnURL", "issuerURL", "publicCertificate",
           "version") VALUES ($1, $2, 'Okta', 'Company sign-in', true, 'RSA-SHA256', 'SHA256',
           'https://idp.test/sso', 'https://idp.test', 'certificate', 1)"#,
    )
    .bind(Uuid::parse_str("50000000-0000-4000-8000-000000000001")?)
    .bind(Uuid::parse_str(PROJECT)?)
    .execute(&pool)
    .await?;
    let store = PgCoreStore::new(pool.clone());

    let project = store
        .get_project(&PROJECT.to_uppercase())
        .await?
        .ok_or("no project")?;
    assert_eq!(
        (project.id.as_str(), project.name.as_str()),
        (PROJECT, "Acme Prod")
    );
    assert_eq!(project.plan, PlanType::Scale);
    assert_eq!(project.trial_ends_at_ms, Some(1_769_904_000_000));
    assert_eq!(project.sms_or_call_balance_cents, 1234);
    assert!(project.require_sso_for_login && project.manage_sign_in_with_sso);
    assert_eq!(project.numbering.incident_counter, 41);
    assert_eq!(project.numbering.alert_counter, 7);
    assert_eq!(project.numbering.incident_prefix, "INC-");
    assert_eq!(
        project.numbering.alert_prefix, "",
        "no prefix, as Node shows none"
    );
    assert_eq!(
        (
            project.retention.incident_days,
            project.retention.alert_days
        ),
        (30, 0)
    );
    assert!(!project.visible_products.contains(&"logs".to_string()));
    assert!(project.visible_products.contains(&"monitors".to_string()));
    assert_eq!(project.visible_products.len(), 45 - 2);
    assert_eq!(
        project.onboarding_config,
        json!({ "isEnabled": false, "welcomeTitle": "Hi" })
    );
    assert_eq!(
        project.user_pinned_products.get(USER),
        Some(&vec!["monitors".to_string(), "logs".to_string()])
    );
    assert_eq!(
        project.sso_providers,
        vec![json!({
            "_id": "50000000-0000-4000-8000-000000000001",
            "name": "Okta",
            "description": "Company sign-in",
            "isEnabled": true,
        })]
    );
    assert!(project.oidc_providers.is_empty());
    assert_eq!(store.list_projects().await?.len(), 1);

    let onboarding = store.get_member_onboarding(PROJECT, USER).await?;
    assert_eq!(
        onboarding,
        MemberOnboardingState {
            completed: true,
            deferred: false,
            updated_at_ms: Some(1_767_323_045_000),
        }
    );
    // Nobody's state, or nobody's IDs: nothing done yet.
    assert_eq!(
        store.get_member_onboarding(PROJECT, PROJECT).await?,
        MemberOnboardingState::default()
    );
    assert_eq!(
        store.get_member_onboarding("nope", USER).await?,
        MemberOnboardingState::default()
    );
    assert!(store.get_project("nope").await?.is_none());
    assert!(store.get_project(USER).await?.is_none());

    // A server that does not bill leaves a project without a plan, and a
    // plan this release does not know is none: a new project's is answered.
    for plan in [None, Some("Platinum")] {
        sqlx::query(r#"UPDATE "Project" SET "planName" = $1"#)
            .bind(plan)
            .execute(&pool)
            .await?;
        let project = store.get_project(PROJECT).await?.ok_or("no project")?;
        assert_eq!(project.plan, ProjectRecord::new(PROJECT, "").plan);
    }
    assert_eq!(format!("{store:?}"), "PgCoreStore { .. }");
    Ok(())
}

#[tokio::test]
async fn what_rust_writes_of_a_project_is_what_node_reads() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    node_user(&pool, USER, "owner@acme.test").await?;
    node_project(&pool).await?;
    let store = PgCoreStore::new(pool.clone());

    let mut project = store.get_project(PROJECT).await?.ok_or("no project")?;
    // Written back as read, nothing Node keeps moves but the version.
    let before: Value = column(
        &pool,
        r#"SELECT to_jsonb(p) - 'version' - 'updatedAt' FROM "Project" p"#,
    )
    .await?;
    store.upsert_project(project.clone()).await?;
    let after: Value = column(
        &pool,
        r#"SELECT to_jsonb(p) - 'version' - 'updatedAt' FROM "Project" p"#,
    )
    .await?;
    assert_eq!(before, after);
    assert_eq!(
        column::<i32>(&pool, r#"SELECT "version" FROM "Project""#).await?,
        4
    );

    project.visible_products.retain(|p| p != "metrics");
    project.plan = PlanType::Growth;
    project.numbering.alert_prefix = "ALERT-".to_string();
    project.onboarding_config = json!({ "isEnabled": true });
    project
        .user_pinned_products
        .insert(USER.to_string(), vec!["incidents".to_string()]);
    store.upsert_project(project).await?;
    let row = sqlx::query(
        r#"SELECT "planName", "alertNumberPrefix", "productSettings", "memberOnboardingConfig"
           FROM "Project""#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("planName")?, "Growth");
    assert_eq!(row.try_get::<String, _>("alertNumberPrefix")?, "ALERT-");
    // `ProjectProducts`' shape: the hidden products in the menu's order, the
    // ones kept hidden with data kept.
    assert_eq!(
        row.try_get::<Value, _>("productSettings")?,
        json!({ "hidden": ["logs", "metrics", "traces"], "keptHiddenWithData": ["logs"], "chosenBy": "member" })
    );
    assert_eq!(
        row.try_get::<Value, _>("memberOnboardingConfig")?,
        json!({ "isEnabled": true })
    );
    let pins: Value = column(
        &pool,
        r#"SELECT "pinnedProducts" FROM "ProjectUserPreference""#,
    )
    .await?;
    assert_eq!(pins, json!(["incidents"]));

    // A new project: its slug made from its name, nothing chosen kept as null.
    let other = "22222222-2222-4222-8222-222222222222";
    let mut fresh = ProjectRecord::new(other, "Other Co");
    fresh.visible_products = visible_products_of(None);
    store.upsert_project(fresh).await?;
    let row = sqlx::query(
        r#"SELECT "slug", "productSettings", "memberOnboardingConfig", "version"
           FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(other)?)
    .fetch_one(&pool)
    .await?;
    assert!(row.try_get::<String, _>("slug")?.starts_with("other-co-"));
    assert_eq!(row.try_get::<Option<Value>, _>("productSettings")?, None);
    assert_eq!(
        row.try_get::<Option<Value>, _>("memberOnboardingConfig")?,
        None
    );
    assert_eq!(row.try_get::<i32, _>("version")?, 1);

    // Out of the `integer` column's range: refused, as Postgres would.
    let mut rich = ProjectRecord::new(other, "Other Co");
    rich.sms_or_call_balance_cents = i64::MAX;
    let Err(DomainError::BadData(message)) = store.upsert_project(rich).await else {
        return Err("a balance no column holds was written".into());
    };
    assert_eq!(message, "The SMS and call balance is out of range.");
    let mut far = ProjectRecord::new(other, "Other Co");
    far.numbering.incident_counter = u64::MAX;
    assert!(store.upsert_project(far).await.is_err());

    // Deleted outright, as Node deletes it: its people's preferences go too.
    let mut gone = store.get_project(PROJECT).await?.ok_or("no project")?;
    gone.is_deleted = true;
    store.upsert_project(gone).await?;
    assert!(store.get_project(PROJECT).await?.is_none());
    let left: i64 = column(&pool, r#"SELECT COUNT(*) FROM "ProjectUserPreference""#).await?;
    assert_eq!(left, 0);
    let Err(DomainError::BadData(_)) = store.upsert_project(ProjectRecord::new("nope", "x")).await
    else {
        return Err("a project without a UUID was written".into());
    };
    Ok(())
}

#[tokio::test]
async fn a_members_onboarding_is_kept_as_node_keeps_it() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    node_user(&pool, USER, "owner@acme.test").await?;
    node_project(&pool).await?;
    let store = PgCoreStore::new(pool.clone());
    let deferred = MemberOnboardingState {
        completed: false,
        deferred: true,
        updated_at_ms: Some(1_767_225_600_000),
    };
    store
        .set_member_onboarding(PROJECT, USER, deferred.clone())
        .await?;
    let kept: Value = column(
        &pool,
        r#"SELECT "memberOnboardingState" FROM "ProjectUserPreference""#,
    )
    .await?;
    assert_eq!(
        kept,
        json!({ "completedAt": null, "deferredAt": "2026-01-01T00:00:00.000Z" })
    );
    assert_eq!(store.get_member_onboarding(PROJECT, USER).await?, deferred);
    // Completed later: when it was deferred is kept, as `markCompleted` keeps it.
    let done = MemberOnboardingState {
        completed: true,
        deferred: true,
        updated_at_ms: Some(1_767_312_000_000),
    };
    store
        .set_member_onboarding(PROJECT, USER, done.clone())
        .await?;
    let kept: Value = column(
        &pool,
        r#"SELECT "memberOnboardingState" FROM "ProjectUserPreference""#,
    )
    .await?;
    assert_eq!(
        kept,
        json!({ "completedAt": "2026-01-02T00:00:00.000Z", "deferredAt": "2026-01-01T00:00:00.000Z" })
    );
    let Err(DomainError::BadData(_)) = store.set_member_onboarding("nope", USER, done).await else {
        return Err("a state without UUIDs was kept".into());
    };

    // The JSON alone: a moment that is no time reads as the epoch, a blank one
    // as none, and a state without a moment takes now.
    let odd = json!({ "completedAt": "yesterday", "deferredAt": " " });
    assert_eq!(
        onboarding_state_of(Some(&odd)),
        MemberOnboardingState {
            completed: true,
            deferred: false,
            updated_at_ms: Some(0)
        }
    );
    let now = onboarding_state_json(
        &MemberOnboardingState {
            completed: true,
            deferred: false,
            updated_at_ms: None,
        },
        None,
    );
    assert!(now["completedAt"]
        .as_str()
        .is_some_and(|s| s.ends_with('Z')));
    assert_eq!(
        hidden_products_of(&visible_products_of(None)),
        Vec::<&str>::new()
    );
    Ok(())
}

#[tokio::test]
async fn team_members_are_node_rows_and_an_invitee_gets_an_account() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    node_user(&pool, USER, "owner@acme.test").await?;
    node_project(&pool).await?;
    // `TeamService.create` and `TeamMemberService.create` for the owner.
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "shouldHaveAtLeastOneMember",
           "version") VALUES ($1, $2, 'Owners', 'owners-1234567890', true, 1)"#,
    )
    .bind(Uuid::parse_str(TEAM)?)
    .bind(Uuid::parse_str(PROJECT)?)
    .execute(&pool)
    .await?;
    let owner_membership = "0e000000-0000-4000-8000-000000000002";
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId",
           "hasAcceptedInvitation", "invitationAcceptedAt", "version")
           VALUES ($1, $2, $3, $4, true, now(), 1)"#,
    )
    .bind(Uuid::parse_str(owner_membership)?)
    .bind(Uuid::parse_str(PROJECT)?)
    .bind(Uuid::parse_str(TEAM)?)
    .bind(Uuid::parse_str(USER)?)
    .execute(&pool)
    .await?;
    let store = PgCoreStore::new(pool.clone());

    let team = store.get_team(TEAM).await?.ok_or("no team")?;
    assert_eq!(
        (team.name.as_str(), team.should_have_at_least_one_member),
        ("Owners", true)
    );
    assert_eq!(store.list_teams_in_project(PROJECT).await?.len(), 1);
    let member = store
        .get_team_member(owner_membership)
        .await?
        .ok_or("no member")?;
    assert_eq!(member.user_id.as_deref(), Some(USER));
    assert_eq!(
        (member.email.as_str(), member.name.as_str()),
        ("owner@acme.test", "Olive Owner")
    );
    assert!(member.has_accepted_invitation && member.has_signed_up);
    assert_eq!(
        member.invitation_token, owner_membership,
        "the invitation is the row"
    );
    assert!(store.is_active_project_member(PROJECT, USER).await?);

    // An invitation to an address with no account: Node makes the account.
    let invite = "0e000000-0000-4000-8000-000000000003";
    store
        .upsert_team_member(TeamMemberRecord {
            id: invite.to_string(),
            project_id: PROJECT.to_string(),
            team_id: TEAM.to_string(),
            user_id: None,
            email: " New@Acme.test ".to_string(),
            name: "Nina New".to_string(),
            has_accepted_invitation: false,
            has_signed_up: false,
            invitation_email_sent: false,
            invitation_token: String::new(),
        })
        .await?;
    let invited = store
        .get_team_member(invite)
        .await?
        .ok_or("no invitation")?;
    let account = invited.user_id.clone().ok_or("no account")?;
    let row = sqlx::query(
        r#"SELECT "email", "isEmailVerified", "password", "slug" FROM "User" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&account)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("email")?, "new@acme.test");
    assert!(row.try_get::<bool, _>("isEmailVerified")?);
    assert_eq!(row.try_get::<Option<String>, _>("password")?, None);
    assert!(!invited.has_signed_up);
    assert_eq!(
        (invited.email.as_str(), invited.name.as_str()),
        ("new@acme.test", "Nina New")
    );
    assert!(!store.is_active_project_member(PROJECT, &account).await?);

    // A second invitation to the address finds that account; accepting it
    // stamps when.
    let again = "0e000000-0000-4000-8000-000000000004";
    let mut second = invited.clone();
    second.id = again.to_string();
    second.user_id = None;
    second.has_accepted_invitation = true;
    store.upsert_team_member(second.clone()).await?;
    let accepted = sqlx::query(
        r#"SELECT "userId", "invitationAcceptedAt" FROM "TeamMember" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(again)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(accepted.try_get::<Uuid, _>("userId")?.to_string(), account);
    assert!(accepted
        .try_get::<Option<DateTime<Utc>>, _>("invitationAcceptedAt")?
        .is_some());
    second.has_accepted_invitation = false;
    store.upsert_team_member(second).await?;
    let unstamped: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "invitationAcceptedAt" FROM "TeamMember" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(again)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(unstamped, None);

    assert_eq!(store.list_team_members_in_project(PROJECT).await?.len(), 3);
    assert_eq!(store.list_team_members_for_user(&account).await?.len(), 2);
    assert_eq!(store.list_all_team_members().await?.len(), 3);
    assert!(store.delete_team_member(again).await?);
    assert!(!store.delete_team_member(again).await?);

    // Nothing for IDs no row has; refused writes for ones none can.
    assert!(store.get_team("nope").await?.is_none());
    assert!(store.list_teams_in_project("nope").await?.is_empty());
    assert!(store.get_team_member("nope").await?.is_none());
    assert!(store.list_team_members_in_project("nope").await?.is_empty());
    assert!(store.list_team_members_for_user("nope").await?.is_empty());
    assert!(!store.delete_team_member("nope").await?);
    assert!(!store.is_active_project_member("nope", USER).await?);
    let mut broken = invited.clone();
    broken.team_id = "nope".to_string();
    assert!(matches!(
        store.upsert_team_member(broken).await,
        Err(DomainError::BadData(_))
    ));
    let mut nobody = invited.clone();
    nobody.user_id = Some("nope".to_string());
    assert!(matches!(
        store.upsert_team_member(nobody).await,
        Err(DomainError::BadData(_))
    ));
    let mut blank = invited.clone();
    blank.user_id = None;
    blank.email = " ".to_string();
    assert!(
        matches!(store.upsert_team_member(blank).await, Err(DomainError::BadData(m)) if m == "Email is required.")
    );
    // A team that is not there: Postgres refuses it by its foreign key.
    let mut orphan = invited;
    orphan.team_id = "0e000000-0000-4000-8000-0000000000ff".to_string();
    assert!(
        matches!(store.upsert_team_member(orphan).await, Err(DomainError::BadData(m)) if m == REFERS_TO_NOTHING_MESSAGE)
    );
    Ok(())
}

#[tokio::test]
async fn users_are_one_table_with_ou_auth() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    let store = PgCoreStore::new(pool.clone());
    let identity = auth(&pool);

    // An admin's password link: the token's hash where ou-auth's reset page
    // looks for it.
    let mut user = UserRecord::new(USER, " Owner@Acme.TEST ", "Olive Owner");
    user.reset_password_token_hash = Some(hash_link_token("the-token", SECRET));
    user.reset_password_expires_at_ms = Some(4_102_444_800_000);
    user.company_name = Some("Acme".to_string());
    user.profile_picture_bytes = Some(vec![0x89, 0x50]);
    user.profile_picture_mime = Some("image/png".to_string());
    store.upsert_user(user).await?;
    let found = identity
        .find_user_by_reset_token(&hash_link_token("the-token", SECRET))
        .await?
        .ok_or("ou-auth did not find the link")?;
    assert_eq!(
        (found.id.as_str(), found.email.as_str()),
        (USER, "owner@acme.test")
    );
    let mut saved = store.get_user(USER).await?.ok_or("no user")?;
    assert_eq!(saved.company_name.as_deref(), Some("Acme"));
    assert!(!saved.has_local_sign_in);
    // An account is read without its picture, which is there by itself.
    assert_eq!(saved.profile_picture_bytes, None);
    let picture = store.profile_picture(USER).await?.ok_or("no picture")?;
    assert_eq!(picture.bytes, [0x89, 0x50]);
    assert_eq!(picture.mime_type.as_deref(), Some("image/png"));
    // The same picture again makes no new file; none clears it.
    saved.profile_picture_bytes = Some(picture.bytes);
    saved.profile_picture_mime = picture.mime_type;
    store.upsert_user(saved.clone()).await?;
    assert_eq!(
        column::<i64>(&pool, r#"SELECT COUNT(*) FROM "File""#).await?,
        1
    );
    let mut plain = saved.clone();
    plain.profile_picture_bytes = None;
    store.upsert_user(plain).await?;
    assert_eq!(store.profile_picture(USER).await?, None);
    assert_eq!(store.profile_picture("nobody").await?, None);

    // Its second steps: rows of their own, which ou-auth reads and spends.
    let mut user = store.get_user(USER).await?.ok_or("no user")?;
    let app = "0f000000-0000-4000-8000-000000000001";
    let pending_app = "0f000000-0000-4000-8000-000000000002";
    user.totp_authenticators = vec![
        UserTotpAuthenticator {
            id: app.to_string(),
            name: "Phone".to_string(),
            secret: "JBSWY3DPEHPK3PXP".to_string(),
            is_verified: true,
        },
        UserTotpAuthenticator {
            id: pending_app.to_string(),
            name: "Pending".to_string(),
            secret: "JBSWY3DPEHPK3PXQ".to_string(),
            is_verified: false,
        },
    ];
    let code = hash_backup_code("abcde-fghij", USER, SECRET);
    user.backup_code_hashes = vec![code.clone(), "other-code".to_string()];
    user.backup_codes_generated_at_ms = Some(1_767_225_600_000);
    let key = "0f000000-0000-4000-8000-0000000000b1";
    user.webauthn_credentials = vec![UserWebAuthnCredential {
        id: key.to_string(),
        name: "Laptop".to_string(),
        created_at_ms: 1_767_225_600_000,
        credential_id: "Y3JlZA".to_string(),
        public_key: "cHVibGlj".to_string(),
        counter: 3,
        // From before OneUptime recorded what a key is for.
        is_passkey: None,
        transports: vec!["internal".to_string()],
        is_verified: true,
    }];
    user.enable_two_factor_auth = true;
    user.password_hash = Some("hash".to_string());
    store.upsert_user(user.clone()).await?;
    let verified_url: String = sqlx::query_scalar(
        r#"SELECT "twoFactorOtpUrl" FROM "UserTotpAuth" WHERE "_id" = $1::uuid"#,
    )
    .bind(app)
    .fetch_one(&pool)
    .await?;
    assert_eq!(verified_url, "");
    let pending_url: String = sqlx::query_scalar(
        r#"SELECT "twoFactorOtpUrl" FROM "UserTotpAuth" WHERE "_id" = $1::uuid"#,
    )
    .bind(pending_app)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        pending_url,
        totp_otp_url("JBSWY3DPEHPK3PXQ", "owner@acme.test")
    );
    let row = sqlx::query(r#"SELECT "counter", "transports" FROM "UserWebAuthn""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(row.try_get::<String, _>("counter")?, "3");
    assert_eq!(row.try_get::<String, _>("transports")?, "[\"internal\"]");
    let apps = identity.list_totp_authenticators(USER).await?;
    assert_eq!(apps.len(), 2);
    let keys = identity.list_webauthn_credentials(USER).await?;
    assert_eq!(keys.len(), 1);
    assert!(identity.consume_backup_code(USER, &code).await?);
    let read = store.get_user(USER).await?.ok_or("no user")?;
    assert_eq!(read.backup_code_hashes, vec!["other-code".to_string()]);
    assert_eq!(read.backup_codes_generated_at_ms, Some(1_767_225_600_000));
    assert!(read.has_local_sign_in);
    assert_eq!(read.webauthn_credentials, user.webauthn_credentials);
    assert!(!store.consume_backup_code(USER, &code).await?, "spent once");
    assert!(store.consume_backup_code(USER, "other-code").await?);
    assert!(!store.consume_backup_code("nope", "other-code").await?);

    let (owner, found) = store.find_totp_authenticator(app).await?.ok_or("no app")?;
    assert_eq!((owner.id.as_str(), found.name.as_str()), (USER, "Phone"));
    assert!(store.find_totp_authenticator("nope").await?.is_none());
    assert!(store.find_totp_authenticator(USER).await?.is_none());
    store.set_webauthn_counter(USER, key, 9).await?;
    assert_eq!(
        column::<String>(&pool, r#"SELECT "counter" FROM "UserWebAuthn""#).await?,
        "9"
    );
    store.set_webauthn_counter("nope", key, 1).await?;
    assert_eq!(
        column::<Option<bool>>(&pool, r#"SELECT "isPasskey" FROM "UserWebAuthn""#).await?,
        None
    );

    // Cleared: the rows go.
    let mut cleared = store.get_user(USER).await?.ok_or("no user")?;
    cleared.totp_authenticators.clear();
    cleared.webauthn_credentials.clear();
    cleared.backup_code_hashes.clear();
    store.upsert_user(cleared).await?;
    let rows: i64 = column(
        &pool,
        r#"SELECT (SELECT COUNT(*) FROM "UserTotpAuth") + (SELECT COUNT(*) FROM "UserWebAuthn")"#,
    )
    .await?;
    assert_eq!(rows, 0);

    // A user ou-auth wrote is read here.
    node_user(
        &pool,
        "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
        "member@acme.test",
    )
    .await?;
    assert_eq!(store.list_users().await?.len(), 2);
    assert!(store.get_user("nope").await?.is_none());
    let Err(DomainError::BadData(_)) = store
        .upsert_user(UserRecord::new("nope", "a@b.c", "x"))
        .await
    else {
        return Err("a user without a UUID was written".into());
    };
    Ok(())
}

#[tokio::test]
async fn sessions_are_ou_auths_and_end_as_node_ends_them() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    let store = PgCoreStore::new(pool.clone());
    let identity = auth(&pool);
    store
        .upsert_user(UserRecord::new(USER, "owner@acme.test", "Olive Owner"))
        .await?;
    let with_password = identity.create_session(USER, true, None, None).await?;
    let with_sso = identity.create_session(USER, false, None, None).await?;
    let user = store.get_user(USER).await?.ok_or("no user")?;
    assert_eq!(user.sessions_without_sso, 1, "the SSO sign-in is not one");

    // Too many wrong confirmations end the session, once.
    assert!(store.revoke_live_session(USER, &with_password.id).await?);
    assert!(!store.revoke_live_session(USER, &with_password.id).await?);
    assert!(!store.revoke_live_session(USER, "nope").await?);
    let ended = identity
        .find_session_by_id(&with_password.id)
        .await?
        .ok_or("no session")?;
    assert!(ended.is_revoked);
    let reason: String = column(
        &pool,
        r#"SELECT "revokedReason" FROM "UserSession" WHERE "isRevoked""#,
    )
    .await?;
    assert_eq!(reason, "Too many failed re-authentications");

    // Unrelated `upsert_user` with `sessions_without_sso == 0` must NEVER
    // implicitly revoke a live non-SSO session opened concurrently (#16137).
    let mut stale_snapshot = store.get_user(USER).await?.ok_or("no user")?;
    assert_eq!(stale_snapshot.sessions_without_sso, 0);
    let again = identity.create_session(USER, true, None, None).await?;
    stale_snapshot.name = "Olive Renamed".to_string();
    store.upsert_user(stale_snapshot).await?;
    assert!(
        !identity
            .find_session_by_id(&again.id)
            .await?
            .ok_or("no session")?
            .is_revoked,
        "unrelated upsert_user must never revoke a concurrent non-SSO session"
    );

    // Explicit `end_sessions_without_sso` ends non-SSO sessions and leaves SSO.
    assert_eq!(store.count_people_with_sessions_without_sso().await?, 1);
    assert_eq!(store.end_sessions_without_sso().await?, 1);
    assert!(
        identity
            .find_session_by_id(&again.id)
            .await?
            .ok_or("no session")?
            .is_revoked
    );
    assert!(
        !identity
            .find_session_by_id(&with_sso.id)
            .await?
            .ok_or("no session")?
            .is_revoked
    );
    let reason: String =
        sqlx::query_scalar(r#"SELECT "revokedReason" FROM "UserSession" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&again.id)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(reason, SIGNED_IN_WITHOUT_SSO_REASON);

    // Explicit per-user `end_user_sessions_without_sso` uses SignInSettingsCleared's reason.
    let cleared_session = identity.create_session(USER, true, None, None).await?;
    assert_eq!(store.end_user_sessions_without_sso(USER).await?, 1);
    assert!(
        identity
            .find_session_by_id(&cleared_session.id)
            .await?
            .ok_or("no session")?
            .is_revoked
    );
    let clear_reason: String =
        sqlx::query_scalar(r#"SELECT "revokedReason" FROM "UserSession" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&cleared_session.id)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(clear_reason, SIGN_IN_SETTINGS_CLEARED_REASON);
    Ok(())
}

/// Each session the store ends is announced to every server once it is
/// ended, as Node's `UserSessionService.onUpdateSuccess` announces it: the
/// sessions one write ended, newest first, and nothing when it ended none.
#[tokio::test]
async fn the_sessions_ended_are_announced_to_every_server() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    let announced = Arc::new(Announced::default());
    let store = PgCoreStore::new(pool.clone()).with_access_changes(announced.clone());
    let identity = auth(&pool);
    store
        .upsert_user(UserRecord::new(USER, "owner@acme.test", "Olive Owner"))
        .await?;
    assert!(announced.taken().is_empty(), "no session was there to end");
    let older = identity.create_session(USER, true, None, None).await?;
    let newer = identity.create_session(USER, true, None, None).await?;
    let with_sso = identity.create_session(USER, false, None, None).await?;
    let deleted = identity.create_session(USER, true, None, None).await?;
    sqlx::query(
        r#"UPDATE "UserSession" SET "createdAt" = now() - interval '1 hour' WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&older.id)?)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "UserSession" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&deleted.id)?)
        .execute(&pool)
        .await?;

    // Too many wrong confirmations end the one session, said once.
    assert!(store.revoke_live_session(USER, &with_sso.id).await?);
    assert_eq!(announced.taken(), vec![sessions_ended(&[&with_sso.id])]);
    assert!(!store.revoke_live_session(USER, &with_sso.id).await?);
    assert!(!store.revoke_live_session(USER, &deleted.id).await?);
    assert!(announced.taken().is_empty(), "neither session was live");

    // Ending those without SSO says which, newest first.
    let user = store.get_user(USER).await?.ok_or("no user")?;
    assert_eq!(user.sessions_without_sso, 2);
    assert_eq!(store.end_sessions_without_sso().await?, 2);
    assert_eq!(
        announced.taken(),
        vec![sessions_ended(&[&newer.id, &older.id])]
    );
    assert_eq!(store.end_sessions_without_sso().await?, 0);
    assert!(announced.taken().is_empty(), "none was left to end");

    // Per-user non-SSO session end also announces newest first.
    let per_user = identity.create_session(USER, true, None, None).await?;
    assert_eq!(store.end_user_sessions_without_sso(USER).await?, 1);
    assert_eq!(announced.taken(), vec![sessions_ended(&[&per_user.id])]);
    assert_eq!(store.end_user_sessions_without_sso(USER).await?, 0);
    assert!(announced.taken().is_empty(), "none was left to end");
    Ok(())
}

/// A password hashed again is stored as Node's `verifyHashedColumnValue`
/// stores it: in place of the hash and salt it was read with - a salt that
/// was none among them - and not once they have changed; without touching
/// `updatedAt` or the row's version, and as a password of the person's own.
#[tokio::test]
async fn a_password_hashed_again_is_stored_as_node_stores_it() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    let store = PgCoreStore::new(pool.clone());
    node_user(&pool, USER, "owner@acme.test").await?;
    sqlx::query(
        r#"UPDATE "User" SET "passwordSalt" = 'salt-read', "isPasswordGenerated" = true,
           "updatedAt" = '2026-01-01T00:00:00Z' WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(USER)?)
    .execute(&pool)
    .await?;
    let row = |pool: &PgPool| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (Option<String>, Option<String>, bool, DateTime<Utc>, i32)>(
                r#"SELECT "password", "passwordSalt", "isPasswordGenerated", "updatedAt",
                   "version" FROM "User" WHERE "_id" = $1"#,
            )
            .bind(Uuid::parse_str(USER)?)
            .fetch_one(&pool)
            .await
            .map_err(Box::<dyn std::error::Error>::from)
        }
    };
    let (.., updated_at, version) = row(&pool).await?;

    let changed_since = PasswordRehash {
        read_hash: "node-hash",
        read_salt: Some("another-salt"),
        hash: "hash-again",
        salt: "salt-again",
    };
    store.rehash_password(USER, changed_since).await?;
    let as_it_was = row(&pool).await?;
    assert_eq!(
        (as_it_was.0.as_deref(), as_it_was.1.as_deref(), as_it_was.2),
        (Some("node-hash"), Some("salt-read"), true)
    );

    let as_read = PasswordRehash {
        read_hash: "node-hash",
        read_salt: Some("salt-read"),
        hash: "hash-again",
        salt: "salt-again",
    };
    store.rehash_password(USER, as_read).await?;
    assert_eq!(
        row(&pool).await?,
        (
            Some("hash-again".to_string()),
            Some("salt-again".to_string()),
            false,
            updated_at,
            version
        )
    );

    sqlx::query(r#"UPDATE "User" SET "passwordSalt" = NULL WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(USER)?)
        .execute(&pool)
        .await?;
    let without_salt = PasswordRehash {
        read_hash: "hash-again",
        read_salt: None,
        hash: "hash-third",
        salt: "salt-third",
    };
    store.rehash_password(USER, without_salt).await?;
    let third = row(&pool).await?;
    assert_eq!(
        (third.0.as_deref(), third.1.as_deref()),
        (Some("hash-third"), Some("salt-third"))
    );
    Ok(())
}

/// A password that was right is taken off those still to hash again while
/// `ENCRYPTION_SECRET` is rotated, through the process's `RehashOnUse`; a
/// store without one takes nothing off.
#[tokio::test]
async fn a_password_that_was_right_is_taken_off_those_still_to_hash_again() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    let list = |id: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "EncryptionSecretPendingRehash" ("version", "credentialTable",
                   "credentialColumn", "credentialId") VALUES (1, 'User', 'password', $1)"#,
            )
            .bind(Uuid::parse_str(id)?)
            .execute(&pool)
            .await
            .map_err(Box::<dyn std::error::Error>::from)
        }
    };
    let listed = || {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                r#"SELECT "credentialId"::text FROM "EncryptionSecretPendingRehash" ORDER BY 1"#,
            )
            .fetch_all(&pool)
            .await
        }
    };
    let other = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
    list(USER).await?;
    list(other).await?;

    PgCoreStore::new(pool.clone())
        .mark_password_presented(USER)
        .await;
    assert_eq!(listed().await?, vec![USER.to_string(), other.to_string()]);

    let rehash = Arc::new(RehashOnUse::new(
        pool.clone(),
        SECRET,
        Some("pg-rows-before"),
    ));
    let store = PgCoreStore::new(pool.clone()).with_rehash_on_use(rehash);
    store.mark_password_presented(USER).await;
    assert_eq!(listed().await?, vec![other.to_string()]);
    Ok(())
}

#[tokio::test]
async fn api_keys_and_the_servers_settings_are_nodes_rows() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    node_project(&pool).await?;
    let store = PgCoreStore::new(pool.clone());
    let id = "0a000000-0000-4000-8000-0000000000a1";
    store
        .upsert_api_key(ApiKeyRecord {
            id: id.to_string(),
            project_id: PROJECT.to_string(),
            name: "Automation".to_string(),
            key_hash: "hashed".to_string(),
            api_key_hint: "abcd".to_string(),
            expires_at_ms: None,
        })
        .await?;
    let ends: DateTime<Utc> = column(&pool, r#"SELECT "expiresAt" FROM "ApiKey""#).await?;
    assert_eq!(ends.timestamp_millis(), API_KEY_WITHOUT_END_MS);
    let key = store.get_api_key(id).await?.ok_or("no key")?;
    assert_eq!((key.expires_at_ms, key.key_hash.as_str()), (None, "hashed"));
    let mut dated = key;
    dated.expires_at_ms = Some(1_767_225_600_000);
    store.upsert_api_key(dated).await?;
    assert_eq!(
        store.get_api_key(id).await?.ok_or("no key")?.expires_at_ms,
        Some(1_767_225_600_000)
    );
    assert!(store.get_api_key("nope").await?.is_none());
    let mut broken = store.get_api_key(id).await?.ok_or("no key")?;
    broken.project_id = "nope".to_string();
    assert!(matches!(
        store.upsert_api_key(broken).await,
        Err(DomainError::BadData(_))
    ));

    // The row `oneuptime migrate` makes, and what is written to it.
    let mut config = store.get_global_config().await?;
    assert!(!config.is_master_api_key_enabled);
    config.master_api_key_hash = Some("master-hash".to_string());
    config.master_api_key_hint = Some("wxyz".to_string());
    config.is_master_api_key_enabled = true;
    config.master_api_key_created_at_ms = Some(1_767_225_600_000);
    config.master_api_key_created_by_user_id = Some(USER.to_string());
    config.require_sso_for_login = true;
    config.disable_magic_link_login = true;
    config.require_two_factor_auth_for_master_admins = true;
    store.set_global_config(config.clone()).await?;
    let row = sqlx::query(r#"SELECT "masterApiKey", "isMasterApiKeyEnabled", "requireSsoForLogin", "requireTwoFactorAuthForMasterAdmins" FROM "GlobalConfig""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(row.try_get::<String, _>("masterApiKey")?, "master-hash");
    assert!(
        row.try_get::<bool, _>("isMasterApiKeyEnabled")?
            && row.try_get::<bool, _>("requireSsoForLogin")?
            && row.try_get::<bool, _>("requireTwoFactorAuthForMasterAdmins")?
    );
    let read = store.get_global_config().await?;
    assert_eq!(
        read.master_api_key_created_by_user_id.as_deref(),
        Some(USER)
    );
    assert!(read.disable_magic_link_login && read.require_two_factor_auth_for_master_admins);

    // A database without the row answers the defaults and gets the row.
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    assert!(!store.get_global_config().await?.is_master_api_key_enabled);
    store.set_global_config(config).await?;
    assert!(store.get_global_config().await?.is_master_api_key_enabled);
    Ok(())
}

/// What a write changes of the settings every server keeps is announced to
/// every server, as Node's `GlobalConfigService.onUpdateSuccess` announces
/// it: the master API key made, or turned on or off, then Require SSO to
/// Sign In turned on or off. A write that changes neither says nothing.
#[tokio::test]
async fn the_settings_every_server_keeps_are_announced_when_they_change() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    let announced = Arc::new(Announced::default());
    let store = PgCoreStore::new(pool.clone()).with_access_changes(announced.clone());
    let mut config = store.get_global_config().await?;
    store.set_global_config(config.clone()).await?;
    assert!(announced.taken().is_empty(), "nothing changed");

    config.master_api_key_hash = Some("master-hash".to_string());
    config.is_master_api_key_enabled = true;
    store.set_global_config(config.clone()).await?;
    assert_eq!(announced.taken(), vec![AccessChange::MasterApiKeyChanged]);
    config.master_api_key_hash = Some("the-next-hash".to_string());
    store.set_global_config(config.clone()).await?;
    assert_eq!(announced.taken(), vec![AccessChange::MasterApiKeyChanged]);
    config.is_master_api_key_enabled = false;
    store.set_global_config(config.clone()).await?;
    assert_eq!(announced.taken(), vec![AccessChange::MasterApiKeyChanged]);

    let rules_changed = AccessChange::SignInRulesChanged { project_id: None };
    config.require_sso_for_login = true;
    store.set_global_config(config.clone()).await?;
    assert_eq!(announced.taken(), vec![rules_changed.clone()]);
    config.disable_push_notifications = true;
    config.master_api_key_hint = Some("wxyz".to_string());
    store.set_global_config(config.clone()).await?;
    assert!(announced.taken().is_empty(), "neither changed");
    config.require_sso_for_login = false;
    config.is_master_api_key_enabled = true;
    store.set_global_config(config.clone()).await?;
    assert_eq!(
        announced.taken(),
        vec![AccessChange::MasterApiKeyChanged, rules_changed]
    );

    // Without the row, the settings it gets are told against the defaults.
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    store.set_global_config(config).await?;
    assert_eq!(announced.taken(), vec![AccessChange::MasterApiKeyChanged]);
    Ok(())
}

/// GlobalConfig SMTP/Twilio setup status, `serverSetupChoices`, encrypted
/// `serverAlertDestinations`, `serverProducts`, and `ServerEmailLog` rows
/// round-trip through Node's canonical PostgreSQL columns (#14037).
#[tokio::test]
async fn global_config_sending_choices_encrypted_destinations_products_and_email_log() -> TestResult
{
    let (_db, pool) = or_skip!(pool().await?);
    node_project(&pool).await?;
    let store = PgCoreStore::new(pool.clone()).with_encryption_secret(SECRET);

    // Unconfigured fresh row: email & twilio are false with setup problems.
    let initial = store.get_global_config().await?;
    assert!(!initial.email_configured);
    assert!(!initial.twilio_configured);
    assert!(initial.email_set_up_problem.is_some());
    assert!(initial.sms_set_up_problem.is_some());

    // Configure SMTP + Twilio in Node's columns -> both become configured.
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET
             "emailServerType" = 'Custom SMTP',
             "smtpHost" = 'smtp.acme.test',
             "smtpPort" = 587,
             "smtpFromEmail" = 'noreply@acme.test',
             "smtpFromName" = 'Acme',
             "callAndSmsProvider" = 'Twilio',
             "twilioAccountSID" = 'AC0001',
             "twilioAuthToken" = 'tok',
             "twilioPrimaryPhoneNumber" = '+15550001234'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    let mut cfg = store.get_global_config().await?;
    assert!(cfg.email_configured);
    assert!(cfg.twilio_configured);
    assert_eq!(cfg.email_set_up_problem, None);
    assert_eq!(cfg.sms_set_up_problem, None);

    // Save setup choices, alert destinations (encrypted at rest!), and serverProducts.
    cfg.server_setup_choices_raw = Some(json!({
        "choices": { "backups": { "kind": "confirmed", "at": "2026-01-01T00:00:00.000Z", "byUserId": USER } },
        "hiddenBy": {}
    }));
    cfg.server_alert_destinations = vec![ou_domain_core::ServerAlertDestination {
        id: "dest-1".to_string(),
        kind: "slack".to_string(),
        target: "https://hooks.slack.com/services/T1/B1/SECRET".to_string(),
        name: "Platform Ops".to_string(),
        secret: None,
        key: None,
        region: None,
        on_call_policy_id: None,
        added_at: Some("2026-01-01T00:00:00.000Z".to_string()),
    }];
    cfg.server_products_raw = Some(json!({
        "off": ["logs", "traces"],
        "changedAt": "2026-01-01T00:00:00.000Z",
        "changedByUserId": USER
    }));
    store.set_global_config(cfg).await?;

    // Verify encrypted ciphertext in PG (never plaintext secret URL!).
    let raw_dest: String = column(
        &pool,
        r#"SELECT "serverAlertDestinations" FROM "GlobalConfig""#,
    )
    .await?;
    assert!(
        !raw_dest.contains("hooks.slack.com"),
        "alert destinations must be encrypted at rest: {raw_dest}"
    );

    let reread = store.get_global_config().await?;
    assert_eq!(
        reread
            .setup_checklist_choices
            .get("backups")
            .map(String::as_str),
        Some("confirmed")
    );
    assert_eq!(reread.server_alert_destinations.len(), 1);
    assert_eq!(
        reread.server_alert_destinations[0].target,
        "https://hooks.slack.com/services/T1/B1/SECRET"
    );
    assert_eq!(reread.server_alert_destinations[0].name, "Platform Ops");
    assert_eq!(reread.server_products.get("logs"), Some(&false));
    assert_eq!(reread.server_products.get("monitors"), Some(&true));

    // Seed ServerEmailLog rows and verify newest-first pagination & failedOnly filter.
    sqlx::query(
        r#"INSERT INTO "ServerEmailLog" ("_id", "toEmail", "subject", "templateType", "status", "statusMessage", "projectId", "version", "createdAt", "updatedAt")
           VALUES
             ('e2000000-0000-4000-8000-000000000001', 'a@acme.test', 'Reset', 'ForgotPassword.hbs', 'Success', '250 OK', $1, 1, now() - interval '1 minute', now()),
             ('e2000000-0000-4000-8000-000000000002', 'b@acme.test', 'Invite', 'TeamInvite.hbs', 'Error', '550 Rejected', NULL, 1, now(), now())"#,
    )
    .bind(Uuid::parse_str(PROJECT)?)
    .execute(&pool)
    .await?;
    let (all, has_more) = store.list_server_email_logs(false, 0, 1).await?;
    assert!(has_more);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].to_email, "b@acme.test");
    assert_eq!(all[0].status, "failed");
    assert_eq!(all[0].template_name.as_deref(), Some("TeamInvite"));

    let (page2, has_more2) = store.list_server_email_logs(false, 1, 25).await?;
    assert!(!has_more2);
    assert_eq!(page2.len(), 1);
    assert_eq!(page2[0].to_email, "a@acme.test");
    assert_eq!(page2[0].status, "sent");
    assert_eq!(page2[0].project_name.as_deref(), Some("Acme Prod"));

    let (failed_only, _) = store.list_server_email_logs(true, 0, 25).await?;
    assert_eq!(failed_only.len(), 1);
    assert_eq!(failed_only[0].to_email, "b@acme.test");
    Ok(())
}

/// A database that cannot be reached is said so, in ou-auth's words.
#[tokio::test]
async fn a_database_that_cannot_be_reached_is_said_so() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    let store = PgCoreStore::new(pool.clone());
    pool.close().await;
    let unavailable = |result: Result<(), DomainError>| matches!(result, Err(DomainError::ServiceUnavailable(m)) if m == STORE_UNAVAILABLE_MESSAGE);
    assert!(unavailable(store.get_project(PROJECT).await.map(|_| ())));
    assert!(unavailable(store.list_projects().await.map(|_| ())));
    assert!(unavailable(store.get_user(USER).await.map(|_| ())));
    assert!(unavailable(store.list_users().await.map(|_| ())));
    assert!(unavailable(store.get_global_config().await.map(|_| ())));
    assert!(unavailable(store.get_team(TEAM).await.map(|_| ())));
    assert!(unavailable(store.list_all_team_members().await.map(|_| ())));
    let rehash = PasswordRehash {
        read_hash: "node-hash",
        read_salt: None,
        hash: "hash-again",
        salt: "salt-again",
    };
    assert!(unavailable(store.rehash_password(USER, rehash).await));
    Ok(())
}

#[tokio::test]
async fn list_user_projects_wire_includes_reseller_and_has_finished_tool_import() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    let reseller_id = Uuid::new_v4();
    let project_id = Uuid::parse_str(PROJECT)?;
    let user_id = Uuid::parse_str(USER)?;
    let team_id = Uuid::parse_str(TEAM)?;

    node_user(&pool, USER, "owner@acme.test").await?;
    sqlx::query(
        r#"INSERT INTO "Reseller" (
               "_id", "resellerId", "name", "description", "username", "password",
               "enableTelemetryFeatures", "changePlanLink", "version"
           ) VALUES (
               $1, 'res-1', 'Partner Cloud', 'Reseller desc', 'partner', 'secret',
               true, 'https://partner.example/plans', 1
           )"#,
    )
    .bind(reseller_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "name", "slug", "planName", "trialEndsAt", "paymentProviderPlanId",
               "resellerId", "billingMarketplace", "isFeatureFlagMonitorGroupsEnabled",
               "enableAi", "paymentProviderSubscriptionStatus",
               "paymentProviderMeteredSubscriptionStatus", "isBlocked", "createdByUserId",
               "version"
           ) VALUES (
               $1, 'Resold Project', 'resold-project-1', 'Growth', '2026-06-01T00:00:00Z',
               'plan_growth', $2, 'aws-marketplace', true, true, 'active', 'active', false, $3, 1
           )"#,
    )
    .bind(project_id)
    .bind(reseller_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version")
           VALUES ($1, $2, 'Owners', 'owners-1', 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (
               "_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version"
           ) VALUES ($1, $2, $3, $4, true, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let store = PgCoreStore::new(pool.clone());
    assert!(store
        .list_user_projects_wire("not-a-uuid", false)
        .await?
        .is_empty());
    let listed = store.list_user_projects_wire(USER, false).await?;
    assert_eq!(listed.len(), 1, "{listed:?}");
    let proj = &listed[0];
    assert_eq!(proj["name"], json!("Resold Project"));
    assert_eq!(proj["paymentProviderPlanId"], json!("plan_growth"));
    assert_eq!(proj["billingMarketplace"], json!("aws-marketplace"));
    assert_eq!(proj["resellerId"]["value"], json!(reseller_id.to_string()));
    assert_eq!(proj["reseller"]["_id"], json!(reseller_id.to_string()));
    assert_eq!(proj["reseller"]["enableTelemetryFeatures"], json!(true));
    assert_eq!(proj["reseller"]["name"], json!("Partner Cloud"));
    assert_eq!(proj["reseller"]["description"], json!("Reseller desc"));
    assert_eq!(
        proj["reseller"]["changePlanLink"],
        json!({ "_type": "URL", "value": "https://partner.example/plans" })
    );

    // has_finished_tool_import: invalid UUID, Failed, soft-deleted Completed -> false; active Completed -> true.
    assert!(!store.has_finished_tool_import("not-a-uuid").await?);
    assert!(!store.has_finished_tool_import(PROJECT).await?);
    sqlx::query(
        r#"INSERT INTO "ToolImportRun" ("_id", "projectId", "source", "status", "version")
           VALUES ($1, $2, 'datadog', 'Failed', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ToolImportRun" ("_id", "projectId", "source", "status", "deletedAt", "version")
           VALUES ($1, $2, 'datadog', 'Completed', now(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(!store.has_finished_tool_import(PROJECT).await?);

    sqlx::query(
        r#"INSERT INTO "ToolImportRun" ("_id", "projectId", "source", "status", "version")
           VALUES ($1, $2, 'datadog', 'Completed', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(store.has_finished_tool_import(PROJECT).await?);
    Ok(())
}
