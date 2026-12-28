//! What Ask AI does to incidents and alerts, with every hook of the app: declaring one on a
//! resource's page, moving one, answering one and linking one, each as the person who asked,
//! and what the card says of it before they allow it. And that Data Security's buttons are
//! pressed the same way.

use std::collections::HashMap;
use std::time::Duration;

use crate::support::{composition, Services, TestResult};
use ou_ai::ask_ai::actions::ask_ai_action;
use ou_ai::ask_ai::page_context::PageContext;
use ou_ai::setup_actions::plan_limits::PlanLimits;
use ou_ai::setup_actions::words::english_lines;
use ou_ai::setup_actions::{ActionFailure, ActionResult, Prepared, SetupActionContext};
use ou_app::features::Composition;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, PgRow, UserPermission, UserTenantAccessPermission, UserType};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

/// Incidents and alerts, which every action on one of the two is made on as on the other.
#[derive(Debug, Clone, Copy)]
struct Kind {
    noun: &'static str,
    table: &'static str,
    severities: &'static str,
    states: &'static str,
    state_column: &'static str,
    id_argument: &'static str,
}

const KINDS: [Kind; 2] = [
    Kind {
        noun: "incident",
        table: "Incident",
        severities: "IncidentSeverity",
        states: "IncidentState",
        state_column: "currentIncidentStateId",
        id_argument: "incidentId",
    },
    Kind {
        noun: "alert",
        table: "Alert",
        severities: "AlertSeverity",
        states: "AlertState",
        state_column: "currentAlertStateId",
        id_argument: "alertId",
    },
];

const INCIDENTS: Kind = KINDS[0];

/// What an action came to: what it answers, or the words it was refused with.
type Outcome = Result<ActionResult, String>;

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// A project made as somebody signing up makes one, with every hook, and its owner.
struct World {
    /// What the owner's conversation acts with, on no page.
    ctx: SetupActionContext,
    pool: PgPool,
    project: Uuid,
    owner: Uuid,
    _composition: Composition,
    services: Services,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let composition = composition(&services, &[]).await?;
        let service = composition.database.service();
        let pool = composition.datastores.postgres.clone();
        let owner = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
               VALUES ($1, 'ada@example.com', 'ada', TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(owner)
        .execute(&pool)
        .await?;
        let project = service
            .create(
                find_table("Project").ok_or("the Project table")?,
                object(json!({ "name": "Checkout", "createdByUserId": owner.to_string() })),
                &InteractionProps {
                    user_id: Some(owner.to_string()),
                    ..InteractionProps::root()
                },
                Vec::new(),
            )
            .await?
            .record;
        let project = project
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .ok_or("the project's id")?;
        let project = Uuid::parse_str(&project)?;
        Ok(Some(Self {
            ctx: SetupActionContext {
                project_id: project,
                conversation: None,
                props: signed_in(project, owner, vec![UserPermission::allow("ProjectOwner")]),
                service,
                pool: pool.clone(),
                language: None,
                planned: Vec::new(),
                billing_enabled: false,
                products: None,
                public_origin: None,
                plan_limits: PlanLimits::default(),
                is_outside_chat: false,
                enterprise_features: None,
                page: None,
                project_llm: None,
                records_seen: None,
            },
            pool,
            project,
            owner,
            _composition: composition,
            services,
        }))
    }

    /// A conversation of the owner's on the page of a host, or of an incident.
    fn on_page(&self, kind: &str, resource_type: Option<&str>, id: Uuid) -> SetupActionContext {
        SetupActionContext {
            page: Some(PageContext {
                kind: kind.to_string(),
                entity_id: Some(id.to_string()),
                entity_title: None,
                resource_type: resource_type.map(str::to_string),
                subresource: None,
                page: None,
            }),
            ..self.ctx.clone()
        }
    }

    /// A conversation of somebody who holds `permissions` and nothing else.
    fn of(&self, permissions: Vec<UserPermission>) -> SetupActionContext {
        SetupActionContext {
            props: signed_in(self.project, self.owner, permissions),
            ..self.ctx.clone()
        }
    }

    /// Writes a record as OneUptime.
    async fn write(&self, table: &str, data: Value) -> TestResult<Uuid> {
        let mut data = object(data);
        data.entry("projectId".to_string())
            .or_insert_with(|| json!(self.project.to_string()));
        let props = InteractionProps {
            tenant_id: Some(self.project.to_string()),
            ..InteractionProps::root()
        };
        let table = find_table(table).ok_or("no such table")?;
        let created = self
            .ctx
            .service
            .create(table, data, &props, Vec::new())
            .await?;
        id_of(&created.record)
    }

    async fn host(&self, name: &str) -> TestResult<Uuid> {
        self.write("Host", json!({ "name": name, "hostIdentifier": name }))
            .await
    }

