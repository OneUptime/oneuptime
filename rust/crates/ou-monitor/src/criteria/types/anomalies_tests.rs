use super::*;
use crate::anomaly::count_stats::CountStats;
use crate::anomaly::count_window::CountBaseline;
use crate::anomaly::exception_history::ExceptionBaseline;
use crate::anomaly::payload::add_baselines;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What is normal for an hour that moves by `stddev` around `mean`.
fn moving(mean: f64, stddev: f64) -> HourBaseline {
    HourBaseline {
        sample_count: 120.0,
        mean,
        stddev,
        is_reliable: true,
        left_flat_history: false,
    }
}

/// What is normal for an hour that held one value, which what is judged has left.
fn held_at(value: f64) -> HourBaseline {
    HourBaseline {
        left_flat_history: true,
        ..moving(value, 0.0)
    }
}

/// `normal` for a query of a metric step in the hour `at` is in, over the default window.
fn of_query(
    query: usize,
    at: &str,
    normal: HourBaseline,
) -> Result<QueryBaseline, chrono::ParseError> {
    Ok(QueryBaseline {
        query,
        window: BaselineWindow {
            days: 14,
            min_samples: 5.0,
        },
        hour: JudgedHour::of(at.parse()?),
        normal: Normal::Known(normal),
    })
}

/// A metric check over the hour to 09:30 of 2026-12-23, a data point a minute, of the queries
/// "a" and "b" and a formula "c" that all have the data `points`.
fn metric_check(aggregation: &str, points: &[(&str, f64)], normal: &[QueryBaseline]) -> Value {
    let data: Vec<Value> = points
        .iter()
        .map(|(time, value)| {
            json!({ "timestamp": format!("2026-12-23T{time}:00.000Z"), "value": value })
        })
        .collect();
    let query = |alias: &str, metric: &str, unit: &str| {
        json!({
            "metricAliasData": { "metricVariable": alias, "legendUnit": unit },
            "metricQueryData": {
                "filterData": { "metricName": metric, "aggegationType": aggregation },
            },
        })
    };
    let mut check = json!({
        "metricViewConfig": {
            "queryConfigs": [query("a", "queue.size", "1"), query("b", "queue.age", "sec")],
            "formulaConfigs": [{ "metricAliasData": { "metricVariable": "c" } }],
        },
        "metricResult": [{ "data": data }, { "data": data }, { "data": data }],
        "startAndEndDate": {
            "startValue": "2026-12-23T08:30:00.000Z",
            "endValue": "2026-12-23T09:30:00.000Z",
        },
        "dataPointIntervalMs": 60_000,
    });
    add_baselines(&mut check, METRIC_BASELINES, normal);
    check
}

fn judge_metric(check: &Value, filter_type: &str, alias: &str, options: Value) -> Option<String> {
    judgement_of_metric(check, filter_type, alias, options).finding()
}

fn judgement_of_metric(
    check: &Value,
    filter_type: &str,
    alias: &str,
    options: Value,
) -> CheckJudgement {
    let mut filter = count_filter("Metric Value", filter_type, options);
    filter["metricMonitorOptions"]["metricAlias"] = json!(alias);
    judge_metric_filter(monitor_type::METRICS, check, &filter, false)
}

const HIGH: &str = "Anomalously High";
const LOW: &str = "Anomalously Low";
const EITHER: &str = "Anomalous";

