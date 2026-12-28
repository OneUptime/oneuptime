//! `TelemetryUtil.indexMetricNameServiceNameMap` (`ou_telemetry::metric_catalog`)
//! over Node's tables and a real Valkey. The cases are Node's
//! (`MetricTypeIndexConvergence.test.ts`, `MetricTypeContainerPercentUnit.test.ts`),
//! with what Node's tests read from their stand-ins read from Postgres and
//! Valkey instead: a row's values and `updatedAt`, the columns an `UPDATE`
//! names and the services an insert proposes (told by triggers), and the
//! fences in Valkey.
use crate::logged::Logged;
use fred::prelude::{ClientLike, KeysInterface};
use ou_cache::ValkeyCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_telemetry::metric_catalog::{
    clear_fence_memo, fence_key, fingerprint, index_metric_name_service_name_map, with_jitter,
    MetricTypeEntry, METRIC_TYPE_CATALOG_GENERATION_NAMESPACE, METRIC_TYPE_FENCE_NAMESPACE,
    METRIC_TYPE_FENCE_TTL_SECONDS,
};
use ou_testkit::TestPgDatabase;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type AnyError = Box<dyn std::error::Error>;

const NAME: &str = "http.server.duration";
/// The time a stored row was last written, before a test runs.
const OLD: &str = "2020-01-01T00:00:00Z";

/// A project's catalog: its database, the service the catalog creates rows
/// through, Valkey, and the project, with the keys a test leaves in Valkey.
struct Catalog {
    _db: TestPgDatabase,
    pool: PgPool,
    service: PgService,
    valkey: ValkeyCacheBackend,
    project_id: String,
}