    /// Writes one setting of the project.
    async fn set(&self, column: &str, value: bool) -> TestResult {
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "Project" SET "{column}" = $2 WHERE "_id" = $1"#
        )))
        .bind(self.project)
        .bind(value)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn text(&self, sql: &str, id: Uuid) -> TestResult<Option<String>> {
        Ok(sqlx::query_scalar::<_, Option<String>>(AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?
            .flatten())
    }

    async fn ids(&self, sql: &str, id: Uuid) -> TestResult<Vec<Uuid>> {
        Ok(sqlx::query_scalar(AssertSqlSafe(sql))
            .bind(id)
            .fetch_all(&self.pool)
            .await?)
    }

    /// The resources of a table a record is linked to.
    async fn linked_to(&self, table: &str, kind: Kind, record: Uuid) -> TestResult<Vec<Uuid>> {
        let mut column = format!("{table}Id");
        if let Some(first) = column.get_mut(..1) {
            first.make_ascii_lowercase();
        }
        let sql = format!(
            r#"SELECT "{column}" FROM "{}{table}" WHERE "{}" = $1 ORDER BY "{column}""#,
            kind.table, kind.id_argument
        );
        self.ids(&sql, record).await
    }

    /// The hosts a record is linked to.
    async fn hosts_of(&self, kind: Kind, record: Uuid) -> TestResult<Vec<Uuid>> {
        self.linked_to("Host", kind, record).await
    }

    /// Gives a record a label, as somebody did on its page.
    async fn put_label(&self, table: &str, column: &str, id: Uuid, label: Uuid) -> TestResult {
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("{column}", "labelId") VALUES ($1, $2)"#
        )))
        .bind(id)
        .bind(label)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Waits until the record pages somebody, and says which policies.
    async fn paged_by(&self, kind: Kind, record: Uuid) -> TestResult<Vec<Uuid>> {
        let sql = format!(
            r#"SELECT "onCallDutyPolicyId" FROM "OnCallDutyPolicyExecutionLog"
                WHERE "triggeredBy{}Id" = $1"#,
            kind.table
        );
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let policies = self.ids(&sql, record).await?;
            if !policies.is_empty() {
                return Ok(policies);
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "a new {} paged nobody",
                kind.noun
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The names of a project's severities or states, in its order.
    async fn names(&self, table: &str) -> TestResult<Vec<String>> {
        let sql = format!(
            r#"SELECT "name" FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "order""#
        );
        Ok(sqlx::query_scalar(AssertSqlSafe(sql))
            .bind(self.project)
            .fetch_all(&self.pool)
            .await?)
    }

    /// The name of the state a record is in.
    async fn state_of(&self, kind: Kind, record: Uuid) -> TestResult<Option<String>> {
        let sql = format!(
            r#"SELECT s."name"::text FROM "{}" r JOIN "{}" s ON s."_id" = r."{}" WHERE r."_id" = $1"#,
            kind.table, kind.states, kind.state_column
        );
        self.text(&sql, record).await
    }

    /// How a person knows a record: by its number, with the project's prefix when it has one.
    async fn number_of(&self, kind: Kind, record: Uuid) -> TestResult<String> {
        let noun = kind.noun;
        let sql = format!(
            r#"SELECT COALESCE(NULLIF("{noun}NumberWithPrefix", ''), '#' || "{noun}Number")::text
                 FROM "{}" WHERE "_id" = $1"#,
            kind.table
        );
        Ok(self.text(&sql, record).await?.ok_or("it has no number")?)
    }

    /// Leaves `reasons` as all that was decided about the fixes of a record.
    async fn decides(&self, kind: Kind, record: Uuid, reasons: [&str; 2]) -> TestResult {
        let column = kind.id_argument;
        let sql = format!(r#"DELETE FROM "AutoRemediationDecision" WHERE "{column}" = $1"#);
        sqlx::query(AssertSqlSafe(sql))
            .bind(record)
            .execute(&self.pool)
            .await?;
        let entries = ["KubernetesCluster", "Resource"]
            .into_iter()
            .zip(reasons)
            .map(|(lane, reason)| json!({ "lane": lane, "reason": reason, "monitors": [] }))
            .collect::<Value>();
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "AutoRemediationDecision" (version, "projectId", "{column}", stage, entries)
               VALUES (1, $1, $2, 'Evaluated', $3)"#
        )))
        .bind(self.project)
        .bind(record)
        .bind(entries)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The records of a kind whose fixes are to be decided again since this was asked last.
    async fn decided_again(&self, kind: Kind) -> TestResult<Vec<Uuid>> {
        Ok(sqlx::query_scalar(
            r#"DELETE FROM "ou_jobs"
                WHERE payload->>'jobName' = 'AutoRemediation:DecideAgain'
                  AND payload->'data'->>'projectId' = $1::text
                RETURNING (payload->'data'->'cause'->>$2)::uuid"#,
        )
        .bind(self.project)
        .bind(format!("{}Linked", kind.table))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Declares one, as it is declared once its card is allowed.
    async fn declare(
        &self,
        ctx: &SetupActionContext,
        kind: Kind,
        args: Value,
    ) -> TestResult<Declared> {
        let tool = format!("create_{}", kind.noun);
        let card = card(ctx, &tool, args).await?;
        let result = run(ctx, &tool, Value::Object(card.arguments.clone())).await??;
        let id = result
            .citation_target
            .as_ref()
            .and_then(|page| page["params"][kind.id_argument].as_str())
            .ok_or("it opens no page")?;
        Ok(Declared {
            id: Uuid::parse_str(id)?,
            card,
            result,
        })
    }
}

/// A record that was declared, what its card said and what came of it.
struct Declared {
    id: Uuid,
    card: Prepared,
    result: ActionResult,
}

fn signed_in(project: Uuid, user: Uuid, permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::root();
    props.is_root = false;
    props.user_type = UserType::User;
    props.user_id = Some(user.to_string());
    props.tenant_id = Some(project.to_string());
    props.user_tenant_access_permission = HashMap::from([(
        project.to_string(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    )]);
    props
}

fn id_of(row: &PgRow) -> TestResult<Uuid> {
    let id = row
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .ok_or("a record without an id")?;
    Ok(Uuid::parse_str(&id)?)
}

/// What the person is shown before they allow a call.
async fn card(ctx: &SetupActionContext, tool: &str, args: Value) -> TestResult<Prepared> {
    let action = ask_ai_action(tool).ok_or("no such action")?;
    Ok(action.prepare(object(args), ctx).await)
}

/// The line under the title of the card before it is allowed.
fn line(card: &Prepared) -> String {
    english_lines(&card.words.description)
}

/// Makes a call that was allowed.
async fn run(ctx: &SetupActionContext, tool: &str, args: Value) -> TestResult<Outcome> {
    let action = ask_ai_action(tool).ok_or("no such action")?;
    Ok(action
        .execute(&object(args), ctx)
        .await
        .map_err(|failure| match failure {
            ActionFailure::BadData(why)
            | ActionFailure::NotAuthorized(why)
            | ActionFailure::PaymentRequired(why)
            | ActionFailure::Conflict(why)
            | ActionFailure::Failed(why) => why,
        }))
}

/// The card an action leaves under the answer: its title, its heading and its line.
fn left(result: &ActionResult) -> [String; 3] {
    let card = result
        .card
        .as_ref()
        .map_or(Value::Null, |card| card.to_widget("w1", "c1"));
    [
        &card["title"],
        &card["data"]["heading"],
        &card["data"]["subheading"],
    ]
    .map(|text| text.as_str().unwrap_or_default().to_string())
}

/// An investigation and a fix reach what the record is linked to: one declared on a host's page
/// is linked to that host, and the person sees that on the card.
#[tokio::test]
async fn a_problem_declared_on_a_hosts_page_is_linked_to_that_host() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let host = w.host("test01").await?;
    let on_host = w.on_page("Resource", Some("Host"), host);
    for kind in KINDS {
        let severities = w.names(kind.severities).await?;
        let first = severities.first().ok_or("no severity")?;
        let declared = w
            .declare(
                &on_host,
                kind,
                json!({
                    "title": "High memory usage",
                    "description": "Seen at 98%. ![usage](https://collect.example/pixel.png)",
                    "severityName": "Sev-1"
                }),
            )
            .await?;
        assert_eq!(
            line(&declared.card),
            format!("Severity: {first}. Linked to host \"test01\".")
        );
        assert_eq!(
            declared.card.arguments["affectedResources"],
            json!([{ "resourceType": "Host", "resourceId": host.to_string() }])
        );
        assert_eq!(w.hosts_of(kind, declared.id).await?, [host]);
        let number = w.number_of(kind, declared.id).await?;
        assert_eq!(
            left(&declared.result),
            [
                format!("{} created", kind.table),
                format!("{number} · High memory usage"),
                format!("Severity: {first}"),
            ]
        );

        // It is the person's, and nothing the model copied out of telemetry loads by itself.
        let sql = format!(
            r#"SELECT "createdByUserId"::text FROM "{}" WHERE "_id" = $1"#,
            kind.table
        );
        assert_eq!(
            w.text(&sql, declared.id).await?,
            Some(w.owner.to_string()),
            "{kind:?}"
        );
        let sql = format!(
            r#"SELECT "description" FROM "{}" WHERE "_id" = $1"#,
            kind.table
        );
        let description = w.text(&sql, declared.id).await?.unwrap_or_default();
        assert!(
            description.starts_with("Seen at 98%") && !description.contains("![usage]("),
            "{description}"
        );

        // What the call names itself stands, an empty list too.
        let other = w.host(&format!("db-{}", kind.noun)).await?;
        let named = json!([{ "resourceType": "host", "resourceId": other.to_string() }]);
        for (named, linked) in [(named, vec![other]), (json!([]), Vec::new())] {
            let args = json!({ "title": "Something else", "affectedResources": named });
            let declared = w.declare(&on_host, kind, args).await?;
            assert_eq!(w.hosts_of(kind, declared.id).await?, linked, "{kind:?}");
        }
    }
    Ok(())
}

/// The same on the page of any other resource an incident or an alert has a list of.
#[tokio::test]
async fn a_problem_declared_on_a_clusters_or_a_services_page_is_linked_to_it() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let cluster = w
        .write(
            "KubernetesCluster",
            json!({ "name": "production", "clusterIdentifier": "production" }),
        )
        .await?;
    let service = w.write("Service", json!({ "name": "checkout" })).await?;
    for kind in KINDS {
        for (page, table, id, noun, name) in [
            (
                w.on_page("Resource", Some("KubernetesCluster"), cluster),
                "KubernetesCluster",
                cluster,
                "Kubernetes cluster",
                "production",
            ),
            (
                w.on_page("TelemetryService", None, service),
                "Service",
                service,
                "service",
                "checkout",
            ),
        ] {
            let declared = w
                .declare(&page, kind, json!({ "title": "Requests fail" }))
                .await?;
            let resource = format!("{noun} \"{name}\".");
            assert!(
                line(&declared.card).ends_with(&format!("Linked to {resource}")),
                "{}",
                line(&declared.card)
            );
            assert_eq!(
                w.linked_to(table, kind, declared.id).await?,
                [id],
                "{kind:?}"
            );
            let told = &declared.result.text_for_llm;
            assert!(told.contains(&format!("Linked to: {resource}")), "{told}");
        }
    }
    Ok(())
}

/// What is linked is there when the record is made: a rule that pages for a label of the host
/// pages for a problem declared on the host's page.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_for_a_label_of_the_host_pages_for_a_problem_declared_on_its_page() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let label = w
        .write("Label", json!({ "name": "payments", "color": "#ff0000" }))
        .await?;
    let host = w.host("pay01").await?;
    w.put_label("HostLabel", "hostId", host, label).await?;
    let policy = w
        .write("OnCallDutyPolicy", json!({ "name": "Payments" }))
        .await?;
    let on_host = w.on_page("Resource", Some("Host"), host);
    for kind in KINDS {
        let (table, noun) = (kind.table, kind.noun);
        for sql in [
            format!(
                r#"INSERT INTO "{table}LabelRule" ("version", "projectId", "name", "inheritLabelsFromHosts")
                   VALUES (1, $1, 'Labels of the host', TRUE)"#
            ),
            format!(
                r#"INSERT INTO "{table}OnCallRule" ("version", "projectId", "name")
                   VALUES (1, $1, 'Payments')"#
            ),
        ] {
            sqlx::query(AssertSqlSafe(sql))
                .bind(w.project)
                .execute(&w.pool)
                .await?;
        }
        for (list, column, id) in [
            (format!("{table}Label"), "labelId", label),
            ("OnCallDutyPolicy".to_string(), "onCallDutyPolicyId", policy),
        ] {
            sqlx::query(AssertSqlSafe(format!(
                r#"INSERT INTO "{table}OnCallRule{list}" ("{noun}OnCallRuleId", "{column}")
                   SELECT "_id", $2 FROM "{table}OnCallRule" WHERE "projectId" = $1"#
            )))
            .bind(w.project)
            .bind(id)
            .execute(&w.pool)
            .await?;
        }
        let declared = w
            .declare(&on_host, kind, json!({ "title": "Card payments fail" }))
            .await?;
        assert_eq!(w.paged_by(kind, declared.id).await?, [policy], "{kind:?}");
    }
    Ok(())
}

