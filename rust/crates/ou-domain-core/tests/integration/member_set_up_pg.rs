//! Whoever becomes a member of a project by a record that is written, or makes the project, can be
//! paged there from then on, whatever fails as they do (#18856).

use super::team_memberships_pg::{
    add, add_team, memberships, object, owner, project_and_team, user,
};
use ou_auth::joined_and_left::MEMBER_JOINED_JOB;
use ou_auth::member_set_up::{NewMember, SET_UP_JOB};
use ou_auth::way_to_be_paged::{WayToBePaged, GIVE_RULES_JOB};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UpdateBy,
};
use ou_domain_core::hooks::register_model_hooks;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::state::{
    ChannelStore, NotificationChannelRecord, PushDeviceChange, PushDeviceRecord,
    VerificationChannelKind,
};
use ou_domain_core::ProjectStore;
use ou_testkit::or_skip;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const RULES: &str = "UserNotificationRule";
const JOBS: &str = "ou_jobs";

/// What somebody has in a project, and the jobs that wait to set them up and to tell them.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Has {
    memberships: i64,
    rules: i64,
    settings: i64,
    set_ups: i64,
    news: i64,
}

/// What a member starts with where there is one severity of each kind.
const ALL: Has = Has {
    memberships: 1,
    rules: 6,
    settings: 56,
    set_ups: 0,
    news: 1,
};
/// A member whom the job is still to set up.
const WAITS: Has = Has {
    memberships: 1,
    rules: 0,
    settings: 0,
    set_ups: 1,
    news: 0,
};

async fn has(pool: &PgPool, project: Uuid, person: Uuid) -> TestResult<Has> {
    let (memberships, rules, settings, set_ups, news) = sqlx::query_as(
        r#"SELECT (SELECT count(*) FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2
                     AND "hasAcceptedInvitation"),
                  (SELECT count(*) FROM "UserNotificationRule"
                   WHERE "projectId" = $1 AND "userId" = $2),
                  (SELECT count(*) FROM "UserNotificationSetting"
                   WHERE "projectId" = $1 AND "userId" = $2),
                  (SELECT count(*) FROM "ou_jobs" WHERE "payload"->>'jobName' = $3
                     AND "payload"->'data' @> jsonb_build_object('projectId', $1, 'userId', $2)),
                  (SELECT count(*) FROM "ou_jobs" WHERE "payload"->>'jobName' = $4
                     AND "payload"->'data' @> jsonb_build_object('projectId', $1, 'userId', $2))"#,
    )
    .bind(project)
    .bind(person)
    .bind(SET_UP_JOB)
    .bind(MEMBER_JOINED_JOB)
    .fetch_one(pool)
    .await?;
    Ok(Has {
        memberships,
        rules,
        settings,
        set_ups,
        news,
    })
}

/// Has the database refuse new rows of `tables`, as one that has no room left does.
async fn refuse(pool: &PgPool, tables: &[&str]) -> TestResult {
    for table in tables {
        sqlx::raw_sql(AssertSqlSafe(format!(
            r#"CREATE OR REPLACE FUNCTION no_room() RETURNS trigger LANGUAGE plpgsql
                   AS $$ BEGIN RAISE EXCEPTION 'could not extend file: No space left'; END $$;
               CREATE TRIGGER no_room BEFORE INSERT ON "{table}"
                   FOR EACH ROW EXECUTE FUNCTION no_room();"#
        )))
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn take_again(pool: &PgPool, tables: &[&str]) -> TestResult {
    for table in tables {
        let drop = format!(r#"DROP TRIGGER no_room ON "{table}""#);
        sqlx::raw_sql(AssertSqlSafe(drop)).execute(pool).await?;
    }
    Ok(())
}

/// Runs the jobs that wait to set them up.
async fn run_set_up(pool: &PgPool, project: Uuid, person: Uuid) -> TestResult {
    let members: Vec<Value> = sqlx::query_scalar(
        r#"DELETE FROM "ou_jobs" WHERE "payload"->>'jobName' = $3
             AND "payload"->'data' @> jsonb_build_object('projectId', $1::uuid, 'userId', $2::uuid)
           RETURNING "payload"->'data'"#,
    )
    .bind(project)
    .bind(person)
    .bind(SET_UP_JOB)
    .fetch_all(pool)
    .await?;
    for member in members {
        let member: NewMember = serde_json::from_value(member)?;
        member.set_up(pool).await?;
    }
    Ok(())
}

fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let executor = SqlxPgExecutor::new(pool.clone(), None);
    Ok(PgService::new(Arc::new(executor), config))
}

/// A project with one severity of each kind, and a team of it.
async fn project(pool: &PgPool) -> TestResult<(Uuid, Uuid)> {
    let (project, team) = project_and_team(pool).await?;
    for table in ["IncidentSeverity", "AlertSeverity"] {
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("version", "projectId", "name", "slug", "color", "order")
               VALUES (1, $1, 'Critical', $2, '#dc2626', 1)"#
        )))
        .bind(project)
        .bind(format!("critical-{project}"))
        .execute(pool)
        .await?;
    }
    Ok((project, team))
}

