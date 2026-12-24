//! An AI insight is read by whoever may read what it is about (#18911), over a real PostgreSQL: a
//! resource of any kind by its owners and its labels, a table by the labels of the data store it
//! is in, and the project itself by every reader. What stored insights are about is written once.

use std::collections::{BTreeMap, BTreeSet};

use ou_db_pg::owned_scope::{owned_through, ABOUT_THE_PROJECT};
use ou_db_pg::read_audience_reader::{for_subject, read_insights_set_apart, read_named};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, InteractionProps, LabelJoin, OwnerTableRegistry, PermissionScope, PgService,
    PlanType, ReadAudience, ReadAudienceOptions, ReadAudienceSubject, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::deleted_resource_limits::{give_label, id, service, stored};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
/// What an insight is about: the kind, the resource, and the data store of a table.
type About = (Option<String>, Option<Uuid>, Option<Uuid>);
/// An insight's id, and what its row says it is about.
type WrittenRow = (Uuid, Option<String>, Option<Uuid>, Option<Uuid>);

const WRITES_WHAT_INSIGHTS_ARE_ABOUT: &str =
    include_str!("../../migrations/1809357805000-WriteWhatStoredInsightsAreAbout.sql");
const PROJECT: u128 = 1;
const TEAM: u128 = 2;
const LABEL: u128 = 3;

/// A member of the team who holds `permissions` in the project.
fn member(permissions: Vec<UserPermission>) -> InteractionProps {
    let project = id(PROJECT).to_string();
    let mut props = InteractionProps::for_user(id(4).to_string(), Some(project.clone()));
    props.user_team_ids = vec![id(TEAM).to_string()];
    props.current_plan = Some(PlanType::Enterprise);
    let access = UserTenantAccessPermission {
        permissions,
        is_sso_sign_in_awaited: false,
    };
    props.user_tenant_access_permission.insert(project, access);
    props
}

fn reads_insights() -> UserPermission {
    UserPermission::allow("ProjectMember").with_team(id(TEAM).to_string(), Some("Team"))
}

/// Reads insights only about what the team or the caller owns.
fn owner() -> InteractionProps {
    member(vec![reads_insights().with_scope(PermissionScope::Owned)])
}

/// Reads insights only about what carries the label.
fn labelled() -> InteractionProps {
    member(vec![reads_insights().with_labels([id(LABEL).to_string()])])
}

/// Reads insights, but not those about what carries the label.
fn kept_from_the_label() -> InteractionProps {
    let block = UserPermission::block("ProjectMember").with_labels([id(LABEL).to_string()]);
    member(vec![reads_insights(), block])
}

fn everyone() -> InteractionProps {
    member(vec![reads_insights()])
}

/// The insights `props` lists. Reading each by its id and counting them tells the same.
async fn read_insights(
    db: &PgService,
    props: &InteractionProps,
    all: &[Uuid],
) -> TestResult<BTreeSet<Uuid>> {
    let table = find_table("AIInsight").ok_or("no table")?;
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let of_project = Map::from_iter([("projectId".to_string(), json!(id(PROJECT)))]);
    let found = db
        .find_by(
            table,
            of_project.clone(),
            Some(&select),
            None,
            0,
            100,
            props,
            false,
        )
        .await?;
    let listed: BTreeSet<Uuid> = found
        .rows
        .iter()
        .filter_map(|row| Uuid::parse_str(row.get("_id")?.as_str()?).ok())
        .collect();
    let mut opened = BTreeSet::new();
    for insight in all {
        let read = db.find_one_by_id(table, *insight, Some(&select), props);
        opened.extend(read.await?.map(|_| *insight));
    }
    assert_eq!(opened, listed);
    let counted = db.count_by(table, of_project, None, props, false).await?;
    assert_eq!(usize::try_from(counted.count)?, listed.len());
    Ok(listed)
}

