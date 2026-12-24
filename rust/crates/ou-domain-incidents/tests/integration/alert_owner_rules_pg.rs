//! An alert's on-call rule with an "Alert Owner" condition pages for who owns the alert (#17448):
//! whoever its create names, its owner rules add or created it, and somebody who becomes its owner
//! later. Alerts and owners are created here through the service every write runs through.

use crate::grouping_rule_episodes_pg::{create, execute, on_a_deep_stack, seed, service};
use crate::rule_patterns_pg::{a_project, row};
use crate::who_is_told_pg::{monitor_steps, object_id, state_of};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DeleteBy, InteractionProps, PgService, PlanType, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::escalation::TriggeredRecordKind;
use ou_domain_incidents::record_on_call::schedule_on_call_policies_for_record;
use ou_domain_incidents::state::ManualClock;
use ou_domain_incidents::who_is_told::context::ServerSettings;
use ou_domain_incidents::who_is_told::resolve::{read_chain_monitors, resolve_project};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// A project with the team Platform, and Jane in it.
struct World {
    pool: PgPool,
    service: PgService,
    rows: HashMap<&'static str, Uuid>,
    acknowledged: Uuid,
    resolved: Uuid,
    platform: Uuid,
    jane: Uuid,
}

impl World {
    async fn new(pool: &PgPool) -> TestResult<Self> {
        seed(pool).await?;
        let rows = a_project(pool).await?;
        let project = rows.get("Project");
        let state = |name: &str, order: i32, is: &str| json!({ "name": name, "color": "#ff0000", "order": order, is: true });
        let acknowledged = state("Acknowledged", 2, "isAcknowledgedState");
        let resolved = state("Resolved", 3, "isResolvedState");
        let jane = json!({ "name": "Jane", "email": "jane@example.com" });
        let jane = row(pool, "User", None, jane).await?;
        execute(
            pool,
            &format!(
                r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES (1, '{}', '{}', '{jane}', TRUE)"#,
                rows["Project"], rows["Team"]
            ),
        )
        .await?;
        Ok(Self {
            pool: pool.clone(),
            service: service(pool, &Arc::default(), &Arc::default())?,
            acknowledged: row(pool, "AlertState", project, acknowledged).await?,
            resolved: row(pool, "AlertState", project, resolved).await?,
            platform: rows["Team"],
            jane,
            rows,
        })
    }

    fn project(&self) -> Uuid {
        self.rows["Project"]
    }

    /// An on-call rule, and the policy of its name that it pages.
    async fn rule(&self, name: &str, criteria: Value, more: Value) -> TestResult {
        let project = self.rows.get("Project");
        let policy = row(
            &self.pool,
            "OnCallDutyPolicy",
            project,
            json!({ "name": name }),
        )
        .await?;
        let mut rule = json!({ "projectId": self.project(), "name": name, "isEnabled": true,
            "onCallDutyPolicies": [policy], "criteria": criteria });
        for (column, value) in object(more) {
            rule[column] = value;
        }
        create(&self.service, "AlertOnCallRule", rule).await?;
        Ok(())
    }

    /// A rule for the alerts whose owners meet `operator` with `owners`.
    async fn owner_rule(&self, name: &str, operator: &str, owners: &[Uuid]) -> TestResult {
        self.rule(name, owned(operator, owners), json!({})).await
    }

    async fn alert_by(
        &self,
        props: InteractionProps,
        more: Value,
        beside: Value,
    ) -> TestResult<String> {
        let mut alert = json!({ "projectId": self.project(), "title": "Disk is full",
            "alertSeverityId": self.rows["AlertSeverity"] });
        for (column, value) in object(more) {
            alert[column] = value;
        }
        let mut create_by = CreateBy::new(object(alert), props);
        create_by.misc_data_props = object(beside);
        let table = find_table("Alert").ok_or("no table")?;
        let created = self.service.create_with(table, create_by).await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(id.ok_or("no id")?.to_string())
    }