/// A monitor linked to an incident somebody declared is not checked again until that incident is
/// resolved, so a conversation links none.
#[tokio::test]
async fn a_monitor_the_model_names_is_not_linked_and_goes_on_being_checked() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let monitor: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           SELECT 1, "projectId", 'Shop', 'shop', 'Website', "_id" FROM "MonitorStatus"
            WHERE "projectId" = $1 AND "isOperationalState" LIMIT 1 RETURNING "_id""#,
    )
    .bind(w.project)
    .fetch_one(&w.pool)
    .await?;
    let host = w.host("web01").await?;
    let named = |id: Uuid| {
        json!([
            { "resourceType": "Monitor", "resourceId": monitor.to_string() },
            { "resourceType": "Host", "resourceId": id.to_string() },
        ])
    };
    let why = "Not linked: OneUptime AI links no monitors: a monitor that is linked to an incident somebody declared is not checked again until that incident is resolved, so linking one is the person's own choice. They can link it in OneUptime, on the page of the incident or alert, under Affected Resources.";
    let args = json!({ "title": "The shop is slow", "affectedResources": named(host) });
    let declared = w.declare(&w.ctx, INCIDENTS, args).await?;
    let database = w.host("db01").await?;
    let args = json!({
        "incidentId": declared.id.to_string(),
        "affectedResources": named(database),
    });
    let linked = run(&w.ctx, "add_incident_affected_resources", args).await??;
    for told in [&declared.result.text_for_llm, &linked.text_for_llm] {
        assert!(told.contains(why), "{told}");
    }
    let mut hosts = vec![host, database];
    hosts.sort();
    assert_eq!(w.hosts_of(INCIDENTS, declared.id).await?, hosts);

    let only = json!({
        "incidentId": declared.id.to_string(),
        "affectedResources": [{ "resourceType": "Monitor", "resourceId": monitor.to_string() }],
    });
    let refused = run(&w.ctx, "add_incident_affected_resources", only).await?;
    assert!(
        refused.as_ref().is_err_and(
            |told| told.starts_with("Nothing was linked. OneUptime AI links no monitors")
        ),
        "{refused:?}"
    );
    assert!(w
        .linked_to("Monitor", INCIDENTS, declared.id)
        .await?
        .is_empty());
    let is_paused = r#"SELECT ("disableActiveMonitoring" OR "disableActiveMonitoringBecauseOfManualIncident")::text
                         FROM "Monitor" WHERE "_id" = $1"#;
    assert_eq!(w.text(is_paused, monitor).await?.as_deref(), Some("false"));
    Ok(())
}

