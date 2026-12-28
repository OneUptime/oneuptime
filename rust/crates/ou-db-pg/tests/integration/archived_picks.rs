//! Nobody picks an archived value (`ArchivedValueCheck`): what a person, an API key or a server
//! admin gives a record is refused with the names of the archived values among it, and a record
//! keeps the ones it has - over a real PostgreSQL holding the Node release's schema
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use async_trait::async_trait;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ListChange, ListChanges, ModelHooks,
    OnCreate, PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UpdateBy, UserPermission, UserTenantAccessPermission, UserType,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJECT: &str = "12121212-1212-4212-8212-121212121212";
const PERSON: &str = "22222222-2222-4222-8222-222222222222";
const ADMIN: &str = "33333333-3333-4333-8333-333333333333";
const KEY: &str = "44444444-4444-4444-8444-444444444444";
const WORKFLOW: &str = "66666666-6666-4666-8666-666666666666";

const MINOR: &str = "\"Minor\" is an archived incident severity and can't be picked. Choose another, or unarchive it in Incidents > Settings > States & Severities > Incident Severity.";
const OLD: &str = "\"Old\" is an archived label and can't be picked. Choose another, or unarchive it in Project Settings > Labels.";

/// `props`, allowed everything in the project.
fn allowed(mut props: InteractionProps) -> InteractionProps {
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn person() -> InteractionProps {
    allowed(InteractionProps::for_user(PERSON, Some(PROJECT)))
}

fn key() -> InteractionProps {
    allowed(InteractionProps::for_api_key(PROJECT, KEY, Some("CI")))
}

fn admin() -> InteractionProps {
    InteractionProps {
        tenant_id: Some(PROJECT.to_string()),
        ..InteractionProps::master_admin(Some(ADMIN))
    }
}

fn workflow() -> InteractionProps {
    allowed(InteractionProps {
        user_type: UserType::Workflow,
        workflow_id: Some(WORKFLOW.to_string()),
        tenant_id: Some(PROJECT.to_string()),
        ..InteractionProps::public()
    })
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_pg_table(name).ok_or_else(|| DbError::BadData(format!("no table {name}")))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// What refuses `written`.
fn refusal<T>(written: Result<T, DbError>) -> TestResult<String> {
    match written {
        Err(DbError::BadData(message)) => Ok(message),
        Err(other) => Err(other.into()),
        Ok(_) => Err("not refused".into()),
    }
}

struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    service: PgService,
    /// A severity and a state new incidents may have.
    major: Uuid,
    open: Uuid,
}

impl World {
    async fn new(hooks: PgHookRegistry) -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        for sql in [
            format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme'), ('{OTHER_PROJECT}', 1, 'Other', 'other')"),
            format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{PERSON}', 1, 'person@example.com', 'person'), ('{ADMIN}', 1, 'admin@example.com', 'admin')"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .execute(&pool)
                .await?;
        }
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        let mut world = Self {
            _db: db,
            pool,
            service: PgService::new(executor, config),
            major: Uuid::nil(),
            open: Uuid::nil(),
        };
        world.major = world.value("IncidentSeverity", "Major", false).await?;
        world.open = world.value("IncidentState", "Open", false).await?;
        Ok(Some(world))
    }

    /// A value of the project, archived or not.
    async fn value(&self, kind: &str, name: &str, archived: bool) -> TestResult<Uuid> {
        self.value_of(PROJECT, kind, name, archived).await
    }

    async fn value_of(
        &self,
        project: &str,
        kind: &str,
        name: &str,
        archived: bool,
    ) -> TestResult<Uuid> {
        let mut data = row(json!({ "projectId": project, "name": name, "isArchived": archived }));
        if kind != "OnCallDutyPolicy" {
            data.insert("color".to_string(), json!("#000000"));
        }
        if ["IncidentSeverity", "IncidentState"].contains(&kind) {
            data.insert("order".to_string(), json!(1));
        }
        Ok(self.create(kind, data, &InteractionProps::root()).await?)
    }

    async fn archive(&self, kind: &str, id: Uuid) -> TestResult {
        let data = row(json!({ "isArchived": true }));
        self.update(kind, id, data, &InteractionProps::root())
            .await?;
        Ok(())
    }

    async fn create(
        &self,
        kind: &str,
        data: PgRow,
        by: &InteractionProps,
    ) -> Result<Uuid, DbError> {
        let created = self
            .service
            .create(table(kind)?, data, by, Vec::new())
            .await?;
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| DbError::BadData("no id".to_string()))
    }

    async fn update(
        &self,
        kind: &str,
        id: Uuid,
        data: PgRow,
        by: &InteractionProps,
    ) -> Result<(), DbError> {
        self.service
            .update_one_by_id(table(kind)?, id, data, None, by)
            .await?;
        Ok(())
    }

    /// An incident as somebody declares it, with `more`.
    fn incident(&self, more: Value) -> PgRow {
        let mut incident = row(json!({
            "projectId": PROJECT,
            "title": "Checkout is down",
            "incidentSeverityId": self.major,
            "currentIncidentStateId": self.open,
        }));
        incident.extend(row(more));
        incident
    }

    /// The title, the severity and the labels of an incident.
    async fn read(&self, incident: Uuid) -> TestResult<(String, Uuid, Vec<Uuid>)> {
        let (title, severity) =
            sqlx::query_as(r#"SELECT title, "incidentSeverityId" FROM "Incident" WHERE _id = $1"#)
                .bind(incident)
                .fetch_one(&self.pool)
                .await?;
        let labels = sqlx::query_scalar(
            r#"SELECT "labelId" FROM "IncidentLabel" WHERE "incidentId" = $1 ORDER BY "labelId""#,
        )
        .bind(incident)
        .fetch_all(&self.pool)
        .await?;
        Ok((title, severity, labels))
    }

    async fn count(&self, kind: &str) -> TestResult<i64> {
        let sql = format!("SELECT count(*) FROM \"{kind}\"");
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_one(&self.pool)
            .await?)
    }
}

