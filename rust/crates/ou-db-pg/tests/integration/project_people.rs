//! WHO THE OWNER EMAILS AND NOTIFICATIONS GO TO: the people who hold a permission in a
//! project, read from its teams' rows (`ou_db_pg::project_people`, Node's
//! `ProjectService.getUsersHolding` and `getOwners` with `TeamPermissionHolders`). The rule
//! on its own, then a project whose teams make every case at once, on a database holding
//! the baseline (Node's `ProjectOwnersFollowTheBlockRule`, `ProjectOwnersProjectMembership`
//! and their `ProjectOwnerRoster`).

use async_trait::async_trait;
use ou_db_pg::project_people::{
    holder_ids, known_among, owners, person_select, users_holding, ProjectPerson,
    TeamPermissionRow, PROJECT_OWNER,
};
use ou_db_pg::{
    DbError, HookContext, ModelHooks, OnFind, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

const OWNERS: Uuid = id(0x7b000000_0000_4000_8000_0000000000a1);
const BLOCKED: Uuid = id(0x7b000000_0000_4000_8000_0000000000b2);
const EU: Uuid = id(0x7b000000_0000_4000_8000_0000000000c3);
const OWNED: Uuid = id(0x7b000000_0000_4000_8000_0000000000d4);
const FINANCE: Uuid = id(0x7b000000_0000_4000_8000_0000000000e5);
const USER_1: Uuid = id(0x7a000000_0000_4000_8000_000000000001);
const USER_2: Uuid = id(0x7a000000_0000_4000_8000_000000000002);
const EU_LABEL: Uuid = id(0x7c000000_0000_4000_8000_0000000000e1);

fn allow(team_id: Uuid) -> TeamPermissionRow {
    TeamPermissionRow {
        team_id,
        permission: PROJECT_OWNER.to_string(),
        is_block_permission: false,
        label_ids: Vec::new(),
    }
}

fn block(team_id: Uuid) -> TeamPermissionRow {
    TeamPermissionRow {
        is_block_permission: true,
        ..allow(team_id)
    }
}

/// Nobody holds it.
const NOBODY: Vec<Uuid> = Vec::new();

fn holders(rows: &[TeamPermissionRow], memberships: &[(Uuid, Uuid)]) -> Vec<Uuid> {
    holder_ids(PROJECT_OWNER, rows, memberships)
}

// TeamPermissionHolders.getHolderIds: the one rule, read for people

#[test]
fn an_allow_row_grants_it_to_everyone_on_the_team() {
    assert_eq!(
        holders(&[allow(OWNERS)], &[(OWNERS, USER_1), (OWNERS, USER_2)]),
        vec![USER_1, USER_2]
    );
}

#[test]
fn a_block_row_grants_nothing_on_its_own() {
    assert_eq!(holders(&[block(BLOCKED)], &[(BLOCKED, USER_1)]), NOBODY);
}

#[test]
fn a_block_with_no_labels_on_another_team_takes_it_away_whatever_the_owner_team_allows() {
    assert_eq!(
        holders(
            &[allow(OWNERS), block(BLOCKED)],
            &[(OWNERS, USER_1), (OWNERS, USER_2), (BLOCKED, USER_2)]
        ),
        vec![USER_1]
    );
}

#[test]
fn a_block_on_the_owner_team_itself_takes_it_away_from_all_of_its_members() {
    assert_eq!(
        holders(&[allow(OWNERS), block(OWNERS)], &[(OWNERS, USER_1)]),
        NOBODY
    );
}

#[test]
fn a_block_with_labels_limits_only_the_records_carrying_them_it_takes_nothing_away_here() {
    let labelled = TeamPermissionRow {
        label_ids: vec![EU_LABEL],
        ..block(EU)
    };
    assert_eq!(
        holders(
            &[allow(OWNERS), labelled],
            &[(OWNERS, USER_1), (EU, USER_1)]
        ),
        vec![USER_1]
    );
}

#[test]
fn an_allow_row_limited_to_some_labels_still_grants_it() {
    let labelled = TeamPermissionRow {
        label_ids: vec![EU_LABEL],
        ..allow(OWNERS)
    };
    assert_eq!(
        holders(
            &[labelled, allow(OWNED)],
            &[(OWNERS, USER_1), (OWNED, USER_2)]
        ),
        vec![USER_1, USER_2]
    );
}

#[test]
fn rows_for_other_permissions_are_not_read() {
    // A Manage Billing allow makes no owner, a Project Admin block takes none away.
    let billing = TeamPermissionRow {
        permission: "ManageProjectBilling".to_string(),
        ..allow(FINANCE)
    };
    let admin_block = TeamPermissionRow {
        permission: "ProjectAdmin".to_string(),
        ..block(OWNERS)
    };
    assert_eq!(
        holders(
            &[billing, allow(OWNERS), admin_block],
            &[(FINANCE, USER_1), (OWNERS, USER_2)]
        ),
        vec![USER_2]
    );
}

#[test]
fn each_person_once_in_the_order_their_memberships_come() {
    let owners_too = id(0x7b000000_0000_4000_8000_0000000000f6);
    assert_eq!(
        holders(
            &[allow(OWNERS), allow(owners_too)],
            &[
                (OWNERS, USER_2),
                (owners_too, USER_2),
                (OWNERS, USER_2),
                (OWNERS, USER_1)
            ]
        ),
        vec![USER_2, USER_1]
    );
}

#[test]
fn nobody_on_a_team_with_a_row_holds_nothing() {
    assert_eq!(holders(&[allow(OWNERS), block(BLOCKED)], &[]), NOBODY);
}

#[test]
fn a_person_is_read_from_the_columns_of_a_user() {
    assert_eq!(
        person_select(),
        json!({"_id": true, "name": true, "email": true, "timezone": true, "clockFormat": true})
            .as_object()
            .cloned()
            .unwrap_or_default()
    );
    let row = json!({"_id": USER_1.to_string(), "name": "Alice", "email": "alice@acme.test", "timezone": "Europe/Paris", "clockFormat": "TwentyFourHour"});
    assert_eq!(
        row.as_object().and_then(ProjectPerson::from_row),
        Some(ProjectPerson {
            id: USER_1,
            name: Some("Alice".to_string()),
            email: Some("alice@acme.test".to_string()),
            timezone: Some("Europe/Paris".to_string()),
            clock_format: Some("TwentyFourHour".to_string()),
        })
    );
    let nameless = json!({"_id": USER_1.to_string(), "email": "alice@acme.test"});
    assert_eq!(
        nameless
            .as_object()
            .and_then(ProjectPerson::from_row)
            .and_then(|person| person.name),
        None
    );
    assert_eq!(
        json!({"name": "No one"})
            .as_object()
            .and_then(ProjectPerson::from_row),
        None
    );
}

// ProjectService.getOwners, on a project whose teams make every case at once

const PROJECT: Uuid = id(0x7d000000_0000_4000_8000_0000000000f1);
const OTHER_PROJECT: Uuid = id(0x7d000000_0000_4000_8000_0000000000f2);

/// The project's people, in the order their first membership comes.
const PEOPLE: [(&str, u128); 7] = [
    ("alice", 0x7a000000_0000_4000_8000_0000000000a1),
    ("bob", 0x7a000000_0000_4000_8000_0000000000b2),
    ("carol", 0x7a000000_0000_4000_8000_0000000000c3),
    ("dave", 0x7a000000_0000_4000_8000_0000000000d4),
    ("erin", 0x7a000000_0000_4000_8000_0000000000e5),
    ("frank", 0x7a000000_0000_4000_8000_0000000000f6),
    ("grace", 0x7a000000_0000_4000_8000_0000000000a7),
];

fn person(name: &str) -> Uuid {
    PEOPLE
        .iter()
        .find(|(each, _)| *each == name)
        .map(|(_, value)| id(*value))
        .unwrap_or_default()
}

/// How many times a table was read.
#[derive(Default)]
struct Reads(Mutex<usize>);

#[async_trait]
impl ModelHooks for Reads {
    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        _on_find: &mut OnFind,
        rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        *self.0.lock() += 1;
        Ok(rows)
    }
}

