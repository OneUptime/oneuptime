//! Whoever joins a project can be paged from then on, whichever way they came and whatever fails
//! as they do (#18856).

use super::joined_people_rules_pg::{
    all, channel_paging_everyone, in_every_severity, shifts, Project, TestResult,
};
use ou_auth::joined_and_left::MEMBER_JOINED_JOB;
use ou_auth::member_set_up::{NewMember, SET_UP_JOB};
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::router::{IdentityStore, UserRecord};
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

const RULES: &str = "UserNotificationRule";
const JOBS: &str = "ou_jobs";

/// What somebody has in a project, and the jobs that wait to set them up and to tell them.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Has {
    memberships: i64,
    addresses: i64,
    rules: i64,
    settings: i64,
    reminders: i64,
    set_ups: i64,
    news: i64,
}

/// What a member starts with where there are two severities of each kind.
const ALL: Has = Has {
    memberships: 1,
    addresses: 1,
    rules: 10,
    settings: 55,
    reminders: 1,
    set_ups: 0,
    news: 1,
};
/// A member whom the job is still to set up.
const WAITS: Has = Has {
    memberships: 1,
    addresses: 0,
    rules: 0,
    settings: 0,
    reminders: 0,
    set_ups: 1,
    news: 0,
};

async fn has(pool: &PgPool, project: Uuid, person: Uuid) -> TestResult<Has> {
    let (memberships, addresses, rules, settings, reminders, set_ups, news) = sqlx::query_as(
        r#"SELECT (SELECT count(*) FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2
                     AND "hasAcceptedInvitation"),
                  (SELECT count(*) FROM "UserEmail" WHERE "projectId" = $1 AND "userId" = $2
                     AND "isVerified"),
                  (SELECT count(*) FROM "UserNotificationRule"
                   WHERE "projectId" = $1 AND "userId" = $2),
                  (SELECT count(*) FROM "UserNotificationSetting"
                   WHERE "projectId" = $1 AND "userId" = $2),
                  (SELECT count(*) FROM "UserOnCallShiftReminder"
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
        addresses,
        rules,
        settings,
        reminders,
        set_ups,
        news,
    })
}

/// Has the database refuse new rows of `tables` in `project`, as one that has no room left does.
async fn refuse(pool: &PgPool, tables: &[&str], project: Uuid) -> TestResult {
    for table in tables {
        let row = match *table {
            JOBS => r#"NEW."payload"->'data'->>'projectId'"#,
            _ => r#"NEW."projectId"::text"#,
        };
        sqlx::raw_sql(AssertSqlSafe(format!(
            r#"CREATE OR REPLACE FUNCTION no_room() RETURNS trigger LANGUAGE plpgsql
                   AS $$ BEGIN RAISE EXCEPTION 'could not extend file: No space left'; END $$;
               CREATE TRIGGER no_room BEFORE INSERT ON "{table}" FOR EACH ROW
                   WHEN ({row} = '{project}') EXECUTE FUNCTION no_room();"#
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

/// Runs the job that waits to set them up. Its queue tries it until it is done.
async fn run_set_up(pool: &PgPool, project: Uuid, person: Uuid) -> TestResult {
    let (member, tries): (Value, i32) = sqlx::query_as(
        r#"DELETE FROM "ou_jobs" WHERE "payload"->>'jobName' = $3
             AND "payload"->'data' @> jsonb_build_object('projectId', $1::uuid, 'userId', $2::uuid)
           RETURNING "payload"->'data', "max_attempts""#,
    )
    .bind(project)
    .bind(person)
    .bind(SET_UP_JOB)
    .fetch_one(pool)
    .await?;
    assert_eq!(tries, i32::MAX);
    let member: NewMember = serde_json::from_value(member)?;
    Ok(member.set_up(pool).await?)
}

fn store(pool: &PgPool) -> PgIdentityStore {
    let secret = "member-set-up-0123456789";
    let config = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, secret);
    PgIdentityStore::new(pool.clone(), &config)
}

async fn team(pool: &PgPool, project: Uuid) -> TestResult<Uuid> {
    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, $3, $3)"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("sre-{team}"))
    .execute(pool)
    .await?;
    Ok(team)
}

/// Invites them to a new team of the project, and answers the invitation.
async fn invite(pool: &PgPool, project: Uuid, person: Uuid) -> TestResult<Uuid> {
    let team = team(pool, project).await?;
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, false) RETURNING "_id""#,
    )
    .bind(project)
    .bind(team)
    .bind(person)
    .fetch_one(pool)
    .await?)
}

/// The ways into a project that the sign-in side writes.
#[derive(Debug, Clone, Copy)]
enum Way {
    InvitationLink,
    InvitationsAtSignIn,
    TeamsOfSingleSignOn,
}