#[test]
fn a_data_point_is_judged_by_what_is_normal_at_its_own_hour() -> TestResult {
    let normal = [
        of_query(0, "2026-12-23T08:00:00Z", moving(100.0, 5.0))?,
        of_query(0, "2026-12-23T09:00:00Z", moving(10.0, 2.0))?,
    ];
    let judge = |time: &str, value: f64, filter_type: &str| {
        let check = metric_check("Avg", &[(time, value)], &normal);
        judge_metric(&check, filter_type, "a", json!({}))
    };
    // A hundred is normal before nine and far too many after it.
    for (time, value, is_high, is_low) in [
        ("08:59", 100.0, false, false),
        ("09:01", 100.0, true, false),
        ("08:59", 10.0, false, true),
        ("09:01", 10.0, false, false),
        // The band is 85 to 115, its ends included.
        ("08:59", 115.0, false, false),
        ("08:59", 115.5, true, false),
        ("08:59", 85.0, false, false),
        ("08:59", 84.5, false, true),
    ] {
        let case = format!("{value} at {time}");
        assert_eq!(judge(time, value, HIGH).is_some(), is_high, "{case}");
        assert_eq!(judge(time, value, LOW).is_some(), is_low, "{case}");
        assert_eq!(
            judge(time, value, EITHER).is_some(),
            is_high || is_low,
            "{case}"
        );
    }
    // The first one that is out of its band is told of.
    let points = [("08:58", 101.0), ("08:59", 130.0), ("09:01", 40.0)];
    let check = metric_check("Avg", &points, &normal);
    assert_eq!(
        judge_metric(&check, HIGH, "a", json!({})).as_deref(),
        Some(
            "queue.size value 130 is 6.00σ above the same-hour baseline (mean 100, σ 5, 120 \
             samples over 14 days, sensitivity Medium)."
        )
    );
    // The same hour of the day before says nothing of today.
    let day_before = [of_query(0, "2026-12-22T09:00:00Z", moving(10.0, 2.0))?];
    let check = metric_check("Avg", &[("09:01", 1_000.0)], &day_before);
    assert_eq!(judge_metric(&check, HIGH, "a", json!({})), None);
    Ok(())
}

/// #17765: what is normal and cannot be read is not the same as what is normal and is met. Any
/// data point that is out of a range that is known is told of before.
#[test]
fn a_metric_whose_earlier_weeks_cannot_be_read_is_undecided() -> TestResult {
    let (eight, nine) = ("2026-12-23T08:00:00Z", "2026-12-23T09:00:00Z");
    let of_hour = |at: &str, normal: Normal<HourBaseline>| -> Result<_, chrono::ParseError> {
        Ok(QueryBaseline {
            normal,
            ..of_query(0, at, moving(10.0, 2.0))?
        })
    };
    let known = Normal::Known(moving(10.0, 2.0));
    let points = [("08:59", 10.0), ("09:01", 10.0)];
    let judge = |points: &[(&str, f64)], normal: &[QueryBaseline]| {
        judgement_of_metric(&metric_check("Avg", points, normal), EITHER, "a", json!({}))
    };
    for (at_eight, at_nine, judgement) in [
        (known, known, CheckJudgement::from(None)),
        (Normal::Unread, known, unread()),
        (known, Normal::Unread, unread()),
        (Normal::StillLearned, Normal::Unread, unread()),
        // What is still learned is not met, and says so when there is nothing else to say.
        (Normal::StillLearned, Normal::StillLearned, still_learned()),
        (Normal::StillLearned, known, CheckJudgement::from(None)),
    ] {
        let normal = [of_hour(eight, at_eight)?, of_hour(nine, at_nine)?];
        assert_eq!(judge(&points, &normal), judgement, "{normal:?}");
    }
    assert!(!unread().is_met && unread().is_unread);
    assert!(!still_learned().is_met && !still_learned().is_unread);
    let normal = [of_hour(eight, Normal::Unread)?, of_hour(nine, known)?];
    let is_out = judge(&[("08:59", 10.0), ("09:01", 50.0)], &normal);
    assert!(is_out.is_met && is_out.message.contains("value 50 is 20.00σ above"));
    // No data at all is what the condition says it is.
    assert_eq!(judge(&[], &normal), None.into());
    Ok(())
}

