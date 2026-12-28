//! What follows from who belongs to a project's teams (`TeamMemberService`): the public notes
//! waiting for a step that names a team ask its members as they are now; what somebody may do is
//! built again, or else dropped, before anything else is done about them; nobody but the identity
//! provider changes teams it manages, for as long as it can; there are as many people as the
//! project's plan has room for; whoever leaves a team hears which on-call policies no longer page
//! them; and a project is theirs once they joined it.

use super::leaving_a_project_pg::Covering;
use async_trait::async_trait;
use ou_auth::joined_and_left::MEMBERS_LEFT_JOB;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::saml::SsoTeamMembershipOutcome;
use ou_auth::store::IdentityStore;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnDelete,
    PermissionRefreshRelay, PermissionRefresher, PgHookRegistry, PgService, PgServiceConfig,
    PlanType, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::hooks::{
    register_model_hooks_with_deps, CoreHookDeps, PublicNoteApproverReconciler,
    PublicNoteApproverReconcilerRelay, SCIM_PUSH_GROUPS_DELETE_MEMBER_MESSAGE,
    SCIM_PUSH_GROUPS_INVITE_MESSAGE, SEND_INVITATION_EMAIL_KEY, TEAM_MEMBER_LIMIT_REACHED_MESSAGE,
};
use ou_schema_ir::PgTableDescriptor;
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::task::JoinSet;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Which Enterprise features work, for a server that says so.
type Features = Option<Arc<dyn EnterpriseFeatures>>;

/// The record service over this crate's hooks, wired with `deps`, and `more` hooks beside them.
fn service(
    pool: &PgPool,
    deps: CoreHookDeps,
    more: Vec<(&'static str, Arc<dyn ModelHooks>)>,
) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks_with_deps(&mut hooks, deps)?;
    for (table, own) in more {
        hooks.register_additional(table, own)?;
    }
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

pub(super) fn memberships() -> TestResult<&'static PgTableDescriptor> {
    Ok(find_table("TeamMember").ok_or("there is no TeamMember table")?)
}

pub(super) fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// A project, and a team of it.
pub(super) async fn project_and_team(pool: &PgPool) -> TestResult<(Uuid, Uuid)> {
    let (project, team) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(pool)
    .await?;
    add_team(pool, project, team).await?;
    Ok((project, team))
}