impl Way {
    const EACH: [Self; 3] = [
        Self::InvitationLink,
        Self::InvitationsAtSignIn,
        Self::TeamsOfSingleSignOn,
    ];

    /// Takes them into the project this way; the answer is what the person's request gets.
    async fn join(
        self,
        pool: &PgPool,
        project: Uuid,
        person: Uuid,
    ) -> TestResult<Result<(), AuthError>> {
        let store = store(pool);
        let (id, user) = (project.to_string(), person.to_string());
        Ok(match self {
            Self::InvitationLink => {
                let link = invite(pool, project, person).await?.to_string();
                store.accept_invitation(&link, &user).await
            }
            Self::InvitationsAtSignIn => {
                invite(pool, project, person).await?;
                let accepted = store.accept_pending_project_invitations(&id, &user);
                accepted.await.map(|accepted| assert_eq!(accepted, 1))
            }
            Self::TeamsOfSingleSignOn => {
                let teams = [team(pool, project).await?.to_string()];
                let added = store.add_user_to_project_teams(&id, &user, &teams).await;
                added.map(|_| ())
            }
        })
    }
}

/// They are a member with all of it, or not at all. What cannot be written as they join keeps
/// nobody out: a job is queued in its place, and does it as soon as that works.
#[tokio::test]
async fn whoever_joins_can_be_paged_whatever_fails_meanwhile() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for way in Way::EACH {
        for fails in [&[][..], &[RULES], &[RULES, JOBS]] {
            let case = format!("{way:?}, {fails:?} full");
            let acme = Project::new(&pool, None).await?;
            let email = format!("{}@example.com", Uuid::new_v4());
            let ann = acme.account(&email).await?;
            refuse(&pool, fails, acme.id).await?;
            let joined = way.join(&pool, acme.id, ann).await?;
            take_again(&pool, fails).await?;

            let found = has(&pool, acme.id, ann).await?;
            match fails.len() {
                0 => assert_eq!((joined.is_ok(), found), (true, ALL), "{case}"),
                1 => {
                    assert_eq!((joined.is_ok(), found), (true, WAITS), "{case}");
                    run_set_up(&pool, acme.id, ann).await?;
                    assert_eq!(has(&pool, acme.id, ann).await?, ALL, "{case}");
                }
                _ => {
                    assert_eq!((joined.is_ok(), found), (false, Has::default()), "{case}");
                    continue;
                }
            }
            let rules = all([in_every_severity(&email, 0), shifts(&email)]);
            assert_eq!(acme.rules(ann).await?, rules, "{case}");
        }
    }
    Ok(())
}

/// A default ladder that cannot be read says nothing about what the project wants: nobody gets the
/// rules of a project without one. They get those it names, once it can be read.
#[tokio::test]
async fn a_default_ladder_that_cannot_be_read_is_read_again() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let ladder = json!([{ "channel": "Email", "notifyAfterMinutes": 5 }]);
    let acme = Project::new(&pool, Some(ladder)).await?;
    let ann = acme.account("ann@example.com").await?;
    let rename = |from: &str, to: &str| {
        AssertSqlSafe(format!(
            r#"ALTER TABLE "Project" RENAME COLUMN "{from}" TO "{to}""#
        ))
    };
    sqlx::raw_sql(rename("defaultPagingLadder", "unreadable"))
        .execute(&pool)
        .await?;
    let way = Way::TeamsOfSingleSignOn;
    way.join(&pool, acme.id, ann).await??;
    assert_eq!(has(&pool, acme.id, ann).await?, WAITS);

    sqlx::raw_sql(rename("unreadable", "defaultPagingLadder"))
        .execute(&pool)
        .await?;
    run_set_up(&pool, acme.id, ann).await?;
    assert_eq!(has(&pool, acme.id, ann).await?, ALL);
    let rules = all([
        in_every_severity("ann@example.com", 5),
        shifts("ann@example.com"),
    ]);
    assert_eq!(acme.rules(ann).await?, rules);
    Ok(())
}

async fn account(store: &PgIdentityStore, person: Uuid) -> TestResult<UserRecord> {
    let account = store.find_user_by_id(&person.to_string()).await?;
    Ok(account.ok_or("no such account")?)
}

async fn run_sql(pool: &PgPool, sql: &str, person: Uuid) -> TestResult {
    let statements = sql.replace("$1", &format!("'{person}'"));
    sqlx::raw_sql(AssertSqlSafe(statements))
        .execute(pool)
        .await?;
    Ok(())
}