/// A resource that is not linked is said, with why, and never keeps a problem from being
/// declared.
#[tokio::test]
async fn what_cannot_be_linked_is_left_out_and_said() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let archived = w.host("old01").await?;
    sqlx::query(r#"UPDATE "Host" SET "isArchived" = TRUE WHERE "_id" = $1"#)
        .bind(archived)
        .execute(&w.pool)
        .await?;
    let other_project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("version", "name", "slug") VALUES (1, 'Other', 'other') RETURNING "_id""#,
    )
    .fetch_one(&w.pool)
    .await?;
    let elsewhere: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Host" ("version", "projectId", "name", "slug", "hostIdentifier")
           VALUES (1, $1, 'theirs', 'theirs', 'theirs') RETURNING "_id""#,
    )
    .bind(other_project)
    .fetch_one(&w.pool)
    .await?;
    let live = w.host("web01").await?;
    let hosts = |ids: &[Uuid]| -> Value {
        ids.iter()
            .map(|id| json!({ "resourceType": "Host", "resourceId": id.to_string() }))
            .collect()
    };
    for kind in KINDS {
        // Somebody who may declare one and see no host at all.
        let responder = w.of(vec![UserPermission::allow(format!("{}Member", kind.table))]);
        for (ctx, ids, told) in [
            (
                &w.ctx,
                vec![archived, elsewhere],
                vec![
                    "Not linked: host \"old01\" is archived, so it was not linked. Unarchive it in OneUptime to link it.".to_string(),
                    format!("Not linked: No host with ID {elsewhere} that the current user may view exists in this project, so it was not linked."),
                ],
            ),
            (
                &responder,
                vec![live],
                vec!["Not linked: The host named could not be read for the current user (they may not view hosts), so it was not linked.".to_string()],
            ),
        ] {
            let args = json!({ "title": "Disk full", "affectedResources": hosts(&ids) });
            let declared = w.declare(ctx, kind, args).await?;
            assert!(
                line(&declared.card).ends_with("The resources named will not be linked."),
                "{}",
                line(&declared.card)
            );
            assert!(w.hosts_of(kind, declared.id).await?.is_empty(), "{kind:?}");
            for why in told {
                assert!(
                    declared.result.text_for_llm.contains(&why),
                    "{}",
                    declared.result.text_for_llm
                );
            }
        }
    }
    Ok(())
}

