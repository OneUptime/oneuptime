//! What a caller sent is compared with the records they may read and with no others, over a real
//! PostgreSQL (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).
//!
//! A count says how many records of the caller's own match. But how long it takes grows with every
//! text it was compared with, so a filter compared with somebody else's records tells what is in
//! them. PostgreSQL evaluates the conditions of a statement in the order that it finds cheapest:
//! here every comparison of texts notes the one it was given, and is as cheap as can be.

use ou_db_pg::hooks::{DeleteBy, UpdateBy};
use ou_db_pg::testing::{any_record, store_record};
use ou_db_pg::{
    InteractionProps, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x71000000_0000_4000_8000_000000000001);
const SECOND: Uuid = Uuid::from_u128(0x71000000_0000_4000_8000_000000000002);
const ELSEWHERE: Uuid = Uuid::from_u128(0x71000000_0000_4000_8000_000000000003);
const CALLER: Uuid = Uuid::from_u128(0x72000000_0000_4000_8000_000000000001);
const SOMEBODY: Uuid = Uuid::from_u128(0x72000000_0000_4000_8000_000000000002);
const TEAM: Uuid = Uuid::from_u128(0x73000000_0000_4000_8000_000000000001);
const LABEL: Uuid = Uuid::from_u128(0x74000000_0000_4000_8000_000000000001);

/// The records of each kind, by the one text that all their columns hold, with their project and
/// whether the caller is kept from them there: by a switch on an incident, by the lack of a label
/// on a monitor.
const RECORDS: [(&str, Uuid, bool); 4] = [
    ("ours", PROJECT, false),
    ("kept", PROJECT, true),
    ("second", SECOND, false),
    ("theirs", ELSEWHERE, false),
];

/// PostgreSQL's comparisons of texts.
const COMPARISONS: [&str; 10] = ["~~*", "!~~*", "~~", "!~~", "=", "<>", "<", "<=", ">", ">="];

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// The ID of the record of every kind that holds `text`.
fn id_of(text: &str) -> Uuid {
    let place = RECORDS.iter().position(|(held, ..)| *held == text);
    Uuid::from_u128(0x75000000_0000_4000_8000_000000000000 + place.map_or(0, |at| at as u128 + 1))
}

/// Stores the incidents, a note and a monitor of each, and two people.
async fn seed(pool: &PgPool) -> TestResult {
    let mut records = vec![
        (
            "User",
            ELSEWHERE,
            json!({ "_id": CALLER, "name": "ours", "companyName": "ours" }),
        ),
        (
            "User",
            ELSEWHERE,
            json!({ "_id": SOMEBODY, "name": "theirs", "companyName": "theirs" }),
        ),
    ];
    let mut links = Vec::new();
    for (text, project, is_kept) in RECORDS {
        let id = id_of(text);
        records.push((
            "Incident",
            project,
            json!({
                "_id": id, "title": text, "description": text, "rootCause": text,
                "customFields": { "Region": text }, "isPrivate": is_kept,
            }),
        ));
        records.push((
            "IncidentInternalNote",
            project,
            json!({ "_id": id, "incidentId": id, "note": text }),
        ));
        records.push((
            "Monitor",
            project,
            json!({ "_id": id, "name": text, "description": text }),
        ));
        links.push((
            "IncidentMonitor",
            json!({ "incidentId": id, "monitorId": id }),
        ));
        if !is_kept {
            links.push(("MonitorLabel", json!({ "monitorId": id, "labelId": LABEL })));
        }
    }
    // A link that leads out of the project, as an earlier release could store one.
    links.push((
        "IncidentMonitor",
        json!({ "incidentId": id_of("ours"), "monitorId": id_of("theirs") }),
    ));
    for (kind, project, fields) in records {
        let mut record = any_record(table(kind)?, Uuid::new_v4(), project, |column| {
            !column.nullable
        });
        record.extend(row(fields));
        store_record(pool, kind, &record).await?;
    }
    for (kind, link) in links {
        store_record(pool, kind, &row(link)).await?;
    }
    Ok(())
}

/// One connection whose comparisons of texts are noted on it: what its search path finds before
/// PostgreSQL's own.
struct Noted {
    pool: PgPool,
    service: PgService,
}

