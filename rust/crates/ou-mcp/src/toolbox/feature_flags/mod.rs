//! `query_feature_flag_impact` (`Common/Server/Utils/AI/Toolbox/FeatureFlagTools.ts`, #13214):
//! how each OpenTelemetry `feature_flag.*` variant fared against its flag's baseline - span
//! error rate, p99 latency, exceptions per span and RUM sessions with an error - in a window of
//! at most 7 days. It only reads: the spans and exceptions of the services the caller may read,
//! the RUM sessions only when they may read those too, and the services' names as they may read
//! them.

use std::collections::HashMap;

use ou_ai::feature_flags::attributes::Verdict;
use ou_ai::feature_flags::cohorts::{self, Request, ServiceFilter};
use ou_ai::feature_flags::format::{
    citation_title, comparison_row, nothing_found, DEFAULT_FLAG_LIMIT, MAX_FLAG_LIMIT,
};
use ou_analytics_api::scope::TelemetryServiceFilter;
use serde_json::json;

use super::args::Args;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{text, Page, Reader};
use super::serialize::{serialize_rows, serialize_text, Row, HIDE_ALL};
use super::ToolOutput;
use crate::caller::parse_node_uuid;

/// The names of the services `ids` are, by id, of those the caller may read
/// (`readCallerServiceNames`): none when they cannot be read.
async fn service_names(read: Reader<'_>, ids: &[String]) -> HashMap<String, String> {
    let ids: Vec<&String> = ids
        .iter()
        .filter(|id| parse_node_uuid(id).is_some())
        .collect();
    if ids.is_empty() {
        return HashMap::new();
    }
    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    match read
        .records(
            "Service",
            json!({ "projectId": read.project_id(), "_id": { "_type": "Includes", "value": ids } }),
            json!({ "_id": true, "name": true }),
            json!({}),
            Page::first(limit),
        )
        .await
    {
        Ok(services) => services
            .iter()
            .filter_map(|service| {
                Some((text(service, "_id")?.to_lowercase(), text(service, "name")?))
            })
            .collect(),
        Err(error) => {
            tracing::debug!(error = %error.message, "the services of feature flags were not named");
            HashMap::new()
        }
    }
}

/// The services a read scope lets the caller read, as the cohorts' reads narrow to them.
fn filter_of(filter: TelemetryServiceFilter) -> ServiceFilter {
    ServiceFilter {
        service_ids: filter.service_ids,
        excluded_service_ids: filter.excluded_service_ids,
    }
}