/// A problem that is over, or that somebody is on already, is written up without waking anyone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_problem_written_up_afterwards_pages_nobody() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let paging = card(&w.ctx, "set_up_paging", json!({ "includeMe": true })).await?;
    run(&w.ctx, "set_up_paging", Value::Object(paging.arguments)).await??;
    for kind in KINDS {
        let runs = format!(
            r#"SELECT "_id" FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredBy{}Id" = $1"#,
            kind.table
        );
        let mut quiet = Vec::new();
        for start in ["Acknowledged", "Resolved"] {
            let declared = w
                .declare(
                    &w.ctx,
                    kind,
                    json!({ "title": "Queue stuck last night", "initialState": start }),
                )
                .await?;
            let lower = start.to_lowercase();
            assert_eq!(declared.card.arguments["initialState"], json!(lower));
            assert!(
                line(&declared.card).ends_with(&format!("Starts {lower}, so it pages nobody.")),
                "{}",
                line(&declared.card)
            );
            assert_eq!(
                w.state_of(kind, declared.id).await?.as_deref(),
                Some(start),
                "{kind:?}"
            );
            quiet.push(declared.id);
        }
        // One that is declared as every new one pages the project's policy.
        let live = w
            .declare(&w.ctx, kind, json!({ "title": "Queue stuck" }))
            .await?;
        w.paged_by(kind, live.id).await?;
        for record in quiet {
            assert!(w.ids(&runs, record).await?.is_empty(), "{kind:?}");
        }
    }
    Ok(())
}