#[test]
fn an_hour_that_is_still_learned_judges_nothing() -> TestResult {
    let at = "2026-12-23T09:00:00Z";
    let learning = QueryBaseline {
        normal: Normal::StillLearned,
        ..of_query(0, at, moving(10.0, 2.0))?
    };
    // It held one value and holds it still: there is no spread to measure by.
    let unmoved = HourBaseline {
        left_flat_history: false,
        ..held_at(10.0)
    };
    let points = [("09:01", 1_000.0)];
    for normal in [vec![], vec![learning], vec![of_query(0, at, unmoved)?]] {
        let check = metric_check("Avg", &points, &normal);
        assert_eq!(
            judge_metric(&check, EITHER, "a", json!({})),
            None,
            "{normal:?}"
        );
    }
    // Off a value that was held for weeks is out of the band, by however little.
    let normal = [of_query(0, at, held_at(10.0))?];
    let judge = |value: f64, filter_type: &str| {
        let check = metric_check("Avg", &[("09:01", value)], &normal);
        judge_metric(&check, filter_type, "a", json!({}))
    };
    assert_eq!(judge(10.0, EITHER), None);
    assert_eq!(judge(11.0, LOW), None);
    assert_eq!(
        judge(11.0, HIGH).as_deref(),
        Some(
            "queue.size value 11 is above the same-hour baseline, which held at 10 for all 120 \
             samples over 14 days (sensitivity Medium)."
        )
    );
    assert!(judge(9.99, LOW).is_some_and(|text| text.contains("value 9.99 is below")));
    Ok(())
}

#[test]
fn a_total_that_is_still_growing_does_not_read_low() -> TestResult {
    let normal = [
        of_query(0, "2026-12-23T08:00:00Z", moving(100.0, 5.0))?,
        of_query(0, "2026-12-23T09:00:00Z", moving(100.0, 5.0))?,
    ];
    let is_low = |aggregation: &str, time: &str| {
        let check = metric_check(aggregation, &[(time, 1.0)], &normal);
        judge_metric(&check, LOW, "a", json!({})).is_some()
    };
    // The window starts at 08:30 and ends at 09:30.
    for (time, is_whole) in [
        ("08:29", false),
        ("08:30", true),
        ("09:28", true),
        ("09:29", false),
        ("09:30", false),
    ] {
        assert_eq!(is_low("Sum", time), is_whole, "Sum at {time}");
        assert_eq!(is_low("Count", time), is_whole, "Count at {time}");
        assert!(is_low("Avg", time), "Avg at {time}");
        assert!(is_low("Max", time), "Max at {time}");
    }
    // It can read high at any time: all it can do is grow.
    let check = metric_check("Sum", &[("09:29", 500.0)], &normal);
    assert!(judge_metric(&check, EITHER, "a", json!({})).is_some());
    Ok(())
}