/// Takes away the ways they are reached, as they do under User Settings.
const TAKE_AWAY_WAYS: &str = r#"DELETE FROM "UserNotificationRule" WHERE "userId" = $1;
    DELETE FROM "UserEmail" WHERE "userId" = $1;"#;

/// An address that is verified after its owner joined is theirs in every project they are in. One
/// project where that cannot be written leaves the others alone.
#[tokio::test]
async fn an_address_verified_later_reaches_them_in_every_project() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = store(&pool);
    let acme = Project::new(&pool, None).await?;
    let globex = Project::new(&pool, None).await?;
    let invited = Project::new(&pool, None).await?;
    let ann = acme.account("ann@example.com").await?;
    let unverify = r#"UPDATE "User" SET "isEmailVerified" = false WHERE "_id" = $1"#;
    run_sql(&pool, unverify, ann).await?;
    let is_member = Has {
        memberships: 1,
        ..Has::default()
    };
    for project in [&acme, &globex] {
        let way = Way::InvitationLink;
        way.join(&pool, project.id, ann).await??;
        // The policies hear of it. A page reaches her once the address is verified.
        let told = Has {
            news: 1,
            ..is_member
        };
        assert_eq!(has(&pool, project.id, ann).await?, told);
    }
    invite(&pool, invited.id, ann).await?;
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&pool)
        .await?;

    let read = account(&store, ann).await?;
    let verified = UserRecord {
        is_email_verified: true,
        ..read.clone()
    };
    refuse(&pool, &[RULES], acme.id).await?;
    store.update_user(&read, &verified).await?;
    take_again(&pool, &[RULES]).await?;
    assert_eq!(has(&pool, acme.id, ann).await?, WAITS);
    assert_eq!(has(&pool, globex.id, ann).await?, ALL);
    assert_eq!(has(&pool, invited.id, ann).await?, Has::default());
    run_set_up(&pool, acme.id, ann).await?;
    assert_eq!(has(&pool, acme.id, ann).await?, ALL);
    // She hears of the policies that page her. They were told of her as she joined.
    let news: Vec<Value> = sqlx::query_scalar(r#"SELECT "payload"->'data' FROM "ou_jobs""#)
        .fetch_all(&pool)
        .await?;
    assert_eq!(news.len(), 2);
    for joined in news {
        assert_eq!(
            (&joined["isLate"], &joined["membershipId"]),
            (&json!(true), &Value::Null)
        );
    }

    // What she took away since stays away when she signs in, resets her password or opens an
    // invitation again.
    run_sql(&pool, TAKE_AWAY_WAYS, ann).await?;
    let link: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "TeamMember" WHERE "projectId" = $1"#)
        .bind(acme.id)
        .fetch_one(&pool)
        .await?;
    let user = ann.to_string();
    store.accept_invitation(&link.to_string(), &user).await?;
    let read = account(&store, ann).await?;
    let reset = UserRecord {
        password_hash: "another".to_string(),
        ..read.clone()
    };
    let reset = store.set_password_and_end_sessions(&read, &reset, None);
    assert!(reset.await?);
    for project in [&acme, &globex] {
        let kept = Has {
            addresses: 0,
            rules: 0,
            ..ALL
        };
        assert_eq!(has(&pool, project.id, ann).await?, kept);
    }

    // Another address is a new way to reach her, in every project. It is no news of policies.
    // In one of them she had added it herself, and never entered its code.
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&pool)
        .await?;
    let address = "ann.new@example.com";
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("version", "projectId", "userId", "email", "verificationCode")
           VALUES (1, $1, $2, $3, '123456')"#,
    )
    .bind(globex.id)
    .bind(ann)
    .bind(address)
    .execute(&pool)
    .await?;
    store
        .set_user_pending_email_change(&user, Some(address))
        .await?;
    let changed = store.confirm_user_email_change(&user, address).await?;
    assert!(changed.is_some_and(|changed| changed.user.email == address));
    for project in [&acme, &globex] {
        assert_eq!(has(&pool, project.id, ann).await?, Has { news: 0, ..ALL });
        let rules = all([in_every_severity(address, 0), shifts(address)]);
        assert_eq!(project.rules(ann).await?, rules);
        let rows: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "UserEmail" WHERE "projectId" = $1 AND "userId" = $2"#,
        )
        .bind(project.id)
        .bind(ann)
        .fetch_one(&pool)
        .await?;
        assert_eq!(rows, 1);
    }
    Ok(())
}

