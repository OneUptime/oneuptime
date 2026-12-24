//! The reads of incidents and alerts as OneUptime AI makes them on the server itself
//! ([`SharedToolReads`]): for Ask AI as the person who asks, for an investigation as OneUptime,
//! and either way in one project, and no more than the readers of what it writes may open.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_ai::hooks::register_model_hooks;
use ou_ai::shared_tool_reads::{SharedRead, SharedToolReader, NOT_READ_HERE};
use ou_ai::{ToolExecutionOutcome, MAX_TOOL_RESULT_CHARS};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::server_products::{ServerProducts, ServerProductsSource};
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, ReadAudience, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_mcp::SharedToolReads;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::harness::{
    insert_row, iso, record, TestResult, BILLING, CHECKOUT, PAYMENTS, PROJECT_A, PROJECT_B,
    STOREFRONT_LABEL, USER,
};
use crate::responses::{id, open, seed_records, with};

pub(crate) type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;

/// A server that holds the records of two projects, and its reads of them.
pub(crate) struct Server {
    _database: TestPgDatabase,
    pub(crate) pool: PgPool,
    pub(crate) clickhouse: Option<ClickHouseClient>,
    pub(crate) service: Arc<PgService>,
    pub(crate) reads: SharedToolReads,
}

impl Server {
    /// None where the test has no PostgreSQL. It has no telemetry before it is given one.
    pub(crate) async fn new() -> AnyResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        seed_records(&pool).await?;
        // With the server's own rules of whose runs of OneUptime AI a person reads.
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &ServerProductsSource::default())?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        ));
        Ok(Some(Self {
            _database: database,
            pool,
            clickhouse: None,
            service,
            reads: SharedToolReads::default(),
        }))
    }

    /// What `tool` answers about project A.
    pub(crate) async fn answer(
        &self,
        props: &InteractionProps,
        tool: &str,
        arguments: Value,
    ) -> AnyResult<Result<ToolExecutionOutcome, String>> {
        let arguments: Map<String, Value> = arguments.as_object().cloned().unwrap_or_default();
        Ok(self
            .reads
            .read(SharedRead {
                service: &self.service,
                pool: &self.pool,
                clickhouse: self.clickhouse.as_ref(),
                project_id: Uuid::parse_str(PROJECT_A)?,
                props,
                reads_company_ai_chats: false,
                tool_name: tool,
                arguments: &arguments,
                code_commits: None,
            })
            .await)
    }

    /// What the model is told of it.
    pub(crate) async fn told(
        &self,
        props: &InteractionProps,
        tool: &str,
        arguments: Value,
    ) -> AnyResult<String> {
        let outcome = self.answer(props, tool, arguments).await??;
        assert!(outcome.success, "{outcome:?}");
        Ok(outcome.text)
    }

    async fn run(&self, sql: String) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

