//! What the tools of a run of OneUptime's own answer when others read what it writes (#17974):
//! what every one of them may read, and nothing that an owner or a label keeps from one.

use super::*;
use crate::shared_tool_reads::{install_shared_tool_reader, SharedRead, SharedToolReader};
use ou_db_pg::{PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission};
use std::sync::Mutex;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "7a120000-0000-4000-8000-000000000001";
const LABEL: &str = "7a120000-0000-4000-8000-0000000000c1";
const OPEN_SERVICE: &str = "7a120000-0000-4000-8000-0000000000d1";
const SET_APART_SERVICE: &str = "7a120000-0000-4000-8000-0000000000d2";
const OPEN_INCIDENT: &str = "7a120000-0000-4000-8000-0000000000e1";
const INVESTIGATED_INCIDENT: &str = "7a120000-0000-4000-8000-0000000000e2";
const PRIVATE_INCIDENT: &str = "7a120000-0000-4000-8000-0000000000e3";

/// The telemetry's store: it keeps what it is asked, and answers one log line.
#[derive(Debug, Default)]
struct Telemetry {
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl ClickHouseQueryClient for Telemetry {
    async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String> {
        self.asked
            .lock()
            .map_err(|_| "poisoned".to_string())?
            .push(sql.to_string());
        Ok(vec![
            json!({ "time": "2026-12-18 10:00:00", "body": "pool exhausted" }),
        ])
    }
}

/// Answers a shared read of incidents with those that whoever it is asked as may read, and one of
/// logs with the services they are left out of. The server's own reader is `ou-mcp`'s, which
/// tests what it answers.
#[derive(Debug)]
struct Incidents;

#[async_trait]
impl SharedToolReader for Incidents {
    async fn read(&self, read: SharedRead<'_>) -> Result<ToolExecutionOutcome, String> {
        if read.tool_name == "search_logs" {
            let left_out = read
                .props
                .audience()
                .map(|audience| &audience.telemetry_blocked_ids);
            return Ok(ToolExecutionOutcome {
                success: true,
                text: json!({ "leftOut": left_out }).to_string(),
                row_count: Some(0),
                error_message: None,
                details: None,
            });
        }
        let query = Map::from_iter([("projectId".to_string(), json!(read.project_id))]);
        let select = Map::from_iter([("title".to_string(), json!(true))]);
        let found = read
            .service
            .find_by(
                find_table("Incident").ok_or("no incidents")?,
                query,
                Some(&select),
                None,
                0,
                10,
                read.props,
                false,
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(ToolExecutionOutcome {
            success: true,
            text: json!(found.rows).to_string(),
            row_count: Some(found.rows.len()),
            error_message: None,
            details: None,
        })
    }
}

/// The readers of the investigation of `INVESTIGATED_INCIDENT`, which is private: a role of the
/// project reads services only without the label that `SET_APART_SERVICE` carries.
fn readers() -> Result<ReadAudience, uuid::Error> {
    Ok(ReadAudience {
        labelled_permissions: vec!["ReadService".to_string()],
        named: BTreeMap::from([(
            "Incident".to_string(),
            vec![INVESTIGATED_INCIDENT.to_string()],
        )]),
        telemetry_blocked_ids: vec![SET_APART_SERVICE.to_string()],
        ..ReadAudience::of_project(Uuid::parse_str(PROJECT)?)
    })
}

/// Two services, one of them set apart by a label, and three incidents, two of them private.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ('{PROJECT}', 'Shop', 'shop-readers', 1);
           INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
           VALUES ('{LABEL}', '{PROJECT}', 'payroll', 'payroll-readers', '#0000ff', 1);
           INSERT INTO "Service" ("_id", "projectId", "name", "slug", "version")
           VALUES ('{OPEN_SERVICE}', '{PROJECT}', 'checkout', 'checkout-readers', 1),
                  ('{SET_APART_SERVICE}', '{PROJECT}', 'salaries', 'salaries-readers', 1);
           INSERT INTO "ServiceLabel" ("serviceId", "labelId")
           VALUES ('{SET_APART_SERVICE}', '{LABEL}');
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ('7a120000-0000-4000-8000-0000000000ab', 1, '{PROJECT}', 'Open', 'open-readers', '#dc2626', 1, true, false);
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('7a120000-0000-4000-8000-0000000000ac', 1, '{PROJECT}', 'Sev1', 'sev1-readers', '#ef4444', 1);
           INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "isPrivate")
           VALUES ('{OPEN_INCIDENT}', 1, '{PROJECT}', 'Checkout is slow', 'open-incident', '7a120000-0000-4000-8000-0000000000ab', '7a120000-0000-4000-8000-0000000000ac', false),
                  ('{INVESTIGATED_INCIDENT}', 1, '{PROJECT}', 'Login fails', 'investigated-incident', '7a120000-0000-4000-8000-0000000000ab', '7a120000-0000-4000-8000-0000000000ac', true),
                  ('{PRIVATE_INCIDENT}', 1, '{PROJECT}', 'A laptop is lost', 'private-incident', '7a120000-0000-4000-8000-0000000000ab', '7a120000-0000-4000-8000-0000000000ac', true);"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// One that did not would be refused to every run that reads for others.
#[test]
fn every_tool_a_run_is_offered_is_held_to_what_its_readers_may_read() {
    let of_an_investigation = crate::investigation_engine::offered_tools(true);
    let of_a_runbooks_step = crate::agentic::AGENTIC_OBSERVABILITY_TOOL_NAMES
        .iter()
        .map(|tool| (*tool).to_string());
    let not_held: Vec<String> = of_an_investigation
        .into_iter()
        .chain(of_a_runbooks_step)
        .filter(|tool| holding(tool).is_none() && tool != "get_ai_investigation")
        .collect();
    assert_eq!(not_held, [""; 0]);
}

#[test]
fn only_oneuptime_itself_and_a_server_admin_see_everything() -> TestResult {
    let person = || {
        let mut props = InteractionProps::for_user("user", Some(PROJECT.to_owned()));
        props.user_tenant_access_permission.insert(
            PROJECT.to_owned(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    };
    assert!(sees_everything(&InteractionProps::root()));
    assert!(sees_everything(&InteractionProps {
        is_master_admin: true,
        ..person()
    }));
    assert!(!sees_everything(&person()));
    // OneUptime itself again, for a report that others read.
    let reads_for_others = readers()?.read_props();
    assert!(reads_for_others.is_root);
    assert!(!sees_everything(&reads_for_others));
    // Neither does it when it is handed on with a server admin's sight.
    assert!(!sees_everything(&InteractionProps {
        is_master_admin: true,
        ..reads_for_others
    }));
    // The record that is told though it is private: what the run is about, or none.
    assert_eq!(
        record_named_by(&readers()?),
        Uuid::parse_str(INVESTIGATED_INCIDENT)?
    );
    assert_eq!(
        record_named_by(&ReadAudience::of_project(Uuid::parse_str(PROJECT)?)),
        Uuid::nil()
    );
    Ok(())
}

#[tokio::test]
async fn the_tools_of_a_run_tell_only_what_every_reader_of_its_report_may_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let telemetry = Arc::new(Telemetry::default());
    let project = Uuid::parse_str(PROJECT)?;
    let answer = |props: InteractionProps, tool: &'static str, args: Value| {
        let tools = ViewerScopedToolExecutor::new(
            pool.clone(),
            Arc::clone(&service),
            Some(Arc::clone(&telemetry) as Arc<dyn ClickHouseQueryClient>),
            None,
            props,
            project,
        );
        let args = args.as_object().cloned().unwrap_or_default();
        async move {
            let outcome = tools
                .execute_observability_tool(PROJECT, tool, &args)
                .await?;
            assert!(outcome.success, "{tool}: {:?}", outcome.error_message);
            Ok::<String, String>(outcome.text)
        }
    };
    let others = readers()?.read_props();

    let services = json!({ "type": "services" });
    let told = answer(others.clone(), "lookup_context", services.clone()).await?;
    assert!(told.contains("checkout"), "{told}");
    assert!(!told.contains("salaries"), "{told}");
    assert!(!told.contains(SET_APART_SERVICE), "{told}");
    let told = answer(InteractionProps::root(), "lookup_context", services).await?;
    assert!(told.contains("salaries"), "{told}");

    // The private incident it investigates, whose readers they are, and no other private one.
    install_shared_tool_reader(Arc::new(Incidents));
    let told = answer(others.clone(), "query_incidents", json!({})).await?;
    assert!(told.contains("Checkout is slow"), "{told}");
    assert!(told.contains("Login fails"), "{told}");
    assert!(!told.contains("A laptop is lost"), "{told}");

    // The logs of a service set apart are left out for them, and for nobody else.
    let told = answer(others.clone(), "search_logs", json!({})).await?;
    assert_eq!(told, json!({ "leftOut": [SET_APART_SERVICE] }).to_string());
    let told = answer(InteractionProps::root(), "search_logs", json!({})).await?;
    assert_eq!(told, json!({ "leftOut": null }).to_string());

    // Its security events are left out in the question the store is asked.
    let alice = json!({ "values": ["alice"] });
    answer(others, "security_entity_activity", alice.clone()).await?;
    answer(InteractionProps::root(), "security_entity_activity", alice).await?;
    let asked = telemetry
        .asked
        .lock()
        .map_err(|_| "poisoned".to_string())?
        .clone();
    let left_out = format!("primaryEntityId NOT IN ('{SET_APART_SERVICE}')");
    let (for_others, for_itself) = asked.split_at(asked.len() / 2);
    assert!(!for_others.is_empty());
    for question in for_others {
        assert!(question.contains(&left_out), "{question}");
    }
    for question in for_itself {
        assert!(!question.contains(SET_APART_SERVICE), "{question}");
    }
    Ok(())
}