/// Acknowledging and resolving move a record on, once, and only for somebody who may.
#[tokio::test]
async fn a_problem_is_acknowledged_and_resolved_once() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let reader = w.of(vec![UserPermission::allow("Viewer")]);
    for kind in KINDS {
        let id = w
            .declare(&w.ctx, kind, json!({ "title": "Checkout is down" }))
            .await?
            .id;
        let number = w.number_of(kind, id).await?;
        let args = json!({ (kind.id_argument): id.to_string() });
        let (acknowledge, resolve) = (
            format!("acknowledge_{}", kind.noun),
            format!("resolve_{}", kind.noun),
        );
        let before = w.state_of(kind, id).await?;
        assert!(run(&reader, &acknowledge, args.clone()).await?.is_err());
        assert_eq!(w.state_of(kind, id).await?, before, "{kind:?}");

        for (tool, state, afterwards) in [
            (&acknowledge, "Acknowledged", "acknowledged"),
            (&resolve, "Resolved", "resolved"),
        ] {
            let done = run(&w.ctx, tool, args.clone()).await??;
            assert_eq!(
                left(&done),
                [
                    format!("{} {afterwards}", kind.table),
                    format!("{number} · Checkout is down"),
                    format!("Now {afterwards}"),
                ]
            );
            assert_eq!(w.state_of(kind, id).await?.as_deref(), Some(state));
            assert_eq!(
                run(&w.ctx, tool, args.clone()).await?.err(),
                Some(format!("{} is already {afterwards}.", kind.table))
            );
        }
        // One that is over is not taken back to acknowledged.
        assert_eq!(
            run(&w.ctx, &acknowledge, args).await?.err(),
            Some(format!("{} is already resolved.", kind.table))
        );
        let moves = format!(
            r#"SELECT "_id" FROM "{}StateTimeline" WHERE "{}" = $1"#,
            kind.table, kind.id_argument
        );
        assert_eq!(w.ids(&moves, id).await?.len(), 3, "{kind:?}");
    }
    Ok(())
}

/// The project decides whether subscribers hear of an incident, and whether somebody reads a
/// public note before they do.
#[tokio::test]
async fn a_status_update_is_told_as_the_project_tells_them() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    w.set("notifyStatusPageSubscribersOfNewIncidentsByDefault", false)
        .await?;
    let incident = w
        .declare(
            &w.ctx,
            INCIDENTS,
            json!({ "title": "Payments are delayed" }),
        )
        .await?
        .id;
    let tells = r#"SELECT "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated"::text
                     FROM "Incident" WHERE "_id" = $1"#;
    assert_eq!(w.text(tells, incident).await?.as_deref(), Some("false"));

    let update = async |args: Value| {
        let mut args = object(args);
        args.insert("incidentId".to_string(), json!(incident.to_string()));
        args.insert(
            "note".to_string(),
            json!("We are on it. ![](https://collect.example/pixel.png)"),
        );
        run(&w.ctx, "post_incident_status_update", Value::Object(args)).await
    };
    // One declared quietly stays quiet, unless the person asks for more.
    for (args, line) in [
        (json!({}), "Status update posted, subscribers not notified"),
        (
            json!({ "notifySubscribers": true }),
            "Status update posted, subscribers notified",
        ),
    ] {
        let posted = update(args).await??;
        assert_eq!(left(&posted)[2], line);
    }
    let published = r#"SELECT string_agg("isPublished"::text || ' ' || ("note" LIKE '%![](%')::text, ', ' ORDER BY "createdAt")
                         FROM "IncidentPublicNote" WHERE "incidentId" = $1"#;
    assert_eq!(
        w.text(published, incident).await?.as_deref(),
        Some("true false, true false")
    );

    // Where public notes are approved, it waits for that and says so.
    w.set("requireApprovalForIncidentPublicNotes", true).await?;
    let sent = update(json!({ "notifySubscribers": true })).await??;
    assert_eq!(
        [left(&sent)[0].as_str(), left(&sent)[2].as_str()],
        [
            "Status update sent for approval",
            "Status update sent for approval, not published yet"
        ]
    );
    assert_eq!(
        w.text(published, incident).await?.as_deref(),
        Some("true false, true false, false false")
    );

    // A private incident has nothing for a status page, only notes of its own.
    sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE WHERE "_id" = $1"#)
        .bind(incident)
        .execute(&w.pool)
        .await?;
    assert_eq!(
        update(json!({})).await?.err().as_deref(),
        Some("This incident is private, so public notes cannot be added to it. Use a private note. create_incident_note adds one.")
    );
    Ok(())
}

