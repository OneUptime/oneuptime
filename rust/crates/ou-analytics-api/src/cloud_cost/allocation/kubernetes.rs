//! What each namespace of a Kubernetes cluster cost, month by month
//! (`KubernetesCostAllocationService.readNamespaceShares`): what a shared group that holds the
//! cluster's nodes is split by.

use super::place::{place_cost, CostFacts};
use super::split::MonthWeights;
use crate::caller::caller_of;
use crate::cloud_cost::days::{day_start, CostWindow};
use crate::cloud_cost::numbers::sum_of;
use crate::cloud_cost::reader::{json_number, json_text};
use crate::cloud_cost::rules::Rule;
use crate::read_scope::{PgResourceScopeStore, ReadScopes};
use crate::scope::{authorize_and_scope_query, OperationKind};
use crate::AnalyticsApiError;
use chrono::{Duration, NaiveDate};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, StatementGenerator,
};
use ou_db_pg::InteractionProps;
use ou_schema_ir::find_ch_table;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The table the cluster's cost engine's figures are kept in.
const KUBERNETES_COST_TABLE: &str = "KubernetesCostAllocationV1";

/// What one namespace, with the labels a view reads of it, cost in one month
/// (`KubernetesNamespaceShare`).
#[derive(Debug, Clone, PartialEq)]
pub struct NamespaceShare {
    /// The month's first day.
    pub month: NaiveDate,
    /// The namespace; the cost engine's own (`__idle__`) start with two underscores.
    pub namespace: String,
    /// The labels asked for.
    pub labels: BTreeMap<String, String>,
    /// What it cost.
    pub amount: f64,
}

fn texts_of(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|text| json_text(Some(text)))
        .collect()
}

/// What each namespace of a cluster cost in the months of `window`, read as `props` may read
/// the cluster's costs, with the labels `label_keys` names of it: a pod's own labels would
/// make every pod a row of its own.
pub async fn read_namespace_shares(
    client: &ClickHouseClient,
    pool: &PgPool,
    props: &InteractionProps,
    project_id: &str,
    cluster_id: &str,
    window: CostWindow,
    label_keys: &[String],
) -> Result<Vec<NamespaceShare>, AnalyticsApiError> {
    let table = find_ch_table(KUBERNETES_COST_TABLE).ok_or_else(|| {
        AnalyticsApiError::Internal(format!("{KUBERNETES_COST_TABLE} missing from Schema-IR"))
    })?;
    let caller = ReadScopes::new(Arc::new(PgResourceScopeStore::new(pool.clone())))
        .scope_to_table(caller_of(props), table, OperationKind::Read)
        .await?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), Value::from(project_id));
    query.insert("kubernetesClusterId".to_string(), Value::from(cluster_id));
    let columns: Vec<String> = ["windowStart", "namespace", "totalCost", "labels"]
        .iter()
        .map(ToString::to_string)
        .collect();
    authorize_and_scope_query(&caller, table, OperationKind::Read, &mut query, &columns)?;
    let scoped =
        StatementGenerator::new(table, client.database()).to_where_statement(&query, None)?;

    let keys = if label_keys.is_empty() {
        vec![String::new()]
    } else {
        label_keys.to_vec()
    };
    let mut statement = Statement::from_sql("SELECT toString(toStartOfMonth(toDate(windowStart, 'UTC'))) AS shareMonth, namespace AS shareNamespace, mapKeys(sliceLabels) AS shareKeys, mapValues(sliceLabels) AS shareValues, sum(totalCost) AS shareAmount FROM (SELECT windowStart, namespace, totalCost, mapFilter((k, v) -> has(");
    statement.push_text_array_param(&keys, ParamOptions::hex());
    statement.push_sql(", k), labels) AS sliceLabels FROM ");
    statement.push_identifier(client.database());
    statement.push_sql(".");
    statement.push_identifier(KUBERNETES_COST_TABLE);
    statement.push_sql(" WHERE TRUE");
    statement.append(&scoped);
    statement.push_sql(" AND windowStart >= ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(day_start(window.start)),
    );
    statement.push_sql(" AND windowStart < ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(day_start(window.last_day + Duration::days(1))),
    );
    statement.push_sql(" AND retentionDate >= now()) GROUP BY shareMonth, shareNamespace, shareKeys, shareValues ORDER BY shareMonth, shareNamespace LIMIT 100000");
    let rows = client
        .query_statement_json_values(
            &statement,
            &QuerySettings {
                max_execution_time_secs: Some(60),
                ..QuerySettings::background()
            },
        )
        .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let month =
                NaiveDate::parse_from_str(&json_text(row.get("shareMonth")), "%Y-%m-%d").ok()?;
            Some(NamespaceShare {
                month,
                namespace: json_text(row.get("shareNamespace")),
                labels: texts_of(row.get("shareKeys"))
                    .into_iter()
                    .zip(texts_of(row.get("shareValues")))
                    .collect(),
                amount: json_number(row.get("shareAmount")),
            })
        })
        .collect())
}