/// `query_feature_flag_impact`: each flag of each service the caller may read, its variants
/// compared - the regressions first - in the last hour, or the window asked for.
pub(super) async fn query_feature_flag_impact(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let window = args.time_range(1, 7)?;
    let service_id = args.string("serviceId");
    let flag_key = args.string("flagKey");
    let only_regressions = args.boolean("onlyRegressions") == Some(true);
    let limit =
        usize::try_from(args.number("limit", DEFAULT_FLAG_LIMIT, 1, MAX_FLAG_LIMIT)).unwrap_or(1);

    // The services whose spans the caller may read, of them the one asked about; and the RUM
    // applications' sessions only when the caller may read those too.
    let analytics = read.analytics()?;
    let (project_id, span_scope) = analytics
        .read_scope_of(read.credential()?, "SpanItemV3")
        .await?;
    let requested = service_id.map(|id| vec![id.to_owned()]);
    let spans = filter_of(span_scope.to_service_filter(requested.as_deref(), None));
    let rum = match analytics
        .read_scope_of(read.credential()?, "RumSessionV1")
        .await
    {
        Ok((_, scope)) => Some(filter_of(
            scope.to_service_filter(requested.as_deref(), None),
        )),
        Err(_) => None,
    };

    let cohorts = cohorts::read(
        &analytics.client,
        &Request {
            project_id: &project_id,
            start: window.start,
            end: window.end,
            spans,
            rum,
            flag_key,
        },
    )
    .await?;
    let names = service_names(read, &cohorts.service_ids()).await;
    let compared = cohorts.compare(&names, 1.0);

    let mut comparisons = compared.comparisons;
    if only_regressions {
        comparisons.retain(|comparison| comparison.verdict == Verdict::Regression);
    }
    let found = comparisons.len();
    comparisons.truncate(limit);
    let mut result = match comparisons.is_empty() {
        true => serialize_text(&nothing_found(flag_key, only_regressions), 0),
        false => {
            let rows: Vec<Row> = comparisons.iter().map(comparison_row).collect();
            serialize_rows(&rows, HIDE_ALL)
        }
    };
    result.is_truncated |= found > comparisons.len() || compared.truncated_flags;
    Ok(ToolOutput::of(
        result,
        citation_title(&comparisons),
        CitationTarget::page("Traces"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_ai::feature_flags::attributes::{compare_variants, CompareInput, VariantMetrics};
    use ou_ai::feature_flags::format::{counted, round_percent};

    fn cohort(variant: &str, spans: u64, errors: u64, p99: f64) -> VariantMetrics {
        VariantMetrics {
            variant: variant.to_owned(),
            span_count: spans,
            error_span_count: errors,
            p99_latency_ms: p99,
            ..VariantMetrics::default()
        }
    }

    #[test]
    fn a_flag_is_one_row_of_its_verdict_its_worst_variant_and_every_variant() {
        let mut suspect = cohort("on", 100, 20, 400.0);
        suspect.sample_trace_id = Some("0af7651916cd43dd8448eb211c80319c".to_owned());
        suspect.rum_session_count = Some(3);
        let comparison = compare_variants(CompareInput {
            flag_key: "checkout-v2".to_owned(),
            variants: vec![cohort("off", 200, 2, 100.0), suspect],
            provider_name: Some("LaunchDarkly".to_owned()),
            service_id: Some("d5555555-5555-4555-8555-555555555555".to_owned()),
            service_name: Some("checkout".to_owned()),
            sensitivity_multiplier: 1.0,
        });
        let row = comparison_row(&comparison);
        assert_eq!(
            row.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
            vec![
                "flagKey",
                "service",
                "serviceId",
                "provider",
                "verdict",
                "baselineVariant",
                "suspectVariant",
                "signals",
                "reasons",
                "errorRateBaselinePercent",
                "errorRateSuspectPercent",
                "p99BaselineMs",
                "p99SuspectMs",
                "sampleTraceId",
                "variantCount",
                "variants",
                "explanation",
            ]
        );
        // As the agent reads it: numbers as JavaScript writes them, the variants in Node's order.
        let written = serialize_rows(&[row], HIDE_ALL).text;
        for part in [
            "flagKey=checkout-v2 | service=checkout | ",
            " | provider=LaunchDarkly | verdict=regression | baselineVariant=off | suspectVariant=on | signals=[\"error_rate\",\"p99_latency\"] | ",
            " | errorRateBaselinePercent=1 | errorRateSuspectPercent=20 | p99BaselineMs=100 | p99SuspectMs=400 | ",
            " | variantCount=2 | variants=[{\"variant\":\"off\",\"spans\":200,\"errors\":2,\"errorRatePercent\":1,\"p99Ms\":100,\"exceptions\":0,\"exceptionRatePercent\":0},{\"variant\":\"on\",\"spans\":100,\"errors\":20,\"errorRatePercent\":20,\"p99Ms\":400,\"exceptions\":0,\"exceptionRatePercent\":0,\"rumSessions\":3,\"rumErrorSessions\":0}] | ",
        ] {
            assert!(written.contains(part), "{part} is not in {written}");
        }
    }

    #[test]
    fn what_is_said_when_nothing_is_found_names_what_was_asked() {
        assert_eq!(
            nothing_found(Some("checkout-v2"), true),
            "No feature flag telemetry found for \"checkout-v2\" in the selected time range."
        );
        assert_eq!(
            nothing_found(None, true),
            "No feature-flag-induced regressions detected in the selected time range."
        );
        assert_eq!(
            nothing_found(None, false),
            "No OpenTelemetry feature_flag.* telemetry found in the selected time range."
        );
        assert_eq!(counted(1, "flag", "flags"), "1 flag");
        assert_eq!(counted(0, "regression", "regressions"), "0 regressions");
        assert_eq!(round_percent(1, 3), 33.33);
        assert_eq!(round_percent(5, 0), 0.0);
    }
}