    /// An alert of a monitor's whose criteria names nobody.
    async fn alert(&self) -> TestResult<String> {
        self.alert_by(InteractionProps::root(), json!({}), json!({}))
            .await
    }

    /// An alert whose create names Platform its owner, as the criteria of a monitor may.
    async fn alert_of_platform(&self, more: Value) -> TestResult<String> {
        let owners = json!({ "ownerTeams": [self.platform] });
        self.alert_by(InteractionProps::root(), more, owners).await
    }

    fn as_jane(&self) -> InteractionProps {
        let project = self.project().to_string();
        let mut props = InteractionProps::for_user(self.jane.to_string(), Some(project.clone()));
        props.current_plan = Some(PlanType::Enterprise);
        let access = UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        };
        props.user_tenant_access_permission.insert(project, access);
        props
    }

    async fn add_jane(&self, alert: &str) -> TestResult<String> {
        let owner = json!({ "projectId": self.project(), "alertId": alert, "userId": self.jane });
        create(&self.service, "AlertOwnerUser", owner).await
    }

    async fn add_platform(&self, alert: &str) -> TestResult<String> {
        let owner =
            json!({ "projectId": self.project(), "alertId": alert, "teamId": self.platform });
        create(&self.service, "AlertOwnerTeam", owner).await
    }

    async fn move_to(&self, alert: &str, state: Uuid) -> TestResult {
        let moved = json!({ "projectId": self.project(), "alertId": alert, "alertStateId": state });
        create(&self.service, "AlertStateTimeline", moved).await?;
        Ok(())
    }

    /// The policies that ran for an alert: how often each, whether as observers, and what each
    /// waits for.
    async fn paged(&self, alert: &str) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT policy."name"
                      || CASE WHEN COALESCE(run."isObserverPage", FALSE) THEN ', as observers' ELSE '' END
                      || CASE WHEN run."status" = 'Scheduled' THEN '' ELSE ', ' || run."status" END
                      || COALESCE(', ' || run."aiHoldOutcome", '')
               FROM "OnCallDutyPolicyExecutionLog" run
               JOIN "OnCallDutyPolicy" policy ON policy."_id" = run."onCallDutyPolicyId"
               WHERE run."triggeredByAlertId" = $1::uuid
               ORDER BY 1"#,
        )
        .bind(alert)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The policies on an alert.
    async fn attached(&self, alert: &str) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT policy."name" FROM "AlertOnCallDutyPolicy" attached
               JOIN "OnCallDutyPolicy" policy ON policy."_id" = attached."onCallDutyPolicyId"
               WHERE attached."alertId" = $1::uuid ORDER BY 1"#,
        )
        .bind(alert)
        .fetch_all(&self.pool)
        .await?)
    }

    /// What the alert's feed says its on-call rules did as its owners changed.
    async fn told(&self, alert: &str) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "AlertFeed"
               WHERE "alertId" = $1::uuid AND "alertFeedEventType" = 'OnCallRuleExecuted'
                 AND "feedInfoInMarkdown" LIKE '%: its owners changed.%'
               ORDER BY "createdAt""#,
        )
        .bind(alert)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// The condition that an alert's owners meet `operator` with `owners`.
fn owned(operator: &str, owners: &[Uuid]) -> Value {
    json!({ "schemaVersion": 1, "filterCondition": "All",
        "filters": [{ "field": "alertOwners", "operator": operator, "value": owners }] })
}

const NOBODY: [String; 0] = [];

#[test]
fn whoever_owns_a_new_alert_decides_which_rules_page_pg() -> TestResult {
    on_a_deep_stack(whoever_owns_a_new_alert)
}

