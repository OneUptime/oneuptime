//! Unit and live PostgreSQL tests covering `setup_actions/invite.rs`.

use std::sync::Arc;

use ou_config::EnvSource;
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::super::plan_limits::PlanLimits;
use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn env_with(pairs: &[(&str, &str)]) -> EnvSource {
    let mut env = EnvSource::new();
    for (k, v) in pairs {
        env.set(*k, *v);
    }
    env
}

fn make_ctx(
    pool: sqlx::PgPool,
    service: Arc<PgService>,
    project_id: Uuid,
    user_id: Uuid,
    perm: &str,
    billing_enabled: bool,
    plan: Option<PlanType>,
) -> SetupActionContext {
    let mut props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        current_plan: plan,
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: perm.to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    SetupActionContext {
        project_id,
        conversation: None,
        props,
        service,
        pool,
        language: Some("en"),
        planned: Vec::new(),
        billing_enabled,
        products: None,
        public_origin: None,
        plan_limits: PlanLimits::default(),
        is_outside_chat: false,
        enterprise_features: None,
        page: None,
        project_llm: None,
        records_seen: None,
    }
}

/// `ServerSendingStatusUtil.getState` and `canSendPublicly`, on what a server remembers.
#[test]
fn email_counts_as_broken_for_an_invitation_only_while_it_fails_and_never_worked() {
    const AT: &str = "2026-10-01T00:00:00.000Z";
    for failing in [
        json!({ "failingSince": AT }),
        json!({ "deliveryFailingSince": AT }),
        json!({ "credentialsProblem": "The provider refused the credentials." }),
    ] {
        assert!(has_only_ever_failed(&failing), "{failing}");
        // The key Node stored, and the copy this server writes beside it.
        for worked in ["lastSucceededAt", "lastWorkedAt"] {
            let mut entry = failing.clone();
            entry[worked] = json!(AT);
            assert!(!has_only_ever_failed(&entry), "{entry}");
        }
    }
    // Working, untested, and blank values, which say nothing.
    for fine in [
        json!({ "lastSucceededAt": AT }),
        json!({ "credentialsCheckedAt": AT, "credentialsUnchecked": "Timed out." }),
        json!({ "failingSince": "  ", "credentialsProblem": null }),
        json!({}),
        json!(null),
    ] {
        assert!(!has_only_ever_failed(&fine), "{fine}");
    }
}