/// Somebody in the project already who is put in another team, or was left without what a member
/// starts with, gets nothing back that they took away.
#[tokio::test]
async fn whoever_was_left_without_gets_it_and_nobody_gets_back_what_they_took_away() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Project::new(&pool, None).await?;
    let mut people = Vec::new();
    for name in ["ann", "ben", "cem", "dan"] {
        let person = acme.account(&format!("{name}@example.com")).await?;
        let way = Way::TeamsOfSingleSignOn;
        way.join(&pool, acme.id, person).await??;
        people.push(person);
    }
    let [ann, ben, cem, dan] = people[..] else {
        return Err("four people".into());
    };
    let leave_without = r#"DELETE FROM "UserNotificationSetting" WHERE "userId" = $1;
        DELETE FROM "UserOnCallShiftReminder" WHERE "userId" = $1;"#;
    // Ann has nothing. Ben found a way of his own. Cem took his ways away. Dan has left.
    for person in [ann, ben, cem, dan] {
        run_sql(&pool, TAKE_AWAY_WAYS, person).await?;
    }
    for person in [ann, ben, dan] {
        run_sql(&pool, leave_without, person).await?;
    }
    acme.phone(ben, "ben-phone", None).await?;
    let leave = r#"DELETE FROM "TeamMember" WHERE "userId" = $1"#;
    run_sql(&pool, leave, dan).await?;
    // An upgrade gave everybody the settings of events that are new with it, and a channel that
    // pages everyone was added to everybody's rules.
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" ("version", "projectId", "userId", "eventType", "alertByEmail")
           VALUES (1, $1, $2, 'Send notification when a security case is assigned to me or to a team I am on', true)"#,
    )
    .bind(acme.id)
    .bind(ann)
    .execute(&pool)
    .await?;
    let channel = channel_paging_everyone(&pool, "Pager bridge").await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType", "customNotificationChannelId", "notifyAfterMinutes")
           VALUES (1, $1, $2, 'When user goes on call', $3, 0)"#,
    )
    .bind(acme.id)
    .bind(ann)
    .bind(channel)
    .execute(&pool)
    .await?;
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&pool)
        .await?;
    let nothing_new = Has { news: 0, ..ALL };
    let without_ways = Has {
        addresses: 0,
        rules: 0,
        ..nothing_new
    };
    let with_the_channel = Has {
        rules: 20,
        ..nothing_new
    };
    for (person, expected) in [
        (ann, with_the_channel),
        (ben, without_ways),
        (cem, without_ways),
        (dan, Has::default()),
    ] {
        // Twice, as after a server that stopped before it said that the job is done.
        for _ in 0..2 {
            let member = NewMember::left_without(acme.id, person);
            member.set_up(&pool).await?;
            assert_eq!(has(&pool, acme.id, person).await?, expected);
        }
    }

    let way = Way::TeamsOfSingleSignOn;
    way.join(&pool, acme.id, cem).await??;
    let in_two_teams = Has {
        memberships: 2,
        news: 1,
        ..without_ways
    };
    assert_eq!(has(&pool, acme.id, cem).await?, in_two_teams);
    Ok(())
}

/// Somebody who makes a project is a member of it before it has the severities that their rules
/// name. The job that is queued with the membership does what a server that stopped did not.
#[tokio::test]
async fn whoever_makes_a_project_is_set_up_once_it_has_its_severities() -> TestResult {
    let (_database, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for stops in [false, true] {
        let acme = Project::new(&pool, None).await?;
        let email = format!("{}@example.com", Uuid::new_v4());
        let ann = acme.account(&email).await?;
        let team = team(&pool, acme.id).await?;
        let creator = NewMember::creator(acme.id, ann);
        let mut write = pool.begin().await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, $1, $2, $3, true)"#,
        )
        .bind(acme.id)
        .bind(team)
        .bind(ann)
        .execute(&mut *write)
        .await?;
        creator.queue_for_creator_on(&mut write).await?;
        write.commit().await?;
        assert_eq!(has(&pool, acme.id, ann).await?, WAITS);
        let is_held: bool = sqlx::query_scalar(
            r#"SELECT "available_at" > now() + interval '30 s' FROM "ou_jobs"
               WHERE "payload"->'data'->>'projectId' = $1"#,
        )
        .bind(acme.id.to_string())
        .fetch_one(&pool)
        .await?;
        assert!(is_held);

        if stops {
            refuse(&pool, &[RULES], acme.id).await?;
            assert!(creator.set_up_creator(&pool).await.is_err());
            take_again(&pool, &[RULES]).await?;
            assert_eq!(has(&pool, acme.id, ann).await?, WAITS);
            run_set_up(&pool, acme.id, ann).await?;
        } else {
            creator.set_up_creator(&pool).await?;
        }
        // No policy pages anybody yet: there is no news.
        assert_eq!(has(&pool, acme.id, ann).await?, Has { news: 0, ..ALL });
    }
    Ok(())
}