/// Somebody, and whether the address of their account is verified.
async fn person(pool: &PgPool, is_verified: bool) -> TestResult<Uuid> {
    let person = user(pool).await?;
    sqlx::query(r#"UPDATE "User" SET "isEmailVerified" = $2 WHERE "_id" = $1"#)
        .bind(person)
        .bind(is_verified)
        .execute(pool)
        .await?;
    Ok(person)
}

/// The ways into a project that a record makes, and the later verification of an address.
#[derive(Debug, Clone, Copy)]
enum Way {
    PutInATeam,
    /// Two invitations, accepted in one update.
    BothInvitations,
    /// They were a member already.
    AddressVerified,
}

/// Somebody is a member with all that a page needs to reach them, or not at all, whichever record
/// makes them one. Who accepts two invitations at once is told once.
#[tokio::test]
async fn whoever_a_record_makes_a_member_can_be_paged() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool)?;
    let users = find_table("User").ok_or("there is no User table")?;
    for way in [Way::PutInATeam, Way::BothInvitations, Way::AddressVerified] {
        for fails in [&[][..], &[RULES], &[RULES, JOBS]] {
            let case = format!("{way:?}, {fails:?} full");
            let ours = project(&pool).await?;
            let (acme, person) = (
                ours.0,
                person(&pool, !matches!(way, Way::AddressVerified)).await?,
            );
            let accept = |filter: Value| {
                let accepted = object(json!({ "hasAcceptedInvitation": true }));
                UpdateBy::new(object(filter), accepted, InteractionProps::root())
            };
            let mut before = Has::default();
            let written = match way {
                Way::PutInATeam => {
                    refuse(&pool, fails).await?;
                    add(&service, ours, person, true).await.map(|_| ())
                }
                Way::BothInvitations => {
                    let second = Uuid::new_v4();
                    add_team(&pool, acme, second).await?;
                    add(&service, ours, person, false).await?;
                    add(&service, (acme, second), person, false).await?;
                    refuse(&pool, fails).await?;
                    let both = accept(json!({ "projectId": acme, "userId": person }));
                    let accepted = service.update_by(memberships()?, both).await;
                    accepted.map(|_| ()).map_err(Into::into)
                }
                Way::AddressVerified => {
                    add(&service, ours, person, true).await?;
                    sqlx::query(r#"DELETE FROM "ou_jobs""#)
                        .execute(&pool)
                        .await?;
                    before = has(&pool, acme, person).await?;
                    refuse(&pool, fails).await?;
                    let verified = object(json!({ "isEmailVerified": true }));
                    let update = UpdateBy::by_id(person, verified, InteractionProps::root());
                    let verified = service.update_by(users, update).await;
                    verified.map(|_| ()).map_err(Into::into)
                }
            };
            take_again(&pool, fails).await?;
            let memberships = if matches!(way, Way::BothInvitations) {
                2
            } else {
                1
            };
            let (all, waits) = (
                Has { memberships, ..ALL },
                Has {
                    memberships,
                    // Each of the two invitations has a job, which finds what the other wrote.
                    set_ups: memberships,
                    ..WAITS
                },
            );
            let found = has(&pool, acme, person).await?;
            match fails.len() {
                0 => assert_eq!((written.is_ok(), found), (true, all), "{case}"),
                1 => {
                    assert_eq!((written.is_ok(), found), (true, waits), "{case}");
                    run_set_up(&pool, acme, person).await?;
                    assert_eq!(has(&pool, acme, person).await?, all, "{case}");
                }
                _ => assert_eq!((written.is_ok(), found), (false, before), "{case}"),
            }
        }
    }
    Ok(())
}