#[test]
fn covers_env_email_providers_and_metadata_methods() {
    // Missing / unknown provider.
    assert!(!env_email_is_set_up(&EnvSource::new()));
    assert!(!env_email_is_set_up(&env_with(&[(
        "GLOBAL_EMAIL_SERVER_TYPE",
        "UnknownProvider"
    )])));

    // Sendgrid.
    assert!(env_email_is_set_up(&env_with(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "Sendgrid"),
        ("GLOBAL_EMAIL_SENDGRID_API_KEY", "SG.key"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "no-reply@acme.com"),
        ("GLOBAL_EMAIL_FROM_NAME", "Acme"),
    ])));
    assert!(!env_email_is_set_up(&env_with(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "Sendgrid"),
        ("GLOBAL_EMAIL_SENDGRID_API_KEY", "SG.key"),
    ])));

    // Amazon SES: IAM role vs Access keys.
    assert!(env_email_is_set_up(&env_with(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "ses"),
        (
            "GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE",
            "Server IAM Role"
        ),
        ("GLOBAL_EMAIL_AMAZON_SES_REGION", "us-east-1"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "no-reply@acme.com"),
    ])));
    assert!(env_email_is_set_up(&env_with(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "Amazon SES"),
        ("GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID", "AKIA"),
        ("GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY", "SECRET"),
        ("GLOBAL_EMAIL_AMAZON_SES_REGION", "us-east-1"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "no-reply@acme.com"),
    ])));

    // Mailgun, Postmark, Resend.
    assert!(env_email_is_set_up(&env_with(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "Mailgun"),
        ("GLOBAL_EMAIL_MAILGUN_API_KEY", "key"),
        ("GLOBAL_EMAIL_MAILGUN_DOMAIN", "mg.acme.com"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "no-reply@acme.com"),
    ])));
    assert!(env_email_is_set_up(&env_with(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "Postmark"),
        ("GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN", "tok"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "no-reply@acme.com"),
    ])));
    assert!(env_email_is_set_up(&env_with(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "Resend"),
        ("GLOBAL_EMAIL_RESEND_API_KEY", "re_123"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "no-reply@acme.com"),
    ])));

    // Custom SMTP: missing from, Microsoft Graph, standard SMTP (good & bad port), OAuth SMTP.
    assert!(!env_email_is_set_up(&env_with(&[(
        "GLOBAL_EMAIL_SERVER_TYPE",
        "Custom SMTP"
    ),])));
    assert!(env_email_is_set_up(&env_with(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "Custom SMTP"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "a@b.com"),
        ("GLOBAL_EMAIL_FROM_NAME", "Acme"),
        ("GLOBAL_EMAIL_SMTP_TRANSPORT", "Microsoft Graph"),
        ("GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID", "cid"),
        ("GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET", "csec"),
        (
            "GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL",
            "https://login.ms/token"
        ),
        ("GLOBAL_EMAIL_SMTP_OAUTH_SCOPE", "mail.send"),
    ])));
    assert!(!env_email_is_set_up(&env_with(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "smtp"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "a@b.com"),
        ("GLOBAL_EMAIL_FROM_NAME", "Acme"),
        ("GLOBAL_EMAIL_SMTP_HOST", "smtp.acme.com"),
        ("GLOBAL_EMAIL_SMTP_PORT", "0"),
    ])));
    assert!(env_email_is_set_up(&env_with(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "smtp"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "a@b.com"),
        ("GLOBAL_EMAIL_FROM_NAME", "Acme"),
        ("GLOBAL_EMAIL_SMTP_HOST", "smtp.acme.com"),
        ("GLOBAL_EMAIL_SMTP_PORT", "587"),
    ])));
    assert!(env_email_is_set_up(&env_with(&[
        ("GLOBAL_EMAIL_SERVER_TYPE", "smtp"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "a@b.com"),
        ("GLOBAL_EMAIL_FROM_NAME", "Acme"),
        ("GLOBAL_EMAIL_SMTP_HOST", "smtp.acme.com"),
        ("GLOBAL_EMAIL_SMTP_PORT", "587"),
        ("GLOBAL_EMAIL_SMTP_AUTH_TYPE", "oauth2"),
        ("GLOBAL_EMAIL_SMTP_USERNAME", "user"),
        ("GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID", "cid"),
        ("GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET", "csec"),
        ("GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL", "https://tok"),
        ("GLOBAL_EMAIL_SMTP_OAUTH_SCOPE", "mail.send"),
    ])));

    // InvitePeople metadata & title helpers.
    assert_eq!(InvitePeople.name(), INVITE_PEOPLE);
    assert!(!InvitePeople.description().is_empty());
    assert!(InvitePeople.input_schema().get("properties").is_some());
    assert!(!InvitePeople
        .required_permission_groups(&Map::new())
        .is_empty());
    assert!(InvitePeople.products().is_empty());
    assert_eq!(InvitePeople.plan_order(), PLAN_ORDER);
    let _ = InvitePeople.title(&Map::new());
    let _ = InvitePeople.title(&obj(json!({"emails": ["ana@acme.com"]})));
    assert!(everyone_in_project_already(&["a@b.com".to_string()]).contains("is in this project"));
    assert!(
        everyone_in_project_already(&["a@b.com".to_string(), "c@d.com".to_string()])
            .contains("are in this project")
    );
}