impl Catalog {
    async fn start() -> Result<Option<Self>, AnyError> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
            return Ok(None);
        };
        let valkey = ValkeyCacheBackend::connect(&url).await?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let project_id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1::uuid, 'Acme', $1, 1)"#,
        )
        .bind(&project_id)
        .execute(&pool)
        .await?;
        Ok(Some(Self {
            _db: db,
            pool,
            service,
            valkey,
            project_id,
        }))
    }

    /// The batch `metrics` of this project, with Valkey or without it.
    async fn index(&self, valkey: Option<&ValkeyCacheBackend>, metrics: &[MetricTypeEntry]) {
        index_metric_name_service_name_map(
            &self.pool,
            &self.service,
            valkey,
            &self.project_id,
            metrics,
        )
        .await;
    }

    /// The batch `metrics`, fenced in Valkey.
    async fn fenced(&self, metrics: &[MetricTypeEntry]) {
        self.index(Some(&self.valkey), metrics).await;
    }

    /// The batch `metrics` with no fence: every metric is reconciled.
    async fn unfenced(&self, metrics: &[MetricTypeEntry]) {
        clear_fence_memo();
        self.index(None, metrics).await;
    }

    async fn service(&self, name: &str) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(
            r#"INSERT INTO "Service" ("projectId", name, slug, version) VALUES ($1::uuid, $2, $2, 1) RETURNING _id::text"#,
        )
        .bind(&self.project_id)
        .bind(name)
        .fetch_one(&self.pool)
        .await
    }

    /// A row of the catalog as an earlier batch left it, written long ago.
    async fn stored(&self, stored: &Stored<'_>) -> Result<String, sqlx::Error> {
        let id: String = sqlx::query_scalar(
            r#"INSERT INTO "MetricType" ("projectId", name, description, unit, "isMonotonic", "aggregationTemporality", version, "createdAt", "updatedAt")
               VALUES ($1::uuid, $2, $3, $4, $5, $6, 1, $7::timestamptz, $7::timestamptz) RETURNING _id::text"#,
        )
        .bind(&self.project_id)
        .bind(stored.name)
        .bind(stored.description)
        .bind(stored.unit)
        .bind(stored.is_monotonic)
        .bind(stored.temporality)
        .bind(OLD)
        .fetch_one(&self.pool)
        .await?;
        for service_id in stored.services {
            sqlx::query(
                r#"INSERT INTO "MetricTypeService" ("metricTypeId", "serviceId") VALUES ($1::uuid, $2::uuid)"#,
            )
            .bind(&id)
            .bind(service_id)
            .execute(&self.pool)
            .await?;
        }
        Ok(id)
    }

    /// The live row of `name`, as the test reads it.
    async fn row(&self, name: &str) -> Result<Option<Row>, sqlx::Error> {
        type StoredRow = (
            String,
            Option<String>,
            Option<String>,
            Option<bool>,
            Option<String>,
            bool,
        );
        let row: Option<StoredRow> =
            sqlx::query_as(
                r#"SELECT _id::text, description, unit, "isMonotonic", "aggregationTemporality", "updatedAt" > $3::timestamptz
                   FROM "MetricType" WHERE "projectId" = $1::uuid AND name = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(&self.project_id)
            .bind(name)
            .bind(OLD)
            .fetch_optional(&self.pool)
            .await?;
        let Some((id, description, unit, is_monotonic, temporality, is_written)) = row else {
            return Ok(None);
        };
        let services: Vec<String> = sqlx::query_scalar(
            r#"SELECT "serviceId"::text FROM "MetricTypeService" WHERE "metricTypeId" = $1::uuid ORDER BY 1"#,
        )
        .bind(&id)
        .fetch_all(&self.pool)
        .await?;
        Ok(Some(Row {
            description,
            unit,
            is_monotonic,
            temporality,
            is_written,
            services,
        }))
    }

    async fn live_row(&self, name: &str) -> Result<Row, AnyError> {
        self.row(name)
            .await?
            .ok_or_else(|| format!("no row of {name}").into())
    }

    /// Records, from now on, the columns each `UPDATE` of the catalog names
    /// and the services each insert into `MetricTypeService` proposes, as
    /// Node's tests record the calls their stand-ins get.
    async fn record_writes(&self) -> Result<(), sqlx::Error> {
        sqlx::raw_sql(
            r#"CREATE TABLE "WriteLog" ("seq" serial, "what" text);
               CREATE FUNCTION log_named_column() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN INSERT INTO "WriteLog" ("what") VALUES ('set ' || TG_ARGV[0]); RETURN NULL; END $$;
               CREATE FUNCTION log_proposed_service() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN INSERT INTO "WriteLog" ("what") VALUES ('attach ' || NEW."serviceId"::text); RETURN NEW; END $$;
               CREATE TRIGGER named_description AFTER UPDATE OF "description" ON "MetricType" FOR EACH ROW EXECUTE FUNCTION log_named_column('description');
               CREATE TRIGGER named_unit AFTER UPDATE OF "unit" ON "MetricType" FOR EACH ROW EXECUTE FUNCTION log_named_column('unit');
               CREATE TRIGGER named_is_monotonic AFTER UPDATE OF "isMonotonic" ON "MetricType" FOR EACH ROW EXECUTE FUNCTION log_named_column('isMonotonic');
               CREATE TRIGGER named_temporality AFTER UPDATE OF "aggregationTemporality" ON "MetricType" FOR EACH ROW EXECUTE FUNCTION log_named_column('aggregationTemporality');
               CREATE TRIGGER named_services AFTER UPDATE OF "_id", "version" ON "MetricType" FOR EACH ROW EXECUTE FUNCTION log_named_column('_id or version');
               CREATE TRIGGER proposed_service BEFORE INSERT ON "MetricTypeService" FOR EACH ROW EXECUTE FUNCTION log_proposed_service();"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn writes(&self) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(r#"SELECT "what" FROM "WriteLog" ORDER BY "seq""#)
            .fetch_all(&self.pool)
            .await
    }

    /// Makes every `UPDATE` of the catalog fail while `fails` is on.
    async fn fail_updates(&self, fails: bool) -> Result<(), sqlx::Error> {
        if fails {
            sqlx::raw_sql(
                r#"CREATE FUNCTION refuse_update() RETURNS trigger LANGUAGE plpgsql AS $$
                   BEGIN RAISE EXCEPTION 'transient'; END $$;
                   CREATE TRIGGER refuse_update BEFORE UPDATE ON "MetricType" FOR EACH ROW EXECUTE FUNCTION refuse_update();"#,
            )
            .execute(&self.pool)
            .await?;
        } else {
            sqlx::raw_sql(r#"DROP TRIGGER refuse_update ON "MetricType""#)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// The Valkey key of `name`'s fence for a batch of `services`.
    fn fence(&self, name: &str, services: &[String]) -> String {
        format!(
            "{METRIC_TYPE_FENCE_NAMESPACE}-{}",
            fence_key(&self.project_id, name, services)
        )
    }

    async fn valkey_get(&self, key: &str) -> Result<Option<String>, fred::error::Error> {
        self.valkey.client().get(key).await
    }

    /// Removes the keys a test made, as the catalog's own TTLs would.
    async fn forget(&self, keys: Vec<String>) -> TestResult {
        let mut keys = keys;
        keys.push(format!(
            "{METRIC_TYPE_CATALOG_GENERATION_NAMESPACE}-{}",
            self.project_id
        ));
        let _: i64 = self.valkey.client().del(keys).await?;
        Ok(())
    }
}

/// A stored row's values (`storedRow` in Node's tests).
#[derive(Default)]
struct Stored<'a> {
    name: &'a str,
    description: Option<&'a str>,
    unit: Option<&'a str>,
    is_monotonic: Option<bool>,
    temporality: Option<&'a str>,
    services: &'a [String],
}

/// A row created through `description || ""`, as every row is.
fn stored(name: &str) -> Stored<'_> {
    Stored {
        name,
        description: Some(""),
        unit: Some(""),
        ..Stored::default()
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Row {
    description: Option<String>,
    unit: Option<String>,
    is_monotonic: Option<bool>,
    temporality: Option<String>,
    is_written: bool,
    services: Vec<String>,
}

/// The batch's view of a metric that says nothing (`incoming()`).
fn incoming(name: &str) -> MetricTypeEntry {
    MetricTypeEntry {
        name: name.to_string(),
        ..MetricTypeEntry::default()
    }
}

fn described(name: &str, description: &str) -> MetricTypeEntry {
    MetricTypeEntry {
        description: Some(description.to_string()),
        ..incoming(name)
    }
}

fn some(text: &str) -> Option<String> {
    Some(text.to_string())
}

// --- the diff converges instead of re-firing every batch ---

#[tokio::test]
async fn a_metric_with_no_description_or_unit_writes_nothing() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&stored(NAME)).await?;
    c.record_writes().await?;

    c.fenced(&[incoming(NAME)]).await;

    assert_eq!(c.writes().await?, Vec::<String>::new());
    assert!(!c.live_row(NAME).await?.is_written);
    c.forget(vec![c.fence(NAME, &[])]).await
}

#[tokio::test]
async fn stored_empty_string_against_incoming_undefined_is_not_a_change() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&stored(NAME)).await?;
    c.record_writes().await?;

    for _ in 0..5 {
        c.unfenced(&[incoming(NAME)]).await;
    }

    assert_eq!(c.writes().await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn an_unchanged_description_is_not_a_change() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&Stored {
        description: Some("Duration"),
        unit: Some("ms"),
        ..stored(NAME)
    })
    .await?;
    c.record_writes().await?;

    c.unfenced(&[MetricTypeEntry {
        unit: some("ms"),
        ..described(NAME, "Duration")
    }])
    .await;

    assert_eq!(c.writes().await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_genuinely_new_description_is_written() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&stored(NAME)).await?;

    c.fenced(&[described(NAME, "Duration")]).await;

    let row = c.live_row(NAME).await?;
    assert_eq!(row.description, some("Duration"));
    assert!(row.is_written);
    c.forget(vec![c.fence(NAME, &[])]).await
}