/// Somebody who makes a project is set up once it has the severities their rules name. What fails
/// then is done by the job that was queued with their membership.
#[tokio::test]
async fn whoever_makes_a_project_can_be_paged_in_it() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool)?;
    let projects = find_table("Project").ok_or("there is no Project table")?;
    let mut found = Vec::new();
    for fails in [&[][..], &[RULES]] {
        let creator = person(&pool, true).await?;
        refuse(&pool, fails).await?;
        let acme = object(json!({ "name": "Acme", "createdByUserId": creator }));
        let made = service
            .create(projects, acme, &InteractionProps::root(), Vec::new())
            .await?;
        take_again(&pool, fails).await?;
        let acme = Uuid::parse_str(made.record["_id"].as_str().ok_or("no id")?)?;
        if !fails.is_empty() {
            assert_eq!(has(&pool, acme, creator).await?, WAITS);
            run_set_up(&pool, acme, creator).await?;
        }
        found.push(has(&pool, acme, creator).await?);
    }
    // A rule for each default severity. No policy pages anybody yet: there is no news.
    assert!(found[0].rules > ALL.rules);
    let expected = Has {
        rules: found[0].rules,
        news: 0,
        ..ALL
    };
    assert_eq!(found, [expected; 2]);
    Ok(())
}

/// Runs the jobs that wait to give a method its default rules, as the worker does: how many.
async fn give_rules(pool: &PgPool) -> TestResult<usize> {
    let jobs = r#"DELETE FROM "ou_jobs" WHERE "payload"->>'jobName' = $1
                  RETURNING "payload"->'data'"#;
    let jobs = sqlx::query_scalar(jobs).bind(GIVE_RULES_JOB);
    let ways: Vec<Value> = jobs.fetch_all(pool).await?;
    for way in &ways {
        let way = WayToBePaged::deserialize(way)?;
        way.give_rules_later(pool, None).await?;
    }
    Ok(ways.len())
}