#[test]
fn a_condition_judges_by_what_it_asks_for() -> TestResult {
    let at = "2026-12-23T09:00:00Z";
    let mut normal = vec![
        of_query(0, at, moving(500.0, 1.0))?,
        of_query(1, at, moving(10.0, 2.0))?,
    ];
    let points = [("09:01", 500.0)];
    let check = metric_check("Avg", &points, &normal);
    let judge = |alias: &str, options: Value| judge_metric(&check, HIGH, alias, options);
    assert_eq!(judge("a", json!({})), None);
    // The second query, with its unit.
    assert_eq!(
        judge("b", json!({ "sensitivity": "High" })).as_deref(),
        Some(
            "queue.age value 500 sec is 245.00σ above the same-hour baseline (mean 10 sec, σ 2 \
             sec, 120 samples over 14 days, sensitivity High)."
        )
    );
    // One the step does not have is the first.
    assert_eq!(judge("z", json!({})), None);
    // A formula has no history.
    assert_eq!(judge("c", json!({})), None);
    // What was read for another window or another number of samples does not answer.
    assert_eq!(judge("b", json!({ "windowDays": 30 })), None);
    assert_eq!(judge("b", json!({ "minSamples": 50 })), None);
    assert!(judge("b", json!({ "windowDays": 14, "minSamples": 5 })).is_some());
    normal[1].window = BaselineWindow {
        days: 30,
        min_samples: 50.0,
    };
    let check = metric_check("Avg", &points, &normal);
    let options = json!({ "windowDays": 30, "minSamples": 50 });
    let found = judge_metric(&check, HIGH, "b", options).ok_or("not found")?;
    assert!(found.contains("samples over 30 days"), "{found}");
    // How sensitive: 17 is 3.5 spreads from 10.
    let normal = [of_query(0, at, moving(10.0, 2.0))?];
    let check = metric_check("Avg", &[("09:01", 17.0)], &normal);
    for (sensitivity, is_met) in [("Low", false), ("Medium", true), ("High", true)] {
        let options = json!({ "sensitivity": sensitivity });
        let found = judge_metric(&check, HIGH, "a", options);
        assert_eq!(found.is_some(), is_met, "{sensitivity}");
    }
    // Only a count has a choice of its center: a value is judged by its mean.
    let of_median = json!({ "method": "Median & MAD" });
    let found = judge_metric(&check, HIGH, "a", of_median);
    assert_eq!(found, judge_metric(&check, HIGH, "a", json!({})));
    Ok(())
}

#[test]
fn a_value_is_written_with_the_digits_that_say_something() {
    for (value, unit, written) in [
        (12.0, None, "12"),
        (0.0, None, "0"),
        (2.34567, None, "2.35"),
        (-1234.5678, None, "-1234.57"),
        // Two decimals of a small fraction would say 0.
        (0.0123456, None, "0.012"),
        (0.25, Some("1"), "0.25"),
        (5.0, Some("{requests}"), "5"),
        (87.5, Some("%"), "87.5%"),
        (2.0, Some(" sec "), "2 sec"),
        (2.0, Some(""), "2"),
    ] {
        assert_eq!(with_unit(value, unit), written, "{value} {unit:?}");
    }
}

fn count_filter(check_on: &str, filter_type: &str, options: Value) -> Map<String, Value> {
    let filter = json!({
        "checkOn": check_on,
        "filterType": filter_type,
        "metricMonitorOptions": { "anomalyDetection": options },
    });
    filter.as_object().cloned().unwrap_or_default()
}

/// Windows of five minutes that hold 50 as a rule: 10 a minute.
fn count_baseline(window_days: u32, min_samples: Option<f64>) -> NormalCount {
    NormalCount {
        window_days,
        min_samples,
        normal: Normal::Known(CountBaseline {
            window_seconds: 300,
            all: CountStats {
                windows: 24.0,
                mean: 10.0,
                stddev: 1.0,
                median: 9.0,
                median_spread: 0.5,
            },
            held_something: None,
            is_reliable: true,
            window_days,
        }),
    }
}