pub(super) async fn add_team(pool: &PgPool, project: Uuid, team: Uuid) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Responders', $3)"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("team-{}", team.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) async fn user(pool: &PgPool) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Someone', $2, $3)"#,
    )
    .bind(id)
    .bind(format!("{}@example.com", id.simple()))
    .bind(format!("user-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

/// Adds `user` to `team`, as OneUptime itself and with no email: their membership.
pub(super) async fn add(
    service: &PgService,
    (project, team): (Uuid, Uuid),
    user: Uuid,
    accepted: bool,
) -> TestResult<Uuid> {
    let mut create = CreateBy::new(
        object(json!({
            "projectId": project, "teamId": team, "userId": user,
            "hasAcceptedInvitation": accepted,
        })),
        InteractionProps::root(),
    );
    create
        .misc_data_props
        .insert(SEND_INVITATION_EMAIL_KEY.to_string(), json!(false));
    let created = service.create_with(memberships()?, create).await?.record;
    let id = created["_id"].as_str().ok_or("no id")?;
    Ok(Uuid::parse_str(id)?)
}

/// An owner of `project`, with a plan that has everything.
pub(super) fn owner(user: Uuid, project: Uuid) -> InteractionProps {
    let (user, project) = (user.to_string(), project.to_string());
    let mut props = InteractionProps::for_user(&user, Some(&project));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project.clone()],
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });
    props.user_tenant_access_permission.insert(
        project,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// The projects it was told of, each time it was.
#[derive(Default)]
struct Approvers(Mutex<Vec<Vec<Uuid>>>);

impl Approvers {
    fn told_since(&self) -> Vec<Vec<Uuid>> {
        std::mem::take(&mut *self.0.lock())
    }
}

#[async_trait]
impl PublicNoteApproverReconciler for Approvers {
    async fn after_team_members_changed(&self, project_ids: &[Uuid]) {
        self.0.lock().push(project_ids.to_vec());
    }
}

/// A step that names a team asks whoever is in it, so the notes waiting for one are followed up
/// once somebody joins a team, leaves it, or is moved to another; each project once, however many
/// memberships a write changes. An invitation lets nobody approve anything, so making or
/// withdrawing one follows nothing up.
#[tokio::test]
async fn notes_waiting_for_a_team_are_followed_up_as_its_members_change() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let approvers = Arc::new(Approvers::default());
    let relay = PublicNoteApproverReconcilerRelay::default();
    assert!(relay.fill(approvers.clone()));
    let service = service(
        &pool,
        CoreHookDeps {
            public_note_approver_reconciler: relay,
            ..CoreHookDeps::default()
        },
        Vec::new(),
    )?;
    let ours = project_and_team(&pool).await?;
    let theirs = project_and_team(&pool).await?;
    let second_team = Uuid::new_v4();
    add_team(&pool, ours.0, second_team).await?;
    let (ada, bo) = (user(&pool).await?, user(&pool).await?);
    let update = |membership: Uuid, data: Value| {
        UpdateBy::by_id(membership, object(data), InteractionProps::root())
    };

    let invited = add(&service, ours, ada, false).await?;
    assert_eq!(approvers.told_since(), Vec::<Vec<Uuid>>::new());
    service
        .update_by(
            memberships()?,
            update(invited, json!({ "hasAcceptedInvitation": true })),
        )
        .await?;
    assert_eq!(approvers.told_since(), [[ours.0]]);
    service
        .update_by(
            memberships()?,
            update(invited, json!({ "teamId": second_team })),
        )
        .await?;
    assert_eq!(approvers.told_since(), [[ours.0]]);

    let withdrawn = add(&service, theirs, ada, false).await?;
    service
        .delete_one_by_id(memberships()?, withdrawn, false, &InteractionProps::root())
        .await?;
    assert_eq!(approvers.told_since(), Vec::<Vec<Uuid>>::new());

    for team in [ours, (ours.0, second_team), theirs] {
        add(&service, team, bo, true).await?;
        assert_eq!(approvers.told_since(), [[team.0]]);
    }
    let everywhere = object(json!({ "userId": bo }));
    let deleted = service
        .delete_by(
            memberships()?,
            DeleteBy::new(everywhere, InteractionProps::root()),
        )
        .await?;
    assert_eq!(deleted, 3);
    let mut projects = [ours.0, theirs.0];
    projects.sort_unstable();
    assert_eq!(approvers.told_since(), [projects]);
    Ok(())
}

/// What was done about people, in order.
type Done = Arc<Mutex<Vec<String>>>;

/// Can build nobody's permissions again; it drops them when asked to.
struct Failing(Done);

#[async_trait]
impl PermissionRefresher for Failing {
    async fn refresh_all_permissions(&self, _user_id: &str) -> Result<(), DbError> {
        Ok(())
    }

    async fn refresh_permissions_in_project(
        &self,
        _user_id: &str,
        _project_id: &str,
    ) -> Result<(), DbError> {
        Err(DbError::Database("connection reset".to_string()))
    }

    async fn forget_permissions_in_projects(&self, members: &[(&str, &str)]) {
        for (user, project) in members {
            self.0.lock().push(format!("forget {user} in {project}"));
        }
    }

    async fn forget_permissions_of_everyone_in(&self, project_id: &str) {
        self.0
            .lock()
            .push(format!("forget everybody in {project_id}"));
    }
}

/// Says when rows of its table go.
struct Goes(Done);

#[async_trait]
impl ModelHooks for Goes {
    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.0.lock().push("clean up".to_string());
        Ok(())
    }
}