async fn whoever_owns_a_new_alert() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    let (platform, jane) = (world.platform, world.jane);
    let rules = [
        ("Platform's", "HasAnyOf", platform),
        ("Not Platform's", "HasNoneOf", platform),
        ("Jane's", "HasAnyOf", jane),
    ];
    for (name, operator, owner) in rules {
        world.owner_rule(name, operator, &[owner]).await?;
    }
    let rule = json!({ "projectId": world.project(), "name": "Databases", "isEnabled": true,
        "alertTitlePattern": "database", "ownerTeams": [platform] });
    create(&world.service, "AlertOwnerRule", rule).await?;

    let nobodys = world.alert().await?;
    // Jane is a member of Platform, which does not make her an owner of what it owns.
    let named = world.alert_of_platform(json!({})).await?;
    let root = InteractionProps::root();
    let database = json!({ "title": "The database is slow" });
    let ruled = world.alert_by(root, database, json!({})).await?;
    // Jane's own row is written once her alert has paged.
    let hers = world
        .alert_by(world.as_jane(), json!({}), json!({}))
        .await?;
    for (alert, paged) in [
        (&nobodys, &["Not Platform's"][..]),
        (&named, &["Platform's"]),
        (&ruled, &["Platform's"]),
        (&hers, &["Jane's", "Not Platform's"]),
    ] {
        assert_eq!(world.paged(alert).await?, paged);
        assert_eq!(world.attached(alert).await?, paged);
        // These are its owners from the start, not a change of them.
        assert_eq!(world.told(alert).await?, NOBODY);
    }
    let owns_it: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "AlertOwnerUser" WHERE "alertId" = $1::uuid AND "userId" = $2)"#,
    )
    .bind(&hers)
    .bind(jane)
    .fetch_one(&pool)
    .await?;
    assert!(owns_it);

    // An alert she declares as acknowledged already pages nobody.
    let acknowledged = json!({ "currentAlertStateId": world.acknowledged });
    let hers = world
        .alert_by(world.as_jane(), acknowledged, json!({}))
        .await?;
    assert_eq!(world.paged(&hers).await?, NOBODY);

    // The job that pages for an alert whose create did not, as one a form's answer opened.
    let from_a_form = json!({ "title": "Disk is full", "alertSeverityId": world.rows["AlertSeverity"],
        "currentAlertStateId": world.rows["AlertState"] });
    let from_a_form = row(&pool, "Alert", world.rows.get("Project"), from_a_form).await?;
    execute(
        &pool,
        &format!(
            r#"INSERT INTO "AlertOwnerTeam" ("version", "projectId", "alertId", "teamId")
               VALUES (1, '{}', '{from_a_form}', '{platform}')"#,
            world.project()
        ),
    )
    .await?;
    let kind = TriggeredRecordKind::Alert;
    schedule_on_call_policies_for_record(&pool, kind, world.project(), from_a_form).await?;
    assert_eq!(world.paged(&from_a_form.to_string()).await?, ["Platform's"]);
    Ok(())
}

#[test]
fn an_owner_who_comes_or_goes_has_the_rules_run_again_pg() -> TestResult {
    on_a_deep_stack(an_owner_who_comes_or_goes)
}