#[tokio::test]
async fn an_omitted_description_never_clears_a_stored_one() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&Stored {
        description: Some("Duration"),
        unit: Some("ms"),
        ..stored(NAME)
    })
    .await?;

    c.unfenced(&[incoming(NAME)]).await;

    let row = c.live_row(NAME).await?;
    assert_eq!((row.description, row.unit), (some("Duration"), some("ms")));
    assert!(!row.is_written);
    Ok(())
}

#[tokio::test]
async fn counter_semantics_still_converge() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&Stored {
        is_monotonic: Some(true),
        temporality: Some("Cumulative"),
        ..stored(NAME)
    })
    .await?;
    c.record_writes().await?;

    c.unfenced(&[MetricTypeEntry {
        is_monotonic: Some(true),
        aggregation_temporality: some("Cumulative"),
        ..incoming(NAME)
    }])
    .await;

    assert_eq!(c.writes().await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_changed_is_monotonic_or_temporality_is_written() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&Stored {
        is_monotonic: Some(false),
        ..stored(NAME)
    })
    .await?;
    c.record_writes().await?;

    c.fenced(&[MetricTypeEntry {
        is_monotonic: Some(true),
        aggregation_temporality: some("Delta"),
        ..incoming(NAME)
    }])
    .await;

    let row = c.live_row(NAME).await?;
    assert_eq!(
        (row.is_monotonic, row.temporality),
        (Some(true), some("Delta"))
    );
    assert_eq!(
        c.writes().await?,
        ["set isMonotonic", "set aggregationTemporality"]
    );
    c.forget(vec![c.fence(NAME, &[])]).await
}

// --- the write never reopens the transactional relation path ---

#[tokio::test]
async fn the_scalar_write_names_only_the_columns_that_changed() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&Stored {
        description: Some("Duration"),
        ..stored(NAME)
    })
    .await?;
    c.record_writes().await?;

    c.fenced(&[MetricTypeEntry {
        unit: some("ms"),
        ..described(NAME, "Duration")
    }])
    .await;

    // One UPDATE, of the unit alone: no services, no version, no id.
    assert_eq!(c.writes().await?, ["set unit"]);
    let row = c.live_row(NAME).await?;
    assert_eq!((row.description, row.unit), (some("Duration"), some("ms")));
    assert!(row.is_written);
    c.forget(vec![c.fence(NAME, &[])]).await
}

#[tokio::test]
async fn a_new_association_is_added_additively() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    let a = c.service("a").await?;
    let b = c.service("b").await?;
    c.stored(&Stored {
        services: std::slice::from_ref(&a),
        ..stored(NAME)
    })
    .await?;
    c.record_writes().await?;

    c.fenced(&[MetricTypeEntry {
        service_ids: vec![b.clone()],
        ..incoming(NAME)
    }])
    .await;

    assert_eq!(c.writes().await?, [format!("attach {b}")]);
    let mut both = vec![a, b.clone()];
    both.sort();
    let row = c.live_row(NAME).await?;
    assert_eq!(row.services, both);
    // An association is no scalar change.
    assert!(!row.is_written);
    c.forget(vec![c.fence(NAME, &[b])]).await
}