/// A delete can take several people out of a project at once, and what they may do there goes
/// first, for each of them: before anything is cleaned up after the first. Permissions that cannot
/// be built again are dropped, so nobody keeps what the membership let them do - their next request
/// builds them from what they have left.
#[tokio::test]
async fn what_somebody_may_do_goes_first_and_is_dropped_when_it_cannot_be_built() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let done = Done::default();
    let permissions = PermissionRefreshRelay::new();
    assert!(permissions.relay_to(Arc::new(Failing(done.clone()))));
    let service = service(
        &pool,
        CoreHookDeps {
            permissions,
            ..CoreHookDeps::default()
        },
        vec![("UserSMS", Arc::new(Goes(done.clone())))],
    )?;
    let (project, team) = project_and_team(&pool).await?;
    let mut people = Vec::new();
    for _ in 0..2 {
        let person = user(&pool).await?;
        add(&service, (project, team), person, true).await?;
        sqlx::query(
            r#"INSERT INTO "UserSMS" ("_id", "version", "projectId", "userId", "phone",
                   "isVerified", "verificationCode")
               VALUES ($1, 1, $2, $3, '+15550001111', true, '000000')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(person)
        .execute(&pool)
        .await?;
        people.push(person);
    }
    done.lock().clear();

    let everybody = object(json!({ "teamId": team }));
    let deleted = service
        .delete_by(
            memberships()?,
            DeleteBy::new(everybody, InteractionProps::root()),
        )
        .await?;
    assert_eq!(deleted, 2);
    people.sort_unstable();
    let clean_up = || "clean up".to_string();
    assert_eq!(
        *done.lock(),
        [
            format!("forget {} in {project}", people[0]),
            format!("forget {} in {project}", people[1]),
            clean_up(),
            clean_up(),
        ]
    );
    Ok(())
}