/// Somebody who verifies a number, or signs in on a phone, after they joined is paged by it, also
/// when the server stops right then or the database takes no rules: the job does it that was saved
/// with the number. One that is gone by then, or no longer verified, gets none.
#[tokio::test]
async fn a_number_or_a_phone_that_is_verified_later_pages_its_owner() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool)?;
    let store = PgCoreStore::new(pool.clone());
    let ours = project(&pool).await?;
    let acme = ours.0.to_string();
    for fails in [&[][..], &[RULES]] {
        let person = person(&pool, true).await?;
        add(&service, ours, person, true).await?;
        let [text, call, phone, gone, silent] = [(); 5].map(|()| Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "UserCall" ("_id", "version", "projectId", "userId", "phone",
                   "isVerified", "verificationCode", "createdByUserId")
               VALUES ($1, 1, $2, $3, '+1 415 555 0100', FALSE, '', $3)"#,
        )
        .bind(call)
        .bind(ours.0)
        .bind(person)
        .execute(&pool)
        .await?;
        let owner = person.to_string();

        refuse(&pool, fails).await?;
        let number = NotificationChannelRecord {
            id: text.to_string(),
            project_id: acme.clone(),
            user_id: owner.clone(),
            kind: VerificationChannelKind::Sms,
            address: "+14155550100".to_string(),
            is_verified: true,
            is_added_by_admin: false,
            verification_code_digest: None,
            verification_code_expires_at_ms: None,
            verification_failed_attempts: 0,
            verification_code_sent_at_ms: None,
            last_send_error: None,
            referenced_by_rules_count: 0,
        };
        store.verify_notification_channel(number.clone()).await?;
        let kind = VerificationChannelKind::Sms;
        let given = store
            .create_default_notification_rules_for_channel(&acme, &owner, kind, &number.id)
            .await;
        assert_eq!(given.is_ok(), fails.is_empty());
        // Its calls are verified with it, whatever becomes of their rules.
        let calls = store.verify_matching_call_numbers_for_sms(&acme, &owner, &number.address);
        assert_eq!(calls.await?, 1);
        // The server stops before it writes the rules of these.
        for device in [phone, gone, silent] {
            let device = PushDeviceRecord {
                id: device.to_string(),
                project_id: acme.clone(),
                user_id: owner.clone(),
                device_token: format!("ExponentPushToken[{device}]"),
                platform: "ios".to_string(),
                device_name: Some("Phone".to_string()),
                is_verified: true,
                critical_alerts_enabled: false,
                critical_alert_sound: "alarm".to_string(),
                critical_alert_volume: 100,
            };
            store.upsert_push_device(device).await?;
        }
        store.delete_push_device(&gone.to_string()).await?;
        let off = PushDeviceChange {
            is_verified: Some(false),
            ..PushDeviceChange::default()
        };
        store.change_push_device(&silent.to_string(), off).await?;
        take_again(&pool, fails).await?;

        let waiting = if fails.is_empty() { 3 } else { 5 };
        assert_eq!(give_rules(&pool).await?, waiting, "{fails:?}");
        let rules = |id: Uuid| {
            let rules = r#"SELECT count(*) FROM "UserNotificationRule"
                           WHERE $1 IN ("userSmsId", "userCallId", "userPushId")"#;
            sqlx::query_scalar::<_, i64>(rules)
                .bind(id)
                .fetch_one(&pool)
        };
        for paged in [text, call, phone] {
            assert_eq!(rules(paged).await?, ALL.rules, "{fails:?}");
        }
        for not_paged in [gone, silent] {
            assert_eq!(rules(not_paged).await?, 0, "{fails:?}");
        }

        // A phone that is turned on again gets its rules, as when it was registered.
        let on = PushDeviceChange {
            is_verified: Some(true),
            gives_default_rules: true,
            ..PushDeviceChange::default()
        };
        assert!(store.change_push_device(&silent.to_string(), on).await?);
        assert_eq!(give_rules(&pool).await?, 1);
        assert_eq!(rules(silent).await?, ALL.rules);
    }
    Ok(())
}

/// The membership the server's own store writes sets them up as it is accepted, and gives nothing
/// back when it is written again.
#[tokio::test]
async fn a_membership_that_is_stored_again_gives_nothing_back() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool)?;
    let store = PgCoreStore::new(pool.clone());
    let ours = project(&pool).await?;
    let person = person(&pool, true).await?;
    let membership = add(&service, ours, person, false).await?.to_string();
    let mut member = store.get_team_member(&membership).await?.ok_or("no row")?;
    member.has_accepted_invitation = true;
    store.upsert_team_member(member.clone()).await?;
    assert_eq!(has(&pool, ours.0, person).await?, ALL);

    sqlx::query(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = $1"#)
        .bind(person)
        .execute(&pool)
        .await?;
    store.upsert_team_member(member).await?;
    assert_eq!(has(&pool, ours.0, person).await?, Has { rules: 0, ..ALL });
    Ok(())
}

