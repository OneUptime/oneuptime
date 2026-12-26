//! ClickHouse telemetry and security tool handlers on [`PgClickHouseToolExecutor`].

use super::*;
use crate::agentic::ToolExecutionOutcome;
use serde_json::{json, Value};

impl PgClickHouseToolExecutor {
    pub(super) async fn run_ch_select(&self, query: &ChSelectQuery) -> Result<Vec<Value>, String> {
        let Some(ch) = &self.clickhouse else {
            return Err(
                "ClickHouse query client is not configured for telemetry tool execution."
                    .to_string(),
            );
        };
        let sql = self.build_ch_select_sql(query).await?;
        ch.query_json_rows(&sql).await
    }

    pub(super) async fn tool_ch_threat_intel(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let values: Vec<String> = args
            .get("values")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("'{}'", ch_escape(&s.to_lowercase())))
                    .collect()
            })
            .unwrap_or_default();
        if values.is_empty() {
            return Ok(json_outcome(json!({ "indicators": [], "count": 0 }), 0));
        }
        let query = ChSelectQuery::new(
            "indicatorValue, argMax(indicatorType, version) AS indicatorType, \
             argMax(confidence, version) AS confidence, argMax(feedName, version) AS source",
            "ThreatIntelIndicatorItemV1",
            vec![format!("lowerUTF8(indicatorValue) IN ({})", values.join(","))],
            "GROUP BY feedId, indicatorValue, stixId \
             HAVING argMax(revoked, version) = false \
                AND argMax(retentionDate, version) >= now() \
                AND (argMax(validFrom, version) = toDateTime64(0, 9) OR argMax(validFrom, version) <= now()) \
                AND (argMax(validUntil, version) = toDateTime64(0, 9) OR argMax(validUntil, version) >= now()) \
             LIMIT 50",
        );
        let rows = self.run_ch_select(&query).await?;
        let n = rows.len();
        Ok(json_outcome(json!({ "indicators": rows, "count": n }), n))
    }
}