#[tokio::test]
async fn only_the_missing_associations_are_sent_each_once_in_order() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    let a = c.service("a").await?;
    let mut b_and_c = [c.service("b").await?, c.service("c").await?];
    c.stored(&Stored {
        services: std::slice::from_ref(&a),
        ..stored(NAME)
    })
    .await?;
    c.record_writes().await?;

    // The batch names a service the row has, and the others twice, out of order.
    let named = vec![
        b_and_c[1].clone(),
        a.clone(),
        b_and_c[0].clone(),
        b_and_c[1].clone(),
    ];
    c.unfenced(&[MetricTypeEntry {
        service_ids: named,
        ..incoming(NAME)
    }])
    .await;

    b_and_c.sort();
    let attached: Vec<String> = b_and_c.iter().map(|id| format!("attach {id}")).collect();
    assert_eq!(c.writes().await?, attached);
    Ok(())
}

#[tokio::test]
async fn an_already_associated_service_writes_nothing() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    let a = c.service("a").await?;
    c.stored(&Stored {
        services: std::slice::from_ref(&a),
        ..stored(NAME)
    })
    .await?;
    c.record_writes().await?;

    c.unfenced(&[MetricTypeEntry {
        service_ids: vec![a],
        ..incoming(NAME)
    }])
    .await;

    assert_eq!(c.writes().await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_deleted_service_counts_as_not_associated() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    let a = c.service("a").await?;
    c.stored(&Stored {
        services: std::slice::from_ref(&a),
        ..stored(NAME)
    })
    .await?;
    sqlx::query(r#"UPDATE "Service" SET "deletedAt" = now() WHERE _id = $1::uuid"#)
        .bind(&a)
        .execute(&c.pool)
        .await?;
    c.record_writes().await?;

    // Node reads the row's services as its relation loads them: live ones.
    c.unfenced(&[MetricTypeEntry {
        service_ids: vec![a.clone()],
        ..incoming(NAME)
    }])
    .await;

    assert_eq!(c.writes().await?, [format!("attach {a}")]);
    Ok(())
}

// --- the fence keeps the steady state off the database entirely ---

#[tokio::test]
async fn a_repeated_batch_is_not_reconciled_again() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&stored(NAME)).await?;
    let batch = [described(NAME, "Duration")];

    c.fenced(&batch).await;
    assert_eq!(c.live_row(NAME).await?.description, some("Duration"));
    let fence = c.fence(NAME, &[]);
    assert_eq!(c.valkey_get(&fence).await?, Some(fingerprint(&batch[0])));

    // Taken back behind the catalog's back: a reconcile would write it again.
    sqlx::query(r#"UPDATE "MetricType" SET description = '' WHERE "projectId" = $1::uuid"#)
        .bind(&c.project_id)
        .execute(&c.pool)
        .await?;

    // The memo holds it ...
    c.fenced(&batch).await;
    assert_eq!(c.live_row(NAME).await?.description, some(""));

    // ... and so does Valkey's fence, for a process without the memo.
    clear_fence_memo();
    c.fenced(&batch).await;
    assert_eq!(c.live_row(NAME).await?.description, some(""));
    c.forget(vec![fence]).await
}

/// A server without Valkey does not read its catalog again for each batch it is sent.
#[tokio::test]
async fn without_valkey_a_repeated_batch_is_not_reconciled_again() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&stored(NAME)).await?;

    c.index(None, &[described(NAME, "Duration")]).await;
    assert_eq!(c.live_row(NAME).await?.description, some("Duration"));
    // Taken back behind the catalog's back: a reconcile would write it again.
    sqlx::query(r#"UPDATE "MetricType" SET description = '' WHERE "projectId" = $1::uuid"#)
        .bind(&c.project_id)
        .execute(&c.pool)
        .await?;
    c.index(None, &[described(NAME, "Duration")]).await;
    assert_eq!(c.live_row(NAME).await?.description, some(""));

    c.index(None, &[described(NAME, "Latency")]).await;
    assert_eq!(c.live_row(NAME).await?.description, some("Latency"));
    Ok(())
}

#[tokio::test]
async fn a_different_service_set_is_not_suppressed_by_the_fence() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    let a = c.service("a").await?;
    let b = c.service("b").await?;
    c.stored(&stored(NAME)).await?;

    c.fenced(&[MetricTypeEntry {
        service_ids: vec![a.clone()],
        ..incoming(NAME)
    }])
    .await;
    c.fenced(&[MetricTypeEntry {
        service_ids: vec![b.clone()],
        ..incoming(NAME)
    }])
    .await;

    let mut both = vec![a.clone(), b.clone()];
    both.sort();
    assert_eq!(c.live_row(NAME).await?.services, both);
    c.forget(vec![c.fence(NAME, &[a]), c.fence(NAME, &[b])])
        .await
}