/// Someone who holds `permissions` in project A.
pub(crate) fn person(permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(USER, Some(PROJECT_A));
    props.user_tenant_access_permission.insert(
        PROJECT_A.to_owned(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

pub(crate) fn member() -> InteractionProps {
    person(vec![UserPermission::allow("ProjectMember")])
}

/// OneUptime in a run of its own about these records, which whoever may open them reads the
/// report of.
pub(crate) fn a_run_about(records: &[(&str, &str)]) -> Result<InteractionProps, uuid::Error> {
    let mut readers = ReadAudience::of_project(Uuid::parse_str(PROJECT_A)?);
    for (table, title) in records {
        let named = readers.named.entry((*table).to_owned()).or_default();
        named.push(id(title));
    }
    Ok(readers.read_props())
}

/// The reads of another domain, which keep who asked.
#[derive(Debug, Default)]
struct AnotherDomain {
    askers: Mutex<Vec<InteractionProps>>,
}

#[async_trait]
impl SharedToolReader for AnotherDomain {
    async fn read(&self, read: SharedRead<'_>) -> Result<ToolExecutionOutcome, String> {
        self.askers.lock().await.push(read.props.clone());
        Ok(ToolExecutionOutcome {
            success: true,
            text: format!("{} {}", read.tool_name, json!(read.arguments)),
            row_count: None,
            error_message: None,
            details: None,
        })
    }
}

#[tokio::test]
async fn what_another_domain_reads_is_asked_of_it_and_in_the_same_project() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let other = Arc::new(AnotherDomain::default());
    server.reads = SharedToolReads::default().with_reads_of(other.clone());
    let everywhere = InteractionProps {
        is_multi_tenant_request: true,
        ..InteractionProps::root()
    };
    for props in [&everywhere, &member()] {
        let told = server
            .told(props, "query_data_stores", json!({ "limit": 3 }))
            .await?;
        assert_eq!(told, r#"query_data_stores {"limit":3}"#);
        // What this crate reads is not asked of it.
        let active = json!({ "state": "active" });
        let own = server.told(props, "query_incidents", active).await?;
        assert!(own.starts_with("Active incidents"), "{own}");
    }
    let askers = other.askers.lock().await;
    assert_eq!(askers.len(), 2);
    for props in askers.iter() {
        assert_eq!(props.tenant_id.as_deref(), Some(PROJECT_A));
        assert!(!props.is_multi_tenant_request);
        assert!(props.is_read_only_credential);
    }
    Ok(())
}

/// The titles of the records an answer lists, in its order.
fn titles(told: &str) -> Vec<&str> {
    told.lines()
        .filter_map(|line| {
            line.split(" | ")
                .find_map(|field| field.strip_prefix("title="))
        })
        .collect()
}

#[tokio::test]
async fn whoever_asks_is_told_of_one_project_alone() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let their_incident = id("Another project's checkout is down");
    let their_alert = id("Another project's alert");
    // OneUptime itself and a server admin may read every project's records.
    for props in [
        InteractionProps::root(),
        InteractionProps {
            is_multi_tenant_request: true,
            ..InteractionProps::root()
        },
        InteractionProps::master_admin(Some(USER)),
        person(vec![UserPermission::allow("ProjectOwner")]),
    ] {
        let told = server
            .told(&props, "query_incidents", json!({ "state": "active" }))
            .await?;
        assert!(told.starts_with("Active incidents (3 total)\n"), "{told}");
        assert_eq!(
            titles(&told),
            [
                "Customer data was copied",
                "Search returns nothing",
                "Checkout is down"
            ],
            "{told}"
        );
        let told = server
            .told(&props, "query_alerts", json!({ "createdWithinHours": 720 }))
            .await?;
        assert_eq!(
            titles(&told),
            ["Queue is growing", "Disk is 90% full"],
            "{told}"
        );
        for (tool, key, theirs, wanted) in [
            (
                "query_incidents",
                "incidentId",
                &their_incident,
                format!("Incident {their_incident}\n(no rows found)"),
            ),
            (
                "get_incident_timeline",
                "incidentId",
                &their_incident,
                format!("Incident {their_incident} was not found in this project."),
            ),
            (
                "query_alerts",
                "alertId",
                &their_alert,
                format!("Alert {their_alert}\n(no rows found)"),
            ),
            (
                "get_alert_timeline",
                "alertId",
                &their_alert,
                format!("Alert {their_alert} was not found in this project."),
            ),
        ] {
            let told = server.told(&props, tool, json!({ key: theirs })).await?;
            assert_eq!(told, wanted, "{tool}");
        }
        let told = server
            .told(
                &props,
                "search_incidents",
                json!({ "searchText": "too many connections" }),
            )
            .await?;
        let mut found = titles(&told);
        found.sort_unstable();
        assert_eq!(
            found,
            ["Checkout is down", "Customer data was copied"],
            "{told}"
        );
        let told = server
            .told(
                &props,
                "search_alerts",
                json!({ "searchText": "another project's" }),
            )
            .await?;
        assert_eq!(titles(&told), Vec::<&str>::new(), "{told}");
    }
    Ok(())
}

#[tokio::test]
async fn a_run_is_told_of_no_private_record_but_the_one_it_is_about() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let private = json!({ "isPrivate": true, "rootCause": "The connection pool was exhausted" });
    for (table, title, number) in [
        ("Incident", "A laptop was lost", 45),
        ("Alert", "Payroll host is down", 9),
        ("Alert", "Payroll disk is full", 10),
    ] {
        open(
            &server.pool,
            table,
            PROJECT_A,
            title,
            number,
            "Identified",
            Duration::hours(3),
            private.clone(),
        )
        .await?;
    }
    let of_the_project = a_run_about(&[])?;
    let of_an_incident = a_run_about(&[("Incident", "Customer data was copied")])?;
    let of_an_alert = a_run_about(&[("Alert", "Payroll host is down")])?;
    for (props, private_incident, private_alert) in [
        (&of_the_project, None, None),
        (&of_an_incident, Some("Customer data was copied"), None),
        (&of_an_alert, None, Some("Payroll host is down")),
        (&member(), None, None),
    ] {
        let told = server
            .told(props, "query_incidents", json!({ "state": "active" }))
            .await?;
        let mut wanted: Vec<&str> = private_incident.into_iter().collect();
        wanted.extend(["Search returns nothing", "Checkout is down"]);
        assert_eq!(titles(&told), wanted, "{told}");
        let counted = format!("Active incidents ({} total)\n", wanted.len());
        assert!(told.starts_with(&counted), "{told}");

        let told = server
            .told(
                props,
                "search_incidents",
                json!({ "searchText": "too many connections" }),
            )
            .await?;
        let mut found = titles(&told);
        found.sort_unstable();
        let mut wanted = vec!["Checkout is down"];
        wanted.extend(private_incident);
        assert_eq!(found, wanted, "{told}");

        let told = server
            .told(props, "query_alerts", json!({ "state": "active" }))
            .await?;
        let mut wanted: Vec<&str> = private_alert.into_iter().collect();
        wanted.push("Disk is 90% full");
        assert_eq!(titles(&told), wanted, "{told}");

        // By its id, and what was done about it.
        for (list, timeline, key, noun, title, is_told) in [
            (
                "query_incidents",
                "get_incident_timeline",
                "incidentId",
                "Incident",
                "Customer data was copied",
                private_incident.is_some(),
            ),
            (
                "query_incidents",
                "get_incident_timeline",
                "incidentId",
                "Incident",
                "A laptop was lost",
                false,
            ),
            (
                "query_alerts",
                "get_alert_timeline",
                "alertId",
                "Alert",
                "Payroll host is down",
                private_alert.is_some(),
            ),
            (
                "query_alerts",
                "get_alert_timeline",
                "alertId",
                "Alert",
                "Payroll disk is full",
                false,
            ),
        ] {
            let asked = json!({ key: id(title) });
            let told = server.told(props, list, asked.clone()).await?;
            assert_eq!(titles(&told).contains(&title), is_told, "{told}");
            let told = server.told(props, timeline, asked).await?;
            let not_found = format!("{noun} {} was not found in this project.", id(title));
            assert_eq!(told != not_found, is_told, "{told}");
        }
    }
    Ok(())
}

/// What each reader is told of the other records of two projects: of each kind one that a label
/// sets apart, and one that everybody in the project reads.
#[tokio::test]
async fn a_list_names_what_whoever_reads_may_open_in_one_project() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let named = [
        (PROJECT_A, "checkout"),
        (PROJECT_A, "payments"),
        (PROJECT_B, "billing"),
    ];
    // The services stand there already, `checkout` with the label.
    let mut ids = HashMap::from([
        (("Service", "checkout"), CHECKOUT.to_owned()),
        (("Service", "payments"), PAYMENTS.to_owned()),
        (("Service", "billing"), BILLING.to_owned()),
    ]);
    for (table, key, identifier) in [
        ("RumApplication", "rumApplicationId", Some("appIdentifier")),
        ("Host", "hostId", Some("hostIdentifier")),
        ("OnCallDutyPolicy", "onCallDutyPolicyId", None),
        (
            "OnCallDutyPolicySchedule",
            "onCallDutyPolicyScheduleId",
            None,
        ),
        ("Runbook", "runbookId", None),
    ] {
        for (project, name) in named {
            let mut row = record(project, json!({ "name": name }));
            if let Some(identifier) = identifier {
                row[identifier] = json!(name);
            }
            let id = row["_id"].as_str().unwrap_or_default().to_owned();
            insert_row(&server.pool, table, row).await?;
            if name == "checkout" {
                server
                    .run(format!(
                        r#"INSERT INTO "{table}Label" ("{key}", "labelId") VALUES ('{id}', '{STOREFRONT_LABEL}')"#
                    ))
                    .await?;
            }
            ids.insert((table, name), id);
        }
    }
    for (project, name) in [(PROJECT_A, "cart.size"), (PROJECT_B, "invoices")] {
        let metric = record(project, json!({ "name": name }));
        insert_row(&server.pool, "MetricType", metric).await?;
    }

    // Some of the readers of what this run writes read only what carries a label.
    let for_all_readers = ReadAudience {
        labelled_permissions: vec!["ProjectMember".to_owned()],
        ..ReadAudience::of_project(Uuid::parse_str(PROJECT_A)?)
    };
    let everything = InteractionProps {
        is_multi_tenant_request: true,
        ..InteractionProps::root()
    };
    let labelled = UserPermission::allow("ProjectMember").with_labels([STOREFRONT_LABEL]);
    let both = &["checkout", "payments"][..];
    for (who, props, wanted) in [
        ("a member", member(), both),
        ("OneUptime", InteractionProps::root(), both),
        ("OneUptime, of every project", everything, both),
        (
            "a server admin",
            InteractionProps::master_admin(Some(USER)),
            both,
        ),
        ("a labelled member", person(vec![labelled]), &["checkout"]),
        (
            "a run for all readers",
            for_all_readers.read_props(),
            &["payments"],
        ),
    ] {
        for (tool, arguments) in [
            ("lookup_context", json!({ "type": "services" })),
            ("query_rum_applications", json!({})),
            (
                "query_telemetry_resources",
                json!({ "resourceType": "Host" }),
            ),
            ("query_on_call_policies", json!({})),
            ("get_on_call_status", json!({})),
            ("query_runbooks", json!({})),
        ] {
            let told = server.told(&props, tool, arguments).await?;
            for (_, name) in named {
                assert_eq!(told.contains(name), wanted.contains(&name), "{who}: {told}");
            }
        }
        // And one by its id, whoever's it is.
        for (tool, key, table) in [
            (
                "query_rum_applications",
                "rumApplicationId",
                "RumApplication",
            ),
            ("query_telemetry_resources", "resourceId", "Host"),
            (
                "query_on_call_policies",
                "onCallPolicyId",
                "OnCallDutyPolicy",
            ),
            ("get_on_call_status", "onCallPolicyId", "OnCallDutyPolicy"),
            (
                "get_on_call_status",
                "scheduleId",
                "OnCallDutyPolicySchedule",
            ),
            ("query_runbooks", "runbookId", "Runbook"),
        ] {
            for (_, name) in named {
                let mut arguments = json!({ key: ids[&(table, name)] });
                if table == "Host" {
                    arguments["resourceType"] = json!(table);
                }
                let told = server.told(&props, tool, arguments).await?;
                assert_eq!(told.contains(name), wanted.contains(&name), "{who}: {told}");
            }
        }
        let metrics = json!({ "type": "metricNames" });
        let told = server.told(&props, "lookup_context", metrics).await?;
        assert!(!told.contains("invoices"), "{who}: {told}");
        assert!(
            wanted.len() == 1 || told.contains("cart.size"),
            "{who}: {told}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_list_is_by_what_a_state_means_and_says_its_window_and_total() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    // The project has words of its own for its states, and one after the resolved one. An
    // incident has been open for three months.
    for table in ["Incident", "Alert"] {
        for (state, name) in [
            ("Identified", "Neu"),
            ("Acknowledged", "In Arbeit"),
            ("Resolved", "Erledigt"),
            ("Reviewed", "Nachbereitet"),
        ] {
            server
                .run(format!(
                    r#"UPDATE "{table}State" SET name = '{name}' WHERE "_id" = '{}'"#,
                    id(&format!("{PROJECT_A}-{table}-{state}"))
                ))
                .await?;
        }
    }
    open(
        &server.pool,
        "Incident",
        PROJECT_A,
        "Exports hang",
        12,
        "Acknowledged",
        Duration::days(95),
        json!({}),
    )
    .await?;
    for props in [member(), a_run_about(&[])?] {
        for (tool, arguments, label, wanted) in [
            (
                "query_incidents",
                json!({ "state": "active" }),
                "Active incidents (3 total)",
                &["Search returns nothing", "Checkout is down", "Exports hang"][..],
            ),
            (
                "query_incidents",
                json!({ "state": "active", "createdWithinHours": 24 }),
                "Active incidents, last 24h (1 total)",
                &["Search returns nothing"],
            ),
            (
                "query_incidents",
                json!({ "state": "Resolved" }),
                "Resolved incidents, last 168h (1 total)",
                &["Login is slow"],
            ),
            (
                "query_incidents",
                json!({ "state": "any" }),
                "Incidents, last 168h (2 total)",
                &["Search returns nothing", "Login is slow"],
            ),
            (
                "query_incidents",
                json!({}),
                "Incidents, last 168h (2 total)",
                &["Search returns nothing", "Login is slow"],
            ),
            (
                "query_alerts",
                json!({ "state": "active" }),
                "Active alerts (1 found)",
                &["Disk is 90% full"],
            ),
            (
                "query_alerts",
                json!({ "state": "resolved" }),
                "Resolved alerts, last 24h (1 found)",
                &["Queue is growing"],
            ),
        ] {
            let outcome = server.answer(&props, tool, arguments.clone()).await??;
            assert!(
                outcome.text.starts_with(&format!("{label}\n- id=")),
                "{arguments}: {}",
                outcome.text
            );
            assert_eq!(titles(&outcome.text), wanted, "{}", outcome.text);
            assert_eq!(outcome.row_count, Some(wanted.len()));
            let details = outcome.details.ok_or("an answer without its citation")?;
            assert_eq!(details.label, label);
        }
        // Another word would be answered with nothing, as though nothing were open.
        for (tool, word) in [
            ("query_incidents", "open"),
            ("query_incidents", "Neu"),
            ("query_alerts", "firing"),
        ] {
            let error = server
                .answer(&props, tool, json!({ "state": word }))
                .await?
                .err();
            assert_eq!(
                error,
                Some(format!(
                    "Invalid state: {word}. Use one of: active, resolved, any."
                ))
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_long_list_is_counted_whole_and_read_page_by_page() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    for number in 0..12 {
        open(
            &server.pool,
            "Incident",
            PROJECT_A,
            &format!("Timeout {number}"),
            100 + number,
            "Identified",
            Duration::hours(40 + i64::from(number)),
            json!({}),
        )
        .await?;
    }
    for props in [member(), a_run_about(&[])?] {
        let first = server.told(&props, "query_incidents", json!({})).await?;
        let label = "Incidents, last 168h (14 total)";
        assert!(
            first.starts_with(&format!(
                "{label}\nShowing rows 1\u{2013}10 of 14 total. Pass skip to page further.\n- id="
            )),
            "{first}"
        );
        let next = server
            .told(&props, "query_incidents", json!({ "skip": 10 }))
            .await?;
        assert!(
            next.starts_with(&format!(
                "{label}\nShowing rows 11\u{2013}14 of 14 total. Pass skip to page further.\n- id="
            )),
            "{next}"
        );
        let mut all = titles(&first);
        all.extend(titles(&next));
        let mut wanted = vec![
            "Search returns nothing".to_owned(),
            "Login is slow".to_owned(),
        ];
        wanted.extend((0..12).map(|number| format!("Timeout {number}")));
        assert_eq!(all, wanted);
        let past = server
            .told(&props, "query_incidents", json!({ "skip": 20 }))
            .await?;
        assert_eq!(
            past,
            format!("{label}\nNo rows at skip=20; there are 14 total. Lower skip to page back.\n(no rows found)")
        );
        let alerts = server
            .told(
                &props,
                "query_alerts",
                json!({ "createdWithinHours": 720, "limit": 1, "skip": 1 }),
            )
            .await?;
        assert!(
            alerts.starts_with(
                "Alerts, last 720h (1 of 2)\nShowing rows 2\u{2013}2 of 2 total. Pass skip to page further.\n"
            ),
            "{alerts}"
        );
        assert_eq!(titles(&alerts), ["Disk is 90% full"], "{alerts}");
    }
    Ok(())
}

/// Gives the incident and the alert an owner team, an owner, an SLO and a label, and the incident
/// a monitor.
async fn make_whole(server: &Server, incident: &str, alert: &str) -> TestResult {
    insert_row(
        &server.pool,
        "ServiceLevelObjective",
        with(
            PROJECT_A,
            "slo",
            json!({
                "name": "Checkout answers", "sliType": "Request Success", "targetPercentage": 99.9,
                "windowType": "Rolling", "windowDays": 30, "sloStatus": "At Risk",
            }),
        ),
    )
    .await?;
    for (table, key, record) in [
        ("Incident", "incidentId", incident),
        ("Alert", "alertId", alert),
    ] {
        for (owner, more) in [
            ("OwnerTeam", json!({ "teamId": id("payments team") })),
            ("OwnerUser", json!({ "userId": USER })),
        ] {
            let mut row = with(PROJECT_A, &format!("{table}{owner}"), more);
            row[key] = json!(record);
            insert_row(&server.pool, &format!("{table}{owner}"), row).await?;
        }
        server
            .run(format!(
                r#"INSERT INTO "{table}ServiceLevelObjective" ("{key}", "serviceLevelObjectiveId")
                   VALUES ('{record}', '{}');
                   INSERT INTO "{table}Label" ("{key}", "labelId")
                   VALUES ('{record}', '{STOREFRONT_LABEL}');"#,
                id("slo")
            ))
            .await?;
    }
    server
        .run(format!(
            r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
               VALUES ('{incident}', '{}');
               UPDATE "Incident" SET "postmortemNote" = 'Load test releases' WHERE "_id" = '{incident}';
               UPDATE "Alert" SET "rootCause" = 'The logs were not rotated', "remediationNotes" = 'Rotated them'
                WHERE "_id" = '{alert}';"#,
            id("checkout monitor")
        ))
        .await
}

#[tokio::test]
async fn one_record_comes_whole_as_far_as_its_reader_may_see_it() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let (incident, alert) = (id("Checkout is down"), id("Disk is 90% full"));
    make_whole(&server, &incident, &alert).await?;
    let of_the_incident = json!({ "incidentId": incident });
    let of_the_alert = json!({ "alertId": alert });

    // To whoever may read all of it: a member, one of them for what carries its label alone, and
    // a run.
    let labelled = person(vec![
        UserPermission::allow("ProjectMember").with_labels([STOREFRONT_LABEL])
    ]);
    for props in [member(), a_run_about(&[])?] {
        let told = server
            .told(&props, "query_incidents", of_the_incident.clone())
            .await?;
        for wanted in [
            "Incident #41\n- id=",
            "| title=Checkout is down | description=Customers such as [redacted-email] cannot pay | state=Acknowledged | severity=Critical |",
            "| ownerTeams=Payments | ownerUsers=Ana Silva | affectedMonitors=Checkout page | affectedSlos=Checkout answers | labels=storefront |",
            "| remediationNotes=Raised the pool size and rolled back | postmortemNote=Load test releases | telemetryWindowStart=",
        ] {
            assert!(told.contains(wanted), "{wanted}: {told}");
        }
        assert!(!told.contains("Left out"), "{told}");
        let told = server
            .told(&props, "query_alerts", of_the_alert.clone())
            .await?;
        for wanted in [
            "Alert #7\n- id=",
            "| description=No space left on db-1 | state=Identified | severity=Critical | monitor=Checkout page | slos=Checkout answers |",
            "| ownerTeams=Payments | ownerUsers=Ana Silva | labels=storefront | rootCause=The logs were not rotated | remediationNotes=Rotated them",
        ] {
            assert!(told.contains(wanted), "{wanted}: {told}");
        }
    }
    let told = server
        .told(&labelled, "query_incidents", json!({ "state": "active" }))
        .await?;
    assert!(told.starts_with("Active incidents (1 total)\n"), "{told}");
    assert_eq!(titles(&told), ["Checkout is down"], "{told}");

    // To one who may read the records and nothing of whose they are or what was done: what is
    // left out is named, so that nothing is taken for missing.
    for (permission, tool, timeline, asked, sources) in [
        (
            "ReadProjectIncident",
            "query_incidents",
            "get_incident_timeline",
            &of_the_incident,
            "state changes, internal notes, public notes, activity feed",
        ),
        (
            "ReadAlert",
            "query_alerts",
            "get_alert_timeline",
            &of_the_alert,
            "state changes, internal notes, activity feed",
        ),
    ] {
        let reader = person(vec![UserPermission::allow(permission)]);
        let told = server.told(&reader, tool, asked.clone()).await?;
        let left_out = "\nLeft out, because this reader has no permission to read them: ";
        assert!(
            told.contains(&format!("{left_out}owner teams, owner users.\n- id=")),
            "{told}"
        );
        assert!(told.contains("Checkout answers"), "{told}");
        assert!(!told.contains("Payments"), "{told}");
        assert!(!told.contains("Ana Silva"), "{told}");
        let told = server.told(&reader, timeline, asked.clone()).await?;
        assert!(
            told.ends_with(&format!("{left_out}{sources}.\n(no rows found)")),
            "{told}"
        );
    }
    Ok(())
}

/// The entries of a timeline, without their times.
fn entries(told: &str) -> Vec<&str> {
    told.lines()
        .filter(|line| line.starts_with("- at="))
        .filter_map(|line| line.split_once(" | ").map(|(_, entry)| entry))
        .collect()
}

#[tokio::test]
async fn a_long_timeline_is_told_from_its_end() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let incident = id("Checkout is down");
    let asked = json!({ "incidentId": incident });
    let label = |entries: &str| format!("Incident #41 timeline ({entries})\n");
    for props in [member(), a_run_about(&[])?] {
        let told = server
            .told(&props, "get_incident_timeline", asked.clone())
            .await?;
        assert_eq!(told, label("0 entries") + "(no rows found)");
    }

    // 200 entries, one a minute: a state change, an internal note, a public one and an activity
    // in turn, the last of them a minute ago.
    let state = id(&format!("{PROJECT_A}-Incident-Acknowledged"));
    let of_it = format!("1, '{PROJECT_A}'::uuid, '{incident}'::uuid");
    let at = "now() - (201 - n) * interval '1 minute'";
    server
        .run(format!(
            r#"INSERT INTO "IncidentStateTimeline" (version, "projectId", "incidentId", "incidentStateId", "rootCause", "startsAt", "createdAt")
               SELECT {of_it}, '{state}'::uuid, 'step ' || n, {at}, {at} FROM generate_series(1, 197, 4) n;
               INSERT INTO "IncidentInternalNote" (version, "projectId", "incidentId", note, "createdByUserId", "createdAt")
               SELECT {of_it}, 'step ' || n, '{USER}'::uuid, {at} FROM generate_series(2, 198, 4) n;
               INSERT INTO "IncidentPublicNote" (version, "projectId", "incidentId", note, "isPublished", "createdByUserId", "postedAt", "createdAt")
               SELECT {of_it}, 'step ' || n, TRUE, '{USER}'::uuid, {at}, {at} FROM generate_series(3, 199, 4) n;
               INSERT INTO "IncidentFeed" (version, "projectId", "incidentId", "feedInfoInMarkdown", "incidentFeedEventType", "displayColor", "userId", "postedAt", "createdAt")
               SELECT {of_it}, 'step ' || n, 'OnCallPolicy', '#000000', '{USER}'::uuid, {at}, {at} FROM generate_series(4, 200, 4) n;"#
        ))
        .await?;
    let wanted = |steps: std::ops::RangeInclusive<usize>| -> Vec<String> {
        steps
            .map(|step| match step % 4 {
                1 => format!("type=state-change | entry=State changed to Acknowledged. Root cause: step {step}"),
                2 => format!("type=internal-note | author=Ana Silva | entry=step {step}"),
                3 => format!("type=public-note | author=Ana Silva | entry=step {step}"),
                _ => format!("type=feed | author=Ana Silva | entry=step {step} | eventType=OnCallPolicy"),
            })
            .collect()
    };
    let left_out = |shown: usize| {
        format!("Showing the newest {shown} of 200 timeline entries, oldest first. The earlier ones are left out.\n")
    };
    for props in [member(), a_run_about(&[])?] {
        for (limit, shown) in [(None, 50), (Some(9_999), 50), (Some(3), 3), (Some(1), 1)] {
            let mut asked = asked.clone();
            if let Some(limit) = limit {
                asked["limit"] = json!(limit);
            }
            let outcome = server
                .answer(&props, "get_incident_timeline", asked)
                .await??;
            let counted = match shown {
                1 => "1 entry".to_owned(),
                _ => format!("{shown} entries"),
            };
            assert!(
                outcome
                    .text
                    .starts_with(&(label(&counted) + &left_out(shown) + "- at=")),
                "{}",
                outcome.text
            );
            assert_eq!(entries(&outcome.text), wanted(201 - shown..=200));
            assert_eq!(outcome.row_count, Some(shown));
        }
    }

    // Notes so long that the model is not shown 50 of them: the newest ones, whole.
    server
        .run(r#"UPDATE "IncidentInternalNote" SET note = note || repeat(' word', 780)"#.to_owned())
        .await?;
    let told = server
        .told(&member(), "get_incident_timeline", asked)
        .await?;
    let shown = entries(&told);
    assert!((30..50).contains(&shown.len()), "{}", shown.len());
    assert!(
        told.starts_with(&(label(&format!("{} entries", shown.len())) + &left_out(shown.len()))),
        "{told}"
    );
    assert!(told.encode_utf16().count() < MAX_TOOL_RESULT_CHARS);
    assert_eq!(
        shown.last().copied(),
        Some("type=feed | author=Ana Silva | entry=step 200 | eventType=OnCallPolicy")
    );
    assert!(!told.contains("[truncated]"), "{told}");
    Ok(())
}

#[tokio::test]
async fn an_alerts_timeline_is_told_the_same_way() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let alert = id("Disk is 90% full");
    let of_it = format!("1, '{PROJECT_A}'::uuid, '{alert}'::uuid");
    let state = id(&format!("{PROJECT_A}-Alert-Acknowledged"));
    server
        .run(format!(
            r#"INSERT INTO "AlertStateTimeline" (version, "projectId", "alertId", "alertStateId", "startsAt", "createdAt")
               VALUES ({of_it}, '{state}', now() - interval '3 minutes', now() - interval '3 minutes');
               INSERT INTO "AlertInternalNote" (version, "projectId", "alertId", note, "createdByUserId", "createdAt")
               SELECT {of_it}, 'note ' || n, '{USER}'::uuid, now() - interval '2 minutes' + n * interval '1 second' FROM generate_series(1, 60) n;
               INSERT INTO "AlertFeed" (version, "projectId", "alertId", "feedInfoInMarkdown", "alertFeedEventType", "displayColor", "createdAt")
               VALUES ({of_it}, 'Paged the storage team', 'OnCallPolicy', '#000000', now()),
                      ({of_it}, 'State changed', 'AlertStateChanged', '#000000', now());"#
        ))
        .await?;
    for props in [member(), a_run_about(&[])?] {
        let told = server
            .told(&props, "get_alert_timeline", json!({ "alertId": alert }))
            .await?;
        assert!(
            told.starts_with("Alert #7 timeline (50 entries)\nShowing the newest 50 of 62 timeline entries, oldest first. The earlier ones are left out.\n- at="),
            "{told}"
        );
        let shown = entries(&told);
        assert_eq!(
            shown.first().copied(),
            Some("type=internal-note | author=Ana Silva | entry=note 12")
        );
        assert_eq!(
            shown.last().copied(),
            Some("type=feed | entry=Paged the storage team | eventType=OnCallPolicy")
        );
    }
    let told = server
        .told(&member(), "get_alert_timeline", json!({}))
        .await?;
    assert_eq!(
        told,
        "Error: alertId is required. Pass the alert's ID (from query_alerts)."
    );
    Ok(())
}

/// The cases of Node's `Toolbox/SearchByMeaningTools.test.ts` and more.
#[tokio::test]
async fn a_search_finds_what_happened_wherever_it_is_written_the_closest_first() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let days = Duration::days;
    for (title, number, ago, more) in [
        (
            "Edge returns TLS errors",
            7,
            days(2),
            json!({ "rootCause": "The certificate expired on the load balancer." }),
        ),
        (
            "Orders fail at noon",
            8,
            days(20),
            json!({ "remediationNotes": "The connection pool was exhausted on the payments database: recycled it" }),
        ),
        (
            "Night export hangs",
            9,
            days(60),
            json!({ "postmortemNote": "Lesson: alert before the connection limit is reached" }),
        ),
        (
            "Reports time out",
            6,
            days(100),
            json!({ "rootCause": "The connection pool was exhausted" }),
        ),
    ] {
        open(
            &server.pool,
            "Incident",
            PROJECT_A,
            title,
            number,
            "Resolved",
            ago,
            more,
        )
        .await?;
    }
    for props in [member(), a_run_about(&[])?] {
        // Two of the four say it where only its people wrote it down. One is older than 90 days.
        let asked = json!({ "searchText": "too many connections" });
        let told = server
            .told(&props, "search_incidents", asked.clone())
            .await?;
        assert!(
            told.starts_with("Incident search \"too many connections\" (3 found)\n- id="),
            "{told}"
        );
        let mut found = titles(&told);
        found.sort_unstable();
        assert_eq!(
            found,
            [
                "Checkout is down",
                "Night export hangs",
                "Orders fail at noon"
            ],
            "{told}"
        );
        assert!(told.contains("| matchedOn="), "{told}");
        assert!(
            told.contains("| postmortemNote=Lesson: alert before the connection limit is reached"),
            "{told}"
        );
        let mut longer = asked.clone();
        longer["createdWithinHours"] = json!(8_760);
        let told = server.told(&props, "search_incidents", longer).await?;
        assert!(titles(&told).contains(&"Reports time out"), "{told}");

        // The closest first, each with how close it is.
        let asked = json!({ "searchText": "connection pool exhausted on the payments database" });
        let told = server
            .told(&props, "search_incidents", asked.clone())
            .await?;
        assert_eq!(
            titles(&told).first().copied(),
            Some("Orders fail at noon"),
            "{told}"
        );
        let similarities: Vec<f64> = told
            .lines()
            .filter_map(|line| {
                line.split(" | ")
                    .find_map(|field| field.strip_prefix("similarity="))
            })
            .filter_map(|similarity| similarity.parse().ok())
            .collect();
        assert!(similarities.len() > 1, "{told}");
        assert!(
            similarities.windows(2).all(|pair| pair[0] >= pair[1]),
            "{told}"
        );
        let mut one = asked;
        one["limit"] = json!(1);
        let told = server.told(&props, "search_incidents", one).await?;
        assert_eq!(titles(&told), ["Orders fail at noon"], "{told}");

        let told = server
            .told(
                &props,
                "search_incidents",
                json!({ "searchText": "kafka consumer rebalancing storm" }),
            )
            .await?;
        assert!(
            told.ends_with("\nNo past incident created in the last 2160 hours matches \"kafka consumer rebalancing storm\", by meaning or as typed. Try other words for what happened, or a longer createdWithinHours."),
            "{told}"
        );
        let told = server.told(&props, "search_incidents", json!({})).await?;
        assert_eq!(
            told,
            "Error: searchText is required. Provide the text to search past incidents for."
        );
        let told = server
            .told(
                &props,
                "search_alerts",
                json!({ "searchText": "disk full" }),
            )
            .await?;
        assert_eq!(titles(&told), ["Disk is 90% full"], "{told}");
        assert!(told.contains("| matchedOn=disk full"), "{told}");
        assert!(told.contains("| monitor=Checkout page |"), "{told}");
    }
    Ok(())
}

/// An investigation of the incident or alert `subject`, queued `minutes` ago.
async fn investigated(
    server: &Server,
    name: &str,
    subject: (&str, &str),
    status: &str,
    minutes: i64,
    more: Value,
) -> TestResult {
    let mut row = with(PROJECT_A, name, more);
    row["runType"] = json!("Investigation");
    row["status"] = json!(status);
    row[subject.0] = json!(subject.1);
    row["createdAt"] = json!(iso(Utc::now() - Duration::minutes(minutes)));
    insert_row(&server.pool, "AIRun", row).await
}

/// An investigation belongs to no person, and the server keeps the runs of others from everyone:
/// it is told to whoever may read the incident or the alert it is of.
#[tokio::test]
async fn an_investigation_is_told_whole_to_whoever_may_read_its_record() -> TestResult {
    const TOOL: &str = "get_ai_investigation";
    let server = ou_testkit::or_skip!(Server::new().await?);
    let incident = id("Checkout is down");
    let of_it = ("triggeredByIncidentId", incident.as_str());
    for (name, status, minutes, more) in [
        (
            "first",
            "Completed",
            600,
            json!({ "analysisTldr": "An early guess" }),
        ),
        ("second", "Stale", 500, json!({})),
        (
            "third",
            "Error",
            400,
            json!({ "errorMessage": "No LLM provider configured." }),
        ),
        ("fourth", "Cancelled", 300, json!({})),
        (
            "fifth",
            "Completed",
            200,
            json!({
                "analysisTldr": "The 14:02 release exhausted the pool",
                "codeFixRecommendation": "Recommended", "humanVerdict": "Confirmed",
            }),
        ),
        ("sixth", "Running", 10, json!({})),
    ] {
        investigated(&server, name, of_it, status, minutes, more).await?;
    }
    let steps: Vec<String> = (1..=300)
        .map(|step| format!("{step}. The pool lost a connection to a request that timed out."))
        .collect();
    let analysis = format!(
        "## AI \u{2014} Automated Root Cause Analysis\n{}\nThe release of 14:02 is the cause.",
        steps.join("\n")
    );
    insert_row(
        &server.pool,
        "IncidentFeed",
        with(
            PROJECT_A,
            "analysis",
            json!({
                "incidentId": incident, "aiRunId": id("fifth"), "feedInfoInMarkdown": analysis,
                "incidentFeedEventType": "RootCause", "displayColor": "#000000",
                "createdAt": iso(Utc::now() - Duration::minutes(190)),
            }),
        ),
    )
    .await?;
    server
        .run(format!(
            r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId")
               VALUES ('{incident}', '{STOREFRONT_LABEL}');"#
        ))
        .await?;

    let asked = json!({ "incidentId": incident });
    let labelled = || {
        person(vec![
            UserPermission::allow("ProjectMember").with_labels([STOREFRONT_LABEL])
        ])
    };
    for props in [
        member(),
        labelled(),
        InteractionProps::master_admin(Some(USER)),
        a_run_about(&[])?,
    ] {
        let told = server.told(&props, TOOL, asked.clone()).await?;
        assert!(
            told.starts_with(&format!(
                "AI investigation for Incident #41 (5 runs)\nThe latest investigation is still RUNNING \u{2014} its analysis has not been posted yet. Check again in a minute or two.\n\n- runId={} | status=Running |",
                id("sixth")
            )),
            "{told}"
        );
        let states: Vec<&str> = told
            .lines()
            .filter_map(|line| {
                line.split(" | ")
                    .find_map(|field| field.strip_prefix("status="))
            })
            .collect();
        assert_eq!(
            states,
            ["Running", "Completed", "Cancelled", "Error", "Stale"],
            "{told}"
        );
        for wanted in [
            "| analysisTldr=The 14:02 release exhausted the pool | codeFixRecommendation=Recommended | humanVerdict=Confirmed",
            "| errorMessage=No LLM provider configured.",
        ] {
            assert!(told.contains(wanted), "{wanted}: {told}");
        }
        assert!(
            told.ends_with(&format!(
                "\n\n--- Posted root cause analysis (run {}) ---\n{analysis}",
                id("fifth")
            )),
            "{told}"
        );
    }

    // Of a private incident, another project's, and one its label does not reach, nothing is
    // told but that it is not found; to one who may read no run of OneUptime AI, why.
    let private = id("Customer data was copied");
    let of_the_private = ("triggeredByIncidentId", private.as_str());
    investigated(
        &server,
        "secret",
        of_the_private,
        "Completed",
        5,
        json!({ "analysisTldr": "A stolen key" }),
    )
    .await?;
    for (props, title) in [
        (member(), "Customer data was copied"),
        (a_run_about(&[])?, "Customer data was copied"),
        (member(), "Another project's checkout is down"),
        (labelled(), "Search returns nothing"),
    ] {
        let outcome = server
            .answer(&props, TOOL, json!({ "incidentId": id(title) }))
            .await??;
        assert_eq!(
            outcome.text,
            "Error: incident not found (or you do not have access to it)."
        );
        assert_eq!(outcome.row_count, Some(0));
    }
    let told = server
        .told(
            &InteractionProps::master_admin(Some(USER)),
            TOOL,
            json!({ "incidentId": private }),
        )
        .await?;
    assert!(told.contains("| analysisTldr=A stolen key"), "{told}");
    let reads_incidents = person(vec![UserPermission::allow("ReadProjectIncident")]);
    let refused = server.answer(&reads_incidents, TOOL, asked).await??;
    assert_eq!(
        refused.error_message,
        Some(format!("Permission denied for tool: {TOOL}"))
    );

    // An alert that an AI rule makes wait, then one it investigated.
    let alert = id("Queue is growing");
    let asked = json!({ "alertId": alert });
    server
        .run(format!(
            r#"UPDATE "Alert" SET "aiInvestigationWaitUntil" = "createdAt" + interval '1 minute'
                WHERE "_id" = '{alert}'"#
        ))
        .await?;
    let told = server.told(&member(), TOOL, asked.clone()).await?;
    assert!(
        told.starts_with("AI investigation for Alert #8 (none found)\nNo AI investigation has started for Alert #8 yet: an AI rule makes OneUptime AI wait 1 minute after it was created, and investigate it at "),
        "{told}"
    );
    investigated(
        &server,
        "of the alert",
        ("triggeredByAlertId", alert.as_str()),
        "Queued",
        1,
        json!({}),
    )
    .await?;
    let told = server.told(&member(), TOOL, asked).await?;
    assert!(
        told.starts_with(
            "AI investigation for Alert #8 (1 run)\nThe latest investigation is still QUEUED"
        ),
        "{told}"
    );
    Ok(())
}

#[tokio::test]
async fn a_read_that_is_refused_says_so_to_the_model() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    // In the words of Node's toolbox, with the permission that is missing.
    let reads_alerts = person(vec![UserPermission::allow("ReadAlert")]);
    let refused = server
        .answer(&reads_alerts, "query_incidents", json!({}))
        .await??;
    assert!(!refused.success, "{refused:?}");
    assert_eq!(
        refused.error_message.as_deref(),
        Some("Permission denied for tool: query_incidents")
    );
    assert!(
        refused.text.starts_with("Error: the current user does not have permission to use query_incidents. Answer with the data you already have, and tell the user which permission is missing. It needs one of these permissions: "),
        "{}",
        refused.text
    );
    let blocked = person(vec![
        UserPermission::allow("ProjectMember"),
        UserPermission::block("ReadProjectIncident"),
    ]);
    let refused = server
        .answer(
            &blocked,
            "search_incidents",
            json!({ "searchText": "disk" }),
        )
        .await??;
    assert!(!refused.success, "{refused:?}");
    assert!(
        refused.text.contains("a team they belong to blocks"),
        "{}",
        refused.text
    );
    // The same people read what they may.
    let told = server
        .told(&reads_alerts, "query_alerts", json!({ "state": "active" }))
        .await?;
    assert_eq!(titles(&told), ["Disk is 90% full"], "{told}");

    // What this crate does not read is not answered as though it had.
    let other = server
        .answer(&member(), "get_setup_health_of_the_moon", json!({}))
        .await?;
    assert_eq!(other.err().as_deref(), Some(NOT_READ_HERE));

    // A product that is switched off is read for nobody, a run neither.
    server.reads = SharedToolReads::of(ServerProducts::new(
        Arc::clone(&server.service),
        "alerts",
        false,
    ));
    for props in [member(), a_run_about(&[])?] {
        let off = server
            .answer(&props, "query_incidents", json!({}))
            .await??;
        assert!(!off.success, "{off:?}");
        assert!(
            off.text
                .starts_with("Not done: Incidents is switched off on this server."),
            "{}",
            off.text
        );
        let told = server
            .told(&props, "query_alerts", json!({ "state": "active" }))
            .await?;
        assert_eq!(titles(&told), ["Disk is 90% full"], "{told}");
    }
    Ok(())
}

#[tokio::test]
async fn an_answer_names_its_page_and_what_it_hid() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let incident = id("Checkout is down");
    let details = |outcome: ToolExecutionOutcome| outcome.details.ok_or("no details");
    let one = details(
        server
            .answer(
                &member(),
                "query_incidents",
                json!({ "incidentId": incident }),
            )
            .await??,
    )?;
    assert_eq!(one.label, "Incident #41");
    assert_eq!(
        one.target,
        Some(json!({ "type": "IncidentView", "params": { "incidentId": incident } }))
    );
    // The address in its description.
    assert_eq!(one.redaction_count, 1);
    let list = details(
        server
            .answer(&member(), "query_alerts", json!({}))
            .await??,
    )?;
    assert_eq!(list.target, Some(json!({ "type": "Alerts" })));
    let missing = details(
        server
            .answer(&member(), "get_incident_timeline", json!({}))
            .await??,
    )?;
    assert_eq!(missing.label, "Incident timeline (no incident id)");
    assert_eq!(missing.target, None);
    Ok(())
}