impl Noted {
    async fn over(url: &str) -> TestResult<Self> {
        let options: PgConnectOptions = url.parse()?;
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.options([("search_path", "noted,pg_catalog,public")]))
            .await?;
        sqlx::raw_sql("CREATE SCHEMA noted").execute(&pool).await?;
        for (place, comparison) in COMPARISONS.into_iter().enumerate() {
            let statement = format!(
                "CREATE FUNCTION noted.compare_{place}(stored text, sent text) RETURNS boolean
                   LANGUAGE plpgsql STABLE STRICT COST 0.0001 AS $$
                 BEGIN
                   PERFORM set_config('noted.texts', concat(current_setting('noted.texts', true), stored, E'\\n'), false);
                   RETURN stored OPERATOR(pg_catalog.{comparison}) sent;
                 END $$;
                 CREATE OPERATOR noted.{comparison}
                   (LEFTARG = text, RIGHTARG = text, FUNCTION = noted.compare_{place})"
            );
            sqlx::raw_sql(sqlx::AssertSqlSafe(statement))
                .execute(&pool)
                .await?;
        }
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = PgService::new(executor, PgServiceConfig::default());
        Ok(Self { pool, service })
    }

    /// The texts compared since the last look, each once.
    async fn texts(&self) -> TestResult<BTreeSet<String>> {
        let noted: Option<String> =
            sqlx::query_scalar("SELECT current_setting('noted.texts', true)")
                .fetch_one(&self.pool)
                .await?;
        sqlx::query("SELECT set_config('noted.texts', '', false)")
            .execute(&self.pool)
            .await?;
        let noted = noted.unwrap_or_default();
        Ok(noted.lines().map(str::to_string).collect())
    }

    /// Lists, counts and groups what `filter` finds for `props`, and with `writes` changes and
    /// deletes it, and answers each request with the texts it compared.
    async fn compared(
        &self,
        kind: &str,
        filter: &Value,
        props: &InteractionProps,
        writes: bool,
    ) -> TestResult<Vec<(&'static str, BTreeSet<String>)>> {
        let (table, filter, service) = (table(kind)?, row(filter.clone()), &self.service);
        let select = row(json!({ "_id": true }));
        let mut compared = Vec::new();
        service
            .find_by(
                table,
                filter.clone(),
                Some(&select),
                None,
                0,
                10,
                props,
                false,
            )
            .await?;
        compared.push(("list", self.texts().await?));
        service
            .count_by(table, filter.clone(), None, props, false)
            .await?;
        compared.push(("count", self.texts().await?));
        if kind == "Incident" {
            let groups = ["currentIncidentStateId".to_string()];
            service
                .count_by_group(table, filter.clone(), &groups, props, false)
                .await?;
            compared.push(("groups", self.texts().await?));
        }
        if writes {
            let data = row(json!({ "rootCause": "ours" }));
            let change = UpdateBy::new(filter.clone(), data.clone(), props.clone());
            service.update_by(table, change).await?;
            compared.push(("change", self.texts().await?));
            service
                .update_one_by(table, filter.clone(), data, props)
                .await?;
            compared.push(("change of one", self.texts().await?));
            let delete = DeleteBy::new(filter, props.clone());
            service.delete_by(table, delete).await?;
            compared.push(("delete", self.texts().await?));
        }
        Ok(compared)
    }
}

/// The caller, who holds `permission` in each of `projects`.
fn member(projects: &[Uuid], permission: &UserPermission) -> InteractionProps {
    let only = projects.first().filter(|_| projects.len() == 1);
    let only = only.map(Uuid::to_string);
    let mut props = InteractionProps::for_user(CALLER.to_string(), only.as_deref());
    props.is_multi_tenant_request = only.is_none();
    props.current_plan = Some(PlanType::Enterprise);
    props.is_enterprise_edition = true;
    props.user_team_ids = vec![TEAM.to_string()];
    for project in projects {
        let access = UserTenantAccessPermission {
            permissions: vec![permission.clone()],
            is_sso_sign_in_awaited: false,
        };
        props
            .user_tenant_access_permission
            .insert(project.to_string(), access);
    }
    props
}

/// A filter that no record of the caller's answers, in each way to compare a text with what
/// `columns` of a kind hold.
fn filters(columns: [&str; 2]) -> Vec<Value> {
    let [first, second] = columns;
    let search = json!({ "_type": "Search", "value": "nowhere" });
    vec![
        json!({ second: search }),
        json!({ second: { "_type": "StartsWith", "value": "nowhere" } }),
        json!({ second: { "_type": "Wildcard", "value": ["no*where", "any*where"] } }),
        json!({ second: { "_type": "GreaterThan", "value": "zzz" } }),
        json!({ second: { "_type": "InBetween", "startValue": "za", "endValue": "zb" } }),
        json!({ second: { "_type": "NotEqual", "value": "ours" } }),
        json!({ second: "nowhere" }),
        json!({ first: search, second: search }),
        json!({ "anything": { "_type": "MultiSearch", "fields": columns, "value": "nowhere" } }),
        json!({ "filterGroups": {
            "_type": "FilterGroups",
            "match": "AnyOf",
            "groups": [{ first: search }, { second: "nowhere" }],
        } }),
    ]
}