/// What a team's members may do is dropped once the team's permissions change. When it cannot be
/// read who they are, everybody's in the project is: nobody keeps what the team gave them.
#[tokio::test]
async fn everybody_is_asked_about_again_when_a_teams_members_cannot_be_read() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let done = Done::default();
    let permissions = PermissionRefreshRelay::new();
    assert!(permissions.relay_to(Arc::new(Failing(done.clone()))));
    let service = service(
        &pool,
        CoreHookDeps {
            permissions,
            ..CoreHookDeps::default()
        },
        Vec::new(),
    )?;
    let (project, team) = project_and_team(&pool).await?;
    let person = user(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(person)
    .execute(&pool)
    .await?;
    let permissions = find_table("TeamPermission").ok_or("there is no TeamPermission table")?;
    let give = |permission: &str| {
        object(json!({ "projectId": project, "teamId": team, "permission": permission }))
    };
    let root = InteractionProps::root();

    sqlx::query(r#"ALTER TABLE "TeamMember" RENAME TO "OutOfReach""#)
        .execute(&pool)
        .await?;
    service
        .create(permissions, give("ReadIncident"), &root, Vec::new())
        .await?;
    let asked = std::mem::take(&mut *done.lock());
    assert_eq!(asked, [format!("forget everybody in {project}")]);

    sqlx::query(r#"ALTER TABLE "OutOfReach" RENAME TO "TeamMember""#)
        .execute(&pool)
        .await?;
    service
        .create(permissions, give("ReadMonitor"), &root, Vec::new())
        .await?;
    assert_eq!(*done.lock(), [format!("forget {person} in {project}")]);
    Ok(())
}

/// While an identity provider pushes its groups to a project, nobody else adds people to its teams
/// or takes them out. That holds only for as long as SCIM works: on the Community Edition, or with
/// a license that no longer covers it, the provider can change the teams no more, and with the
/// lock they would stay as they are for good. A license that could not be read answers as one that
/// covers it does, and a server that does not say which features work keeps the lock.
#[tokio::test]
async fn push_groups_holds_a_projects_teams_only_while_scim_works() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cases: [(&str, Features, bool); 4] = [
        (
            "the Community Edition",
            Some(Arc::new(CommunityEditionFeatures)),
            false,
        ),
        (
            "a license without SCIM",
            Some(Arc::new(Covering("audit-logs"))),
            false,
        ),
        (
            "a license with SCIM",
            Some(Arc::new(Covering("scim"))),
            true,
        ),
        ("a server that does not say", None, true),
    ];
    for (server, enterprise_features, is_held) in cases {
        let service = service(
            &pool,
            CoreHookDeps {
                enterprise_features,
                ..CoreHookDeps::default()
            },
            Vec::new(),
        )?;
        let (project, team) = project_and_team(&pool).await?;
        let owner = owner(user(&pool).await?, project);
        let member = add(&service, (project, team), user(&pool).await?, true).await?;
        sqlx::query(
            r#"INSERT INTO "ProjectSCIM" ("_id", "version", "projectId", "name", "bearerToken",
                   "enablePushGroups")
               VALUES ($1, 1, $2, 'Identity provider', $3, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(Uuid::new_v4().to_string())
        .execute(&pool)
        .await?;

        let invitee = user(&pool).await?;
        let invited = service
            .create(
                memberships()?,
                object(json!({ "projectId": project, "teamId": team, "userId": invitee })),
                &owner,
                Vec::new(),
            )
            .await
            .map(|_| ());
        let removed = service
            .delete_one_by_id(memberships()?, member, false, &owner)
            .await;
        if is_held {
            let refused = |why: &str| Err(DbError::BadData(why.to_string()));
            assert_eq!(
                invited,
                refused(SCIM_PUSH_GROUPS_INVITE_MESSAGE),
                "{server}"
            );
            assert_eq!(
                removed,
                refused(SCIM_PUSH_GROUPS_DELETE_MEMBER_MESSAGE).map(|()| 0),
                "{server}"
            );
        } else {
            assert_eq!(invited, Ok(()), "{server}");
            assert_eq!(removed, Ok(1), "{server}");
        }
        // The identity provider itself, whose changes OneUptime makes, is never held.
        add(&service, (project, team), user(&pool).await?, true).await?;
    }
    Ok(())
}

/// People added at the same moment never share the last seat of a project's plan, whichever way
/// each of them comes: an invitation and a first single sign-on count the same people under the
/// same lock. Whoever is counted already, by an invitation too, joins another team of it.
#[tokio::test]
async fn one_free_seat_takes_one_of_many_people_added_at_once() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut config = PgServiceConfig::default();
    register_model_hooks_with_deps(&mut config.hooks, CoreHookDeps::default())?;
    config.rbac.is_billing_enabled = true;
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = Arc::new(PgService::new(executor, config));
    let mut server = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, "seats");
    server.is_billing_enabled = true;
    let accounts = Arc::new(PgIdentityStore::new(pool.clone(), &server));

    let ours = project_and_team(&pool).await?;
    sqlx::query(r#"UPDATE "Project" SET "planName" = 'Growth', "seatLimit" = 3 WHERE "_id" = $1"#)
        .bind(ours.0)
        .execute(&pool)
        .await?;
    let invited = user(&pool).await?;
    add(&service, ours, user(&pool).await?, true).await?;
    add(&service, ours, invited, false).await?;

    let mut newcomers = JoinSet::new();
    for number in 0..10 {
        let person = user(&pool).await?;
        let (service, accounts) = (Arc::clone(&service), Arc::clone(&accounts));
        newcomers.spawn(async move {
            if number % 2 == 0 {
                return is_added(add(&service, ours, person, false).await);
            }
            let (project, team) = (ours.0.to_string(), ours.1.to_string());
            let outcome = accounts
                .add_user_to_project_teams(&project, &person.to_string(), &[team])
                .await?;
            Ok(outcome == SsoTeamMembershipOutcome::Added)
        });
    }
    let mut added = 0;
    while let Some(is_added) = newcomers.join_next().await {
        added += u32::from(is_added??);
    }
    assert_eq!(added, 1);
    assert_eq!(people(&pool, ours.0).await?, 3);

    let second_team = Uuid::new_v4();
    add_team(&pool, ours.0, second_team).await?;
    add(&service, (ours.0, second_team), invited, false).await?;
    let newcomer = user(&pool).await?;
    assert!(!is_added(
        add(&service, (ours.0, second_team), newcomer, false).await
    )?);
    assert_eq!(people(&pool, ours.0).await?, 3);
    Ok(())
}

/// Whether somebody was added, or refused for want of a seat: anything else is an error.
fn is_added(added: TestResult<Uuid>) -> TestResult<bool> {
    let Err(error) = added else {
        return Ok(true);
    };
    match error.downcast_ref::<DbError>() {
        Some(DbError::BadData(why)) if why == TEAM_MEMBER_LIMIT_REACHED_MESSAGE => Ok(false),
        _ => Err(error),
    }
}

async fn people(pool: &PgPool, project: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        r#"SELECT count(DISTINCT "userId") FROM "TeamMember"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?)
}

/// Has an escalation rule of an on-call policy page `team`: the policy and the rule.
async fn page_team(pool: &PgPool, (project, team): (Uuid, Uuid)) -> TestResult<(Uuid, Uuid)> {
    let (policy, rule) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"WITH "policy" AS (
               INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
               VALUES ($2, 1, $1, 'Checkout', 'checkout')),
             "rule" AS (
               INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
                   "onCallDutyPolicyId", "name", "order")
               VALUES ($3, 1, $1, $2, 'First', 1))
           INSERT INTO "OnCallDutyPolicyEscalationRuleTeam" ("version", "projectId",
               "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "teamId")
           VALUES (1, $1, $2, $3, $4)"#,
    )
    .bind(project)
    .bind(policy)
    .bind(rule)
    .bind(team)
    .execute(pool)
    .await?;
    Ok((policy, rule))
}

