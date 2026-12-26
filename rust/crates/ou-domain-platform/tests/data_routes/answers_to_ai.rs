//! What OneUptime AI is told of the project's data tables and of what its threat feeds list
//! ([`DashboardAnswers`]): the Dashboard's own answers, of what the person who asks may read, or
//! of what everybody may who reads what a run of OneUptime's own writes.

use crate::common::TestResult;
use crate::lineage::seed;
use crate::support::Platform;
use chrono::{Duration, Utc};
use ou_ai::shared_tool_reads::{PlatformAnswers, TableAnswer, TablesAsked, ThreatListing};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, ReadAudience, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_platform::ai_answers::DashboardAnswers;
use ou_domain_platform::threat_intel::indicator_rows::{
    indicator_row, insert_indicator_rows, IndicatorRow,
};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// The platform's records, asked about as OneUptime AI asks.
struct Asking<'a> {
    platform: &'a Platform,
    service: PgService,
    project_id: Uuid,
}

impl<'a> Asking<'a> {
    fn of(platform: &'a Platform) -> TestResult<Self> {
        Ok(Self {
            platform,
            service: PgService::new(
                Arc::new(SqlxPgExecutor::new(platform.pool.clone(), None)),
                PgServiceConfig::default(),
            ),
            project_id: Uuid::parse_str(platform.project)?,
        })
    }

    fn about<'b>(&'b self, reference: &'b str, props: &'b InteractionProps) -> TablesAsked<'b> {
        TablesAsked {
            service: &self.service,
            pool: &self.platform.pool,
            project_id: self.project_id,
            props,
            reference,
            now: Utc::now(),
        }
    }

    async fn freshness(
        &self,
        reference: &str,
        props: &InteractionProps,
    ) -> Result<Vec<TableAnswer>, DbError> {
        let asked = self.about(reference, props);
        DashboardAnswers.table_freshness(asked).await
    }

    async fn lineage(
        &self,
        reference: &str,
        depth: i64,
        props: &InteractionProps,
    ) -> Result<Vec<TableAnswer>, DbError> {
        let asked = self.about(reference, props);
        let depth = json!(depth);
        DashboardAnswers.table_lineage(asked, Some(&depth)).await
    }

    /// Somebody who holds `permission` in the project.
    fn somebody(&self, permission: UserPermission) -> InteractionProps {
        let project = self.project_id.to_string();
        let mut props =
            InteractionProps::for_user(Uuid::new_v4().to_string(), Some(project.clone()));
        props.user_tenant_access_permission.insert(
            project,
            UserTenantAccessPermission {
                permissions: vec![permission],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }
}

/// The answers' tables and words, in their order.
fn said(answers: &[TableAnswer]) -> Vec<(&str, &str)> {
    answers
        .iter()
        .map(|table| (table.table.as_str(), table.answer.as_str()))
        .collect()
}

/// Moves the table `asset` into a database of its own that carries the label it answers: who
/// reads by labels reads a table by its database's.
async fn labelled(platform: &Platform, asset: Uuid) -> TestResult<String> {
    let label = Uuid::new_v4().to_string();
    let store = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                    VALUES ('{label}', 1, '{{project}}', 'Finance', '{label}', '#22c55e')"##
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store}', 1, '{{project}}', 'Finance', 'manual:2', 'PostgreSQL')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId")
                   VALUES ('{store}', '{label}')"#
            ),
            &format!(
                r#"UPDATE "DataAsset" SET "dataStoreId" = '{store}' WHERE "_id" = '{asset}'"#
            ),
        ])
        .await?;
    Ok(label)
}