async fn an_owner_who_comes_or_goes() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    let (platform, jane) = (world.platform, world.jane);
    world.owner_rule("Jane's", "HasAnyOf", &[jane]).await?;
    world
        .owner_rule("Either's", "HasAnyOf", &[platform, jane])
        .await?;
    world
        .owner_rule("Not Platform's", "HasNoneOf", &[platform])
        .await?;
    let (alert, together) = (world.alert().await?, world.alert().await?);
    let platforms = world.alert_of_platform(json!({})).await?;
    let (acknowledged, resolved) = (world.alert().await?, world.alert().await?);
    world.move_to(&acknowledged, world.acknowledged).await?;
    world.move_to(&resolved, world.resolved).await?;
    assert_eq!(world.paged(&alert).await?, ["Not Platform's"]);
    assert_eq!(world.paged(&platforms).await?, ["Either's"]);
    // A rule that does not ask who owns an alert is not for one that was there before it.
    let any = json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [] });
    world.rule("Everybody's", any, json!({})).await?;

    world.add_jane(&alert).await?;
    let paged = ["Either's", "Jane's", "Not Platform's"];
    assert_eq!(world.paged(&alert).await?, paged);
    assert_eq!(world.attached(&alert).await?, paged);
    let told = "📞 **Alert On-Call Rules executed:** **Either's**, **Jane's**\n\n\
                The alert now matches them: its owners changed.\n\n\
                Attached the following on-call policies to the alert:\n- Either's\n- Jane's";
    assert_eq!(world.told(&alert).await?, [told]);
    // A second owner pages nobody twice.
    world.add_platform(&alert).await?;
    assert_eq!(world.paged(&alert).await?, paged);
    assert_eq!(world.told(&alert).await?, [told]);
    // Nor do two at the same moment.
    let (jane_added, platform_added) =
        tokio::join!(world.add_jane(&together), world.add_platform(&together));
    jane_added?;
    platform_added?;
    assert_eq!(world.paged(&together).await?, paged);

    // Platform leaves an alert.
    let query = object(json!({ "alertId": platforms }));
    let table = find_table("AlertOwnerTeam").ok_or("no table")?;
    let removal = DeleteBy::new(query, InteractionProps::root());
    world.service.delete_by(table, removal).await?;
    assert_eq!(
        world.paged(&platforms).await?,
        ["Either's", "Not Platform's"]
    );
    assert_eq!(
        world.told(&platforms).await?,
        ["📞 **Alert On-Call Rule executed:** **Not Platform's**\n\n\
          The alert now matches it: its owners changed.\n\n\
          Attached the following on-call policy to the alert:\n- Not Platform's"]
    );

    // Somebody still works on an acknowledged alert, and nobody on a resolved one.
    let before = world.paged(&resolved).await?;
    for alert in [&acknowledged, &resolved] {
        world.add_jane(alert).await?;
    }
    assert!(world
        .attached(&acknowledged)
        .await?
        .contains(&"Jane's".to_string()));
    assert_eq!(world.paged(&resolved).await?, before);
    assert_eq!(world.told(&resolved).await?, NOBODY);
    Ok(())
}

#[test]
fn a_rule_that_matches_later_pages_the_way_it_says_pg() -> TestResult {
    on_a_deep_stack(a_rule_that_matches_later)
}

async fn a_rule_that_matches_later() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    // OneUptime AI may respond first to the project's less severe alerts.
    execute(
        &pool,
        &format!(
            r#"UPDATE "Project" SET "enableAi" = TRUE, "enableAutomaticAlertInvestigation" = TRUE,
                   "enableAutomaticAlertRemediation" = TRUE WHERE "_id" = '{}'"#,
            world.project()
        ),
    )
    .await?;
    let project = world.rows.get("Project");
    let fixes = json!({ "triggerEntityType": "Alert", "isEnabled": true,
        "executionMode": "FullAuto" });
    row(&pool, "AutoRemediationRule", project, fixes).await?;
    let minor = json!({ "color": "#ff0000", "order": 2 });
    let minor = row(&pool, "AlertSeverity", project, minor).await?;
    let monitor = json!({ "monitorType": "Website",
        "currentMonitorStatusId": world.rows["MonitorStatus"] });
    let monitor = row(&pool, "Monitor", project, monitor).await?;
    let of_monitor = json!({ "monitorId": monitor, "alertSeverityId": minor });

    let begins = Utc::now() + Duration::hours(2);
    let hours = |at: DateTime<Utc>| json!({ "_type": "DateTime", "value": at });
    let hours = json!({ "_type": "RestrictionTimes", "value": {
        "restictionType": "Daily",
        "dayRestrictionTimes": {
            "startTime": hours(begins), "endTime": hours(begins + Duration::hours(1)) },
        "weeklyRestrictionTimes": [] } });
    for (name, more) in [
        ("Leads", json!({ "pageAs": "Observers" })),
        (
            "Office",
            json!({ "whenToPage": "Working Hours", "workingHours": hours,
                "workingHoursTimezone": "UTC" }),
        ),
        ("AI first", json!({ "whenToPage": "After OneUptime AI" })),
    ] {
        let criteria = owned("HasAnyOf", &[world.platform]);
        world.rule(name, criteria, more).await?;
    }

    // An alert that is Platform's from the start.
    let new = world.alert_of_platform(of_monitor.clone()).await?;
    let held = [
        "AI first, Waiting, Holding",
        "Leads, as observers",
        "Office, Waiting",
    ];
    assert_eq!(world.paged(&new).await?, held);
    // What else of it changes, its rules still match it: OneUptime AI keeps its hold.
    let label = object(json!({ "labels": [world.rows["Label"]] }));
    let table = find_table("Alert").ok_or("no table")?;
    let label = UpdateBy::by_id(Uuid::parse_str(&new)?, label, InteractionProps::root());
    world.service.update_by(table, label).await?;
    assert_eq!(world.paged(&new).await?, held);

    // One that becomes Platform's: OneUptime AI responds first to new alerts only.
    let root = InteractionProps::root();
    let later = world.alert_by(root, of_monitor, json!({})).await?;
    assert_eq!(world.paged(&later).await?, NOBODY);
    world.add_platform(&later).await?;
    assert_eq!(
        world.paged(&later).await?,
        ["AI first", "Leads, as observers", "Office, Waiting"]
    );
    assert_eq!(world.attached(&later).await?, ["AI first", "Office"]);
    let told = "📞 **Alert On-Call Rules executed:** **AI first**, **Office**, **Leads**\n\n\
                The alert now matches them: its owners changed.\n\n\
                Attached the following on-call policies to the alert:\n- AI first\n- Office\n\n\
                Paging the following on-call policy as observers - kept informed, while the \
                people responding stay on the alert:\n- Leads";
    assert_eq!(world.told(&later).await?, [told]);
    // Its observers know about it by now.
    world.add_jane(&later).await?;
    assert_eq!(world.told(&later).await?, [told]);
    let waits_until: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "pagingStartsAt" FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByAlertId" = $1::uuid AND "status" = 'Waiting'"#,
    )
    .bind(&later)
    .fetch_one(&pool)
    .await?;
    assert!((waits_until - begins).num_minutes().abs() < 2);
    Ok(())
}

