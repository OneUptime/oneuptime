//! What an incoming call policy and its escalation rules may be set to, as an administrator of the
//! project writes them.

use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_notifications::model_hooks::{
    register_model_hooks, INCOMING_CALL_POLICY_ESCALATION_RULE_TABLE,
    INCOMING_CALL_POLICY_REPEAT_TIMES_REFUSAL, INCOMING_CALL_POLICY_TABLE,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x11111111_1111_4111_8111_111111111111);
const PERSON: Uuid = Uuid::from_u128(0x22222222_2222_4222_8222_222222222222);
const SCHEDULE: Uuid = Uuid::from_u128(0x33333333_3333_4333_8333_333333333333);
const TEAM: Uuid = Uuid::from_u128(0x44444444_4444_4444_8444_444444444444);

/// The words a rule that would ring nobody is refused with.
const RINGS_NOBODY: &str =
    "Either a User or an On-Call Schedule must be specified for the escalation rule";

struct Project {
    pool: PgPool,
    service: PgService,
    admin: InteractionProps,
}

impl Project {
    async fn seeded(pool: PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        for (sql, ids) in [
            (
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ($1, 1, 'Acme', 'acme')"#,
                vec![PROJECT],
            ),
            (
                r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
                   VALUES ($1, 1, 'Ada', 'ada@example.com', 'ada')"#,
                vec![PERSON],
            ),
            (
                r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug")
                   VALUES ($1, 1, $2, 'Primary', 'primary')"#,
                vec![SCHEDULE, PROJECT],
            ),
            (
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ($1, 1, $2, 'Support', 'support')"#,
                vec![TEAM, PROJECT],
            ),
            (
                r#"INSERT INTO "TeamMember" ("_id", "version", "teamId", "projectId", "userId",
                                             "hasAcceptedInvitation")
                   VALUES (gen_random_uuid(), 1, $1, $2, $3, true)"#,
                vec![TEAM, PROJECT, PERSON],
            ),
        ] {
            ids.into_iter()
                .fold(sqlx::query(sql), |query, id| query.bind(id))
                .execute(&pool)
                .await?;
        }
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let mut admin = InteractionProps::for_user(PERSON.to_string(), Some(PROJECT.to_string()));
        admin.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![PROJECT.to_string()],
            global_permissions: vec!["CurrentUser".to_owned(), "User".to_owned()],
        });
        admin.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectAdmin")],
                is_sso_sign_in_awaited: false,
            },
        );
        Ok(Self {
            pool,
            service,
            admin,
        })
    }

    /// Makes a record and answers its ID, or the words it is refused with.
    async fn create(&self, table: &'static PgTableDescriptor, data: Value) -> Result<Uuid, String> {
        let made = self
            .service
            .create(table, row(data), &self.admin, vec![])
            .await
            .map_err(|error| error.to_string())?;
        let id = made.record.get("_id").and_then(Value::as_str);
        id.and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| "a create without an ID".to_string())
    }

    async fn update(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        data: Value,
    ) -> Result<u64, String> {
        self.service
            .update_one_by_id(table, id, row(data), None, &self.admin)
            .await
            .map_err(|error| error.to_string())
    }
}

fn row(data: Value) -> PgRow {
    data.as_object().cloned().unwrap_or_default()
}

fn policies() -> Result<&'static PgTableDescriptor, &'static str> {
    find_pg_table(INCOMING_CALL_POLICY_TABLE).ok_or(INCOMING_CALL_POLICY_TABLE)
}

fn rules() -> Result<&'static PgTableDescriptor, &'static str> {
    find_pg_table(INCOMING_CALL_POLICY_ESCALATION_RULE_TABLE)
        .ok_or(INCOMING_CALL_POLICY_ESCALATION_RULE_TABLE)
}