#[tokio::test]
async fn a_changed_scalar_reopens_the_fence_within_the_window() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&stored(NAME)).await?;
    c.record_writes().await?;

    c.fenced(&[described(NAME, "Duration")]).await;
    c.fenced(&[described(NAME, "Latency")]).await;

    assert_eq!(c.writes().await?, ["set description", "set description"]);
    assert_eq!(c.live_row(NAME).await?.description, some("Latency"));
    c.forget(vec![c.fence(NAME, &[])]).await
}

#[tokio::test]
async fn a_cache_outage_fails_open_so_the_catalog_still_converges() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&stored(NAME)).await?;
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let gone = ValkeyCacheBackend::connect(&url).await?;
    gone.client().quit().await?;

    index_metric_name_service_name_map(
        &c.pool,
        &c.service,
        Some(&gone),
        &c.project_id,
        &[described(NAME, "Duration")],
    )
    .await;
    assert_eq!(c.live_row(NAME).await?.description, some("Duration"));

    // Nothing was claimed, so nothing is remembered: the next batch goes too.
    sqlx::query(r#"UPDATE "MetricType" SET description = '' WHERE "projectId" = $1::uuid"#)
        .bind(&c.project_id)
        .execute(&c.pool)
        .await?;
    c.fenced(&[described(NAME, "Duration")]).await;
    assert_eq!(c.live_row(NAME).await?.description, some("Duration"));
    c.forget(vec![c.fence(NAME, &[])]).await
}

#[tokio::test]
async fn the_same_name_twice_in_a_batch_is_one_metric_the_later_one() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&stored(NAME)).await?;
    c.stored(&stored("rpc.duration")).await?;
    c.record_writes().await?;

    c.unfenced(&[
        described(NAME, "first"),
        described("rpc.duration", "rpc"),
        described(NAME, "later"),
    ])
    .await;

    assert_eq!(c.writes().await?, ["set description", "set description"]);
    assert_eq!(c.live_row(NAME).await?.description, some("later"));
    Ok(())
}

// --- one bad metric cannot stop the rest of the batch ---

#[tokio::test]
async fn a_failure_on_one_metric_still_indexes_the_others_and_is_logged() -> TestResult {
    let (logged, _guard) = Logged::start();
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&stored("metric.bad")).await?;
    c.stored(&stored("metric.good")).await?;
    // Longer than the column takes: "value too long for type character varying(100)".
    let poison = "u".repeat(101);

    c.fenced(&[
        MetricTypeEntry {
            unit: Some(poison.clone()),
            ..incoming("metric.bad")
        },
        described("metric.good", "fine"),
    ])
    .await;

    assert_eq!(c.live_row("metric.bad").await?.unit, some(""));
    assert_eq!(c.live_row("metric.good").await?.description, some("fine"));
    let warned = logged.with("failed to reconcile metric");
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert!(
        warned[0].contains(
            "WARN ou_telemetry::metric_catalog: TelemetryUtil.indexMetricNameServiceNameMap: failed to reconcile metric \"metric.bad\": "
        ) && warned[0].contains("value too long for type character varying(100)"),
        "{warned:?}"
    );
    // The bad metric's fence is released; the good one's holds.
    let bad = MetricTypeEntry {
        unit: Some(poison),
        ..incoming("metric.bad")
    };
    assert_eq!(c.valkey_get(&c.fence("metric.bad", &[])).await?, None);
    assert_eq!(
        c.valkey_get(&c.fence("metric.good", &[])).await?,
        Some(fingerprint(&described("metric.good", "fine")))
    );
    assert_ne!(fingerprint(&bad), fingerprint(&incoming("metric.bad")));
    c.forget(vec![c.fence("metric.good", &[])]).await
}

#[tokio::test]
async fn the_fence_reopens_after_a_failure_so_the_next_batch_retries() -> TestResult {
    ou_testkit::trace_everything();
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&stored(NAME)).await?;
    c.fail_updates(true).await?;

    c.fenced(&[described(NAME, "Duration")]).await;
    assert_eq!(c.live_row(NAME).await?.description, some(""));
    assert_eq!(c.valkey_get(&c.fence(NAME, &[])).await?, None);

    c.fail_updates(false).await?;
    c.fenced(&[described(NAME, "Duration")]).await;
    assert_eq!(c.live_row(NAME).await?.description, some("Duration"));
    c.forget(vec![c.fence(NAME, &[])]).await
}

#[tokio::test]
async fn failed_fences_are_released_together() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    let names = ["fail.metric.a", "fail.metric.b", "fail.metric.c"];
    for name in names {
        c.stored(&stored(name)).await?;
    }
    c.fail_updates(true).await?;
    let batch: Vec<MetricTypeEntry> = names.iter().map(|name| described(name, name)).collect();

    c.fenced(&batch).await;

    for name in names {
        assert_eq!(c.valkey_get(&c.fence(name, &[])).await?, None, "{name}");
        assert_eq!(c.live_row(name).await?.description, some(""), "{name}");
    }
    // Released from the memo too: the next batch reconciles every one.
    c.fail_updates(false).await?;
    c.fenced(&batch).await;
    for name in names {
        assert_eq!(c.live_row(name).await?.description, some(name), "{name}");
    }
    c.forget(names.iter().map(|name| c.fence(name, &[])).collect())
        .await
}