#[test]
fn a_count_of_logs_or_spans_is_judged_as_so_many_a_minute() {
    let judge = |count: f64, options: Value, baselines: &[NormalCount]| {
        let logs = json!({ "logCount": count, "countBaselines": baselines });
        let spans = json!({ "spanCount": count, "countBaselines": baselines });
        let of_logs = judge_log_filter(&logs, &count_filter("Log Count", EITHER, options.clone()));
        let of_spans = judge_trace_filter(&spans, &count_filter("Span Count", EITHER, options));
        assert_eq!(of_logs.is_met, of_spans.is_met);
        of_logs.finding().zip(of_spans.finding())
    };
    let two_weeks = [count_baseline(14, None)];
    // 13 a minute is as many as is normal.
    assert_eq!(judge(65.0, json!({}), &two_weeks), None);
    let (logs, spans) = judge(66.0, json!({}), &two_weeks).unwrap_or_default();
    assert_eq!(
        logs,
        "Log count 66 over the last 300 seconds (13.20 logs/min) is 3.20σ above the same-hour \
         baseline (mean 10.00 logs/min, σ 1.00, 24 samples over 14 days, sensitivity Medium)."
    );
    assert_eq!(
        spans,
        "Span count 66 over the last 300 seconds (13.20 spans/min) is 3.20σ above the same-hour \
         baseline (mean 10.00 spans/min, σ 1.00, 24 samples over 14 days, sensitivity Medium)."
    );
    let median = json!({ "method": "Median & MAD", "sensitivity": "Low" });
    let (logs, _) = judge(20.0, median, &two_weeks).unwrap_or_default();
    assert_eq!(
        logs,
        "Log count 20 over the last 300 seconds (4.00 logs/min) is 10.00σ below the same-hour \
         baseline (median 9.00 logs/min, σ 0.50, 24 samples over 14 days, sensitivity Low)."
    );
    // One that was read for another window or another number of samples does not answer.
    assert_eq!(judge(1e6, json!({}), &[]), None);
    assert_eq!(judge(1e6, json!({ "windowDays": 30 }), &two_weeks), None);
    assert_eq!(judge(1e6, json!({ "minSamples": 9 }), &two_weeks), None);
    let several = [count_baseline(14, None), count_baseline(30, Some(9.0))];
    let options = json!({ "windowDays": 30, "minSamples": 9 });
    let (logs, _) = judge(1e6, options, &several).unwrap_or_default();
    assert!(logs.contains("24 samples over 30 days"), "{logs}");
    // A threshold is no anomaly, and takes none.
    let mut over = count_filter("Log Count", "Greater Than", json!({}));
    over.insert("value".to_string(), json!(5));
    assert!(judge_log_filter(&json!({ "logCount": 6 }), &over).is_met);
}

/// #17765: nobody knows whether a count is unusual while its earlier weeks cannot be read. While
/// there are too few of them it is not, as far as anybody can say.
#[test]
fn a_count_without_known_weeks_says_why_it_was_not_judged() {
    let quiet = ExceptionBaseline::of(&[vec![0.0; 4], vec![0.0; 4]], 14, 900);
    let one_week = ExceptionBaseline::of(&[vec![0.0; 4]], 14, 900);
    let judge = |of_counts: Normal<CountBaseline>, of_exceptions: Normal<ExceptionBaseline>| {
        let counts = [NormalCount {
            normal: of_counts,
            ..count_baseline(14, None)
        }];
        let exceptions = [NormalExceptions {
            window_days: 14,
            normal: of_exceptions,
        }];
        let of = |check_on: &str| count_filter(check_on, EITHER, json!({}));
        let check = json!({
            "logCount": 1e6, "spanCount": 1e6, "exceptionCount": 1e6,
            "countBaselines": counts, "exceptionBaselines": exceptions,
        });
        [
            judge_log_filter(&check, &of("Log Count")),
            judge_trace_filter(&check, &of("Span Count")),
            judge_exception_filter(&check, &of("Exception Count")),
        ]
    };
    let not_known = [unread(), unread(), unread()];
    assert_eq!(judge(Normal::Unread, Normal::Unread), not_known);
    let learned = [still_learned(), still_learned(), still_learned()];
    let still = judge(Normal::StillLearned, Normal::StillLearned);
    assert_eq!(still, learned);
    // Two weeks take two weeks: one is not enough for a count of exceptions either.
    assert_eq!(
        judge(Normal::StillLearned, Normal::Known(one_week)),
        learned
    );
    let [.., of_exceptions] = judge(Normal::Unread, Normal::Known(quiet));
    assert!(of_exceptions.is_met);
}