struct Roster {
    pool: PgPool,
    service: PgService,
    membership_reads: Arc<Reads>,
    _db: ou_testkit::TestPgDatabase,
}

async fn execute(pool: &PgPool, sql: &str, binds: &[Value]) -> Result<(), sqlx::Error> {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for bind in binds {
        query = match bind {
            Value::String(text) => query.bind(text.clone()),
            Value::Bool(flag) => query.bind(*flag),
            Value::Number(minutes) => query.bind(minutes.as_i64()),
            _ => query.bind(Option::<String>::None),
        };
    }
    query.execute(pool).await?;
    Ok(())
}

/// A project whose teams make every case of "who is an owner" at once:
///
/// - Owners allows Project Owner; Contractors blocks it with no labels; EU only blocks it
///   for one label; Finance allows Manage Billing.
/// - alice is on Owners: an owner. bob is on Owners and Contractors: blocked from being one.
///   carol is on Owners and EU only: an owner, a block with labels limits records. dave was
///   invited to Owners and has not accepted. erin is on Owners and was invited to
///   Contractors: an owner, an invitation not accepted takes nothing away. frank is only on
///   Contractors. grace is on Finance.
async fn roster() -> Result<Option<Roster>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    for project in [PROJECT, OTHER_PROJECT] {
        let slug = project.to_string();
        execute(
            &pool,
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1::uuid, 1, 'Acme', $2)"#,
            &[json!(slug), json!(slug)],
        )
        .await?;
    }
    for (name, value) in PEOPLE {
        let user = id(value).to_string();
        execute(
            &pool,
            r#"INSERT INTO "User" (_id, version, name, email, slug, timezone, "clockFormat") VALUES ($1::uuid, 1, $2, $3, $1, 'Europe/Paris', 'TwentyFourHour')"#,
            &[json!(user), json!(name), json!(format!("{name}@acme.test"))],
        )
        .await?;
    }
    for (team, name) in [
        (OWNERS, "Owners"),
        (BLOCKED, "Contractors"),
        (EU, "EU only"),
        (FINANCE, "Finance"),
    ] {
        execute(
            &pool,
            r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1::uuid, 1, $2::uuid, $3, $1)"#,
            &[json!(team.to_string()), json!(PROJECT.to_string()), json!(name)],
        )
        .await?;
    }
    execute(
        &pool,
        r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color) VALUES ($1::uuid, 1, $2::uuid, 'EU', 'eu', '#000000')"#,
        &[json!(EU_LABEL.to_string()), json!(PROJECT.to_string())],
    )
    .await?;
    let eu_block = Uuid::new_v4();
    for (row, team, permission, is_block) in [
        (Uuid::new_v4(), OWNERS, PROJECT_OWNER, false),
        (Uuid::new_v4(), BLOCKED, PROJECT_OWNER, true),
        (eu_block, EU, PROJECT_OWNER, true),
        (Uuid::new_v4(), FINANCE, "ManageProjectBilling", false),
    ] {
        execute(
            &pool,
            r#"INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission, "isBlockPermission") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, $5)"#,
            &[
                json!(row.to_string()),
                json!(PROJECT.to_string()),
                json!(team.to_string()),
                json!(permission),
                json!(is_block),
            ],
        )
        .await?;
    }
    execute(
        &pool,
        r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
        &[json!(eu_block.to_string()), json!(EU_LABEL.to_string())],
    )
    .await?;
    // Read newest first: the first membership comes last in time.
    let memberships = [
        (OWNERS, "alice", true),
        (OWNERS, "bob", true),
        (BLOCKED, "bob", true),
        (OWNERS, "carol", true),
        (EU, "carol", true),
        (OWNERS, "dave", false),
        (OWNERS, "erin", true),
        (BLOCKED, "erin", false),
        (BLOCKED, "frank", true),
        (FINANCE, "grace", true),
    ];
    for (minutes_ago, (team, name, accepted)) in memberships.into_iter().enumerate() {
        execute(
            &pool,
            r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt") VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, $3::uuid, $4, now() - make_interval(mins => $5::integer))"#,
            &[
                json!(PROJECT.to_string()),
                json!(team.to_string()),
                json!(person(name).to_string()),
                json!(accepted),
                json!(minutes_ago),
            ],
        )
        .await?;
    }

    let membership_reads = Arc::new(Reads::default());
    let mut hooks = PgHookRegistry::new();
    hooks.register("TeamMember", membership_reads.clone())?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    Ok(Some(Roster {
        pool,
        service,
        membership_reads,
        _db: db,
    }))
}