/// Stores the insight `number` about `about`.
async fn insight_about(pool: &PgPool, number: u128, about: &About) -> TestResult<Uuid> {
    let (kind, resource, store) = about;
    let more = json!({ "resourceType": kind, "resourceId": resource, "dataStoreId": store });
    stored(pool, "AIInsight", id(number), id(PROJECT), more).await?;
    Ok(id(number))
}

fn about(kind: &str, resource: Uuid, store: Option<Uuid>) -> About {
    (Some(kind.to_string()), Some(resource), store)
}

/// Three resources of every kind, one that the team owns, one that carries the label, and one
/// that has neither, each with an insight about it. A table carries the labels of its store.
#[tokio::test]
async fn an_insight_about_any_kind_is_read_by_those_who_read_what_it_is_about() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool);
    let project = id(PROJECT);
    stored(&pool, "Project", project, project, json!({})).await?;
    let kinds = owned_through("AIInsight").ok_or("no rule")?.kinds();

    let (mut all, mut of_owner, mut of_label, mut of_others) = (
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
    );
    let mut store_with_label = None;
    for (number, kind) in (1..).zip(kinds.filter(|kind| *kind != ABOUT_THE_PROJECT)) {
        let table = find_table(kind).ok_or_else(|| format!("no table {kind}"))?;
        let [owned, carrying, open] = [1, 2, 3].map(|nth| id(number * 16 + nth));
        for resource in [owned, carrying, open] {
            stored(&pool, kind, resource, project, json!({})).await?;
        }
        let owners = OwnerTableRegistry::get(kind);
        if let Some(owners) = owners {
            let more = json!({ owners.fk_column: owned, "teamId": id(TEAM) });
            stored(&pool, owners.owner_team_table, owned, project, more).await?;
        }
        let has_labels = LabelJoin::of(table).is_some();
        if has_labels {
            give_label(&pool, kind, carrying, id(LABEL)).await?;
        }
        if kind == "DataStore" {
            store_with_label = Some(carrying);
        }
        for (nth, resource) in [owned, carrying, open].into_iter().enumerate() {
            let is_with_label = resource == carrying;
            let store = match kind {
                "DataAsset" if is_with_label => store_with_label,
                "DataAsset" => Some(resource),
                _ => None,
            };
            let about = about(kind, resource, store);
            let insight = insight_about(&pool, number * 16 + 8 + nth as u128, &about).await?;
            all.insert(insight);
            if owners.is_none() || resource == owned {
                of_owner.insert(insight);
            }
            let can_carry = has_labels || kind == "DataAsset";
            if is_with_label || !can_carry {
                of_label.insert(insight);
            }
            if !is_with_label || !can_carry {
                of_others.insert(insight);
            }
        }
    }
    assert!(store_with_label.is_some());
    // About the project as a whole.
    let whole = insight_about(&pool, 4001, &about(ABOUT_THE_PROJECT, project, None)).await?;
    for read in [&mut all, &mut of_owner, &mut of_label, &mut of_others] {
        read.insert(whole);
    }
    // About something that nobody could tell.
    let unknown = insight_about(&pool, 4002, &(None, None, None)).await?;
    all.insert(unknown);

    let every: Vec<Uuid> = all.iter().copied().collect();
    assert_eq!(read_insights(&db, &everyone(), &every).await?, all);
    assert_eq!(read_insights(&db, &owner(), &every).await?, of_owner);
    assert_eq!(read_insights(&db, &labelled(), &every).await?, of_label);
    let others = read_insights(&db, &kept_from_the_label(), &every).await?;
    assert_eq!(others, of_others);
    Ok(())
}