/// A Kubernetes split's weights, month by month (`toKubernetesWeights`): each group's share of
/// the cluster's namespaces' costs, a namespace's part going to the first group whose rules
/// match it - the namespace, and its labels read as a cost's tags. Idle capacity, and the
/// parts no group or a shared one takes, stay with the shared group.
pub fn namespace_weights(
    shares: &[NamespaceShare],
    groups: &[&[Rule]],
    is_shared: impl Fn(usize) -> bool,
    cluster_id: &str,
) -> MonthWeights {
    let mut months: BTreeMap<NaiveDate, Vec<&NamespaceShare>> = BTreeMap::new();
    for share in shares {
        months.entry(share.month).or_default().push(share);
    }
    let mut weights = MonthWeights::new();
    for (month, shares) in months {
        let total = sum_of(shares.iter().map(|share| share.amount));
        if total <= 0.0 {
            continue;
        }
        let of_month = weights.entry(month).or_default();
        for share in shares {
            if share.namespace.starts_with("__") || share.amount <= 0.0 {
                continue;
            }
            let facts = CostFacts {
                tags: share.labels.clone(),
                kubernetes_cluster_id: cluster_id.to_string(),
                kubernetes_namespace: share.namespace.clone(),
                ..CostFacts::default()
            };
            for part in place_cost(groups, &facts) {
                if let Some(group) = part.group.filter(|group| !is_shared(*group)) {
                    *of_month.entry(group).or_insert(0.0) += share.amount * part.share / total;
                }
            }
        }
    }
    weights
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_cost::rules::read_rules;
    use serde_json::json;

    #[test]
    fn a_namespaces_part_goes_to_the_group_its_labels_match() {
        let month = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap_or_default();
        let share = |namespace: &str, team: Option<&str>, amount: f64| NamespaceShare {
            month,
            namespace: namespace.to_string(),
            labels: team
                .map(|team| ("team".to_string(), team.to_string()))
                .into_iter()
                .collect(),
            amount,
        };
        let rules = |conditions: Value| {
            read_rules(Some(&json!([{ "conditions": conditions }]))).unwrap_or_default()
        };
        let payments = rules(json!([
            {"field": "tag", "operator": "is", "key": "team", "values": ["payments"]}
        ]));
        let platform = rules(json!([
            {"field": "kubernetesNamespace", "operator": "startsWith", "values": ["kube-"]}
        ]));
        let nodes = rules(json!([
            {"field": "service", "operator": "is", "values": ["EC2"]}
        ]));
        let weights = namespace_weights(
            &[
                share("checkout", Some("Payments"), 30.0),
                share("kube-system", None, 20.0),
                share("nobody", None, 10.0),
                share("__idle__", None, 40.0),
            ],
            &[&payments, &platform, &nodes],
            |group| group == 2,
            "cluster",
        );
        assert_eq!(
            weights,
            MonthWeights::from([(month, BTreeMap::from([(0, 0.3), (1, 0.2)]))])
        );
    }
}