/// Whom an answer of a project may name: its members, those it has invited and those who have left
/// it. Another project knows none of them.
#[tokio::test]
async fn a_project_knows_its_members_those_it_invited_and_those_who_have_left() -> TestResult {
    let roster = ou_testkit::or_skip!(roster().await?);
    let pool = &roster.pool;
    let [alice, dave, frank] = ["alice", "dave", "frank"].map(person);
    let stranger = Uuid::new_v4();
    let asked = [alice, dave, frank, stranger];
    let known = |project: Uuid| async move { known_among(pool, project, &asked).await };

    assert_eq!(known(PROJECT).await?, HashSet::from([alice, dave, frank]));
    assert_eq!(known(OTHER_PROJECT).await?, HashSet::new());
    assert_eq!(known_among(pool, PROJECT, &[]).await?, HashSet::new());

    // frank leaves, and dave's invitation is taken back before he accepts it.
    for gone in [frank, dave] {
        execute(
            pool,
            r#"UPDATE "TeamMember" SET "deletedAt" = now() WHERE "userId" = $1::uuid"#,
            &[json!(gone.to_string())],
        )
        .await?;
    }
    assert_eq!(known(PROJECT).await?, HashSet::from([alice, frank]));
    Ok(())
}

fn emails(people: &[ProjectPerson]) -> Vec<String> {
    people
        .iter()
        .map(|person| person.email.clone().unwrap_or_default())
        .collect()
}