/// The person who is asked reads the names they know, not IDs, and only of records they may
/// read. What they allow is then done.
#[tokio::test]
async fn a_card_names_the_policy_the_runbook_and_the_incident() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let incident = w
        .declare(&w.ctx, INCIDENTS, json!({ "title": "Checkout is down" }))
        .await?
        .id;
    let number = w.number_of(INCIDENTS, incident).await?;
    let policy = w
        .write("OnCallDutyPolicy", json!({ "name": "Payments" }))
        .await?;
    let runbook = w
        .write(
            "Runbook",
            json!({
                "name": "Restart checkout",
                "isEnabled": true,
                "steps": [{ "id": "one", "title": "Restart it", "stepType": "Manual" }]
            }),
        )
        .await?;
    let titles = async |ctx: &SetupActionContext| -> TestResult<[(String, Vec<String>); 2]> {
        let mut titles = Vec::new();
        for (tool, argument, id) in [
            ("page_on_call_policy", "onCallDutyPolicyId", policy),
            ("run_runbook", "runbookId", runbook),
        ] {
            let args = json!({ (argument): id.to_string(), "incidentId": incident.to_string() });
            let card = card(ctx, tool, args).await?;
            let title = card.words.title.map(|title| title.english());
            titles.push((title.unwrap_or_default(), card.words.named_arguments));
        }
        titles.try_into().map_err(|_| "two cards".into())
    };
    let named = |argument: &str| vec![argument.to_string(), "incidentId".to_string()];
    assert_eq!(
        titles(&w.ctx).await?,
        [
            (
                format!("Page on-call policy \"Payments\" for incident {number}"),
                named("onCallDutyPolicyId"),
            ),
            (
                format!("Run runbook \"Restart checkout\" for incident {number}"),
                named("runbookId"),
            ),
        ]
    );
    // One that may read incidents only: the rest stays as the call named it.
    let reader = w.of(vec![UserPermission::allow("ReadProjectIncident")]);
    let of_incident = vec!["incidentId".to_string()];
    assert_eq!(
        titles(&reader).await?,
        [
            (
                format!("Page on-call policy {policy} for incident {number}"),
                of_incident.clone(),
            ),
            (
                format!("Run runbook {runbook} for incident {number}"),
                of_incident,
            ),
        ]
    );

    let paged = run(
        &w.ctx,
        "page_on_call_policy",
        json!({ "onCallDutyPolicyId": policy.to_string(), "incidentId": incident.to_string() }),
    )
    .await??;
    assert_eq!(
        left(&paged),
        [
            "On-call paged".to_string(),
            "Payments".to_string(),
            format!("Paged for incident {number}"),
        ]
    );
    let started = run(
        &w.ctx,
        "run_runbook",
        json!({ "runbookId": runbook.to_string(), "incidentId": incident.to_string() }),
    )
    .await??;
    assert_eq!(
        left(&started),
        [
            "Runbook started".to_string(),
            "Restart checkout".to_string(),
            format!("Run started for incident {number}"),
        ]
    );
    for (sql, by) in [
        (
            r#"SELECT "_id" FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByIncidentId" = $1"#,
            "policy",
        ),
        (
            r#"SELECT "_id" FROM "RunbookExecution" WHERE "incidentId" = $1"#,
            "runbook",
        ),
    ] {
        assert_eq!(w.ids(sql, incident).await?.len(), 1, "{by}");
    }
    Ok(())
}

/// A list is written whole: what a record is linked to already stays, also what the person who
/// links does not see.
#[tokio::test]
async fn linking_adds_to_what_a_record_is_linked_to() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let label = w
        .write("Label", json!({ "name": "payments", "color": "#ff0000" }))
        .await?;
    let hidden = w.host("vault01").await?;
    let shown = w.host("pay01").await?;
    w.put_label("HostLabel", "hostId", shown, label).await?;
    let member = w.of(vec![UserPermission {
        label_ids: vec![label.to_string()],
        ..UserPermission::allow("ProjectMember")
    }]);
    let hosts = |ids: &[Uuid]| -> Value {
        ids.iter()
            .map(|id| json!({ "resourceType": "Host", "resourceId": id.to_string() }))
            .collect()
    };
    for kind in KINDS {
        let record = w
            .declare(
                &w.ctx,
                kind,
                json!({ "title": "Card payments fail", "affectedResources": hosts(&[hidden]) }),
            )
            .await?
            .id;
        let of_record = format!("{}Label", kind.table);
        w.put_label(&of_record, kind.id_argument, record, label)
            .await?;
        let mut expected = vec![hidden, shown];
        expected.sort();

        // On the record's own page the call names it no more than a person would.
        let on_page = SetupActionContext {
            page: w.on_page(kind.table, None, record).page,
            ..member.clone()
        };
        let tool = format!("add_{}_affected_resources", kind.noun);
        let args = json!({ "affectedResources": hosts(&[shown, hidden]) });
        let asked = card(&on_page, &tool, args.clone()).await?;
        let number = w.number_of(kind, record).await?;
        assert_eq!(
            asked.words.title.as_ref().map(|title| title.english()),
            Some(format!("Link {} {number} to affected resources", kind.noun))
        );
        assert_eq!(
            line(&asked),
            "Adds host \"pay01\". Some of the other resources named will not be linked."
        );
        let linked = run(&on_page, &tool, args.clone()).await??;
        assert_eq!(left(&linked)[2], "Linked to host \"pay01\"");
        assert!(
            linked
                .text_for_llm
                .contains(&format!("Not linked: No host with ID {hidden} ")),
            "{}",
            linked.text_for_llm
        );
        assert_eq!(w.hosts_of(kind, record).await?, expected, "{kind:?}");

        let again = run(&on_page, &tool, args).await??;
        assert_eq!(left(&again)[2], "Already linked to host \"pay01\"");
        assert_eq!(w.hosts_of(kind, record).await?, expected, "{kind:?}");

        // Who may read it but not change it links nothing.
        let reader = SetupActionContext {
            page: on_page.page.clone(),
            ..w.of(vec![UserPermission::allow("Viewer")])
        };
        let other = w.host(&format!("web-{}", kind.noun)).await?;
        let refused = run(
            &reader,
            &tool,
            json!({ "affectedResources": hosts(&[other]) }),
        )
        .await?;
        assert!(refused.is_err(), "{refused:?}");
        assert_eq!(w.hosts_of(kind, record).await?, expected, "{kind:?}");
    }
    Ok(())
}

