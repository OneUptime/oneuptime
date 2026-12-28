//! What the import check says of a PromQL query OneUptime AI wrote: Node's
//! `findPromQLImportProblem`, read with this server's parser and the
//! functions its evaluator runs.

use ou_analytics_api::promql_check::{
    fill_grafana_interval_macros, find_promql_import_problem, promql_function,
    query_does_not_parse, with_sample_values, GrafanaIntervalValues, GRAFANA_MACRO_CHECK_VALUES,
    PROMQL_FUNCTION_NAMES, QUERY_IS_RANGE_VECTOR,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The list a model is given is sorted as JavaScript sorts it, and each
/// function on it is one the parser reads a call to.
#[test]
fn the_functions_a_model_is_told_of_are_the_ones_the_engine_runs() -> TestResult {
    let mut sorted = PROMQL_FUNCTION_NAMES.to_vec();
    sorted.sort_unstable();
    assert_eq!(sorted, PROMQL_FUNCTION_NAMES);
    for name in PROMQL_FUNCTION_NAMES {
        assert!(promql_function(name).is_some(), "{name}");
    }
    for name in ["holt_winters", "present_over_time", "sort_by_label", "pi"] {
        assert!(PROMQL_FUNCTION_NAMES.contains(&name), "{name}");
    }
    assert!(promql_function("no_such_function").is_none());
    Ok(())
}

/// Grafana's interval macros are filled as Node fills them to check a query.
#[test]
fn the_interval_macros_are_filled_with_the_check_values() -> TestResult {
    let fill = |query: &str| fill_grafana_interval_macros(query, &GRAFANA_MACRO_CHECK_VALUES);
    assert_eq!(
        fill("rate(x[$__rate_interval]) / $__interval_ms"),
        "rate(x[60s]) / 15000"
    );
    assert_eq!(
        fill("avg_over_time(x[${__interval}])"),
        "avg_over_time(x[15s])"
    );
    assert_eq!(
        fill("$__range $__range_s $__range_ms $__rate_interval_ms"),
        "3600s 3600 3600000 60000"
    );
    // Not a macro: a longer name, a variable, a dollar on its own.
    assert_eq!(
        fill("$__intervalx $job $ ${__nope}"),
        "$__intervalx $job $ ${__nope}"
    );
    let values = GrafanaIntervalValues {
        interval_in_seconds: 30,
        rate_interval_in_seconds: 120,
        range_in_seconds: 60,
    };
    assert_eq!(
        fill_grafana_interval_macros("x[$__interval] offset $__range", &values),
        "x[30s] offset 60s"
    );
    Ok(())
}

/// A dashboard variable outside quotes is checked as a value it could take;
/// in quotes it stays.
#[test]
fn dashboard_variables_are_checked_as_values_they_could_take() -> TestResult {
    let none = |_: &str| None;
    assert_eq!(
        with_sample_values(r#"up{host="{{host}}"}"#, &none),
        r#"up{host="{{host}}"}"#
    );
    assert_eq!(
        with_sample_values("rate(x[{{window}}]) > {{threshold}}", &none),
        "rate(x[5m]) > 1"
    );
    assert_eq!(
        with_sample_values(r#"x{a="\"{{b}}"} * {{c}}"#, &none),
        r#"x{a="\"{{b}}"} * 1"#
    );
    let samples = |name: &str| match name {
        "window" => Some("30s".to_string()),
        "threshold" => Some("0.5".to_string()),
        _ => None,
    };
    assert_eq!(
        with_sample_values(
            "rate(x[{{window}}]) > {{threshold}} + x[{{threshold}}]",
            &samples
        ),
        "rate(x[30s]) > 0.5 + x[5m]"
    );
    Ok(())
}

/// A query is read once, and not once for each `{{` in it that nothing closes.
#[test]
fn many_open_braces_of_a_query_are_read_in_a_time_in_line_with_their_number() {
    let query = "{".repeat(1_000_000);
    assert_eq!(with_sample_values(&query, &|_: &str| None), query);
}

/// What a chart draws and a monitor compares passes: an instant vector or a
/// number, with its macros, variables and comparison.
#[test]
fn queries_this_server_runs_pass() -> TestResult {
    for query in [
        r#"sum by (job) (rate(http_requests_total{code=~"5.."}[5m])) / sum by (job) (rate(http_requests_total[5m]))"#,
        "avg(system_cpu_user) > 0.9",
        "rate(http_server_request_duration_count[$__rate_interval])",
        r#"sum(avg_over_time(system_cpu_user{host="{{host}}"}[$__interval]))"#,
        r#"histogram_quantile(0.95, sum by (le) (rate(http_server_request_duration_bucket[5m])))"#,
        "scalar(up)",
        "round(up, 0.1)",
        "hour()",
        r#"label_replace(up, "a", "$1", "b", "(.*)")"#,
        "topk(5, up)",
        "holt_winters(up[5m], 0.5, 0.5)",
        "present_over_time(up[5m])",
        "days_in_month()",
        r#"sort_by_label_desc(up, "job", "instance")"#,
        "sin(up) atan2 vector(pi())",
        "up offset 1h",
        "up @ end()",
        "1 > bool 2",
        "max_over_time(rate(http_requests_total[5m])[1h:1m])",
        "max_over_time(sum(rate(http_requests_total[$__rate_interval]))[$__range:$__interval])",
        "avg_over_time((up * 2)[{{window}}:] offset 1d)",
    ] {
        assert_eq!(find_promql_import_problem(query), None, "{query}");
    }
    Ok(())
}

/// What cannot be drawn or compared, or does not follow the parser's
/// rules, is refused in the words Node's import and parser use.
#[test]
fn queries_this_server_does_not_run_are_refused_in_node_words() -> TestResult {
    for range in [
        "http_requests_total[5m]",
        "rate(http_requests_total[5m])[1h:1m]",
    ] {
        assert_eq!(
            find_promql_import_problem(range).as_deref(),
            Some(QUERY_IS_RANGE_VECTOR),
            "{range}"
        );
    }
    for (query, words) in [
        (
            "rate(http_requests_total)",
            "Argument 1 of rate() must be a range vector, but it is an instant vector. Add a range, such as [5m], after the selector.",
        ),
        (
            "no_such_function(x[5m], 0.5, 0.5)",
            "Unknown function \"no_such_function\". The docs list every function OneUptime evaluates.",
        ),
        (
            "histogram_sum(x)",
            "histogram_sum() reads Prometheus native histograms, which OneUptime does not store. Read the histogram's _count, _sum and _bucket series instead, for example with histogram_quantile().",
        ),
        (
            "clamp_max(up)",
            "clamp_max() takes 2 arguments, but the query gives it 1.",
        ),
        (
            "round(up, 1, 2)",
            "round() takes at most 2 arguments, but the query gives it 3.",
        ),
        (
            r#"label_join(up, "a")"#,
            "label_join() takes at least 3 arguments, but the query gives it 2.",
        ),
        (
            "sum(up[5m])",
            "The expression in sum(...) must be an instant vector, but it is a range vector.",
        ),
        (
            "abs(up[1h:1m])",
            "Argument 1 of abs() must be an instant vector, but it is a range vector.",
        ),
        (
            "max_over_time(up[5m][1h:1m])",
            "A subquery ([range:step]) needs an instant vector before it, not a range vector.",
        ),
        (
            "max_over_time(time()[1h:1m])",
            "A subquery ([range:step]) needs an instant vector before it, not a scalar.",
        ),
        (
            "up[5m] + 1",
            "\"+\" works on numbers and instant vectors, not on a range vector.",
        ),
        (
            "1 > 2",
            "A comparison between two numbers needs the bool modifier: write \"> bool\".",
        ),
        (
            "up and 1",
            "\"and\" works between two instant vectors, not with a number.",
        ),
        (
            "clamp_max(up, up)",
            "Argument 2 of clamp_max() must be a scalar, but it is an instant vector.",
        ),
    ] {
        assert_eq!(
            find_promql_import_problem(query),
            Some(query_does_not_parse(words)),
            "{query}"
        );
    }
    let unparsed = find_promql_import_problem("sum(").unwrap_or_default();
    assert!(
        unparsed.starts_with("OneUptime's PromQL does not read this query: "),
        "{unparsed}"
    );
    Ok(())
}