/// Whoever leaves a team that an on-call policy pages hears of it through a job, which is queued
/// with the delete of their membership: where it cannot be queued, nobody leaves. Whoever was only
/// invited was paged by nothing.
#[tokio::test]
async fn whoever_leaves_a_team_is_told_by_a_job_that_goes_with_the_delete() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool, CoreHookDeps::default(), Vec::new())?;
    let ours = project_and_team(&pool).await?;
    let paged = (ours.0, Uuid::new_v4());
    add_team(&pool, ours.0, paged.1).await?;
    let (policy, rule) = page_team(&pool, paged).await?;
    let (ada, bo) = (user(&pool).await?, user(&pool).await?);
    for team in [ours, paged] {
        add(&service, team, ada, true).await?;
    }
    add(&service, paged, bo, false).await?;
    let leave =
        |team: Uuid| DeleteBy::new(object(json!({ "teamId": team })), InteractionProps::root());
    let told = || {
        sqlx::query_scalar(
            r#"SELECT "payload" -> 'data' FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1"#,
        )
        .bind(MEMBERS_LEFT_JOB)
        .fetch_all(&pool)
    };

    sqlx::raw_sql(
        r#"CREATE FUNCTION no_job() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN RAISE EXCEPTION 'no job now'; END $$;
           CREATE TRIGGER no_job BEFORE INSERT ON "ou_jobs" FOR EACH ROW
           WHEN (NEW."payload" ->> 'jobName' = 'OnCallDutyPolicy:TellWhoLeft')
           EXECUTE FUNCTION no_job()"#,
    )
    .execute(&pool)
    .await?;
    let refused = service.delete_by(memberships()?, leave(paged.1)).await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(people(&pool, ours.0).await?, 2);

    sqlx::raw_sql(r#"DROP TRIGGER no_job ON "ou_jobs""#)
        .execute(&pool)
        .await?;
    let left = service.delete_by(memberships()?, leave(paged.1)).await?;
    assert_eq!(left, 2);
    let expected = json!({
        "projectId": ours.0,
        "leavers": [{ "userId": ada, "teamIds": [paged.1] }],
        "rules": [{
            "teamId": paged.1, "teamName": "Responders", "policyId": policy,
            "policyName": "Checkout", "ruleId": rule, "ruleName": "First", "ruleOrder": 1,
        }],
    });
    let queued: Vec<Value> = told().await?;
    assert_eq!(queued, [expected]);

    // No policy pages the other team.
    service.delete_by(memberships()?, leave(ours.1)).await?;
    assert_eq!(people(&pool, ours.0).await?, 0);
    let queued: Vec<Value> = told().await?;
    assert_eq!(queued.len(), 1);
    Ok(())
}