/// Whoever declares an incident - a person, an API key, a server admin - is told all of what they
/// gave it that is archived, each once, and where to unarchive it; and nothing is saved.
#[tokio::test]
async fn a_new_record_with_archived_values_is_refused_with_their_names() -> TestResult {
    let Some(world) = World::new(PgHookRegistry::default()).await? else {
        return Ok(());
    };
    let minor = world.value("IncidentSeverity", "Minor", true).await?;
    let closed = world.value("IncidentState", "Closed", true).await?;
    let old = world.value("Label", "Old", true).await?;
    let legacy = world.value("Label", "Legacy", true).await?;
    let payments = world.value("Label", "Payments", false).await?;

    for by in [person(), key(), admin()] {
        let made = |more: Value| world.create("Incident", world.incident(more), &by);
        let severity = json!({ "incidentSeverityId": minor });
        assert_eq!(refusal(made(severity).await)?, MINOR);
        // By the severity's other name, as a form sends it.
        let mut by_relation = world.incident(json!({ "incidentSeverity": { "_id": minor } }));
        by_relation.remove("incidentSeverityId");
        let refused = world.create("Incident", by_relation, &by).await;
        assert_eq!(refusal(refused)?, MINOR);

        let several = json!({
            "incidentSeverityId": minor,
            "currentIncidentStateId": closed,
            "labels": [{ "_id": old }, payments, legacy, old],
        });
        assert_eq!(
            refusal(made(several).await)?,
            format!("\"Closed\" is an archived incident state and can't be picked. Choose another, or unarchive it in Incidents > Settings > States & Severities > Incident State. {MINOR} \"Old\" and \"Legacy\" are archived labels and can't be picked. Choose others, or unarchive them in Project Settings > Labels.")
        );
    }
    assert_eq!(world.count("Incident").await?, 0);

    let labels = json!({ "labels": [payments] });
    let incident = world
        .create("Incident", world.incident(labels), &person())
        .await?;
    assert_eq!(world.read(incident).await?.2, [payments]);
    // A change of an incident's state is a record of its own.
    let to_closed = json!({
        "projectId": PROJECT,
        "incidentId": incident,
        "incidentStateId": closed,
    });
    let refused = world
        .create("IncidentStateTimeline", row(to_closed), &person())
        .await;
    assert_eq!(
        refusal(refused)?,
        "\"Closed\" is an archived incident state and can't be picked. Choose another, or unarchive it in Incidents > Settings > States & Severities > Incident State."
    );
    Ok(())
}

