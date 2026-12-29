//! Home overview data-observability attention candidates and ranking.

use super::*;

#[derive(Debug)]
pub(in super::super) struct DataAttentionCandidate {
    pub(in super::super) kind: &'static str,
    pub(in super::super) name: String,
    pub(in super::super) where_text: Option<String>,
    pub(in super::super) message: Option<String>,
    pub(in super::super) overdue_by_seconds: i64,
    pub(in super::super) since: Option<DateTime<Utc>>,
    pub(in super::super) data_store_id: Option<String>,
    pub(in super::super) data_asset_id: Option<String>,
    pub(in super::super) data_pipeline_id: Option<String>,
    pub(in super::super) data_check_id: Option<String>,
    pub(in super::super) data_product_id: Option<String>,
    pub(in super::super) data_reconciliation_id: Option<String>,
}

impl DataAttentionCandidate {
    pub(in super::super) fn kind_rank(&self) -> usize {
        DATA_ATTENTION_KIND_ORDER
            .iter()
            .position(|k| *k == self.kind)
            .unwrap_or(DATA_ATTENTION_KIND_ORDER.len())
    }

    pub(in super::super) fn to_json(&self) -> Value {
        json!({
            "kind": self.kind,
            "name": self.name,
            "where": self.where_text,
            "message": self.message,
            "overdueBySeconds": self.overdue_by_seconds,
            "since": self.since.map(|dt| dt.to_rfc3339()),
            "dataStoreId": self.data_store_id,
            "dataAssetId": self.data_asset_id,
            "dataPipelineId": self.data_pipeline_id,
            "dataCheckId": self.data_check_id,
            "dataProductId": self.data_product_id,
            "dataReconciliationId": self.data_reconciliation_id,
            "alert": Value::Null,
        })
    }
}

pub(super) struct DataObservabilityAttentionRows {
    pub(super) failed_stores: Vec<PgRow>,
    pub(super) late_tables: Vec<PgRow>,
    pub(super) failed_pipelines: Vec<PgRow>,
    pub(super) late_pipelines: Vec<PgRow>,
    pub(super) stopped_pipelines: Vec<PgRow>,
    pub(super) checks: Vec<PgRow>,
    pub(super) late_products: Vec<PgRow>,
    pub(super) reconciliations: Vec<PgRow>,
}

struct AttentionScope<'a> {
    project_id: &'a str,
    root: &'a InteractionProps,
    asset_props: &'a InteractionProps,
    pipeline_props: &'a InteractionProps,
    check_props: &'a InteractionProps,
    now: DateTime<Utc>,
}