/// Somebody who is only invited to a project may give its name to one of their own; the name of
/// one they joined is taken.
#[tokio::test]
async fn an_invitation_takes_no_name_from_a_project_of_ones_own() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool, CoreHookDeps::default(), Vec::new())?;
    let ours = project_and_team(&pool).await?;
    let person = user(&pool).await?;
    let membership = add(&service, ours, person, true).await?;
    let mut props = InteractionProps::for_user(person.to_string(), None::<&str>);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });
    let projects = find_table("Project").ok_or("there is no Project table")?;
    let create = || {
        let data = object(json!({ "name": " acme " }));
        service.create(projects, data, &props, Vec::new())
    };

    let taken = create().await;
    assert!(matches!(taken, Err(DbError::NameTaken { .. })), "{taken:?}");

    sqlx::query(r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = false WHERE "_id" = $1"#)
        .bind(membership)
        .execute(&pool)
        .await?;
    create().await?;
    Ok(())
}

/// Invitee names are trimmed, cut to 100 characters, trimmed again, and blank names become null
/// on both create and update (#21702).
#[tokio::test]
async fn invitee_name_is_trimmed_cut_to_100_chars_and_blank_becomes_null() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool, CoreHookDeps::default(), Vec::new())?;
    let ours = project_and_team(&pool).await?;
    let person = user(&pool).await?;
    let email: String = sqlx::query_scalar(r#"SELECT "email" FROM "User" WHERE "_id" = $1"#)
        .bind(person)
        .fetch_one(&pool)
        .await?;

    // 1. Existing user invited with a 130-char miscDataProps.name saves the first 100 chars.
    let long_name = format!("  {}  ", "a".repeat(130));
    let mut create_by = ou_db_pg::CreateBy::new(
        object(json!({
            "projectId": ours.0,
            "teamId": ours.1,
            "hasAcceptedInvitation": false,
        })),
        InteractionProps::root(),
    );
    create_by
        .misc_data_props
        .insert("email".to_string(), json!(email));
    create_by
        .misc_data_props
        .insert("name".to_string(), json!(long_name));
    let created = service.create_with(memberships()?, create_by).await?.record;
    let membership_id: Uuid = created["_id"].as_str().ok_or("missing _id")?.parse()?;
    assert_eq!(created["inviteeName"], json!("a".repeat(100)));

    // 2. Updating inviteeName trims outer spaces.
    service
        .update_by(
            memberships()?,
            UpdateBy::by_id(
                membership_id,
                object(json!({ "inviteeName": "  Dee  " })),
                InteractionProps::root(),
            ),
        )
        .await?;
    let stored: Option<String> =
        sqlx::query_scalar(r#"SELECT "inviteeName" FROM "TeamMember" WHERE "_id" = $1"#)
            .bind(membership_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored.as_deref(), Some("Dee"));

    // 3. Updating inviteeName to spaces stores NULL.
    service
        .update_by(
            memberships()?,
            UpdateBy::by_id(
                membership_id,
                object(json!({ "inviteeName": "   " })),
                InteractionProps::root(),
            ),
        )
        .await?;
    let stored: Option<String> =
        sqlx::query_scalar(r#"SELECT "inviteeName" FROM "TeamMember" WHERE "_id" = $1"#)
            .bind(membership_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored, None);

    // 4. Updating inviteeName past 100 chars cuts to 100 and trims trailing space after the cut.
    let cut_with_space = format!("{}   extra", "b".repeat(99));
    service
        .update_by(
            memberships()?,
            UpdateBy::by_id(
                membership_id,
                object(json!({ "inviteeName": cut_with_space })),
                InteractionProps::root(),
            ),
        )
        .await?;
    let stored: Option<String> =
        sqlx::query_scalar(r#"SELECT "inviteeName" FROM "TeamMember" WHERE "_id" = $1"#)
            .bind(membership_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored.as_deref(), Some("b".repeat(99).as_str()));
    Ok(())
}

/// Plain-SQL `TeamMember` writes announced via `announce_insert` / `announce_update` (as SSO
/// sign-in provisioning and pending invitation acceptance do in `ou-auth`) trigger the public
/// note approver reconciler without duplicating notifications on hooked `PgService` writes
/// (#21702).
#[tokio::test]
async fn plain_sql_team_member_writes_follow_up_waiting_public_notes() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let approvers = Arc::new(Approvers::default());
    let relay = PublicNoteApproverReconcilerRelay::default();
    assert!(relay.fill(approvers.clone()));
    let service = service(
        &pool,
        CoreHookDeps {
            public_note_approver_reconciler: relay,
            ..CoreHookDeps::default()
        },
        Vec::new(),
    )?;
    let ours = project_and_team(&pool).await?;
    let (ada, bo) = (user(&pool).await?, user(&pool).await?);

    // 1. Plain-SQL INSERT + announce_insert (SSO first sign-in putting someone in a team).
    let sso_membership = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation", "invitationAcceptedAt")
           VALUES ($1, 1, $2, $3, $4, true, now())"#,
    )
    .bind(sso_membership)
    .bind(ours.0)
    .bind(ours.1)
    .bind(ada)
    .execute(&pool)
    .await?;
    service
        .announce_insert("TeamMember", &[sso_membership])
        .await;
    assert_eq!(approvers.told_since(), [[ours.0]]);

    // 2. Plain-SQL UPDATE + announce_update (SSO accepting a pending project invitation).
    let pending = add(&service, ours, bo, false).await?;
    assert_eq!(approvers.told_since(), Vec::<Vec<Uuid>>::new());
    sqlx::query(
        r#"UPDATE "TeamMember"
           SET "hasAcceptedInvitation" = true, "invitationAcceptedAt" = now()
           WHERE "_id" = $1"#,
    )
    .bind(pending)
    .execute(&pool)
    .await?;
    service
        .announce_update(
            "TeamMember",
            &[pending],
            &["hasAcceptedInvitation", "invitationAcceptedAt"],
        )
        .await;
    assert_eq!(approvers.told_since(), [[ours.0]]);

    // 3. Unrelated direct update (inviteeName only) does not wake the reconciler.
    service
        .announce_update("TeamMember", &[pending], &["inviteeName"])
        .await;
    assert_eq!(approvers.told_since(), Vec::<Vec<Uuid>>::new());
    Ok(())
}

/// Concurrent creates of `TeamMember` (existing user or brand-new email) and `TeamPermission`
/// serialize under transaction-scoped advisory locks and create exactly one row (#21704).
#[tokio::test]
async fn concurrent_team_member_and_team_permission_creates_make_one_row() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let svc = Arc::new(service(&pool, CoreHookDeps::default(), Vec::new())?);
    let ours = project_and_team(&pool).await?;
    let existing_person = user(&pool).await?;

    // 1. 8 concurrent TeamMember creates for the same existing user and team -> 1 row.
    let tm_table = memberships()?;
    let barrier = Arc::new(tokio::sync::Barrier::new(8));
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let svc = Arc::clone(&svc);
        let barrier = Arc::clone(&barrier);
        set.spawn(async move {
            barrier.wait().await;
            svc.create(
                tm_table,
                object(json!({
                    "projectId": ours.0,
                    "teamId": ours.1,
                    "userId": existing_person,
                    "hasAcceptedInvitation": true,
                })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await
        });
    }
    let mut ok_count = 0usize;
    let mut dup_count = 0usize;
    while let Some(res) = set.join_next().await {
        match res? {
            Ok(_) => ok_count += 1,
            Err(DbError::BadData(ref msg))
                if msg == ou_domain_core::hooks::TEAM_MEMBER_ALREADY_INVITED_MESSAGE =>
            {
                dup_count += 1;
            }
            Err(other) => return Err(format!("unexpected team member error: {other:?}").into()),
        }
    }
    assert_eq!((ok_count, dup_count), (1, 7));
    let rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember"
           WHERE "teamId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(ours.1)
    .bind(existing_person)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rows, 1);

    // 2. 8 concurrent TeamMember invites for the same brand-new email -> 1 User & 1 TeamMember.
    let new_email = "concurrent-invitee@acme.test";
    let barrier = Arc::new(tokio::sync::Barrier::new(8));
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let svc = Arc::clone(&svc);
        let barrier = Arc::clone(&barrier);
        set.spawn(async move {
            barrier.wait().await;
            let mut create_by = ou_db_pg::CreateBy::new(
                object(json!({
                    "projectId": ours.0,
                    "teamId": ours.1,
                    "hasAcceptedInvitation": false,
                })),
                InteractionProps::root(),
            );
            create_by
                .misc_data_props
                .insert("email".to_string(), json!(new_email));
            svc.create_with(tm_table, create_by).await
        });
    }
    let mut inv_ok = 0usize;
    let mut inv_dup = 0usize;
    while let Some(res) = set.join_next().await {
        match res? {
            Ok(_) => inv_ok += 1,
            Err(DbError::BadData(ref msg))
                if msg == ou_domain_core::hooks::TEAM_MEMBER_ALREADY_INVITED_MESSAGE =>
            {
                inv_dup += 1;
            }
            Err(other) => {
                return Err(format!("unexpected new-email invite error: {other:?}").into())
            }
        }
    }
    assert_eq!((inv_ok, inv_dup), (1, 7));
    let user_rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "User" WHERE lower(btrim("email")) = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(new_email)
    .fetch_one(&pool)
    .await?;
    assert_eq!(user_rows, 1);

    // 3. 8 concurrent TeamPermission creates for the same (teamId, permission) -> 1 row.
    let tp_table = find_table("TeamPermission").ok_or("TeamPermission table")?;
    let barrier = Arc::new(tokio::sync::Barrier::new(8));
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let svc = Arc::clone(&svc);
        let barrier = Arc::clone(&barrier);
        set.spawn(async move {
            barrier.wait().await;
            svc.create(
                tp_table,
                object(json!({
                    "projectId": ours.0,
                    "teamId": ours.1,
                    "permission": "ReadProjectMonitor",
                    "isBlockPermission": false,
                })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await
        });
    }
    let mut tp_ok = 0usize;
    let mut tp_dup = 0usize;
    while let Some(res) = set.join_next().await {
        match res? {
            Ok(_) => tp_ok += 1,
            Err(DbError::BadData(ref msg))
                if msg == "This permission is already assigned to this team." =>
            {
                tp_dup += 1;
            }
            Err(other) => return Err(format!("unexpected team permission error: {other:?}").into()),
        }
    }
    assert_eq!((tp_ok, tp_dup), (1, 7));
    let tp_rows: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamPermission"
           WHERE "teamId" = $1 AND "permission" = 'ReadProjectMonitor' AND "deletedAt" IS NULL"#,
    )
    .bind(ours.1)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tp_rows, 1);
    Ok(())
}