/// A record keeps the archived values it has: a form sends every field back, and Terraform the
/// whole record. It is given none it does not have, in a field, in a list, or added to a list.
#[tokio::test]
async fn a_record_keeps_the_archived_values_it_has_and_gets_no_others() -> TestResult {
    let Some(world) = World::new(PgHookRegistry::default()).await? else {
        return Ok(());
    };
    let minor = world.value("IncidentSeverity", "Minor", false).await?;
    let mild = world.value("IncidentSeverity", "Mild", true).await?;
    let legacy = world.value("Label", "Legacy", false).await?;
    let old = world.value("Label", "Old", true).await?;
    let payments = world.value("Label", "Payments", false).await?;
    let made = json!({ "incidentSeverityId": minor, "labels": [legacy] });
    let incident = world
        .create("Incident", world.incident(made), &person())
        .await?;
    world.archive("IncidentSeverity", minor).await?;
    world.archive("Label", legacy).await?;

    for (index, by) in [person(), key(), admin()].into_iter().enumerate() {
        let title = format!("Checkout is slow {index}");
        let whole = json!({
            "title": title,
            "incidentSeverityId": minor,
            "labels": [{ "_id": legacy }, { "_id": payments }],
        });
        world.update("Incident", incident, row(whole), &by).await?;
        let mut labels = vec![legacy, payments];
        labels.sort();
        let kept = (title, minor, labels);
        assert_eq!(world.read(incident).await?, kept);

        let another_severity = json!({ "title": "Mild", "incidentSeverityId": mild });
        let another_label = json!({ "title": "Old", "labels": [legacy, payments, old] });
        for (change, message) in [
            (another_severity, "\"Mild\" is an archived incident severity and can't be picked. Choose another, or unarchive it in Incidents > Settings > States & Severities > Incident Severity."),
            (another_label, OLD),
        ] {
            let refused = world.update("Incident", incident, row(change), &by).await;
            assert_eq!(refusal(refused)?, message);
        }
        for (added, message) in [(legacy, None), (old, Some(OLD))] {
            let change = ListChange {
                add: vec![added],
                remove: Vec::new(),
            };
            let changes = ListChanges::from_iter([("labels".to_string(), change)]);
            let incidents = table("Incident")?;
            let written = world
                .service
                .update_one_by_id(incidents, incident, PgRow::new(), Some(changes), &by)
                .await;
            match message {
                Some(message) => assert_eq!(refusal(written)?, message),
                None => written.map(|_| ())?,
            }
        }
        assert_eq!(world.read(incident).await?, kept);
    }
    Ok(())
}

/// A change of several records gives each the same value: it is refused as long as one of them
/// does not have it, and none is changed.
#[tokio::test]
async fn a_change_of_several_records_is_refused_when_one_lacks_the_value() -> TestResult {
    let Some(world) = World::new(PgHookRegistry::default()).await? else {
        return Ok(());
    };
    let minor = world.value("IncidentSeverity", "Minor", false).await?;
    let has_it = json!({ "incidentSeverityId": minor });
    let first = world
        .create("Incident", world.incident(has_it.clone()), &person())
        .await?;
    let second = world
        .create("Incident", world.incident(json!({})), &person())
        .await?;
    world.archive("IncidentSeverity", minor).await?;

    let incidents = table("Incident")?;
    let of_both = || {
        let query = Map::from_iter([("projectId".to_string(), json!(PROJECT))]);
        UpdateBy::new(query, row(has_it.clone()), person())
    };
    let refused = world.service.update_by(incidents, of_both()).await;
    assert_eq!(refusal(refused)?, MINOR);
    assert_eq!(world.read(first).await?.1, minor);
    assert_eq!(world.read(second).await?.1, world.major);

    let root = InteractionProps::root();
    world
        .update("Incident", second, row(has_it.clone()), &root)
        .await?;
    assert_eq!(world.service.update_by(incidents, of_both()).await?, 2);
    Ok(())
}

/// Gives an incident its severity, as a table's hooks may.
struct GivesSeverity(Uuid);

#[async_trait]
impl ModelHooks for GivesSeverity {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        create_by
            .data
            .insert("incidentSeverityId".to_string(), json!(self.0));
        Ok(OnCreate::new(create_by))
    }
}