#[tokio::test]
async fn a_failure_with_valkey_gone_is_retried_by_the_next_batch() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&stored(NAME)).await?;
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let gone = ValkeyCacheBackend::connect(&url).await?;
    gone.client().quit().await?;
    let batch = [described(NAME, "Duration")];

    // Nothing claimed, the reconcile fails, and there is no fence to release.
    c.fail_updates(true).await?;
    c.index(Some(&gone), &batch).await;
    assert_eq!(c.live_row(NAME).await?.description, some(""));

    c.fail_updates(false).await?;
    c.index(Some(&gone), &batch).await;
    assert_eq!(c.live_row(NAME).await?.description, some("Duration"));
    Ok(())
}

// --- first contact and the create race ---

#[tokio::test]
async fn creates_the_row_when_none_exists() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    let a = c.service("a").await?;
    let generation = format!(
        "{METRIC_TYPE_CATALOG_GENERATION_NAMESPACE}-{}",
        c.project_id
    );

    c.fenced(&[MetricTypeEntry {
        service_ids: vec![a.clone()],
        ..described(NAME, "Duration")
    }])
    .await;

    let row = c.live_row(NAME).await?;
    assert_eq!(
        (row.description, row.unit, row.is_monotonic, row.temporality),
        (some("Duration"), some(""), None, None)
    );
    assert_eq!(row.services, std::slice::from_ref(&a));
    // The project's catalog cache moves on, as MetricTypeService.onCreateSuccess moves it.
    assert!(c.valkey_get(&generation).await?.is_some());
    c.forget(vec![c.fence(NAME, &[a])]).await
}

#[tokio::test]
async fn a_created_row_carries_the_counter_semantics_the_batch_says() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);

    c.unfenced(&[MetricTypeEntry {
        unit: some("By"),
        is_monotonic: Some(false),
        aggregation_temporality: some("Cumulative"),
        ..incoming("system.memory.usage")
    }])
    .await;

    let row = c.live_row("system.memory.usage").await?;
    assert_eq!(
        (row.description, row.unit, row.is_monotonic, row.temporality),
        (some(""), some("By"), Some(false), some("Cumulative"))
    );
    c.forget(Vec::new()).await
}

#[tokio::test]
async fn a_create_without_valkey_still_creates_the_row() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);

    c.unfenced(&[described(NAME, "Duration")]).await;

    assert_eq!(c.live_row(NAME).await?.description, some("Duration"));
    Ok(())
}

#[tokio::test]
async fn a_lost_create_race_reconciles_against_the_winning_row() -> TestResult {
    ou_testkit::trace_everything();
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    let a = c.service("a").await?;
    // Another worker's create of the same metric, not committed yet: this
    // batch finds no row, and its insert waits on the unique index.
    let mut winner = c.pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO "MetricType" ("projectId", name, description, unit, version, "createdAt", "updatedAt") VALUES ($1::uuid, $2, '', '', 1, $3::timestamptz, $3::timestamptz)"#,
    )
    .bind(&c.project_id)
    .bind(NAME)
    .bind(OLD)
    .execute(&mut *winner)
    .await?;

    let batch = [MetricTypeEntry {
        service_ids: vec![a.clone()],
        ..described(NAME, "Duration")
    }];
    let commit_once_waited_on = async {
        wait_for_a_lock_wait(&c.pool).await?;
        winner.commit().await?;
        Ok::<(), AnyError>(())
    };
    let ((), committed) = tokio::join!(c.fenced(&batch), commit_once_waited_on);
    committed?;

    let row = c.live_row(NAME).await?;
    assert_eq!(row.description, some("Duration"));
    assert!(row.is_written);
    assert_eq!(row.services, std::slice::from_ref(&a));
    c.forget(vec![c.fence(NAME, &[a])]).await
}

