//! What the platform answers some of OneUptime AI's reads with ([`PlatformAnswers`]): whether a
//! data table is fresh, what it is built from and what is built from it, and which addresses,
//! domains and hashes the project's threat feeds list. They are the answers of the Dashboard's
//! own pages, for the person who asks, or for whoever may read what a run of OneUptime's own
//! writes.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_ai::shared_tool_reads::{PlatformAnswers, TableAnswer, TablesAsked, ThreatListing};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::DbError;
use serde_json::Value;
use uuid::Uuid;

use crate::data_observability::lineage::answer::{answer_about_lineage, format_lineage_answer};
use crate::data_observability::lineage::types::{read_lineage_depth, DEFAULT_DATA_LINEAGE_DEPTH};
use crate::data_observability::lineage::LineageDesk;
use crate::data_observability::read_scope::ReadScope;
use crate::data_observability::table_answer::answer_about_tables;
use crate::security_threat_intel_lookup::{
    best_indicator_by_matched_value, find_active_indicators_by_values, ActiveIndicator,
};

/// The platform's answers.
#[derive(Debug, Clone, Copy, Default)]
pub struct DashboardAnswers;

/// What a feed says of the value an indicator of its matches.
fn listing(indicator: ActiveIndicator) -> ThreatListing {
    let value = indicator.matched_value().to_string();
    ThreatListing {
        range: (indicator.indicator_value != value).then_some(indicator.indicator_value),
        value,
        feed: indicator.feed_name,
        indicator: match indicator.indicator_name.is_empty() {
            true => indicator.indicator_type,
            false => indicator.indicator_name,
        },
        confidence: indicator.confidence,
    }
}

#[async_trait]
impl PlatformAnswers for DashboardAnswers {
    async fn listed_by_threat_feeds(
        &self,
        clickhouse: &ClickHouseClient,
        project_id: Uuid,
        values: &[String],
        now: DateTime<Utc>,
    ) -> Result<Vec<ThreatListing>, String> {
        let indicators =
            find_active_indicators_by_values(clickhouse, &project_id.to_string(), values, now)
                .await?;
        Ok(best_indicator_by_matched_value(&indicators)
            .into_iter()
            .map(listing)
            .collect())
    }

    async fn table_freshness(&self, asked: TablesAsked<'_>) -> Result<Vec<TableAnswer>, DbError> {
        let scope = ReadScope::of_props(asked.service, asked.project_id, asked.props)?;
        let answers = answer_about_tables(
            asked.service,
            asked.pool,
            &scope,
            asked.reference,
            asked.now,
        )
        .await?;
        let text = |answer: &Value, key: &str| answer[key].as_str().unwrap_or_default().to_string();
        Ok(answers
            .iter()
            .map(|answer| TableAnswer {
                data_asset_id: text(answer, "dataAssetId"),
                table: text(answer, "table"),
                answer: text(answer, "answer"),
            })
            .collect())
    }

    async fn table_lineage(
        &self,
        asked: TablesAsked<'_>,
        depth: Option<&Value>,
    ) -> Result<Vec<TableAnswer>, DbError> {
        let scope = ReadScope::of_props(asked.service, asked.project_id, asked.props)?;
        let desk = LineageDesk {
            service: asked.service,
            pool: asked.pool,
            scope: &scope,
        };
        let depth = read_lineage_depth(depth, DEFAULT_DATA_LINEAGE_DEPTH);
        let answers = answer_about_lineage(&desk, asked.reference, depth, asked.now).await?;
        Ok(answers
            .into_iter()
            .map(|answer| TableAnswer {
                answer: format_lineage_answer(&answer, asked.now),
                data_asset_id: answer.data_asset_id.unwrap_or_default(),
                table: answer.name,
            })
            .collect())
    }
}