#[tokio::test]
async fn a_schedule_takes_the_place_of_a_person_on_a_rule_and_the_other_way_round() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::seeded(pool).await?;
    let policy = project
        .create(policies()?, json!({ "name": "Support line" }))
        .await?;
    let rule = project
        .create(
            rules()?,
            json!({ "name": "First", "incomingCallPolicyId": policy, "userId": PERSON }),
        )
        .await?;
    let rings = async || -> Result<(Option<Uuid>, Option<Uuid>), sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "userId", "onCallDutyPolicyScheduleId"
                 FROM "IncomingCallPolicyEscalationRule" WHERE "_id" = $1"#,
        )
        .bind(rule)
        .fetch_one(&project.pool)
        .await
    };

    // Under the ID and under the relation, as the API and the Dashboard send it.
    for (named, after) in [
        (
            json!({ "onCallDutyPolicyScheduleId": SCHEDULE }),
            (None, Some(SCHEDULE)),
        ),
        (json!({ "user": { "_id": PERSON } }), (Some(PERSON), None)),
        (
            json!({ "onCallDutyPolicySchedule": { "_id": SCHEDULE }, "user": null }),
            (None, Some(SCHEDULE)),
        ),
        (json!({ "userId": PERSON }), (Some(PERSON), None)),
    ] {
        project.update(rules()?, rule, named.clone()).await?;
        assert_eq!(rings().await?, after, "{named}");
    }

    for (named, refusal) in [
        (
            json!({ "userId": PERSON, "onCallDutyPolicyScheduleId": SCHEDULE }),
            "Only one of User or On-Call Schedule can be specified, not both",
        ),
        (json!({ "userId": null }), RINGS_NOBODY),
        (
            json!({ "userId": null, "onCallDutyPolicyScheduleId": null }),
            RINGS_NOBODY,
        ),
    ] {
        assert_eq!(
            project.update(rules()?, rule, named.clone()).await,
            Err(refusal.to_string()),
            "{named}"
        );
        assert_eq!(rings().await?, (Some(PERSON), None), "{named}");
    }
    // The other one is none already.
    project
        .update(
            rules()?,
            rule,
            json!({ "onCallDutyPolicyScheduleId": null }),
        )
        .await?;
    assert_eq!(rings().await?, (Some(PERSON), None));
    Ok(())
}

#[tokio::test]
async fn a_policy_keeps_the_number_of_repeats_it_is_given() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::seeded(pool).await?;
    let policy = project
        .create(
            policies()?,
            json!({
                "name": "Support line",
                "repeatPolicyIfNoOneAnswers": true,
                "repeatPolicyIfNoOneAnswersTimes": 7
            }),
        )
        .await?;
    let repeats = async || -> Result<(bool, i32), sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "repeatPolicyIfNoOneAnswers", "repeatPolicyIfNoOneAnswersTimes"
                 FROM "IncomingCallPolicy" WHERE "_id" = $1"#,
        )
        .bind(policy)
        .fetch_one(&project.pool)
        .await
    };
    assert_eq!(repeats().await?, (true, 7));

    let refusal = Err(INCOMING_CALL_POLICY_REPEAT_TIMES_REFUSAL.to_string());
    for (written, answer, stored) in [
        (
            json!({ "repeatPolicyIfNoOneAnswersTimes": 12 }),
            Ok(1),
            (true, 12),
        ),
        // Again, but not once.
        (
            json!({ "repeatPolicyIfNoOneAnswersTimes": 0 }),
            refusal.clone(),
            (true, 12),
        ),
        // Nothing is the default, once.
        (
            json!({ "repeatPolicyIfNoOneAnswersTimes": null }),
            Ok(1),
            (true, 1),
        ),
        (
            json!({ "repeatPolicyIfNoOneAnswers": false, "repeatPolicyIfNoOneAnswersTimes": 0 }),
            Ok(1),
            (false, 0),
        ),
        (
            json!({ "repeatPolicyIfNoOneAnswers": true }),
            refusal,
            (false, 0),
        ),
    ] {
        assert_eq!(
            project.update(policies()?, policy, written.clone()).await,
            answer,
            "{written}"
        );
        assert_eq!(repeats().await?, stored, "{written}");
    }

    // A policy stored so before the rule was held is saved with the repeats it has.
    sqlx::query(
        r#"UPDATE "IncomingCallPolicy" SET "repeatPolicyIfNoOneAnswers" = true WHERE "_id" = $1"#,
    )
    .bind(policy)
    .execute(&project.pool)
    .await?;
    let kept = json!({ "name": "Help desk", "repeatPolicyIfNoOneAnswers": true, "repeatPolicyIfNoOneAnswersTimes": 0 });
    assert_eq!(project.update(policies()?, policy, kept).await, Ok(1));
    assert_eq!(repeats().await?, (true, 0));
    Ok(())
}