/// OneUptime's own writes, those it makes for somebody, and a workflow's keep the values they were
/// set up with, and what a table's hooks fill in is nobody's pick: archiving a value stops no
/// automation.
#[tokio::test]
async fn automations_keep_the_values_they_were_set_up_with() -> TestResult {
    let Some(world) = World::new(PgHookRegistry::default()).await? else {
        return Ok(());
    };
    let minor = world.value("IncidentSeverity", "Minor", true).await?;
    let old = world.value("Label", "Old", true).await?;
    let given = || json!({ "incidentSeverityId": minor, "labels": [old] });
    for by in [
        InteractionProps::root(),
        person().on_behalf_of(),
        workflow(),
    ] {
        let made = world
            .create("Incident", world.incident(given()), &by)
            .await?;
        assert_eq!(
            world.read(made).await?,
            ("Checkout is down".to_string(), minor, vec![old])
        );
        let plain = world
            .create("Incident", world.incident(json!({})), &by)
            .await?;
        world.update("Incident", plain, row(given()), &by).await?;
        assert_eq!(world.read(plain).await?.1, minor);
    }

    let mut hooks = PgHookRegistry::default();
    let hooked = Uuid::from_u128(7);
    hooks.register("Incident", Arc::new(GivesSeverity(hooked)))?;
    let Some(world) = World::new(hooks).await? else {
        return Ok(());
    };
    let minor = json!({
        "_id": hooked,
        "projectId": PROJECT,
        "name": "Minor",
        "color": "#000000",
        "order": 2,
        "isArchived": true,
    });
    world
        .create("IncidentSeverity", row(minor), &InteractionProps::root())
        .await?;
    let made = world
        .create("Incident", world.incident(json!({})), &person())
        .await?;
    assert_eq!(world.read(made).await?.1, hooked);
    Ok(())
}

/// An archived value of another project is refused as any record of another project, and what it is
/// called stays there.
#[tokio::test]
async fn another_projects_archived_value_is_not_named() -> TestResult {
    let Some(world) = World::new(PgHookRegistry::default()).await? else {
        return Ok(());
    };
    let theirs = world
        .value_of(OTHER_PROJECT, "Label", "Secret plans", true)
        .await?;
    let labels = json!({ "labels": [theirs] });
    let refused = world
        .create("Incident", world.incident(labels.clone()), &person())
        .await;
    let expected = "references records that are not in this project";
    let message = refusal(refused)?;
    assert!(message.contains(expected), "{message}");
    assert!(!message.contains("Secret plans"), "{message}");

    let incident = world
        .create("Incident", world.incident(json!({})), &person())
        .await?;
    let refused = world
        .update("Incident", incident, row(labels), &person())
        .await;
    let message = refusal(refused)?;
    assert!(message.contains(expected), "{message}");
    assert!(!message.contains("Secret plans"), "{message}");
    Ok(())
}

/// An archived on-call policy pages nobody: a rule, a template or a service is not given one, for
/// what it would page about later. An incident that names one is saved all the same.
#[tokio::test]
async fn what_pages_later_is_given_no_archived_on_call_policy() -> TestResult {
    let Some(world) = World::new(PgHookRegistry::default()).await? else {
        return Ok(());
    };
    let nights = world.value("OnCallDutyPolicy", "Nights", true).await?;
    let days = world.value("OnCallDutyPolicy", "Days", false).await?;
    let message = "\"Nights\" is an archived on-call policy and can't be picked. Choose another, or unarchive it in On-Call > Advanced > Archived Policies.";
    let rule = |policies: Value| {
        row(json!({
            "projectId": PROJECT,
            "name": "Checkout",
            "onCallDutyPolicies": policies,
        }))
    };
    let refused = world
        .create("IncidentOnCallRule", rule(json!([days, nights])), &key())
        .await;
    assert_eq!(refusal(refused)?, message);
    let made = world
        .create("IncidentOnCallRule", rule(json!([days])), &key())
        .await?;
    world.archive("OnCallDutyPolicy", days).await?;
    let renamed = json!({ "name": "Payments", "onCallDutyPolicies": [days] });
    world
        .update("IncidentOnCallRule", made, row(renamed), &key())
        .await?;
    let both = json!({ "onCallDutyPolicies": [days, nights] });
    let refused = world
        .update("IncidentOnCallRule", made, row(both), &key())
        .await;
    assert_eq!(refusal(refused)?, message);

    let service = json!({
        "projectId": PROJECT,
        "name": "Checkout",
        "defaultOnCallDutyPolicyId": nights,
    });
    let refused = world.create("Service", row(service), &person()).await;
    assert_eq!(refusal(refused)?, message);

    let paged = json!({ "onCallDutyPolicies": [nights] });
    world
        .create("Incident", world.incident(paged), &key())
        .await?;
    assert_eq!(world.count("Incident").await?, 1);
    Ok(())
}
