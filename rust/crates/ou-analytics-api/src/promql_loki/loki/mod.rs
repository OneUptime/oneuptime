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

pub(super) use http::{
    loki_buildinfo, loki_eval_error_response, loki_query, loki_query_range, loki_text_error,
};
pub(super) use lists::{loki_label_values, loki_labels, loki_series};
#[cfg(test)]
pub(super) use pipeline::parse_logfmt_pairs;

/// Why `query` is no LogQL, if it is none.
#[cfg(any(test, feature = "testkit"))]
pub fn check_logql(query: &str) -> Result<(), String> {
    parser::parse_logql_ast(query).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::promql_loki::loki::labels::logql_labels_of;
    use crate::promql_loki::loki::parser::{parse_logql_ast, LogMetricFn, LogQLAst};
    use crate::promql_loki::loki::pipeline::{
        parse_logql_bytes, parse_logql_duration_secs, room_for_lines, run_log_unwrap,
        run_rich_pipeline, series_of,
    };
    use crate::promql_loki::promql_parser::RichPromExpr;
    use crate::promql_loki::{Grouping, LabelMap, PromAggOp};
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
    fn a_line_is_made_of_texts_of_its_labels_and_of_itself(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let labels = [("level", "error"), ("http_method", "GET")];
        let labels: LabelMap = labels
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .into();
        for (template, made) in [
            (
                r#"{"level":"{{.level}}"} {{ .http_method }}"#,
                r#"{"level":"error"} GET"#,
            ),
            ("{{__line__}}, {{ __line__ }}", "a line, a line"),
            ("a {text} }} alone", "a {text} }} alone"),
            // As in Loki, a label that a line does not have is empty.
            ("[{{.user}}]", "[]"),
            ("", ""),
        ] {
            let query = format!("{{env=\"prod\"}} | line_format `{template}`");
            let LogQLAst::Logs(sel) = parse_logql_ast(&query)? else {
                return Err("expected Logs".into());
            };
            let line = "a line".to_string();
            let line = run_rich_pipeline(&sel.stages, line, labels.clone(), &room_for_lines());
            let line = line.map(|line| line.map(|(line, _)| line));
            assert_eq!(line, Ok(Some(made.to_string())), "{template}");
        }
        Ok(())
    }

    /// Whatever the documentation lists as not available is refused by its name, with what to
    /// write instead: a query that is read without it answers something else.
    #[test]
    fn a_part_of_a_query_that_is_not_read_is_named() {
        let template = |part: &str| {
            format!(
                "line_format reads {{{{.label}}}} and {{{{__line__}}}} only, and {part:?} is \
                 neither: write each label as {{{{.name}}}}."
            )
        };
        let every_field = |parser: &str, more: &str| {
            format!(
                "| {parser} with {more} is not supported yet: use | {parser}, which extracts \
                 every field."
            )
        };
        let names_only = |stage: &str| {
            format!(
                "| {stage} with a value is not supported yet: name the labels only, and write a \
                 line filter before | {stage}."
            )
        };
        let no_stage = |stage: &str| {
            format!(
                "| {stage} is not supported yet: use | json or | logfmt to extract labels, and \
                 | line_format \"{{{{.label}}}}\" to rewrite a line."
            )
        };
        let in_lines = "ip() line filters are not supported yet: search for the text of the \
                        addresses, such as |= \"10.0.0.\" for 10.0.0.0/24.";
        let in_labels = "ip() label filters are not supported yet: compare the label with the \
                         text of the addresses, such as addr=~\"10[.]0[.]0[.].+\" for \
                         10.0.0.0/24.";
        // A stage, and where in it the refusal points.
        for (stage, place, refusal) in [
            (
                "| line_format `{{.level | ToUpper}} {{.msg}}`",
                "`{{",
                template("{{.level | ToUpper}}"),
            ),
            (
                "| line_format `{{.msg}} {{ if .error }}failed{{ end }}`",
                "`{{",
                template("{{ if .error }}"),
            ),
            (
                "| line_format `{{.level }}{{- .msg }}`",
                "`{{",
                template("{{- .msg }}"),
            ),
            ("| line_format `{{level}}`", "`{{", template("{{level}}")),
            (
                "| line_format `{{.http.method}}`",
                "`{{",
                template("{{.http.method}}"),
            ),
            ("| line_format `{{}}`", "`{{", template("{{}}")),
            (
                "| line_format `took {{.duration`",
                "`took",
                "line_format's template has a {{ with no }}: \"{{.duration\".".to_string(),
            ),
            (
                r#"| json status="response.status""#,
                "status=",
                every_field("json", "named fields"),
            ),
            (
                r#"| logfmt status, took="duration""#,
                "status,",
                every_field("logfmt", "named fields"),
            ),
            (
                "| logfmt --strict",
                "--strict",
                every_field("logfmt", "flags"),
            ),
            (r#"| drop level="debug""#, "=\"debug", names_only("drop")),
            (
                r#"| drop user, level=~"debug|info""#,
                "=~",
                names_only("drop"),
            ),
            // Loki reads this as a value too, and not as a line filter.
            (r#"| keep level != "debug""#, "!=", names_only("keep")),
            (r#"|= ip("10.0.0.0/8")"#, "ip(", in_lines.to_string()),
            (
                r#"!= "health" or ip("10.0.0.0/8")"#,
                "ip(",
                in_lines.to_string(),
            ),
            (r#"| addr = ip("10.0.0.0/8")"#, "ip(", in_labels.to_string()),
            (
                r#"| level="error" or addr != ip("10.0.0.0/8")"#,
                "ip(",
                in_labels.to_string(),
            ),
            ("| pattern `<addr> <_>`", "pattern", no_stage("pattern")),
            ("| regexp `(?P<addr>.+)`", "regexp", no_stage("regexp")),
            ("| unpack", "unpack", no_stage("unpack")),
            (
                "| label_format severity=level",
                "label_format",
                no_stage("label_format"),
            ),
        ] {
            for query in [
                format!(r#"{{env="prod"}} {stage}"#),
                format!(r#"sum(count_over_time({{env="prod"}} {stage} [5m]))"#),
            ] {
                let column = query.find(place).map_or(0, |at| at + 1);
                let refusal = format!("parse error at line 1, col {column}: {refusal}");
                assert_eq!(parse_logql_ast(&query).err(), Some(refusal), "{query}");
            }
        }

        for query in [
            r#"{env="prod"} != "health" | json | drop user, level |= "error" or "fatal""#,
            r#"rate({env="prod"}[5m] | json offset 5m)"#,
            r#"rate({env="prod"} | logfmt | ip="10.0.0.1" [5m])"#,
        ] {
            assert!(parse_logql_ast(query).is_ok(), "{query}");
        }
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
    fn what_is_no_query_is_refused() {
        for query in [
            "",
            "{job=\"a\"} x",
            "bad_func({a=\"b\"}[5m])",
            "rate(x[1m])",
            "rate {a=\"b\"}",
            "rate {a=\"b\"}[1m])",
            "rate({a=\"b\"})",
            "rate({a=\"b\"}[1m",
            "rate({a=\"b\"}[1m)",
            "rate({a=\"b\"}[1m]",
            "rate({a=\"b\"}[1m]) x",
            "rate({a=\"b\"}[1m]) atan2 1",
            "sum {a=\"b\"}",
            "sum rate({a=\"b\"}[1m])",
            "sum(rate({a=\"b\"}[1m])",
            "sum(rate({a=\"b\"}[1m])) x",
            "topk(notnum, rate({a=\"b\"}[5m]))",
            "topk(5 rate({a=\"b\"}[5m]))",
            "{a=\"b\"} | env badop \"prod\"",
        ] {
            assert!(check_logql(query).is_err(), "{query}");
        }
    }

    #[test]
    fn a_metric_query_is_a_range_of_lines_within_what_is_made_of_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let query = r#"sum by (detected_level) (rate({level="error"} |= "500" [5m]))"#;
        let LogQLAst::Metric(summed) = parse_logql_ast(query)? else {
            return Err("a metric query".into());
        };
        assert!(matches!(
            summed.expr,
            RichPromExpr::Aggregation {
                op: PromAggOp::Sum,
                grouping: Some(Grouping::By(_)),
                param: None,
                ..
            }
        ));
        let [range] = &summed.ranges[..] else {
            return Err("one range".into());
        };
        assert_eq!((range.op, range.range_ms), (LogMetricFn::Rate, 300_000));

        let LogQLAst::Metric(plain) = parse_logql_ast(r#"count_over_time({service="api"}[1m])"#)?
        else {
            return Err("a metric query".into());
        };
        assert!(matches!(plain.expr, RichPromExpr::VectorSelector(_)));
        let [range] = &plain.ranges[..] else {
            return Err("one range".into());
        };
        assert_eq!(
            (range.op, range.range_ms),
            (LogMetricFn::CountOverTime, 60_000)
        );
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

    #[test]
    fn logql_metric_ranges_are_capped_and_deduplicated_and_logfmt_bare_keys_are_charged(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Identical range aggregations are deduplicated to one ClickHouse read.
        let dup_query = r#"sum by (env) (count_over_time({app="web"}[5m])) + sum by (level) (count_over_time({app="web"}[5m]))"#;
        let LogQLAst::Metric(parsed) = parse_logql_ast(dup_query)? else {
            return Err("expected Metric".into());
        };
        assert_eq!(parsed.ranges.len(), 1);

        // 2. More than 32 distinct range aggregations are refused at parse time.
        let distinct_33 = (0..33)
            .map(|i| format!(r#"count_over_time({{app="svc{i}"}}[5m])"#))
            .collect::<Vec<_>>()
            .join(" + ");
        let err = parse_logql_ast(&distinct_33)
            .err()
            .ok_or("expected >32 distinct range aggregations refusal")?;
        assert!(err.contains("more than 32 range aggregations"), "{err}");

        // 3. Balanced binary tree exceeding 128 total range references is refused at parse time.
        let mut tree = r#"count_over_time({app="web"}[5m])"#.to_string();
        for _ in 0..8 {
            tree = format!("({tree} + {tree})");
        }
        let err = parse_logql_ast(&tree)
            .err()
            .ok_or("expected >128 range references refusal")?;
        assert!(err.contains("more than 128 range aggregation"), "{err}");

        // 4. `| logfmt` on lines full of bare tokens (no `=`) still charges label memory.
        let LogQLAst::Logs(sel) = parse_logql_ast(r#"{app="web"} | logfmt"#)? else {
            return Err("expected Logs".into());
        };
        let bare_line = (0..4_000)
            .map(|i| format!("k{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let room = TextRoom::of_megabytes(1);
        let first = run_rich_pipeline(&sel.stages, bare_line.clone(), BTreeMap::new(), &room);
        assert!(first.is_ok(), "{first:?}");
        // Second line exceeds 1 MB because each distinct bare key charges LABEL_BYTES.
        let second = run_rich_pipeline(&sel.stages, bare_line, BTreeMap::new(), &room);
        assert!(
            second.is_err(),
            "bare-key logfmt tokens must charge shared memory room"
        );
        Ok(())
    }
}