/// On a self-hosted server (`is_billing_enabled = false`), creating a team member by email for a
/// new address marks the account verified and immediately sets up its default email method,
/// notification settings, notification rules, and shift reminder when added directly. When
/// billing is enabled (cloud), the placeholder account starts unverified with no notification
/// defaults until email verification (#21690).
#[tokio::test]
async fn self_hosted_invited_and_direct_added_members_start_verified_and_pageable() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let ours = project(&pool).await?;

    let build_service = |is_billing_enabled: bool| -> TestResult<PgService> {
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks)?;
        let mut config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        config.rbac.is_billing_enabled = is_billing_enabled;
        Ok(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            config,
        ))
    };

    // 1. Self-hosted (billing off): directly added new user starts verified and receives full
    //    default paging setup immediately.
    let self_hosted = build_service(false)?;
    let mut direct_create = CreateBy::new(
        object(json!({
            "projectId": ours.0,
            "teamId": ours.1,
            "hasAcceptedInvitation": true,
        })),
        InteractionProps::root(),
    );
    direct_create
        .misc_data_props
        .insert("email".to_string(), json!("direct-selfhosted@acme.test"));
    let created = self_hosted
        .create_with(memberships()?, direct_create)
        .await?
        .record;
    let direct_uid: Uuid = created["userId"]
        .as_str()
        .ok_or("missing userId")?
        .parse()?;
    let verified: bool =
        sqlx::query_scalar(r#"SELECT "isEmailVerified" FROM "User" WHERE "_id" = $1"#)
            .bind(direct_uid)
            .fetch_one(&pool)
            .await?;
    assert!(verified, "self-hosted direct add must start email-verified");
    assert_eq!(has(&pool, ours.0, direct_uid).await?, ALL);

    // 2. Self-hosted pending invitation also creates a verified placeholder account.
    let mut invite_create = CreateBy::new(
        object(json!({
            "projectId": ours.0,
            "teamId": ours.1,
            "hasAcceptedInvitation": false,
        })),
        InteractionProps::root(),
    );
    invite_create
        .misc_data_props
        .insert("email".to_string(), json!("invited-selfhosted@acme.test"));
    let invited = self_hosted
        .create_with(memberships()?, invite_create)
        .await?
        .record;
    let invited_uid: Uuid = invited["userId"]
        .as_str()
        .ok_or("missing userId")?
        .parse()?;
    let invited_verified: bool =
        sqlx::query_scalar(r#"SELECT "isEmailVerified" FROM "User" WHERE "_id" = $1"#)
            .bind(invited_uid)
            .fetch_one(&pool)
            .await?;
    assert!(
        invited_verified,
        "self-hosted invitation must start email-verified"
    );

    // 3. Cloud (billing on): directly added new user starts unverified with no notification setup.
    let cloud_project = project(&pool).await?;
    let cloud = build_service(true)?;
    let mut cloud_props = InteractionProps::root();
    cloud_props.is_master_admin = true;
    let mut cloud_create = CreateBy::new(
        object(json!({
            "projectId": cloud_project.0,
            "teamId": cloud_project.1,
            "hasAcceptedInvitation": true,
        })),
        cloud_props,
    );
    cloud_create
        .misc_data_props
        .insert("email".to_string(), json!("direct-cloud@acme.test"));
    let cloud_rec = cloud
        .create_with(memberships()?, cloud_create)
        .await?
        .record;
    let cloud_uid: Uuid = cloud_rec["userId"]
        .as_str()
        .ok_or("missing userId")?
        .parse()?;
    let cloud_verified: bool =
        sqlx::query_scalar(r#"SELECT "isEmailVerified" FROM "User" WHERE "_id" = $1"#)
            .bind(cloud_uid)
            .fetch_one(&pool)
            .await?;
    assert!(!cloud_verified, "cloud direct add must start unverified");
    assert_eq!(
        has(&pool, cloud_project.0, cloud_uid).await?,
        Has {
            memberships: 1,
            rules: 0,
            settings: 0,
            set_ups: 0,
            news: 1,
        }
    );

    Ok(())
}

/// Somebody added without an invitation (`GlobalConfig.addTeamMembersWithoutInvitation`, #14611)
/// can be paged from the moment they are added. Where nobody has confirmed the address of their
/// account yet, they are a member at once, and are paged once somebody has.
#[tokio::test]
async fn whoever_is_added_without_an_invitation_can_be_paged_at_once() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool)?;
    let ours = project(&pool).await?;
    let olive = user(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "addTeamMembersWithoutInvitation")
           VALUES ($1, 1, true)
           ON CONFLICT ("_id") DO UPDATE SET "addTeamMembersWithoutInvitation" = true"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    let waits = Has {
        rules: 0,
        settings: 0,
        ..ALL
    };
    for (is_verified, expected) in [(true, ALL), (false, waits)] {
        let person = person(&pool, is_verified).await?;
        let membership = object(json!({ "projectId": ours.0, "teamId": ours.1, "userId": person }));
        let create = CreateBy::new(membership, owner(olive, ours.0));
        let added = service.create_with(memberships()?, create).await?.record;
        assert_eq!(added["hasAcceptedInvitation"], json!(true));
        let has = has(&pool, ours.0, person).await?;
        assert_eq!(has, expected, "is verified: {is_verified}");
    }
    Ok(())
}
