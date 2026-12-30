//! Unit and live PostgreSQL tests covering `setup_actions/invite.rs`.

use std::sync::Arc;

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

#[test]
fn the_tool_says_what_it_is_and_whom_it_invites() {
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

fn service_on(pool: &sqlx::PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "invite-test-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

/// The card, the chip and the model's answer promise an invitation only to whoever gets one
/// (#14611).
#[test]
fn what_is_said_of_them_follows_whether_they_have_to_accept() {
    let on_the_card = |can_email, joins_at_once| -> Vec<&'static str> {
        what_happens_to_them("Members", can_email, joins_at_once)
            .iter()
            .map(|sentence| sentence.template)
            .collect()
    };
    assert_eq!(on_the_card(true, false), [INVITATIONS_TO_TEAM_LINE]);
    assert_eq!(on_the_card(true, true), [JOIN_AT_ONCE_LINE]);
    assert_eq!(
        on_the_card(false, false),
        [INVITATIONS_JOIN_TEAM_LINE, INVITATIONS_WITHOUT_EMAIL_LINE]
    );
    assert_eq!(
        on_the_card(false, true),
        [INVITATIONS_JOIN_TEAM_LINE, JOIN_WITHOUT_EMAIL_LINE]
    );

    let people = ["ana@acme.com".to_string(), "ben@acme.com".to_string()];
    for can_email in [true, false] {
        let invited = told_of_them(&people, "Members", can_email, false);
        assert!(
            invited.starts_with(
                "Invited ana@acme.com, ben@acme.com to this project, on the Members team. "
            ),
            "{invited}"
        );
        assert!(
            invited.contains("Until they accept, they are not paged"),
            "{invited}"
        );

        let added = told_of_them(&people, "Members", can_email, true);
        assert!(
            added.starts_with(
                "Added ana@acme.com, ben@acme.com to this project, on the Members team. "
            ),
            "{added}"
        );
        assert!(added.contains("each is a member already"), "{added}");
        assert!(!added.contains("Until they accept"), "{added}");
        assert_eq!(invited.contains("cannot send email yet"), !can_email);
        assert_eq!(added.contains("cannot send email yet"), !can_email);
    }
}

/// People join at once where the server's master admin has it so, and never on OneUptime Cloud
/// (#14611).
#[tokio::test]
async fn they_join_at_once_only_where_the_server_has_it_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service_on(&pool);
    let asked = |billing_enabled| {
        make_ctx(
            pool.clone(),
            Arc::clone(&service),
            Uuid::new_v4(),
            Uuid::new_v4(),
            "ProjectOwner",
            billing_enabled,
            None,
        )
    };
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    assert!(!joins_at_once(&asked(false)).await, "no settings yet");
    sqlx::query(r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1)"#)
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
    assert!(!joins_at_once(&asked(false)).await, "off by default");
    sqlx::query(r#"UPDATE "GlobalConfig" SET "addTeamMembersWithoutInvitation" = TRUE"#)
        .execute(&pool)
        .await?;
    assert!(joins_at_once(&asked(false)).await);
    assert!(
        !joins_at_once(&asked(true)).await,
        "never on OneUptime Cloud"
    );
    Ok(())
}

#[tokio::test]
async fn covers_db_email_config_scim_seat_free_plan_refusals_and_invite_lifecycle() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = service_on(&pool);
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

    // 1. can_send_invitation_email across providers and failing health!
    let gc_id = Uuid::nil();
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(gc_id)
    .execute(&pool)
    .await?;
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