#[tokio::test]
async fn a_create_failure_with_no_winner_is_reported_and_its_fence_released() -> TestResult {
    let (logged, _guard) = Logged::start();
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    // A deleted row still holds the name in the unique index; no live row wins.
    sqlx::query(
        r#"INSERT INTO "MetricType" ("projectId", name, description, unit, version, "deletedAt") VALUES ($1::uuid, $2, '', '', 1, now())"#,
    )
    .bind(&c.project_id)
    .bind(NAME)
    .execute(&c.pool)
    .await?;

    c.fenced(&[described(NAME, "Duration")]).await;

    assert_eq!(c.row(NAME).await?, None);
    assert_eq!(
        logged
            .with("failed to reconcile metric \"http.server.duration\"")
            .len(),
        1
    );
    assert_eq!(c.valkey_get(&c.fence(NAME, &[])).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_service_of_another_project_fails_the_create() -> TestResult {
    let (logged, _guard) = Logged::start();
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    let elsewhere = Uuid::new_v4().to_string();

    c.unfenced(&[MetricTypeEntry {
        service_ids: vec![elsewhere],
        ..described(NAME, "Duration")
    }])
    .await;

    assert_eq!(c.row(NAME).await?, None);
    assert_eq!(logged.with("failed to reconcile metric").len(), 1);
    Ok(())
}

/// Waits until a statement of the database waits on a lock.
async fn wait_for_a_lock_wait(pool: &PgPool) -> Result<(), AnyError> {
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await?;
        if waiting > 0 {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("no statement waited on the other create".into())
}

// --- pipelined batch fencing for multi-metric batches ---

#[tokio::test]
async fn a_batch_claims_every_fence_with_its_own_jittered_ttl() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    let batch: Vec<MetricTypeEntry> = (0..20)
        .map(|i| described(&format!("memo.metric.{i}"), &format!("Metric {i}")))
        .collect();
    for metric in &batch {
        c.stored(&stored(&metric.name)).await?;
    }

    c.fenced(&batch).await;

    let mut ttls = Vec::new();
    for metric in &batch {
        assert_eq!(
            c.live_row(&metric.name).await?.description,
            metric.description
        );
        let fence = c.fence(&metric.name, &[]);
        assert_eq!(c.valkey_get(&fence).await?, Some(fingerprint(metric)));
        let ttl: i64 = c.valkey.client().ttl(&fence).await?;
        ttls.push(ttl);
    }
    let low = i64::try_from(METRIC_TYPE_FENCE_TTL_SECONDS)? - 5;
    assert!(ttls.iter().all(|ttl| (low..=375).contains(ttl)), "{ttls:?}");

    // Repeated, the batch is the memo's: nothing is reconciled again.
    for metric in &batch {
        sqlx::query(r#"UPDATE "MetricType" SET description = '' WHERE "projectId" = $1::uuid AND name = $2"#)
            .bind(&c.project_id)
            .bind(&metric.name)
            .execute(&c.pool)
            .await?;
    }
    c.fenced(&batch).await;
    for metric in &batch {
        assert_eq!(c.live_row(&metric.name).await?.description, some(""));
    }
    c.forget(batch.iter().map(|m| c.fence(&m.name, &[])).collect())
        .await
}

// --- a container stats receiver's percent ---

#[tokio::test]
async fn a_container_percent_stored_as_a_fraction_is_corrected_once() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    for name in ["container.cpu.utilization", "container.memory.percent"] {
        c.stored(&Stored {
            unit: Some("1"),
            ..stored(name)
        })
        .await?;
    }
    c.record_writes().await?;

    for name in ["container.cpu.utilization", "container.memory.percent"] {
        c.unfenced(&[MetricTypeEntry {
            unit: some("%"),
            ..incoming(name)
        }])
        .await;
        assert_eq!(c.live_row(name).await?.unit, some("%"), "{name}");
    }
    assert_eq!(c.writes().await?, ["set unit", "set unit"]);
    c.forget(Vec::new()).await
}

#[tokio::test]
async fn a_project_s_first_container_metric_is_created_with_percent() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);

    c.unfenced(&[MetricTypeEntry {
        unit: some("%"),
        ..incoming("container.memory.percent")
    }])
    .await;

    assert_eq!(
        c.live_row("container.memory.percent").await?.unit,
        some("%")
    );
    c.forget(Vec::new()).await
}

#[tokio::test]
async fn a_kubernetes_batch_after_the_docker_one_does_not_take_the_unit_back() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&Stored {
        unit: Some("1"),
        ..stored("container.cpu.utilization")
    })
    .await?;
    c.record_writes().await?;
    let docker = MetricTypeEntry {
        unit: some("%"),
        ..incoming("container.cpu.utilization")
    };
    let kubernetes = MetricTypeEntry {
        unit: some("1"),
        ..incoming("container.cpu.utilization")
    };

    // However the batches interleave, it settles on "%" with one write.
    for batch in [&kubernetes, &docker, &kubernetes, &docker, &kubernetes] {
        c.unfenced(std::slice::from_ref(batch)).await;
    }

    assert_eq!(c.writes().await?, ["set unit"]);
    assert_eq!(
        c.live_row("container.cpu.utilization").await?.unit,
        some("%")
    );
    Ok(())
}