#[test]
fn setup_health_names_the_policies_that_page_pg() -> TestResult {
    on_a_deep_stack(setup_health_names_the_policies)
}

async fn setup_health_names_the_policies() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    let (platform, jane) = (world.platform, world.jane);
    world
        .owner_rule("Platform's", "HasAnyOf", &[platform])
        .await?;
    world.owner_rule("Jane's", "HasAnyOf", &[jane]).await?;
    world.owner_rule("Not Jane's", "HasNoneOf", &[jane]).await?;
    let opens = json!({ "id": "alert", "title": "Disk is full", "description": "",
        "alertSeverityId": object_id(world.rows["AlertSeverity"]),
        "ownerTeamIds": [object_id(platform)] });
    let status = world.rows["MonitorStatus"];
    let monitor = json!({ "monitorType": "Website", "currentMonitorStatusId": status,
        "monitorSteps": monitor_steps(status, None, Some(opens)) });
    let monitor = row(&pool, "Monitor", world.rows.get("Project"), monitor).await?;
    let state = state_of(&pool, Arc::new(ManualClock::new(Utc::now())));
    let server = ServerSettings::default();
    for expected in [["Not Jane's", "Platform's"], ["Jane's", "Platform's"]] {
        let monitors = read_chain_monitors(&pool, world.project()).await?;
        let resolved =
            resolve_project(&pool, &state, &server, world.project(), &monitors, None).await?;
        let event = &resolved.chains[0].criteria[0].events[0];
        let mut said: Vec<&str> = event
            .policies
            .iter()
            .map(|policy| policy.name.as_str())
            .collect();
        said.sort_unstable();
        assert_eq!(said, expected);
        let alert = world
            .alert_of_platform(json!({ "monitorId": monitor }))
            .await?;
        assert_eq!(world.paged(&alert).await?, expected);

        // From here on an owner rule adds Jane.
        let rule = json!({ "projectId": world.project(), "name": "Disks", "isEnabled": true,
            "alertTitlePattern": "disk", "ownerUsers": [jane] });
        create(&world.service, "AlertOwnerRule", rule).await?;
    }
    Ok(())
}