/// A host is deleted, and its insight stays with those who could read the host.
#[tokio::test]
async fn an_insight_about_a_deleted_host_keeps_its_readers() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool);
    let (project, host) = (id(PROJECT), id(5));
    stored(&pool, "Project", project, project, json!({})).await?;
    stored(&pool, "Host", host, project, json!({})).await?;
    give_label(&pool, "Host", host, id(LABEL)).await?;
    let insight = insight_about(&pool, 6, &about("Host", host, None)).await?;
    for is_deleted in [false, true] {
        if is_deleted {
            let hosts = find_table("Host").ok_or("no table")?;
            db.delete_one_by_id(hosts, host, false, &InteractionProps::root())
                .await?;
        }
        let read = read_insights(&db, &everyone(), &[insight]).await?;
        assert_eq!(read, BTreeSet::from([insight]));
        let read = read_insights(&db, &kept_from_the_label(), &[insight]).await?;
        assert_eq!(read, BTreeSet::new(), "deleted: {is_deleted}");
    }
    Ok(())
}

/// What is told to all who may read an insight: what it is about, and of the other insights those
/// about what nothing sets apart from one of them.
#[tokio::test]
async fn the_readers_of_an_insight_are_told_what_each_of_them_may_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = service(&pool);
    let project = id(PROJECT);
    stored(&pool, "Project", project, project, json!({})).await?;
    let [app, other_app, host, store, table] = [10, 11, 12, 13, 14].map(id);
    for (kind, resource) in [
        ("RumApplication", app),
        ("RumApplication", other_app),
        ("Host", host),
        ("DataStore", store),
    ] {
        stored(&pool, kind, resource, project, json!({})).await?;
    }
    stored(
        &pool,
        "DataAsset",
        table,
        project,
        json!({ "dataStoreId": store }),
    )
    .await?;
    for (kind, resource) in [("RumApplication", app), ("DataStore", store)] {
        give_label(&pool, kind, resource, id(LABEL)).await?;
    }
    let of_app = insight_about(&pool, 20, &about("RumApplication", app, None)).await?;
    let of_other_app = insight_about(&pool, 21, &about("RumApplication", other_app, None)).await?;
    let of_host = insight_about(&pool, 22, &about("Host", host, None)).await?;
    let of_table = insight_about(&pool, 23, &about("DataAsset", table, Some(store))).await?;
    let whole = insight_about(&pool, 24, &about(ABOUT_THE_PROJECT, project, None)).await?;
    let unknown = insight_about(&pool, 25, &(None, None, None)).await?;
    let subject = |insight| ReadAudienceSubject {
        project_id: project,
        ai_insight_id: Some(insight),
        ..ReadAudienceSubject::default()
    };
    let told = async |audience: &ReadAudience| -> TestResult<BTreeSet<Uuid>> {
        let insights = find_table("AIInsight").ok_or("no table")?;
        let query = Map::from_iter([("projectId".to_string(), json!(project))]);
        let mut find = audience.find_by(query);
        find.select = Some(Map::from_iter([("_id".to_string(), Value::Bool(true))]));
        let found = db.find_with(insights, find).await?;
        let ids = found.rows.iter().filter_map(|row| row.get("_id"));
        Ok(ids
            .filter_map(|id| Uuid::parse_str(id.as_str()?).ok())
            .collect())
    };

    // Nobody's reads are limited: every insight is told, whatever it is about.
    let open = for_subject(&pool, &subject(of_app), ReadAudienceOptions::default()).await?;
    assert!(open.narrows_nobody());
    assert_eq!(read_insights_set_apart(&pool, project).await?, [""; 0]);
    let every = BTreeSet::from([of_app, of_other_app, of_host, of_table, whole, unknown]);
    assert_eq!(told(&open).await?, every);

    // A team reads only what carries the label.
    let permission = json!({
        "teamId": id(TEAM),
        "permission": "ProjectMember",
        "scope": "All",
        "isBlockPermission": false,
    });
    stored(&pool, "TeamPermission", id(30), project, permission).await?;
    stored(&pool, "Label", id(LABEL), project, json!({})).await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(id(30))
    .bind(id(LABEL))
    .execute(&pool)
    .await?;
    let set_apart = [app, store].map(|id| id.to_string());
    assert_eq!(read_insights_set_apart(&pool, project).await?, set_apart);
    for (insight, kind, resource) in [
        (of_app, "RumApplication", app),
        (of_table, "DataAsset", table),
        (of_host, "Host", host),
    ] {
        let subject = subject(insight);
        let mut named = BTreeMap::from([
            ("AIInsight".to_string(), vec![insight.to_string()]),
            (kind.to_string(), vec![resource.to_string()]),
        ]);
        if insight == of_table {
            // Whoever reads the table reads the data store it is in.
            named.insert("DataStore".to_string(), vec![store.to_string()]);
        }
        assert_eq!(read_named(&pool, &subject).await?, named);
        let audience = for_subject(&pool, &subject, ReadAudienceOptions::default()).await?;
        assert_eq!(
            told(&audience).await?,
            BTreeSet::from([insight, of_other_app, of_host, whole]),
            "{kind}"
        );
        // The telemetry of the application that has the label is told of its own insight alone.
        let is_left_out = audience.telemetry_blocked_ids.contains(&app.to_string());
        assert_eq!(is_left_out, insight != of_app, "{kind}");
        for resource in [other_app, host] {
            let resource = resource.to_string();
            assert!(!audience.telemetry_blocked_ids.contains(&resource));
        }
    }
    // The project is no resource, and an unknown one is not named.
    for insight in [whole, unknown] {
        let named = BTreeMap::from([("AIInsight".to_string(), vec![insight.to_string()])]);
        assert_eq!(read_named(&pool, &subject(insight)).await?, named);
    }
    Ok(())
}