#[tokio::test]
async fn a_kubernetes_only_project_keeps_1_for_its_cores() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    c.stored(&Stored {
        unit: Some("1"),
        ..stored("container.cpu.utilization")
    })
    .await?;
    c.record_writes().await?;

    c.unfenced(&[MetricTypeEntry {
        unit: some("1"),
        ..incoming("container.cpu.utilization")
    }])
    .await;

    assert_eq!(c.writes().await?, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn every_other_metric_s_unit_changes_as_it_always_did() -> TestResult {
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    let cases = [
        ("container.cpu.utilization", "%", "ns"),
        ("system.cpu.utilization", "%", "1"),
        ("http.server.duration", "%", "1"),
    ];
    for (name, stored_unit, _) in cases {
        c.stored(&Stored {
            unit: Some(stored_unit),
            ..stored(name)
        })
        .await?;
    }

    for (name, _, incoming_unit) in cases {
        c.unfenced(&[MetricTypeEntry {
            unit: some(incoming_unit),
            ..incoming(name)
        }])
        .await;
        assert_eq!(c.live_row(name).await?.unit, some(incoming_unit), "{name}");
    }
    Ok(())
}

// --- what the fence is made of, as Node makes it ---

#[test]
fn fence_keys_are_node_s() {
    let project = "11111111-1111-4111-8111-111111111111";
    assert_eq!(
        fence_key(project, NAME, &[]),
        "metric-type:11111111-1111-4111-8111-111111111111:http.server.duration:da39a3ee5e6b4b0d3255bfef95601890afd80709"
    );
    // The services are sorted before they are hashed.
    let services = [
        "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".to_string(),
        "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".to_string(),
    ];
    assert_eq!(
        fence_key(project, NAME, &services),
        "metric-type:11111111-1111-4111-8111-111111111111:http.server.duration:f61481f7dc077745015443205c831f581fe500de"
    );
}

#[test]
fn fingerprints_are_node_s() {
    // Printed by Node's own expression on the same metrics.
    assert_eq!(
        fingerprint(&incoming(NAME)),
        "f010633d6ddda7751277cd2fcfc8a5145cf1dec5"
    );
    assert_eq!(
        fingerprint(&MetricTypeEntry {
            unit: some("ms"),
            is_monotonic: Some(true),
            aggregation_temporality: some("Cumulative"),
            ..described(NAME, "Duration")
        }),
        "001519942af932286bea82a48b1f17408cdbc71a"
    );
    assert_eq!(
        fingerprint(&MetricTypeEntry {
            unit: some("%"),
            is_monotonic: Some(false),
            ..described(NAME, "")
        }),
        "e35bde5436c0bae247f4ec0b51ab41c666838977"
    );
    assert_eq!(
        fingerprint(&described(
            NAME,
            "Line \"one\"\\\n\u{1} é 😀 \u{2028}\u{7f}/"
        )),
        "39f011c3d1e7f527804d0b7501cbbce9ef36aa00"
    );
    // The services and the name are the key's, not the fingerprint's.
    assert_eq!(
        fingerprint(&MetricTypeEntry {
            service_ids: vec!["a".to_string()],
            ..incoming("other")
        }),
        fingerprint(&incoming(NAME))
    );
}

#[test]
fn a_fence_s_ttl_is_lengthened_by_up_to_a_quarter() {
    assert_eq!(with_jitter(0), 0);
    for _ in 0..1_000 {
        let ttl = with_jitter(METRIC_TYPE_FENCE_TTL_SECONDS);
        assert!((300..=375).contains(&ttl), "{ttl}");
    }
    assert_eq!(with_jitter(1), 2);
}

/// `#21759`: indexing a batch of metrics from a new service attaches the new service to all
/// existing metrics in one batch without reading previously attached `MetricTypeService` rows,
/// and isolates a bad service ID on one metric so the other metrics still attach cleanly.
#[tokio::test]
async fn batch_attaches_new_service_across_many_metrics_with_many_existing_services() -> TestResult
{
    let c = ou_testkit::or_skip!(Catalog::start().await?);
    let existing_services = [
        c.service("svc-existing-1").await?,
        c.service("svc-existing-2").await?,
        c.service("svc-existing-3").await?,
    ];
    let mut names = Vec::new();
    for i in 0..10 {
        let name = format!("batch.perf.metric.{i}");
        c.stored(&Stored {
            services: &existing_services,
            ..stored(&name)
        })
        .await?;
        names.push(name);
    }

    let fresh_service = c.service("svc-fresh").await?;
    let batch: Vec<MetricTypeEntry> = names
        .iter()
        .map(|name| MetricTypeEntry {
            service_ids: vec![fresh_service.clone()],
            ..incoming(name)
        })
        .collect();
    c.unfenced(&batch).await;

    for name in &names {
        let attached = c.live_row(name).await?.services;
        assert_eq!(attached.len(), existing_services.len() + 1, "{name}");
        assert!(attached.contains(&fresh_service), "{name}: {attached:?}");
    }

    // One metric with a nonexistent service UUID triggers batch fallback so the remaining
    // metrics in the same batch still attach their valid new service.
    let another_service = c.service("svc-another").await?;
    let missing_service = uuid::Uuid::new_v4().to_string();
    let mut mixed = vec![MetricTypeEntry {
        service_ids: vec![missing_service],
        ..incoming(&names[0])
    }];
    mixed.push(MetricTypeEntry {
        service_ids: vec![another_service.clone()],
        ..incoming(&names[1])
    });
    c.unfenced(&mixed).await;
    assert!(c
        .live_row(&names[1])
        .await?
        .services
        .contains(&another_service));
    Ok(())
}