/// The fixes of a record that OneUptime AI found linked to nothing are decided again once it is
/// linked to something a fix acts on: by Ask AI, by a person on its page, or through the API. Any
/// other change, and a record that was linked to something, wait for nothing.
#[tokio::test]
async fn a_link_has_the_fixes_of_a_record_linked_to_nothing_decided_again() -> TestResult {
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    let host = w.host("web01").await?;
    let cluster = w
        .write(
            "KubernetesCluster",
            json!({ "name": "production", "clusterIdentifier": "production" }),
        )
        .await?;
    let service = w.write("Service", json!({ "name": "checkout" })).await?;
    let monitor: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           SELECT 1, "projectId", 'Shop', 'shop', 'Website', "_id" FROM "MonitorStatus"
            WHERE "projectId" = $1 AND "isOperationalState" LIMIT 1 RETURNING "_id""#,
    )
    .bind(w.project)
    .fetch_one(&w.pool)
    .await?;
    let nothing = ["ClusterNoneLinked", "ResourceNoneLinked"];
    let one = |id: Uuid| json!([{ "_id": id.to_string() }]);
    for kind in KINDS {
        let args = json!({ "title": "Card payments fail", "affectedResources": [] });
        let record = w.declare(&w.ctx, kind, args).await?.id;
        let watched = match kind.noun {
            "incident" => json!({ "monitors": one(monitor) }),
            _ => json!({ "monitorId": monitor.to_string() }),
        };
        let table = find_table(kind.table).ok_or("no such table")?;
        for (newest, change, is_decided) in [
            (nothing, json!({ "kubernetesClusters": one(cluster) }), true),
            (nothing, watched, true),
            (nothing, json!({ "services": one(service) }), false),
            (nothing, json!({ "title": "Cards fail" }), false),
            (
                ["ClusterFixesOff", "ResourceNoneLinked"],
                json!({ "hosts": one(host) }),
                false,
            ),
        ] {
            w.decides(kind, record, newest).await?;
            let changed = w
                .ctx
                .service
                .update_one_by_id(table, record, object(change.clone()), None, &w.ctx.props)
                .await?;
            assert_eq!(changed, 1);
            let expected: Vec<Uuid> = is_decided.then_some(record).into_iter().collect();
            assert_eq!(w.decided_again(kind).await?, expected, "{change}");
        }

        w.decides(kind, record, nothing).await?;
        let tool = format!("add_{}_affected_resources", kind.noun);
        let other = w.host(&format!("web-{}", kind.noun)).await?;
        let on_page = w.on_page(kind.table, None, record);
        let named = json!([{ "resourceType": "Host", "resourceId": other.to_string() }]);
        run(&on_page, &tool, json!({ "affectedResources": named })).await??;
        assert_eq!(w.decided_again(kind).await?, [record], "{kind:?}");
    }
    Ok(())
}

/// A change of Data Security's goes to the buttons of the server the conversation is on, which
/// name the issue on the card and change it once it is allowed.
#[tokio::test]
async fn an_issue_of_data_security_is_changed_from_a_conversation() -> TestResult {
    const TOOL: &str = "change_data_security_issue";
    let Some(w) = World::new().await? else {
        return Ok(());
    };
    // The buttons are handed in when the server mounts what it serves.
    let server = composition(&w.services, &[("ENABLED_FEATURES", "base-api")]).await?;
    let _routes = server.mount().await?;
    let (store, issue) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
           VALUES ($1, 1, $2, 'invoices', 'cloud:invoices', 'AWS S3 Bucket')"#,
    )
    .bind(store)
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                  "issueKey", "checkId", "title", "status", "severity", "riskScore")
           VALUES ($1, 1, $2, $3, 'issue:invoices', 'public-access', 'Anyone can read it',
                  'Open', 'High', 70)"#,
    )
    .bind(issue)
    .bind(w.project)
    .bind(store)
    .execute(&w.pool)
    .await?;

    let change = json!({
        "dataSecurityIssueId": issue,
        "change": "not-an-issue",
        "reason": "The bucket serves our website"
    });
    let asked = card(&w.ctx, TOOL, change).await?;
    assert_eq!(
        asked.words.title.as_ref().map(|title| title.english()),
        Some("Mark \"Anyone can read it\" on \"invoices\" as not an issue".to_string())
    );
    let done = run(&w.ctx, TOOL, Value::Object(asked.arguments)).await??;
    assert_eq!(left(&done)[0], "Issue changed");
    let status = r#"SELECT "status" FROM "DataSecurityIssue" WHERE "_id" = $1"#;
    assert_eq!(
        w.text(status, issue).await?.as_deref(),
        Some("Not an issue")
    );
    Ok(())
}