#[test]
fn a_count_of_exceptions_is_judged_by_the_windows_of_two_weeks_at_the_least() {
    let quiet = |window_days: u32| {
        let baseline = ExceptionBaseline::of(&[vec![0.0; 4], vec![0.0; 4]], window_days, 900);
        NormalExceptions {
            window_days,
            normal: Normal::Known(baseline),
        }
    };
    let judge = |count: f64, options: Value, baselines: &[NormalExceptions]| {
        let check = json!({ "exceptionCount": count, "exceptionBaselines": baselines });
        let condition = count_filter("Exception Count", HIGH, options);
        judge_exception_filter(&check, &condition).finding()
    };
    // Nine are few enough to be left alone.
    assert_eq!(judge(9.0, json!({}), &[quiet(14)]), None);
    assert_eq!(
        judge(10.0, json!({}), &[quiet(14)]).as_deref(),
        Some(
            "Exception count 10 over the last 15 minutes is above the 0 to 3 expected for this \
             hour of the week, by 7: 10.00σ from the average of 0.00 (8 windows over 2 weeks, \
             sensitivity Medium)."
        )
    );
    // A condition that asks for a week is read over two.
    assert!(judge(10.0, json!({ "windowDays": 7 }), &[quiet(14)]).is_some());
    assert_eq!(judge(10.0, json!({ "windowDays": 28 }), &[quiet(14)]), None);
    assert!(judge(10.0, json!({ "windowDays": 28 }), &[quiet(14), quiet(28)]).is_some());
    assert_eq!(judge(1e6, json!({}), &[]), None);
    // What is not the number of exceptions has no baseline.
    let check = json!({ "newExceptionCount": 50, "exceptionBaselines": [quiet(14)] });
    let of_new = count_filter("New Exception Count", HIGH, json!({}));
    assert_eq!(judge_exception_filter(&check, &of_new), None.into());
}

/// A walk that found the interfaces with the share of their speed in use, and nothing for one
/// that was not measured.
fn walk(interfaces: &[(&str, f64)]) -> Value {
    let interfaces: Vec<Value> = interfaces
        .iter()
        .map(|(name, used)| json!({ "name": name, "alias": format!("to {name}"), "utilizationPercent": used }))
        .collect();
    json!({ "snmpResponse": { "interfaces": interfaces } })
}

fn interface_filter(filter_type: &str, scope: Option<&str>) -> Map<String, Value> {
    let mut filter = count_filter("SNMP Interface Utilization (in %)", filter_type, json!({}));
    if let Some(scope) = scope {
        filter.insert(
            "snmpMonitorOptions".to_string(),
            json!({ "interfaceName": scope }),
        );
    }
    filter
}

