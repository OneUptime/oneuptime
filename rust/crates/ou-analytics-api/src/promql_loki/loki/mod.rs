//! Loki / LogQL parser, OTel label sanitizer, pipeline executor, evaluator, and HTTP API v1.

mod eval;
mod http;
mod labels;
mod lists;
mod parser;
mod pipeline;
mod source;
mod windows;

pub use labels::{detect_logql_level, label_name_of_attribute, to_logql_label_name};
pub use parser::{parse_logql, LogMetricFn, LogPipeline, LogQLExpr};
pub use pipeline::{LineFilterOp, LogLineFilter, LogPipelineStage};
pub use source::build_logql_where_sql;

pub(super) use http::{
    loki_buildinfo, loki_eval_error_response, loki_query, loki_query_range, loki_text_error,
};
pub(super) use lists::{loki_label_values, loki_labels, loki_series};
#[cfg(test)]
pub(super) use pipeline::parse_logfmt_pairs;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::promql_loki::loki::labels::logql_labels_of;
    use crate::promql_loki::loki::parser::{parse_logql_ast, LogQLAst};
    use crate::promql_loki::loki::pipeline::{
        parse_logql_bytes, parse_logql_duration_secs, room_for_lines, run_log_unwrap,
        run_rich_pipeline, series_of,
    };
    use crate::promql_loki::LabelMap;
    use ou_config::TextRoom;
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn otel_label_sanitization_and_detected_level_match_node() {
        assert_eq!(
            label_name_of_attribute("resource.service.name"),
            "service_name"
        );
        assert_eq!(label_name_of_attribute("http.method"), "http_method");
        assert_eq!(label_name_of_attribute("123bad-key"), "_123bad_key");
        assert_eq!(to_logql_label_name("a.b-c"), "a_b_c");

        for (number, text, level) in [
            (Some(1), None, "trace"),
            (Some(8), None, "debug"),
            (Some(9), None, "info"),
            (Some(13), Some("INFO"), "warn"),
            (Some(17), None, "error"),
            (Some(21), None, "fatal"),
            (Some(24), None, "fatal"),
            (None, Some("WARNING"), "warn"),
            (Some(0), Some(" Err "), "error"),
            (Some(25), Some("notice"), "info"),
            (None, Some("CRITICAL"), "critical"),
            (None, Some("ALERT"), "critical"),
            (None, Some("EMERG"), "critical"),
            // Neither a number nor a word Loki knows.
            (None, Some("audit"), "unknown"),
            (Some(0), Some(""), "unknown"),
            (None, None, "unknown"),
        ] {
            assert_eq!(
                detect_logql_level(number, text),
                level,
                "{number:?} {text:?}"
            );
        }

        // Own attribute overrides resource.* attribute with same sanitized name.
        let attrs = json!({
            "resource.service.name": "from-resource",
            "service.name": "from-log",
            "http.status_code": "502"
        });
        let labels = logql_labels_of(attrs.as_object(), Some(13), Some("WARNING"));
        assert_eq!(
            labels.get("service_name").map(String::as_str),
            Some("from-log")
        );
        assert_eq!(
            labels.get("http_status_code").map(String::as_str),
            Some("502")
        );
        assert_eq!(
            labels.get("detected_level").map(String::as_str),
            Some("warn")
        );
    }

    #[test]
    fn all_lines_of_a_query_share_the_room_for_what_is_made_of_them(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let name = "a".repeat(10_000);
        let nested = json!({ name: { "x": 1, "y": 2, "z": "of three" } }).to_string();
        for (stages, line) in [
            (r#"| line_format "{{.path}}{{.path}}{{.path}}""#, "a line"),
            ("| json", nested.as_str()),
            ("| logfmt", "level=info ".repeat(3_000).as_str()),
        ] {
            let LogQLAst::Logs(sel) = parse_logql_ast(&format!(r#"{{env="prod"}} {stages}"#))?
            else {
                return Err("expected Logs".into());
            };
            let labels = BTreeMap::from([("path".to_string(), "p".repeat(10_000))]);
            let room = TextRoom::of_megabytes(1);
            let made = |room| {
                run_rich_pipeline(&sel.stages, line.to_string(), labels.clone(), room)
                    .map(|line| line.is_some())
            };
            // Each line makes some 30,000 bytes.
            for _ in 0..20 {
                assert_eq!(made(&room), Ok(true), "{stages}");
            }
            assert!((0..30).any(|_| made(&room).is_err()), "{stages}");
        }
        Ok(())
    }

    #[test]
    fn the_labels_a_query_keeps_share_the_room_of_its_lines() {
        let labels = |series: usize| -> LabelMap {
            let label = |n| (format!("label{n}"), series.to_string());
            (0..100).map(label).collect()
        };
        let room = TextRoom::of_megabytes(1);
        let mut kept: BTreeMap<String, (LabelMap, Vec<usize>)> = BTreeMap::new();
        let mut keep = |series: usize| {
            series_of(&mut kept, labels(series), &room).map(|logs| logs.push(series))
        };
        // The labels of each are some 20,000 bytes in memory. One more log of a series that is
        // kept takes none.
        for series in (0..40).chain([7; 100]) {
            assert_eq!(keep(series), Ok(()), "{series}");
        }
        assert!((40..80).any(|series| keep(series).is_err()));
        let of_seven = kept.values().find(|(kept, _)| *kept == labels(7));
        assert_eq!(of_seven.map(|(_, logs)| logs.len()), Some(101));
    }

    #[test]
    fn a_line_whose_values_do_not_fit_into_memory_is_not_read(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let objects = vec![r#"{"a":1}"#; 400_000].join(",");
        for (parser, error, line) in [
            (
                "json",
                "JSONParserErr",
                format!(r#"{{"list":[{objects}]}}"#),
            ),
            ("logfmt", "LogfmtParserErr", "a=1 ".repeat(1_600_000)),
        ] {
            let LogQLAst::Logs(sel) = parse_logql_ast(&format!(r#"{{env="prod"}} | {parser}"#))?
            else {
                return Err("expected Logs".into());
            };
            let made = run_rich_pipeline(&sel.stages, line, LabelMap::new(), &room_for_lines())?;
            let (_, labels) = made.ok_or("the line is left out")?;
            let expected = [
                ("__error__", error),
                (
                    "__error_details__",
                    "the values of the line would take over 256 MB of memory",
                ),
            ];
            let labels: Vec<(&str, &str)> = labels
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str()))
                .collect();
            assert_eq!(labels, expected);
        }
        Ok(())
    }

    #[test]
    fn full_logql_parser_and_pipeline_stages_match_node() -> Result<(), Box<dyn std::error::Error>>
    {
        // Duration & bytes parsers
        assert_eq!(parse_logql_duration_secs("1.5s"), Some(1.5));
        assert_eq!(parse_logql_duration_secs("250ms"), Some(0.25));
        assert_eq!(parse_logql_duration_secs("1h30m"), Some(5400.0));
        assert_eq!(parse_logql_bytes("1KiB"), Some(1024.0));
        assert_eq!(parse_logql_bytes("20MB"), Some(20_000_000.0));

        // Binary metric expr, nested aggs, offset, all 6 newly added range aggs, unwrap duration/bytes + post-unwrap filter
        for q in [
            r#"sum(rate({service_name="api"} |= "error" [5m])) / sum(rate({service_name="api"}[5m]))"#,
            r#"sum by (service_name) (avg by (service_name, detected_level) (rate({service_name="api"}[5m] offset 5m)))"#,
            r#"absent_over_time({service_name="api"}[5m])"#,
            r#"first_over_time({service_name="api"} | json | unwrap duration(took) | __error__="" [5m])"#,
            r#"last_over_time({service_name="api"} | logfmt | unwrap bytes(size) [5m])"#,
            r#"stddev_over_time({service_name="api"} | json | unwrap latency [5m])"#,
            r#"stdvar_over_time({service_name="api"} | json | unwrap latency [5m])"#,
            r#"quantile_over_time(0.95, {service_name="api"} | json | unwrap duration_seconds(took) [5m])"#,
            r#"{service_name="api"} |= "error" or "fatal" | decolorize | json | duration > 1s and size >= 1KiB and status >= 500 | drop debug_id | keep service_name, status"#,
        ] {
            let parsed = parse_logql_ast(q)?;
            assert!(
                matches!(parsed, LogQLAst::Logs(_) | LogQLAst::Metric(_)),
                "{q}"
            );
        }

        // Pipeline execution: or-line filter, decolorize, json, typed compare (duration/bytes/num), drop/keep
        let LogQLAst::Logs(sel) = parse_logql_ast(
            r#"{service_name="api"} |= "error" or "fatal" | decolorize | json | duration > 500ms and size >= 1KiB and status >= 500 | drop extra"#,
        )?
        else {
            return Err("expected Logs".into());
        };
        let line = "\x1b[31m{\"msg\":\"fatal crash\",\"duration\":\"1.2s\",\"size\":\"2KiB\",\"status\":503,\"extra\":\"x\"}\x1b[0m".to_string();
        let base = BTreeMap::from([("service_name".to_string(), "api".to_string())]);
        let (out_line, out_labels) = run_rich_pipeline(&sel.stages, line, base, &room_for_lines())?
            .ok_or("expected line to match pipeline")?;
        assert!(!out_line.contains('\x1b'));
        assert!(!out_labels.contains_key("extra"));
        assert_eq!(out_labels.get("status").map(String::as_str), Some("503"));

        // Unwrap duration + post-unwrap `__error__=""` drops invalid duration lines cleanly!
        let LogQLAst::Metric(m) = parse_logql_ast(
            r#"avg_over_time({service_name="api"} | json | unwrap duration(took) | __error__="" [5m])"#,
        )?
        else {
            return Err("expected Metric".into());
        };
        let unwrap = m.ranges[0].unwrap.as_ref().ok_or("expected unwrap")?;
        let ok_lbls = BTreeMap::from([
            ("service_name".to_string(), "api".to_string()),
            ("took".to_string(), "250ms".to_string()),
        ]);
        let (val, rem) = run_log_unwrap(unwrap, ok_lbls).ok_or("expected ok unwrap")?;
        assert!((val - 0.25).abs() < 1e-9);
        assert!(!rem.contains_key("took"));

        let bad_lbls = BTreeMap::from([
            ("service_name".to_string(), "api".to_string()),
            ("took".to_string(), "not-a-duration".to_string()),
        ]);
        assert!(
            run_log_unwrap(unwrap, bad_lbls).is_none(),
            "post-unwrap __error__=\"\" must drop SampleExtractionErr lines"
        );
        Ok(())
    }
}