#[tokio::test]
async fn a_table_is_told_as_the_dashboard_tells_it() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let of = seed(&platform).await?;
    let ai = Asking::of(&platform)?;
    let ada = ai.somebody(UserPermission::allow("ProjectMember"));

    let revenue = ai.freshness("public.revenue", &ada).await?;
    let [table] = revenue.as_slice() else {
        return Err(format!("{revenue:?}").into());
    };
    assert_eq!(table.table, "public.revenue");
    assert_eq!(table.data_asset_id, of.revenue.to_string());
    assert!(
        table
            .answer
            .starts_with("public.revenue (Shop) is late by 22 hours: it last changed "),
        "{}",
        table.answer
    );
    // The open alert everybody sees, and not the one kept to its owners.
    assert!(
        table
            .answer
            .contains("Open alerts: ALT-1 Revenue is late (Identified)."),
        "{}",
        table.answer
    );

    // Two tables are called orders; no table is called nothing.
    let orders = ai.freshness("orders", &ada).await?;
    let mut names: Vec<&str> = orders.iter().map(|table| table.table.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["public.orders", "raw.orders"]);
    assert!(ai.freshness("nothing", &ada).await?.is_empty());

    let lineage = ai.lineage(&of.revenue.to_string(), 1, &ada).await?;
    let [table] = lineage.as_slice() else {
        return Err(format!("{lineage:?}").into());
    };
    assert_eq!(table.table, "public.revenue");
    assert_eq!(table.data_asset_id, of.revenue.to_string());
    assert!(
        table.answer.starts_with(
            "public.revenue (Shop): late by 22 hours; 1 open alert. Its lineage, 1 step each way:\nUpstream, what it is built from: 1 table"
        ),
        "{}",
        table.answer
    );
    Ok(())
}

#[tokio::test]
async fn nobody_is_told_of_a_table_they_may_not_read() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let of = seed(&platform).await?;
    let ai = Asking::of(&platform)?;
    let label = labelled(&platform, of.orders).await?;
    let bo = ai.somebody(UserPermission::allow("ProjectMember").with_labels(vec![label]));

    // Of the two tables of that name only theirs, and not that there is another.
    let orders = ai.freshness("orders", &bo).await?;
    let [(table, words)] = said(&orders)[..] else {
        return Err(format!("{orders:?}").into());
    };
    assert_eq!(table, "public.orders");
    assert!(words.contains(" is fresh"), "{words}");
    assert!(ai.freshness("public.revenue", &bo).await?.is_empty());
    assert!(ai.lineage("public.revenue", 3, &bo).await?.is_empty());

    let lineage = ai.lineage("public.orders", 3, &bo).await?;
    let [(table, words)] = said(&lineage)[..] else {
        return Err(format!("{lineage:?}").into());
    };
    assert_eq!(table, "public.orders");
    for other in [
        "raw.orders",
        "public.revenue",
        "public.report",
        "Revenue today",
    ] {
        assert!(!words.contains(other), "{other}: {words}");
    }

    // Who may read no table is refused.
    let refused = ai
        .freshness(
            "orders",
            &ai.somebody(UserPermission::allow("SecurityViewer")),
        )
        .await;
    assert!(
        matches!(refused, Err(DbError::NotAuthorized(_))),
        "{refused:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_run_of_oneuptimes_own_tells_what_everybody_may_read_and_what_its_subject_names(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let of = seed(&platform).await?;
    let ai = Asking::of(&platform)?;
    labelled(&platform, of.revenue).await?;
    let count = async |audience: &ReadAudience| -> TestResult<usize> {
        let props = audience.read_props();
        Ok(ai.freshness("public.revenue", &props).await?.len())
    };

    // Nobody of the project reads its tables by label only: a label sets none apart.
    let mut everybody = ReadAudience::of_project(ai.project_id);
    assert_eq!(count(&everybody).await?, 1);
    // Somebody does, who may not read a table of another label.
    everybody.labelled_permissions = vec!["ReadDataAsset".to_string()];
    assert_eq!(count(&everybody).await?, 0);
    let lineage = ai
        .lineage("public.orders", 3, &everybody.read_props())
        .await?;
    let [(_, words)] = said(&lineage)[..] else {
        return Err(format!("{lineage:?}").into());
    };
    assert!(!words.contains("public.revenue"), "{words}");
    // The alert the run is about names the table.
    everybody
        .named
        .insert("DataAsset".to_string(), vec![of.revenue.to_string()]);
    assert_eq!(count(&everybody).await?, 1);
    Ok(())
}