#[tokio::test]
async fn the_owners_are_the_members_who_hold_project_owner_alice_carol_and_erin() -> TestResult {
    let roster = ou_testkit::or_skip!(roster().await?);

    let found = owners(&roster.service, PROJECT).await?;

    // Not bob, whose other team blocks it; not dave, who has not accepted; not frank or
    // grace, whom no owner team allows.
    assert_eq!(
        emails(&found),
        vec!["alice@acme.test", "carol@acme.test", "erin@acme.test"]
    );
    // As the owner emails read them: with their zone and clock (#10304).
    assert_eq!(
        found[0],
        ProjectPerson {
            id: person("alice"),
            name: Some("alice".to_string()),
            email: Some("alice@acme.test".to_string()),
            timezone: Some("Europe/Paris".to_string()),
            clock_format: Some("TwentyFourHour".to_string()),
        }
    );
    assert_eq!(*roster.membership_reads.0.lock(), 1);
    Ok(())
}

#[tokio::test]
async fn the_people_holding_another_permission_are_read_by_its_own_rows() -> TestResult {
    let roster = ou_testkit::or_skip!(roster().await?);

    let found = users_holding(&roster.service, PROJECT, "ManageProjectBilling").await?;

    assert_eq!(emails(&found), vec!["grace@acme.test"]);
    Ok(())
}

#[tokio::test]
async fn another_projects_rows_make_no_owners_here() -> TestResult {
    let roster = ou_testkit::or_skip!(roster().await?);

    assert_eq!(owners(&roster.service, OTHER_PROJECT).await?, vec![]);
    // No team holds it there: no membership is read.
    assert_eq!(*roster.membership_reads.0.lock(), 0);
    Ok(())
}

#[tokio::test]
async fn a_project_whose_only_project_owner_rows_are_blocks_has_no_owners_and_its_memberships_are_not_read(
) -> TestResult {
    let roster = ou_testkit::or_skip!(roster().await?);
    execute(
        &roster.pool,
        r#"UPDATE "TeamPermission" SET "isBlockPermission" = true WHERE "teamId" = $1::uuid"#,
        &[json!(OWNERS.to_string())],
    )
    .await?;

    assert_eq!(owners(&roster.service, PROJECT).await?, vec![]);
    assert_eq!(*roster.membership_reads.0.lock(), 0);
    Ok(())
}

#[tokio::test]
async fn an_owner_team_whose_only_members_are_pending_invitees_has_no_owners() -> TestResult {
    let roster = ou_testkit::or_skip!(roster().await?);
    execute(
        &roster.pool,
        r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = false"#,
        &[],
    )
    .await?;

    assert_eq!(owners(&roster.service, PROJECT).await?, vec![]);
    Ok(())
}

#[tokio::test]
async fn a_block_on_the_owner_team_itself_and_a_row_of_no_team_make_no_owners() -> TestResult {
    let roster = ou_testkit::or_skip!(roster().await?);
    for team in [Some(OWNERS.to_string()), None] {
        execute(
            &roster.pool,
            r#"INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission, "isBlockPermission") VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, 'ProjectOwner', true)"#,
            &[json!(PROJECT.to_string()), json!(team)],
        )
        .await?;
    }

    // alice, carol and erin are on Owners, which now blocks it too.
    assert_eq!(owners(&roster.service, PROJECT).await?, vec![]);
    Ok(())
}