/// Every kind of insight there was before, with what its row tells it is about.
#[tokio::test]
async fn what_stored_insights_are_about_is_written_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (project, other_project) = (id(PROJECT), id(7));
    let [shop, app, host, store, table, check, account, deleted, elsewhere] =
        [10, 11, 12, 13, 14, 15, 16, 17, 18].map(id);
    let [of_app, of_host] = [40, 41].map(id);
    for owner in [project, other_project] {
        stored(&pool, "Project", owner, owner, json!({})).await?;
    }
    for (kind, resource, more) in [
        ("Service", shop, json!({})),
        ("RumApplication", app, json!({})),
        // Marked as deleted, and still there.
        ("Host", host, json!({ "deletedAt": "2026-12-01T00:00:00Z" })),
        ("DataStore", store, json!({})),
        ("DataAsset", table, json!({ "dataStoreId": store })),
        ("DataCheck", check, json!({ "dataAssetId": table })),
        ("CloudAccount", account, json!({})),
        (
            "TelemetryException",
            of_app,
            json!({ "primaryEntityId": app }),
        ),
        (
            "TelemetryException",
            of_host,
            json!({ "primaryEntityId": host }),
        ),
    ] {
        stored(&pool, kind, resource, project, more).await?;
    }
    stored(&pool, "RumApplication", elsewhere, other_project, json!({})).await?;
    sqlx::query(
        r#"INSERT INTO "ou_deleted_resources" ("resource_id", "project_id", "kind", "was_owned")
           VALUES ($1, $2, 'DatabaseServer', true)"#,
    )
    .bind(deleted)
    .bind(project)
    .execute(&pool)
    .await?;

    let unknown: About = (None, None, None);
    let stored_insights = [
        (
            json!({ "insightType": "TraceLatencyRegression", "fingerprint": "latency:x:GET /", "telemetryServiceId": shop }),
            about("Service", shop, None),
        ),
        (
            json!({ "insightType": "NewException", "fingerprint": "new-exception:1", "telemetryExceptionId": of_app }),
            about("RumApplication", app, None),
        ),
        (
            json!({ "insightType": "ExceptionSpike", "fingerprint": "exception-spike:2", "telemetryExceptionId": of_host }),
            about("Host", host, None),
        ),
        (
            json!({ "insightType": "ExceptionSpike", "fingerprint": "exception-spike:3", "telemetryExceptionId": id(42) }),
            unknown.clone(),
        ),
        (
            json!({ "insightType": "ErrorLogSpike", "fingerprint": "error-log-spike:project" }),
            about("Project", project, None),
        ),
        (
            json!({ "insightType": "ErrorLogSpike", "fingerprint": format!("error-log-spike:{host}") }),
            about("Host", host, None),
        ),
        (
            json!({ "insightType": "ErrorLogSpike", "fingerprint": "error-log-spike:checkout" }),
            unknown.clone(),
        ),
        (
            json!({ "insightType": "RumFrustrationSpike", "fingerprint": format!("rum-frustration:{app}:/cart") }),
            about("RumApplication", app, None),
        ),
        (
            json!({ "insightType": "RumWebVitalsRegression", "fingerprint": format!("rum-web-vitals:{app}:lcp:/cart") }),
            about("RumApplication", app, None),
        ),
        (
            json!({ "insightType": "ProductFunnelDrop", "fingerprint": format!("product-funnel:{app}:view-1:step-2") }),
            about("RumApplication", app, None),
        ),
        // The application of another project.
        (
            json!({ "insightType": "RumFrustrationSpike", "fingerprint": format!("rum-frustration:{elsewhere}:/cart") }),
            unknown.clone(),
        ),
        (
            json!({ "insightType": "MetricDrift", "fingerprint": "metric-drift:cost:1", "evidence": { "metricDrift": { "primaryEntityId": account } } }),
            about("CloudAccount", account, None),
        ),
        (
            json!({ "insightType": "MetricDrift", "fingerprint": "metric-drift:connections:2", "evidence": { "metricDrift": { "primaryEntityId": deleted } } }),
            about("DatabaseServer", deleted, None),
        ),
        (
            json!({ "insightType": "MetricDrift", "fingerprint": "metric-drift:requests:3", "evidence": { "metricDrift": { "primaryEntityId": project } } }),
            about("Project", project, None),
        ),
        (
            json!({ "insightType": "DataDrift", "fingerprint": format!("data-drift:oneuptime.data.table.row_count:{table}") }),
            about("DataAsset", table, Some(store)),
        ),
        (
            json!({ "insightType": "DataDrift", "fingerprint": format!("data-drift:oneuptime.data.check.value:{check}") }),
            about("DataAsset", table, Some(store)),
        ),
        // What a scan wrote stays.
        (
            json!({ "insightType": "NewException", "fingerprint": "new-exception:4", "telemetryServiceId": shop, "resourceType": "Host", "resourceId": host }),
            about("Host", host, None),
        ),
    ];
    let mut expected = BTreeMap::new();
    for (number, (row, about)) in (100..).zip(stored_insights) {
        stored(&pool, "AIInsight", id(number), project, row).await?;
        expected.insert(id(number), about);
    }

    for _ in 0..2 {
        sqlx::raw_sql(WRITES_WHAT_INSIGHTS_ARE_ABOUT)
            .execute(&pool)
            .await?;
        let rows: Vec<WrittenRow> = sqlx::query_as(
            r#"SELECT "_id", "resourceType", "resourceId", "dataStoreId" FROM "AIInsight""#,
        )
        .fetch_all(&pool)
        .await?;
        let written: BTreeMap<Uuid, About> = rows
            .into_iter()
            .map(|(insight, kind, resource, store)| (insight, (kind, resource, store)))
            .collect();
        assert_eq!(written, expected);
    }
    Ok(())
}

/// The kinds that are looked up in the migration are those of the rule.
#[test]
fn the_migration_knows_every_kind_an_insight_may_be_about() -> TestResult {
    let kinds = owned_through("AIInsight").ok_or("no rule")?.kinds();
    for kind in kinds.filter(|kind| *kind != ABOUT_THE_PROJECT) {
        let from = format!(r#"FROM public."{kind}" AS r"#);
        assert!(WRITES_WHAT_INSIGHTS_ARE_ABOUT.contains(&from), "{kind}");
    }
    Ok(())
}