/// One of a feed's indicators, as it was written an hour ago for three days.
fn listed_an_hour_ago(project_id: Uuid) -> IndicatorRow<'static> {
    let written_at = Utc::now() - Duration::hours(1);
    IndicatorRow {
        project_id,
        feed_id: Uuid::new_v4(),
        feed_name: "Domains",
        stix_id: "list",
        indicator_type: "domain-name",
        indicator_value: "bad.example.com",
        indicator_name: "Sinkhole",
        confidence: 60,
        labels: &[],
        valid_from: written_at,
        valid_until: written_at + Duration::days(3),
        revoked: false,
        version: 1,
        retention_date: written_at + Duration::days(3),
        now: written_at,
    }
}

#[tokio::test]
async fn a_value_is_listed_by_the_surest_feed_and_an_address_by_its_range() -> TestResult {
    let (_store, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let project_id = Uuid::new_v4();
    let now = Utc::now();
    let rows = [
        IndicatorRow {
            feed_name: "Networks",
            indicator_type: "ipv4-addr",
            indicator_value: "198.51.100.0/24",
            indicator_name: "",
            confidence: 80,
            ..listed_an_hour_ago(project_id)
        },
        listed_an_hour_ago(project_id),
        IndicatorRow {
            feed_name: "Other domains",
            indicator_name: "Phishing",
            confidence: 90,
            ..listed_an_hour_ago(project_id)
        },
    ];
    let rows: Vec<Value> = rows.iter().map(indicator_row).collect();
    insert_indicator_rows(&clickhouse, &rows).await?;

    let asked = ["198.51.100.7", "bad.example.com", "203.0.113.9"].map(str::to_string);
    let mut listed = DashboardAnswers
        .listed_by_threat_feeds(&clickhouse, project_id, &asked, now)
        .await?;
    listed.sort_by(|a, b| a.value.cmp(&b.value));
    assert_eq!(
        listed,
        [
            ThreatListing {
                value: "198.51.100.7".to_string(),
                feed: "Networks".to_string(),
                indicator: "ipv4-addr".to_string(),
                confidence: 80.0,
                range: Some("198.51.100.0/24".to_string()),
            },
            ThreatListing {
                value: "bad.example.com".to_string(),
                feed: "Other domains".to_string(),
                indicator: "Phishing".to_string(),
                confidence: 90.0,
                range: None,
            },
        ]
    );
    // Another project's feeds are its own.
    let of_another = DashboardAnswers
        .listed_by_threat_feeds(&clickhouse, Uuid::new_v4(), &asked, now)
        .await?;
    assert!(of_another.is_empty(), "{of_another:?}");
    Ok(())
}

/// What a feed says of a value is what it said last, while it holds (#16405).
#[tokio::test]
async fn what_a_feed_took_back_or_no_longer_lists_is_not_told() -> TestResult {
    let (_store, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ThreatIntelIndicatorItemV1"]).await?);
    let project_id = Uuid::new_v4();
    let now = Utc::now();
    let one = |indicator_value: &'static str| IndicatorRow {
        indicator_value,
        ..listed_an_hour_ago(project_id)
    };
    let (taken_back, judged_anew) = (one("revoked.example.com"), one("active.example.com"));
    let rows = [
        indicator_row(&taken_back),
        indicator_row(&IndicatorRow {
            revoked: true,
            version: 2,
            ..taken_back
        }),
        indicator_row(&IndicatorRow {
            valid_until: now - Duration::minutes(1),
            ..one("expired.example.com")
        }),
        indicator_row(&IndicatorRow {
            valid_from: now + Duration::hours(1),
            ..one("future.example.com")
        }),
        indicator_row(&judged_anew),
        indicator_row(&IndicatorRow {
            confidence: 95,
            version: 2,
            ..judged_anew
        }),
    ];
    insert_indicator_rows(&clickhouse, &rows).await?;

    let asked = ["revoked", "expired", "future", "active"].map(|it| format!("{it}.example.com"));
    let listed = DashboardAnswers
        .listed_by_threat_feeds(&clickhouse, project_id, &asked, now)
        .await?;
    assert_eq!(
        listed,
        [ThreatListing {
            value: "active.example.com".to_string(),
            feed: "Domains".to_string(),
            indicator: "Sinkhole".to_string(),
            confidence: 95.0,
            range: None,
        }]
    );
    Ok(())
}