/// What the type of a custom field's value is called, which its filter asks for too.
const TYPE_OF_A_VALUE: &str = "string";

/// Checks that each request compared texts, all of them of `reach`.
async fn compares_in_reach(
    noted: &Noted,
    kind: &str,
    filter: &Value,
    props: &InteractionProps,
    writes: bool,
    reach: &[&str],
) -> TestResult {
    for (request, texts) in noted.compared(kind, filter, props, writes).await? {
        let outside: Vec<&String> = texts
            .iter()
            .filter(|text| !reach.contains(&text.as_str()) && *text != TYPE_OF_A_VALUE)
            .collect();
        assert!(
            outside.is_empty(),
            "{request} of {kind} by {filter}: {outside:?}"
        );
        let was_compared = !texts.is_empty() || request == "change of one";
        assert!(
            was_compared,
            "{request} of {kind} by {filter} compared nothing"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_filter_is_compared_with_records_in_reach_alone() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let noted = Noted::over(db.url()).await?;
    let projects_member = UserPermission::allow("ProjectMember");
    let one = member(&[PROJECT], &projects_member);
    let both = member(&[PROJECT, SECOND], &projects_member);
    let root = InteractionProps::root();

    let mut of_incidents = filters(["title", "description"]);
    let search = json!({ "_type": "Search", "value": "nowhere" });
    of_incidents.push(json!({ "customFields": { "Region": search } }));
    of_incidents.push(json!({ "customFields": { "Region": "nowhere" } }));
    of_incidents.push(json!({ "monitors": { "description": search } }));
    for filter in &of_incidents {
        compares_in_reach(&noted, "Incident", filter, &one, true, &["ours"]).await?;
        compares_in_reach(
            &noted,
            "Incident",
            filter,
            &both,
            false,
            &["ours", "second"],
        )
        .await?;
        // OneUptime itself reads for one project, as for a public dashboard.
        let mut of_project = filter.clone();
        of_project["projectId"] = json!(PROJECT);
        compares_in_reach(
            &noted,
            "Incident",
            &of_project,
            &root,
            false,
            &["ours", "kept"],
        )
        .await?;
        // Naming a record of somebody else compares nothing with it.
        for text in ["theirs", "kept"] {
            let mut named = filter.clone();
            named["_id"] = json!(id_of(text));
            for (request, texts) in noted.compared("Incident", &named, &one, true).await? {
                assert!(texts.is_empty(), "{request} by {named}: {texts:?}");
            }
        }
    }

    // Nor is one found by what is asked of a record that it names, with nothing to compare.
    for asked in [
        json!({ "_id": { "_type": "NotNull" } }),
        json!({ "disableActiveMonitoring": true }),
    ] {
        let linked = row(json!({ "monitors": asked }));
        let incidents = table("Incident")?;
        for (props, found) in [(&one, 1), (&both, 2)] {
            let counted = noted
                .service
                .count_by(incidents, linked.clone(), None, props, false)
                .await?;
            assert_eq!(counted.count, found, "{linked:?}");
        }
    }

    // Through the incident of a note, and through one of its monitors, whose filter reads names.
    let mut of_notes: Vec<Value> = filters(["title", "description"])
        .into_iter()
        .filter(|filter| filter.get("anything").is_none() && filter.get("filterGroups").is_none())
        .map(|filter| json!({ "incident": filter }))
        .collect();
    of_notes.push(json!({ "note": search }));
    of_notes.push(json!({ "incident": { "monitors": { "description": search } } }));
    for filter in &of_notes {
        let notes = "IncidentInternalNote";
        compares_in_reach(&noted, notes, filter, &one, false, &["ours"]).await?;
    }

    // Somebody who reads only the monitors that carry a label.
    let labelled = UserPermission::allow("ReadProjectMonitor").with_labels([LABEL.to_string()]);
    let limited = member(&[PROJECT], &labelled);
    for filter in &filters(["description", "noProbeCanCheckReason"]) {
        if filter.get("description").is_some() {
            compares_in_reach(&noted, "Monitor", filter, &limited, false, &["ours"]).await?;
        }
    }

    // Everybody reads their own account, in no project at all.
    let mut nobodys = member(&[PROJECT], &projects_member);
    nobodys.tenant_id = None;
    for filter in &filters(["name", "companyName"]) {
        compares_in_reach(&noted, "User", filter, &nobodys, false, &["ours"]).await?;
    }
    Ok(())
}