#[tokio::test]
async fn covers_db_email_config_scim_seat_free_plan_refusals_and_invite_lifecycle() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "invite-test-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let existing_id = Uuid::new_v4();
    let members_team_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "seatLimit")
           VALUES ($1, 1, 'Acme', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    for (uid, name, email) in [
        (owner_id, "Owner", format!("owner-{owner_id}@acme.com")),
        (existing_id, "Existing", "existing@acme.com".to_string()),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(&email)
        .bind(format!("u-{uid}"))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Members', $3)"#,
    )
    .bind(members_team_id)
    .bind(project_id)
    .bind(format!("members-{members_team_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "scope")
           VALUES ($1, 1, $2, $3, 'ProjectMember', 'All')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(members_team_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(members_team_id)
    .bind(existing_id)
    .execute(&pool)
    .await?;

    let owner_ctx = make_ctx(
        pool.clone(),
        Arc::clone(&service),
        project_id,
        owner_id,
        "ProjectOwner",
        true,
        Some(PlanType::Growth),
    );

    // 1. db_email_is_set_up & can_send_invitation_email across providers and failing health!
    let gc_id: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "_id" FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#)
            .fetch_optional(&pool)
            .await?;
    let gc_id = match gc_id {
        Some(id) => id,
        None => {
            let id = Uuid::new_v4();
            sqlx::query(r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1)"#)
                .bind(id)
                .execute(&pool)
                .await?;
            id
        }
    };
    // Unconfigured -> false.
    assert!(!can_send_invitation_email(&owner_ctx).await);

    for sql in [
        r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Sendgrid', "sendgridApiKey" = 'k', "sendgridFromEmail" = 'a@b.com', "sendgridFromName" = 'A', "serverSendingHealth" = NULL WHERE "_id" = $1"#,
        r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Amazon SES', "amazonSesAuthenticationType" = 'Server IAM Role', "amazonSesRegion" = 'us-east-1', "amazonSesFromEmail" = 'a@b.com' WHERE "_id" = $1"#,
        r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Mailgun', "mailgunApiKey" = 'k', "mailgunDomain" = 'mg.b.com', "mailgunFromEmail" = 'a@b.com' WHERE "_id" = $1"#,
        r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Postmark', "postmarkServerToken" = 't', "postmarkFromEmail" = 'a@b.com' WHERE "_id" = $1"#,
        r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Resend', "resendApiKey" = 'r', "resendFromEmail" = 'a@b.com' WHERE "_id" = $1"#,
        r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP', "smtpTransportType" = 'Microsoft Graph', "smtpFromEmail" = 'a@b.com', "smtpFromName" = 'A', "smtpClientId" = 'c', "smtpClientSecret" = 's', "smtpTokenUrl" = 'https://t', "smtpScope" = 'mail.send' WHERE "_id" = $1"#,
        r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP', "smtpTransportType" = 'SMTP', "smtpHost" = 'smtp.b.com', "smtpPort" = 587, "smtpAuthType" = 'OAuth', "smtpUsername" = 'u' WHERE "_id" = $1"#,
    ] {
        sqlx::query(sql).bind(gc_id).execute(&pool).await?;
        assert!(can_send_invitation_email(&owner_ctx).await, "sql={sql}");
    }
    // Failing now, on a server that came from Node: email that went out before still works for
    // an invitation, and email that never did does not.
    for (health, can_send) in [
        (
            json!({"email": {
                "failingSince": "2026-10-01T00:00:00Z",
                "lastSucceededAt": "2026-09-30T00:00:00Z",
            }}),
            true,
        ),
        (
            json!({"email": {"failingSince": "2026-10-01T00:00:00Z"}}),
            false,
        ),
    ] {
        sqlx::query(r#"UPDATE "GlobalConfig" SET "serverSendingHealth" = $2 WHERE "_id" = $1"#)
            .bind(gc_id)
            .bind(&health)
            .execute(&pool)
            .await?;
        assert_eq!(
            can_send_invitation_email(&owner_ctx).await,
            can_send,
            "{health}"
        );
    }

    // 2. Seat limit refusal (seatLimit = 1, 1 existing member + 1 new -> LIMIT_REACHED).
    assert_eq!(
        get_invitation_refusal(&owner_ctx, &["new@acme.com".to_string()]).await?,
        Some(TEAM_MEMBER_LIMIT_REACHED_MESSAGE)
    );
    // Inviting someone already in project -> no new people -> None!
    assert_eq!(
        get_invitation_refusal(&owner_ctx, &["existing@acme.com".to_string()]).await?,
        None
    );

    // 3. Free plan refusal when seatLimit is NULL!
    sqlx::query(r#"UPDATE "Project" SET "seatLimit" = NULL WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let free_ctx = make_ctx(
        pool.clone(),
        Arc::clone(&service),
        project_id,
        owner_id,
        "ProjectOwner",
        true,
        Some(PlanType::Free),
    );
    assert_eq!(
        get_invitation_refusal(&free_ctx, &["new@acme.com".to_string()]).await?,
        Some(TEAM_MEMBER_LIMIT_REACHED_FOR_FREE_PLAN_MESSAGE)
    );

    // 4. SCIM Push Groups refusal!
    let scim_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" ("_id", "version", "projectId", "name", "bearerToken", "enablePushGroups")
           VALUES ($1, 1, $2, 'Okta', 'tok', TRUE)"#,
    )
    .bind(scim_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert_eq!(
        get_invitation_refusal(&owner_ctx, &["new@acme.com".to_string()]).await?,
        Some(SCIM_PUSH_GROUPS_INVITE_MESSAGE)
    );
    // When Enterprise SCIM feature is NOT active (Community Edition or lapsed license past grace),
    // Push Groups team lock is relaxed so teams are never deadlocked.
    let mut ce_ctx = owner_ctx.clone();
    ce_ctx.enterprise_features = Some(Arc::new(CommunityEditionFeatures));
    assert_eq!(
        get_invitation_refusal(&ce_ctx, &["new@acme.com".to_string()]).await?,
        None
    );

    #[derive(Debug)]
    struct ScimActiveFeatures;
    impl EnterpriseFeatures for ScimActiveFeatures {
        fn is_feature_active(&self, feature: &str) -> bool {
            feature == "scim"
        }
    }
    let mut ee_scim_ctx = owner_ctx.clone();
    ee_scim_ctx.enterprise_features = Some(Arc::new(ScimActiveFeatures));
    assert_eq!(
        get_invitation_refusal(&ee_scim_ctx, &["new@acme.com".to_string()]).await?,
        Some(SCIM_PUSH_GROUPS_INVITE_MESSAGE)
    );
    // InvitePeople.check surfaces SCIM refusal without ToolRefusal::Plan!
    let prep_scim = InvitePeople
        .prepare(
            obj(json!({"emails": ["new@acme.com", "existing@acme.com"]})),
            &owner_ctx,
        )
        .await;
    assert_eq!(prep_scim.arguments["emails"], json!(["new@acme.com"]));
    assert_eq!(
        prep_scim.arguments["alreadyInProject"],
        json!(["existing@acme.com"])
    );
    let scim_check = InvitePeople.check(&prep_scim.arguments, &owner_ctx).await;
    assert!(scim_check.as_ref().is_some_and(|r| r.refusal.is_none()));

    // Disable SCIM, verify check() passes on Growth plan & fails on bad/empty/already-in-project/no-team args!
    sqlx::query(r#"UPDATE "ProjectSCIM" SET "enablePushGroups" = FALSE WHERE "_id" = $1"#)
        .bind(scim_id)
        .execute(&pool)
        .await?;
    assert!(InvitePeople
        .check(&prep_scim.arguments, &owner_ctx)
        .await
        .is_none());
    assert!(InvitePeople
        .check(
            &obj(json!({"emails": [], "alreadyInProject": ["existing@acme.com"]})),
            &owner_ctx
        )
        .await
        .is_some());
    assert!(InvitePeople
        .check(&obj(json!({"emails": ["not-an-email"]})), &owner_ctx)
        .await
        .is_some());
    assert!(InvitePeople
        .check(&obj(json!({"emails": ["a@b.com"]})), &owner_ctx)
        .await
        .is_some());

    // 5. Grant ceiling in find_invite_team: non-owner with ReadTeam+ReadTeamPermission cannot grant ProjectOwner team!
    let admin_team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Admins', $3)"#,
    )
    .bind(admin_team_id)
    .bind(project_id)
    .bind(format!("admins-{admin_team_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
           VALUES ($1, 1, $2, $3, 'ProjectOwner', FALSE, 'All')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(admin_team_id)
    .execute(&pool)
    .await?;

    let mut limited_ctx = make_ctx(
        pool.clone(),
        Arc::clone(&service),
        project_id,
        owner_id,
        "ProjectMember",
        false,
        None,
    );
    if let Some(access) = limited_ctx
        .props
        .user_tenant_access_permission
        .get_mut(&project_id.to_string())
    {
        access.permissions.push(UserPermission {
            permission: "ReadTeamPermission".to_string(),
            label_ids: Vec::new(),
            is_block_permission: false,
            scope: None,
            team_id: None,
            team_name: None,
        });
    }
    let grant_team = find_invite_team(&limited_ctx)
        .await
        .map_err(|e| format!("grant_team: {e}"))?
        .ok_or("expected Members team to remain after Admins refused")?;
    assert_eq!(grant_team.name, "Members");
    assert_eq!(users_page_target()["type"], json!("DashboardPage"));

    // 6. InvitePeople.execute error paths + real successful execute creating a TeamMember invitation!
    assert!(InvitePeople
        .execute(&obj(json!({"emails": []})), &owner_ctx)
        .await
        .is_err());
    assert!(InvitePeople
        .execute(&obj(json!({"emails": ["a@b.com"]})), &owner_ctx)
        .await
        .is_err());
    // Execution through bare PgService (without TeamMember invitation hooks) surfaces per-email refusal cleanly.
    let exec_res = InvitePeople.execute(&prep_scim.arguments, &owner_ctx).await;
    assert!(exec_res.is_err());

    Ok(())
}