#[test]
fn an_interface_is_judged_by_its_own_history() {
    let normal: BTreeMap<String, HourBaseline> = [
        ("eth0", moving(20.0, 3.0)),
        ("eth1", moving(15.0, 2.0)),
        ("core", moving(85.0, 1.0)),
        ("", moving(5.0, 1.0)),
        ("idle", held_at(0.0)),
        (
            "new",
            HourBaseline {
                is_reliable: false,
                ..moving(1.0, 1.0)
            },
        ),
    ]
    .map(|(name, normal)| (name.to_string(), normal))
    .into();
    let judgement = |interfaces: &[(&str, f64)], filter_type: &str, scope: Option<&str>| {
        judge_interface_anomaly(
            &walk(interfaces),
            &interface_filter(filter_type, scope),
            &normal,
        )
    };
    let judge = |interfaces: &[(&str, f64)], filter_type: &str, scope: Option<&str>| {
        judgement(interfaces, filter_type, scope).finding()
    };
    // 88 is normal for the uplink and not for a desk's port.
    assert_eq!(judge(&[("eth0", 22.0), ("core", 88.0)], EITHER, None), None);
    assert_eq!(
        judge(&[("eth0", 22.0), ("eth1", 88.0)], HIGH, Some("*")).as_deref(),
        Some(
            "SNMP interface eth1 utilization 88.00% is 36.50σ above its same-hour baseline (mean \
             15.00%, σ 2.00%, 120 samples over 14 days, sensitivity Medium)."
        )
    );
    assert!(judge(&[("core", 2.0)], LOW, None).is_some_and(|text| text.contains("83.00σ below")));
    assert_eq!(judge(&[("core", 2.0)], HIGH, None), None);
    // By the name or the alias a condition gives.
    let both = [("eth0", 99.0), ("eth1", 99.0)];
    for scope in ["eth0", "TO ETH0"] {
        let found = judge(&both, HIGH, Some(scope)).unwrap_or_default();
        assert!(
            found.starts_with("SNMP interface eth0 utilization 99.00%"),
            "{found}"
        );
        assert!(!found.contains("more interface"), "{found}");
    }
    // One that is new, or that no history is known of, is learned. The log says so when there
    // is no other.
    let new = [("new", 99.0), ("unknown", 99.0)];
    assert_eq!(judgement(&new, EITHER, None), still_learned());
    let beside_a_known_one = [("new", 99.0), ("eth0", 20.0)];
    assert_eq!(judgement(&beside_a_known_one, EITHER, None), None.into());
    // One without a name has its history too.
    assert_eq!(
        judge(&[("", 50.0)], HIGH, None).as_deref(),
        Some(
            "SNMP interface utilization 50.00% is 45.00σ above its same-hour baseline (mean \
             5.00%, σ 1.00%, 120 samples over 14 days, sensitivity Medium)."
        )
    );
    // One that never carried anything is the furthest from normal once it does.
    assert_eq!(
        judge(&[("eth1", 99.0), ("idle", 0.5), ("eth0", 99.0)], HIGH, None).as_deref(),
        Some(
            "SNMP interface idle utilization 0.50% is above its same-hour baseline, which held \
             at 0.00% for all 120 samples over 14 days (sensitivity Medium). 2 more interface(s) \
             are outside their own baselines too: eth1, eth0."
        )
    );
}

#[test]
fn a_device_that_is_busy_everywhere_names_a_few_of_its_interfaces() {
    let names: Vec<String> = (0..9).map(|number| format!("port{number}")).collect();
    // The later ones are the more used: 90 to 98.
    let used = |number: usize| 90.0 + number as f64;
    let interfaces: Vec<(&str, f64)> = names
        .iter()
        .enumerate()
        .map(|(number, name)| (name.as_str(), used(number)))
        .collect();
    let normal = names
        .iter()
        .map(|name| (name.clone(), moving(10.0, 1.0)))
        .collect();
    let found = judge_interface_anomaly(&walk(&interfaces), &interface_filter(HIGH, None), &normal);
    let found = found.message;
    assert!(
        found.starts_with("SNMP interface port8 utilization 98.00% is 88.00σ"),
        "{found}"
    );
    let others = " 8 more interface(s) are outside their own baselines too: port7, port6, port5, \
                  port4, port3, ….";
    assert!(found.ends_with(others), "{found}");
}

#[test]
fn only_interfaces_that_were_measured_are_read_of() {
    let mut check = walk(&[("eth0", 1.0), ("eth1", 2.0), ("", 3.0)]);
    if let Some(interfaces) = check["snmpResponse"]["interfaces"].as_array_mut() {
        interfaces.push(json!({ "name": "down", "utilizationPercent": null }));
        interfaces.push(json!({ "name": "unmeasured" }));
        interfaces.push(json!({ "utilizationPercent": 4.0 }));
    }
    let all = interface_filter(HIGH, None);
    let names = interfaces_with_utilization(&check, &all);
    assert_eq!(names, BTreeSet::from(["", "eth0", "eth1"]));
    let one = interface_filter(HIGH, Some("eth1"));
    assert_eq!(
        interfaces_with_utilization(&check, &one),
        BTreeSet::from(["eth1"])
    );
    assert!(interfaces_with_utilization(&json!({}), &all).is_empty());
}