async fn fetch_data_observability_attention_rows(
    service: &PgService,
    scope: &AttentionScope<'_>,
) -> Result<DataObservabilityAttentionRows, DbError> {
    let &AttentionScope {
        project_id,
        root,
        asset_props,
        pipeline_props,
        check_props,
        now,
    } = scope;
    let late_before = (now - ChronoDuration::seconds(1)).to_rfc3339();
    let now_iso = now.to_rfc3339();
    let retired_before =
        (now - ChronoDuration::seconds(DATA_OBSERVABILITY_RETIRED_PIPELINE_SECS)).to_rfc3339();
    let retired_before_gt_or_null = (now
        - ChronoDuration::seconds(DATA_OBSERVABILITY_RETIRED_PIPELINE_SECS)
        - ChronoDuration::milliseconds(1))
    .to_rfc3339();

    let stores_table = db_table("DataStore")?;
    let assets_table = db_table("DataAsset")?;
    let pipelines_table = db_table("DataPipeline")?;
    let checks_table = db_table("DataCheck")?;
    let products_table = db_table("DataProduct")?;
    let reconciliations_table = db_table("DataReconciliation")?;
    let dismissed = dismissed_data_issues(service, project_id).await;

    let stores_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("kind", json!(true)),
        ("tableHealthMessage", json!(true)),
        ("tableHealthAttemptedAt", json!(true)),
        ("tableHealthCollectedAt", json!(true)),
        ("connectionString", json!(true)),
        ("scanProbeId", json!(true)),
        ("cloudConnectionId", json!(true)),
        ("watchedPaths", json!(true)),
        ("tableHealthDatabaseServerId", json!(true)),
    ]);
    let assets_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("assetKey", json!(true)),
        ("dataStoreId", json!(true)),
        ("dataStoreName", json!(true)),
        ("lastChangedAt", json!(true)),
        ("lateAt", json!(true)),
    ]);
    let assets_sort = json_object([("lateAt", json!("ASC"))]);
    let failed_pipes_select = json_object([
        ("_id", json!(true)),
        ("jobName", json!(true)),
        ("jobNamespace", json!(true)),
        ("lastErrorMessage", json!(true)),
        ("lastFailureAt", json!(true)),
        ("lastRunStartedAt", json!(true)),
    ]);
    let late_pipes_select = json_object([
        ("_id", json!(true)),
        ("jobName", json!(true)),
        ("jobNamespace", json!(true)),
        ("lateAt", json!(true)),
        ("lastRunStartedAt", json!(true)),
    ]);
    let stopped_pipes_select = json_object([
        ("_id", json!(true)),
        ("jobName", json!(true)),
        ("jobNamespace", json!(true)),
        ("circuitBreakerStoppedAt", json!(true)),
    ]);
    let checks_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("health", json!(true)),
        ("lastRunMessage", json!(true)),
        ("lastRunAt", json!(true)),
        ("dataAssetId", json!(true)),
        ("dataStoreId", json!(true)),
    ]);
    let products_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("statusChangedAt", json!(true)),
        ("dataAsOf", json!(true)),
    ]);
    let reconciliations_select = json_object([
        ("_id", json!(true)),
        ("name", json!(true)),
        ("status", json!(true)),
        ("statusMessage", json!(true)),
        ("statusChangedAt", json!(true)),
        ("comparedAt", json!(true)),
    ]);

    let (
        failed_stores,
        late_tables,
        failed_pipelines,
        late_pipelines,
        stopped_pipelines,
        checks,
        late_products,
        reconciliations,
    ) = tokio::try_join!(
        service.find_by(
            stores_table,
            json_object([
                ("projectId", json!(project_id)),
                ("isArchived", json!(false)),
                ("isTableHealthEnabled", json!(true)),
                ("tableHealthStatus", json!("Failed")),
                (
                    "kind",
                    includes_value(DATA_OBSERVABILITY_COUNTED_STORE_KINDS)
                ),
                dismissed.left_out(AttentionKind::CollectionFailed),
            ]),
            Some(&stores_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_FAILED_STORES,
            root,
            false,
        ),
        service.find_by(
            assets_table,
            json_object([
                ("projectId", json!(project_id)),
                ("isDropped", json!(false)),
                (
                    "lateAt",
                    json!({ "_type": "LessThanOrEqual", "value": late_before })
                ),
                dismissed.left_out(AttentionKind::TableLate),
            ]),
            Some(&assets_select),
            Some(&assets_sort),
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            asset_props,
            false,
        ),
        service.find_by(
            pipelines_table,
            json_object([
                ("projectId", json!(project_id)),
                (
                    "lastRunState",
                    includes_value(DATA_OBSERVABILITY_FAILED_RUN_STATES)
                ),
                (
                    "lastRunStartedAt",
                    json!({ "_type": "GreaterThanOrNull", "value": retired_before_gt_or_null }),
                ),
                ("circuitBreakerStoppedAt", json!({ "_type": "IsNull" })),
                dismissed.left_out(AttentionKind::PipelineFailed),
            ]),
            Some(&failed_pipes_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            pipeline_props,
            false,
        ),
        service.find_by(
            pipelines_table,
            json_object([
                ("projectId", json!(project_id)),
                (
                    "lateAt",
                    json!({ "_type": "LessThanOrEqual", "value": now_iso })
                ),
                (
                    "lastRunStartedAt",
                    json!({ "_type": "GreaterThanOrEqual", "value": retired_before }),
                ),
                (
                    "lastRunState",
                    json!({
                        "_type": "IncludesNoneOrNull",
                        "value": DATA_OBSERVABILITY_FAILED_RUN_STATES
                    }),
                ),
                ("circuitBreakerStoppedAt", json!({ "_type": "IsNull" })),
                dismissed.left_out(AttentionKind::PipelineLate),
            ]),
            Some(&late_pipes_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            pipeline_props,
            false,
        ),
        service.find_by(
            pipelines_table,
            json_object([
                ("projectId", json!(project_id)),
                (
                    "circuitBreakerStoppedAt",
                    json!({ "_type": "GreaterThanOrEqual", "value": retired_before }),
                ),
                dismissed.left_out(AttentionKind::PipelineStopped),
            ]),
            Some(&stopped_pipes_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            pipeline_props,
            false,
        ),
        service.find_by(
            checks_table,
            json_object([
                ("projectId", json!(project_id)),
                ("dataReconciliationId", json!({ "_type": "IsNull" })),
                (
                    "health",
                    includes_value(DATA_OBSERVABILITY_ATTENTION_CHECK_HEALTHS)
                ),
                dismissed.left_out(AttentionKind::CheckFailing),
            ]),
            Some(&checks_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            check_props,
            false,
        ),
        service.find_by(
            products_table,
            json_object([
                ("projectId", json!(project_id)),
                ("status", json!("Late")),
                dismissed.left_out(AttentionKind::DataProductLate),
            ]),
            Some(&products_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            root,
            false,
        ),
        service.find_by(
            reconciliations_table,
            json_object([
                ("projectId", json!(project_id)),
                ("status", includes_value(&["Drifted", "Failed"])),
                dismissed.left_out(AttentionKind::ReconciliationDrifted),
            ]),
            Some(&reconciliations_select),
            None,
            0,
            DATA_OBSERVABILITY_MAX_ATTENTION_RECORDS,
            root,
            false,
        ),
    )?;

    Ok(DataObservabilityAttentionRows {
        failed_stores: failed_stores.rows,
        late_tables: late_tables.rows,
        failed_pipelines: failed_pipelines.rows,
        late_pipelines: late_pipelines.rows,
        stopped_pipelines: stopped_pipelines.rows,
        checks: checks.rows,
        late_products: late_products.rows,
        reconciliations: reconciliations.rows,
    })
}

pub(super) async fn collect_data_observability_attention_candidates(
    service: &PgService,
    project_id: &str,
    reads_all_assets: bool,
    asset_props: &InteractionProps,
    rows: &DataObservabilityAttentionRows,
    now: DateTime<Utc>,
) -> Result<Vec<DataAttentionCandidate>, DbError> {
    let assets_table = db_table("DataAsset")?;
    let mut items: Vec<DataAttentionCandidate> = Vec::new();

    for row in &rows.failed_stores {
        if !is_store_connected(row) {
            continue;
        }
        let store_id = row_id_of(row, "_id");
        if store_id.is_empty() {
            continue;
        }
        if !reads_all_assets {
            let readable = service
                .count_by(
                    assets_table,
                    json_object([
                        ("projectId", json!(project_id)),
                        ("dataStoreId", json!(&store_id)),
                    ]),
                    None,
                    asset_props,
                    false,
                )
                .await?
                .count;
            if readable == 0 {
                continue;
            }
        }
        items.push(DataAttentionCandidate {
            kind: "Collection Failed",
            name: row_str(row, "name").unwrap_or("Data store").to_string(),
            where_text: row_str(row, "kind").map(str::to_string),
            message: row_str(row, "tableHealthMessage").map(str::to_string),
            overdue_by_seconds: 0,
            since: row_timestamp(row, "tableHealthAttemptedAt")
                .or_else(|| row_timestamp(row, "tableHealthCollectedAt")),
            data_store_id: Some(store_id),
            data_asset_id: None,
            data_pipeline_id: None,
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &rows.failed_pipelines {
        let id = row_id_of(row, "_id");
        items.push(DataAttentionCandidate {
            kind: "Pipeline Failed",
            name: row_str(row, "jobName").unwrap_or("Pipeline").to_string(),
            where_text: row_str(row, "jobNamespace").map(str::to_string),
            message: row_str(row, "lastErrorMessage").map(str::to_string),
            overdue_by_seconds: 0,
            since: row_timestamp(row, "lastFailureAt")
                .or_else(|| row_timestamp(row, "lastRunStartedAt")),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: (!id.is_empty()).then_some(id),
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &rows.stopped_pipelines {
        let id = row_id_of(row, "_id");
        items.push(DataAttentionCandidate {
            kind: "Pipeline Stopped",
            name: row_str(row, "jobName").unwrap_or("Pipeline").to_string(),
            where_text: row_str(row, "jobNamespace").map(str::to_string),
            message: None,
            overdue_by_seconds: 0,
            since: row_timestamp(row, "circuitBreakerStoppedAt"),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: (!id.is_empty()).then_some(id),
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &rows.checks {
        let id = row_id_of(row, "_id");
        let asset_id = row_id_of(row, "dataAssetId");
        let health = row_str(row, "health").unwrap_or_default();
        let kind = if health == "Could Not Run" {
            "Check Could Not Run"
        } else {
            "Check Failing"
        };
        items.push(DataAttentionCandidate {
            kind,
            name: row_str(row, "name").unwrap_or("Check").to_string(),
            where_text: None,
            message: row_str(row, "lastRunMessage").map(str::to_string),
            overdue_by_seconds: 0,
            since: row_timestamp(row, "lastRunAt"),
            data_store_id: None,
            data_asset_id: (!asset_id.is_empty()).then_some(asset_id),
            data_pipeline_id: None,
            data_check_id: (!id.is_empty()).then_some(id),
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &rows.reconciliations {
        let id = row_id_of(row, "_id");
        let status = row_str(row, "status").unwrap_or_default();
        let kind = if status == "Failed" {
            "Reconciliation Could Not Run"
        } else {
            "Reconciliation Drifted"
        };
        items.push(DataAttentionCandidate {
            kind,
            name: row_str(row, "name").unwrap_or("Reconciliation").to_string(),
            where_text: None,
            message: row_str(row, "statusMessage").map(str::to_string),
            overdue_by_seconds: 0,
            since: row_timestamp(row, "statusChangedAt")
                .or_else(|| row_timestamp(row, "comparedAt")),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: None,
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: (!id.is_empty()).then_some(id),
        });
    }

    for row in &rows.late_products {
        let id = row_id_of(row, "_id");
        items.push(DataAttentionCandidate {
            kind: "Data Product Late",
            name: row_str(row, "name").unwrap_or("Data product").to_string(),
            where_text: None,
            message: None,
            overdue_by_seconds: 0,
            since: row_timestamp(row, "statusChangedAt").or_else(|| row_timestamp(row, "dataAsOf")),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: None,
            data_check_id: None,
            data_product_id: (!id.is_empty()).then_some(id),
            data_reconciliation_id: None,
        });
    }

    for row in &rows.late_tables {
        let id = row_id_of(row, "_id");
        let store_id = row_id_of(row, "dataStoreId");
        let late_at = row_timestamp(row, "lateAt");
        let overdue = late_at
            .map(|at| (now - at).num_seconds().max(0))
            .unwrap_or(0);
        items.push(DataAttentionCandidate {
            kind: "Table Late",
            name: row_str(row, "name")
                .or_else(|| row_str(row, "assetKey"))
                .unwrap_or("Table")
                .to_string(),
            where_text: row_str(row, "dataStoreName").map(str::to_string),
            message: None,
            overdue_by_seconds: overdue,
            since: row_timestamp(row, "lastChangedAt").or(late_at),
            data_store_id: (!store_id.is_empty()).then_some(store_id),
            data_asset_id: (!id.is_empty()).then_some(id),
            data_pipeline_id: None,
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    for row in &rows.late_pipelines {
        let id = row_id_of(row, "_id");
        let late_at = row_timestamp(row, "lateAt");
        let overdue = late_at
            .map(|at| (now - at).num_seconds().max(0))
            .unwrap_or(0);
        items.push(DataAttentionCandidate {
            kind: "Pipeline Late",
            name: row_str(row, "jobName").unwrap_or("Pipeline").to_string(),
            where_text: row_str(row, "jobNamespace").map(str::to_string),
            message: None,
            overdue_by_seconds: overdue,
            since: late_at.or_else(|| row_timestamp(row, "lastRunStartedAt")),
            data_store_id: None,
            data_asset_id: None,
            data_pipeline_id: (!id.is_empty()).then_some(id),
            data_check_id: None,
            data_product_id: None,
            data_reconciliation_id: None,
        });
    }

    Ok(items)
}

pub(in super::super) async fn read_data_observability_attention_items(
    service: &PgService,
    project_id: &str,
    props: &InteractionProps,
    principal: &CallerPrincipal,
    now: DateTime<Utc>,
) -> Result<(Vec<Value>, u64), DbError> {
    if !has_data_observability_read(principal) {
        return Err(DbError::NotAuthorized(
            "You do not have permission to read Data Observability.".to_string(),
        ));
    }
    let root = InteractionProps::root();
    let reads_all_assets = principal.reads_every_record_of("DataAsset");
    let asset_props = if reads_all_assets { &root } else { props };
    let pipeline_props = if principal.reads_every_record_of("DataPipeline") {
        &root
    } else {
        props
    };
    let check_props = if principal.reads_every_record_of("DataCheck") {
        &root
    } else {
        props
    };

    let rows = fetch_data_observability_attention_rows(
        service,
        &AttentionScope {
            project_id,
            root: &root,
            asset_props,
            pipeline_props,
            check_props,
            now,
        },
    )
    .await?;

    let mut items = collect_data_observability_attention_candidates(
        service,
        project_id,
        reads_all_assets,
        asset_props,
        &rows,
        now,
    )
    .await?;

    items.sort_by(|a, b| {
        a.kind_rank()
            .cmp(&b.kind_rank())
            .then_with(|| b.overdue_by_seconds.cmp(&a.overdue_by_seconds))
            .then_with(|| match (a.since, b.since) {
                (Some(sa), Some(sb)) => sa.cmp(&sb),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| a.name.cmp(&b.name))
    });

    let count = items.len() as u64;
    let top = items
        .into_iter()
        .take(HOME_ATTENTION_LIST_LIMIT)
        .map(|item| item.to_json())
        .collect();
    Ok((top, count))
}
