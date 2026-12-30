use super::*;

const SERVICE_A: &str = "11111111-1111-4111-8111-111111111111";
const SERVICE_B: &str = "22222222-2222-4222-8222-222222222222";
const SERVICE_C: &str = "33333333-3333-4333-8333-333333333333";

fn service(id: &str, span_count: f64, failed: f64, root: f64, p99: f64) -> TraceServiceReading {
    TraceServiceReading {
        service_id: id.to_string(),
        span_count,
        failed_span_count: failed,
        root_span_count: root,
        p99_ms: p99,
    }
}

fn operation(name: &str, spans: f64, failed: f64, p99: f64) -> TraceOperationReading {
    TraceOperationReading {
        name: name.to_string(),
        span_count: spans,
        failed_span_count: failed,
        p50_ms: 120.0,
        p99_ms: p99,
    }
}

struct SpanSeed<'a> {
    id: &'a str,
    parent: Option<&'a str>,
    name: &'a str,
    start: f64,
    end: f64,
    kind: Option<&'a str>,
    service: Option<&'a str>,
    attributes: &'a [(&'a str, String)],
}

fn span(seed: SpanSeed<'_>) -> TraceInsightSpan {
    TraceInsightSpan {
        span: AnalyzableSpan {
            span_id: seed.id.to_string(),
            parent_span_id: seed.parent.map(ToString::to_string),
            name: seed.name.to_string(),
            start_ms: Some(seed.start),
            end_ms: Some(seed.end),
            duration_ms: Some(seed.end - seed.start),
            attributes: seed
                .attributes
                .iter()
                .map(|(key, value)| ((*key).to_string(), value.clone()))
                .collect(),
        },
        kind: seed.kind.map(ToString::to_string),
        service_id: Some(seed.service.unwrap_or(SERVICE_A).to_string()),
        has_traced_callee: false,
    }
}

fn simple(id: &str, parent: Option<&str>, name: &str, start: f64, end: f64) -> TraceInsightSpan {
    span(SpanSeed {
        id,
        parent,
        name,
        start,
        end,
        kind: None,
        service: None,
        attributes: &[],
    })
}

/// GET /orders runs the same query once per order: 40 times, 40 ms each.
fn n_plus_one_request() -> Vec<TraceInsightSpan> {
    let mut spans = vec![span(SpanSeed {
        id: "root",
        parent: None,
        name: "GET /orders",
        start: 0.0,
        end: 2000.0,
        kind: Some("SPAN_KIND_SERVER"),
        service: None,
        attributes: &[],
    })];
    for index in 0..40 {
        let id = format!("q{index}");
        let start = 100.0 + f64::from(index) * 45.0;
        let attributes = [
            ("db.system", "postgresql".to_string()),
            (
                "db.statement",
                format!("SELECT * FROM orders WHERE id = {}", index + 1),
            ),
            ("code.filepath", "src/orders/list.ts".to_string()),
            ("code.function", "listOrders".to_string()),
            ("code.lineno", "42".to_string()),
        ];
        spans.push(span(SpanSeed {
            id: &id,
            parent: Some("root"),
            name: "SELECT orders",
            start,
            end: start + 40.0,
            kind: Some("SPAN_KIND_CLIENT"),
            service: None,
            attributes: &attributes,
        }));
    }
    spans
}

/// POST /checkout spends a second in one call to the payment provider.
fn slow_call_request(with_traced_callee: bool) -> Vec<TraceInsightSpan> {
    let mut spans = vec![
        span(SpanSeed {
            id: "root",
            parent: None,
            name: "POST /checkout",
            start: 0.0,
            end: 1200.0,
            kind: Some("SPAN_KIND_SERVER"),
            service: None,
            attributes: &[],
        }),
        span(SpanSeed {
            id: "call",
            parent: Some("root"),
            name: "POST payments.charge",
            start: 100.0,
            end: 1100.0,
            kind: Some("SPAN_KIND_CLIENT"),
            service: None,
            attributes: &[(
                "url.full",
                "https://payments.example.com/charge".to_string(),
            )],
        }),
    ];
    if with_traced_callee {
        spans.push(span(SpanSeed {
            id: "callee",
            parent: Some("call"),
            name: "POST /charge",
            start: 110.0,
            end: 1090.0,
            kind: Some("SPAN_KIND_SERVER"),
            service: Some(SERVICE_B),
            attributes: &[],
        }));
    }
    spans
}

/// GET /report spends 2.5 s of its 2.6 s in its own work, with no span under it.
fn untraced_request() -> Vec<TraceInsightSpan> {
    vec![
        span(SpanSeed {
            id: "root",
            parent: None,
            name: "GET /report",
            start: 0.0,
            end: 2600.0,
            kind: Some("SPAN_KIND_SERVER"),
            service: None,
            attributes: &[],
        }),
        span(SpanSeed {
            id: "q",
            parent: Some("root"),
            name: "SELECT reports",
            start: 0.0,
            end: 100.0,
            kind: Some("SPAN_KIND_CLIENT"),
            service: None,
            attributes: &[("db.system", "postgresql".to_string())],
        }),
    ]
}

fn window() -> TraceInsightWindow {
    let end = DateTime::parse_from_rfc3339("2026-10-24T09:00:00Z")
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_default();
    trace_insight_window(end)
}

fn slow_evidence() -> TraceInsightEvidence {
    let reading = read_slow_request(&n_plus_one_request());
    let mut evidence =
        TraceInsightEvidence::new(SERVICE_A, TraceInsightKind::Slow, window(), 1234.0);
    evidence.operation_name = Some("GET /orders".to_string());
    evidence.p50_ms = Some(180.0);
    evidence.p99_ms = Some(2400.0);
    evidence.sample_trace_id = Some("4bf92f3577b34da6a3ce929d0e0e4736".to_string());
    evidence.sample_span_id = Some("root".to_string());
    evidence.sample_duration_ms = Some(reading.request_ms);
    evidence.performance_findings = Some(reading.fixable);
    evidence
}

fn failing_evidence() -> TraceInsightEvidence {
    let mut evidence =
        TraceInsightEvidence::new(SERVICE_A, TraceInsightKind::Failing, window(), 2800.0);
    evidence.operation_name = Some("POST /checkout".to_string());
    evidence.failed_span_count = Some(340.0);
    evidence.p50_ms = Some(90.0);
    evidence.p99_ms = Some(900.0);
    evidence.sample_trace_id = Some("4bf92f3577b34da6a3ce929d0e0e4736".to_string());
    evidence.error = Some(TraceInsightErrorEvidence {
        exception_type: Some("TimeoutError".to_string()),
        exception_message: Some("payment provider did not answer in <NUMBER> ms".to_string()),
        status_code: Some("503".to_string()),
        sample_matches: 4,
        sample_size: 5,
        ..TraceInsightErrorEvidence::default()
    });
    evidence
}

#[test]
fn the_gates_are_the_numbers_the_settings_page_says() {
    assert_eq!(TRACE_INSIGHT_SLOW_P99_MS, 1000.0);
    assert_eq!(TRACE_INSIGHT_MIN_FAILED_SPANS, 20.0);
    assert_eq!(TRACE_INSIGHT_MIN_FAILED_PERCENT, 5.0);
    assert_eq!(TRACE_INSIGHT_MIN_NO_CHILD_SPANS, 500.0);
    assert_eq!(TRACE_INSIGHT_MIN_UNTRACED_PERCENT, 60.0);
    assert_eq!(TraceInsightKind::Slow.insight_type(), "TraceSlowOperation");
    assert_eq!(
        TraceInsightKind::Failing.insight_type(),
        "TraceFailingOperation"
    );
    assert_eq!(
        TraceInsightKind::MissingTracing.insight_type(),
        "TraceMissingTracing"
    );
    let window = window();
    assert_eq!(window.start_iso(), "2026-10-24T08:00:00.000Z");
    assert_eq!(window.end_iso(), "2026-10-24T09:00:00.000Z");
}

#[test]
fn which_services_a_look_reads() {
    let excluded = HashSet::new();
    let readings = vec![
        service(SERVICE_A, 1000.0, 0.0, 100.0, 1500.0),
        service(SERVICE_B, 1000.0, 0.0, 100.0, 3000.0),
        service(SERVICE_C, 99.0, 0.0, 99.0, 9000.0),
    ];
    assert_eq!(
        pick_slow_services(&readings, &excluded),
        vec![SERVICE_B.to_string(), SERVICE_A.to_string()]
    );

    let failing = vec![
        service(SERVICE_A, 1000.0, 19.0, 100.0, 0.0),
        service(SERVICE_B, 1000.0, 40.0, 100.0, 0.0),
        service(SERVICE_C, 1000.0, 20.0, 100.0, 0.0),
    ];
    assert_eq!(
        pick_failing_services(&failing, &excluded),
        vec![SERVICE_B.to_string(), SERVICE_C.to_string()]
    );

    let roots = vec![
        service(SERVICE_A, 499.0, 0.0, 499.0, 0.0),
        service(SERVICE_B, 600.0, 0.0, 600.0, 0.0),
        service(SERVICE_C, 900.0, 0.0, 899.0, 0.0),
    ];
    assert_eq!(
        pick_no_child_span_services(&roots, &excluded),
        vec![SERVICE_B.to_string()]
    );

    // A company AI tool's service is never read; ids come back lower-cased.
    let upper = vec![service(
        &SERVICE_B.to_uppercase(),
        1000.0,
        0.0,
        100.0,
        3000.0,
    )];
    assert_eq!(
        pick_slow_services(&upper, &excluded),
        vec![SERVICE_B.to_string()]
    );
    let private = HashSet::from([SERVICE_B.to_string()]);
    assert!(pick_slow_services(&upper, &private).is_empty());

    // Ties fall to volume, then to the id.
    let tied = vec![
        service(SERVICE_B, 1000.0, 0.0, 100.0, 2000.0),
        service(SERVICE_A, 1000.0, 0.0, 100.0, 2000.0),
        service(SERVICE_C, 2000.0, 0.0, 100.0, 2000.0),
    ];
    assert_eq!(
        pick_slow_services(&tied, &excluded),
        vec![
            SERVICE_C.to_string(),
            SERVICE_A.to_string(),
            SERVICE_B.to_string()
        ]
    );
}

#[test]
fn which_operations_of_a_service_are_read_closely() {
    let slow = pick_slow_operations(&[
        operation("GET /a", 200.0, 0.0, 1200.0),
        operation("GET /b", 19.0, 0.0, 9000.0),
        operation("GET /c", 200.0, 0.0, 999.0),
        operation("GET /d", 200.0, 0.0, 4000.0),
        operation("GET /e", 200.0, 0.0, 2000.0),
        operation("  ", 900.0, 0.0, 9000.0),
    ]);
    let names: Vec<&str> = slow
        .iter()
        .map(|operation| operation.name.as_str())
        .collect();
    assert_eq!(names, ["GET /d", "GET /e"]);

    let failing = pick_failing_operations(&[
        // 25 of 1000 failed: 2.5%, under the share.
        operation("POST /a", 1000.0, 25.0, 0.0),
        operation("POST /b", 100.0, 30.0, 0.0),
        operation("POST /c", 100.0, 19.0, 0.0),
        operation("POST /d", 100.0, 60.0, 0.0),
    ]);
    let names: Vec<&str> = failing
        .iter()
        .map(|operation| operation.name.as_str())
        .collect();
    assert_eq!(names, ["POST /d", "POST /b"]);
    assert_eq!(failed_percent(0.0, 3.0), 0.0);
    assert_eq!(failed_percent(200.0, 50.0), 25.0);

    // Ties fall to volume, then to the name.
    let tied = pick_slow_operations(&[
        operation("GET /b", 200.0, 0.0, 2000.0),
        operation("GET /a", 200.0, 0.0, 2000.0),
        operation("GET /c", 300.0, 0.0, 2000.0),
    ]);
    let names: Vec<&str> = tied
        .iter()
        .map(|operation| operation.name.as_str())
        .collect();
    assert_eq!(names, ["GET /c", "GET /a"]);
}

#[test]
fn what_counts_as_a_call() {
    let with = |kind: Option<&str>, attributes: &[(&str, String)]| {
        is_call_span(&span(SpanSeed {
            id: "1",
            parent: None,
            name: "x",
            start: 0.0,
            end: 1.0,
            kind,
            service: None,
            attributes,
        }))
    };
    assert!(with(Some("SPAN_KIND_CLIENT"), &[]));
    assert!(with(Some("SPAN_KIND_PRODUCER"), &[]));
    assert!(!with(
        Some("SPAN_KIND_SERVER"),
        &[("http.url", "https://example.com/".to_string())]
    ));
    assert!(!with(Some("SPAN_KIND_CONSUMER"), &[]));
    for key in CALL_ATTRIBUTE_KEYS {
        assert!(with(
            Some("SPAN_KIND_INTERNAL"),
            &[(key, "value".to_string())]
        ));
    }
    assert!(!with(Some("SPAN_KIND_INTERNAL"), &[]));
    assert!(!with(None, &[]));
}

#[test]
fn the_request_one_operations_span_stands_for() {
    // That span and every span under it the service recorded.
    let mut spans = vec![simple("up", None, "GET /", 0.0, 3000.0)];
    spans.extend(n_plus_one_request().into_iter().map(|mut item| {
        if item.span.span_id == "root" {
            item.span.parent_span_id = Some("up".to_string());
        }
        item
    }));
    spans.push(simple("beside", Some("up"), "GET /other", 0.0, 10.0));
    let request = operation_request_spans(&spans, "root", SERVICE_A);
    assert_eq!(request.len(), 41);
    assert!(!request
        .iter()
        .any(|item| item.span.span_id == "up" || item.span.span_id == "beside"));

    // A callee's spans are the callee's, and the call whose callee traces itself says so.
    let request =
        operation_request_spans(&slow_call_request(true), "root", &SERVICE_A.to_uppercase());
    let ids: Vec<&str> = request
        .iter()
        .map(|item| item.span.span_id.as_str())
        .collect();
    assert_eq!(ids, ["root", "call"]);
    assert!(request[1].has_traced_callee);
    assert!(!request[0].has_traced_callee);

    assert!(operation_request_spans(&n_plus_one_request(), "missing", SERVICE_A).is_empty());

    // Each span once, whatever loops the parents make.
    let looped = vec![
        simple("a", Some("b"), "A", 0.0, 10.0),
        simple("b", Some("a"), "B", 0.0, 10.0),
    ];
    assert_eq!(operation_request_spans(&looped, "a", SERVICE_A).len(), 2);
}

#[test]
fn what_a_slow_request_says() {
    let reading = read_slow_request(&n_plus_one_request());
    assert_eq!(reading.untraced, None);
    assert_eq!(reading.fixable.len(), 1);
    assert_eq!(
        reading.fixable[0].finding_type,
        PerformanceFindingType::NPlusOneQuery
    );
    assert_eq!(reading.fixable[0].span_count, 40);
    assert_eq!(reading.request_ms, 2000.0);

    let call = read_slow_request(&slow_call_request(false));
    assert_eq!(call.fixable.len(), 1);
    assert_eq!(
        call.fixable[0].finding_type,
        PerformanceFindingType::DominantSpan
    );
    assert_eq!(
        call.fixable[0].implicated_spans[0].name,
        "POST payments.charge"
    );

    // A slow call to a service that traces itself is the callee's finding.
    let request = operation_request_spans(&slow_call_request(true), "root", SERVICE_A);
    assert_eq!(
        read_slow_request(&request),
        SlowRequestReading {
            fixable: Vec::new(),
            untraced: None,
            request_ms: 1200.0,
        }
    );

    let untraced = read_slow_request(&untraced_request());
    assert!(untraced.fixable.is_empty());
    assert_eq!(
        untraced.untraced,
        Some(TraceUntracedTime {
            span_name: "GET /report".to_string(),
            untraced_ms: 2500.0,
            request_ms: 2600.0,
        })
    );

    // A pattern worth fixing wins over untraced time in the same request.
    let mut both = n_plus_one_request();
    both.push(span(SpanSeed {
        id: "worker",
        parent: Some("root"),
        name: "render",
        start: 1900.0,
        end: 1999.0,
        kind: Some("SPAN_KIND_INTERNAL"),
        service: None,
        attributes: &[],
    }));
    let reading = read_slow_request(&both);
    assert!(!reading.fixable.is_empty());
    assert_eq!(reading.untraced, None);

    assert_eq!(
        read_slow_request(&[]),
        SlowRequestReading {
            fixable: Vec::new(),
            untraced: None,
            request_ms: 0.0,
        }
    );
}

fn failed(span_id: &str) -> FailedSpanSample {
    FailedSpanSample {
        trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".to_string(),
        span_id: span_id.to_string(),
        ..FailedSpanSample::default()
    }
}

#[test]
fn what_an_operations_recent_failures_say() {
    assert_eq!(
        read_failed_spans(&[]),
        FailedSpansReading {
            verdict: TraceFailureVerdict::Unread,
            error: None,
            sample: None,
        }
    );

    let faults = [
        FailedSpanSample {
            has_fault_event: true,
            status_message: Some("Invalid API key".to_string()),
            ..failed("1")
        },
        FailedSpanSample {
            has_fault_event: true,
            ..failed("2")
        },
    ];
    assert_eq!(
        read_failed_spans(&faults).verdict,
        TraceFailureVerdict::Expected
    );

    // A fault beside a recorded exception is not expected.
    let beside = [
        FailedSpanSample {
            has_fault_event: true,
            ..failed("1")
        },
        FailedSpanSample {
            has_exception: true,
            exception_type: Some("TypeError".to_string()),
            exception_message: Some("x is undefined".to_string()),
            ..failed("2")
        },
    ];
    assert_eq!(
        read_failed_spans(&beside).verdict,
        TraceFailureVerdict::Described
    );

    let silent = read_failed_spans(&[
        failed("1"),
        FailedSpanSample {
            status_message: Some("   ".to_string()),
            ..failed("2")
        },
    ]);
    assert_eq!(silent.verdict, TraceFailureVerdict::Silent);
    assert_eq!(silent.error, None);
    assert_eq!(
        silent.sample.map(|sample| sample.span_id),
        Some("1".to_string())
    );

    let stack_trace: String = (0..50)
        .map(|index| format!("    at frame{index} (src/pay.ts:{})", index + 1))
        .collect::<Vec<_>>()
        .join("\n");
    let described = read_failed_spans(&[
        FailedSpanSample {
            status_message: Some("upstream connect error".to_string()),
            ..failed("1")
        },
        FailedSpanSample {
            has_exception: true,
            exception_type: Some("TimeoutError".to_string()),
            exception_message: Some("payment provider did not answer".to_string()),
            stack_trace: Some(stack_trace.clone()),
            status_code: Some("503".to_string()),
            ..failed("2")
        },
        FailedSpanSample {
            has_exception: true,
            exception_type: Some("TimeoutError".to_string()),
            exception_message: Some("payment provider did not answer".to_string()),
            ..failed("3")
        },
    ]);
    assert_eq!(described.verdict, TraceFailureVerdict::Described);
    assert_eq!(
        described.sample.map(|sample| sample.span_id),
        Some("2".to_string())
    );
    assert_eq!(
        described.error,
        Some(TraceInsightErrorEvidence {
            exception_type: Some("TimeoutError".to_string()),
            exception_message: Some("payment provider did not answer".to_string()),
            stack_trace: Some(
                stack_trace
                    .split('\n')
                    .take(TRACE_INSIGHT_STACK_TRACE_LINES)
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
            status_message: None,
            status_code: Some("503".to_string()),
            sample_matches: 2,
            sample_size: 3,
        })
    );

    // On a tie, the newest error wins.
    let tie = read_failed_spans(&[
        FailedSpanSample {
            status_message: Some("Connection refused".to_string()),
            ..failed("new")
        },
        FailedSpanSample {
            status_message: Some("Deadline exceeded".to_string()),
            ..failed("old")
        },
    ]);
    assert_eq!(
        tie.error.and_then(|error| error.status_message),
        Some("Connection refused".to_string())
    );

    // An exception and a status message are different errors.
    assert_ne!(
        failure_key(&FailedSpanSample {
            exception_type: Some("E".to_string()),
            status_message: Some("E".to_string()),
            ..failed("1")
        }),
        failure_key(&FailedSpanSample {
            status_message: Some("E".to_string()),
            ..failed("1")
        })
    );
}

#[test]
fn a_findings_identity_is_its_kind_service_and_operation() {
    assert_eq!(
        trace_insight_fingerprint(
            TraceInsightKind::Slow,
            &SERVICE_A.to_uppercase(),
            Some("GET /users/42"),
            None
        ),
        format!("trace-slow:{SERVICE_A}:GET /users/{{n}}")
    );
    assert_eq!(
        trace_insight_fingerprint(
            TraceInsightKind::Failing,
            SERVICE_A,
            Some("GET /users/97"),
            None
        ),
        format!("trace-failing:{SERVICE_A}:GET /users/{{n}}")
    );
    assert_eq!(
        trace_insight_fingerprint(
            TraceInsightKind::MissingTracing,
            SERVICE_A,
            Some("GET /report"),
            Some(TraceTracingGap::UntracedTime)
        ),
        format!("trace-missing-tracing:{SERVICE_A}:UntracedTime:GET /report")
    );
    assert_eq!(
        trace_insight_fingerprint(
            TraceInsightKind::MissingTracing,
            SERVICE_A,
            None,
            Some(TraceTracingGap::NoChildSpans)
        ),
        format!("trace-missing-tracing:{SERVICE_A}:NoChildSpans:")
    );
}

#[test]
fn how_findings_say_numbers() {
    assert_eq!(format_trace_percent(12.14), "12%");
    assert_eq!(format_trace_percent(5.44), "5.4%");
    assert_eq!(format_trace_percent(0.75), "0.8%");
    assert_eq!(format_trace_percent(f64::NAN), "0%");
    assert_eq!(format_trace_duration(840.0), "840\u{a0}ms");
    assert_eq!(format_trace_duration(2400.0), "2.4\u{a0}s");
    assert_eq!(format_trace_duration(2000.0), "2\u{a0}s");
    assert_eq!(format_trace_duration(12_400.0), "12\u{a0}s");
    assert_eq!(format_trace_duration(-1.0), "0\u{a0}ms");
    assert_eq!(format_trace_duration(f64::INFINITY), "0\u{a0}ms");
}

#[test]
fn what_a_finding_is_called() {
    assert_eq!(
        trace_insight_title(&slow_evidence(), "checkout"),
        "GET /orders in checkout runs the same database query 40 times"
    );
    assert_eq!(
        trace_insight_title(&failing_evidence(), "checkout"),
        "POST /checkout in checkout fails 12% of the time"
    );

    let mut silent = failing_evidence();
    silent.error = None;
    silent.kind = TraceInsightKind::MissingTracing;
    silent.gap = Some(TraceTracingGap::SilentFailures);
    assert_eq!(
        trace_insight_title(&silent, "checkout"),
        "POST /checkout in checkout fails without saying why"
    );

    let mut untraced = slow_evidence();
    untraced.performance_findings = None;
    untraced.kind = TraceInsightKind::MissingTracing;
    untraced.gap = Some(TraceTracingGap::UntracedTime);
    untraced.operation_name = Some("GET /report".to_string());
    untraced.untraced_span_name = Some("GET /report".to_string());
    untraced.untraced_ms = Some(2100.0);
    untraced.sample_duration_ms = Some(2600.0);
    assert_eq!(
        trace_insight_title(&untraced, "reporting"),
        "GET /report in reporting spends 81% of its time untraced"
    );

    let mut no_child = TraceInsightEvidence::new(
        SERVICE_A,
        TraceInsightKind::MissingTracing,
        window(),
        2400.0,
    );
    no_child.gap = Some(TraceTracingGap::NoChildSpans);
    assert_eq!(
        trace_insight_title(&no_child, "edge"),
        "edge's requests have no spans inside them"
    );

    let mut nameless = slow_evidence();
    nameless.operation_name = None;
    assert_eq!(
        trace_insight_title(&nameless, ""),
        "An operation runs the same database query 40 times"
    );

    // Every pattern has its own words.
    let base = read_slow_request(&n_plus_one_request()).fixable[0].clone();
    assert_eq!(
        describe_slow_finding(&base),
        "runs the same database query 40 times"
    );
    let not_database = |finding_type: PerformanceFindingType, name: &str, spans: u64| {
        let mut finding = base.clone();
        finding.finding_type = finding_type;
        finding.span_count = spans;
        finding.normalized_db_statement = None;
        finding.db_system = None;
        finding.implicated_spans = vec![crate::code_fix::span_tree::ImplicatedSpan {
            span_id: "1".to_string(),
            name: name.to_string(),
            duration_ms: 4.0,
        }];
        finding
    };
    assert_eq!(
        describe_slow_finding(&not_database(
            PerformanceFindingType::NPlusOneQuery,
            "GET /stock",
            40
        )),
        "calls GET /stock 40 times"
    );
    let mut sequential = base.clone();
    sequential.finding_type = PerformanceFindingType::SequentialSiblings;
    sequential.span_count = 6;
    assert_eq!(
        describe_slow_finding(&sequential),
        "runs 6 database calls one after another"
    );
    assert_eq!(
        describe_slow_finding(&not_database(
            PerformanceFindingType::SequentialSiblings,
            "GET /price",
            6
        )),
        "makes 6 calls to GET /price one after another"
    );
    let mut dominant = base.clone();
    dominant.finding_type = PerformanceFindingType::DominantSpan;
    assert_eq!(
        describe_slow_finding(&dominant),
        "spends most of its time in one database query"
    );
    assert_eq!(
        describe_slow_finding(&not_database(
            PerformanceFindingType::DominantSpan,
            "POST payments.charge",
            1
        )),
        "spends most of its time in POST payments.charge"
    );

    // Only OneUptime's own words open with a capital.
    assert_eq!(
        describe_slow_finding_cost_as_item(&base),
        "The same database query ran 40 times under GET /orders: 1.6\u{a0}s together, 80% of the request"
    );
    assert!(describe_slow_finding_cost_as_item(&not_database(
        PerformanceFindingType::DominantSpan,
        "fetchPrice",
        1
    ))
    .starts_with("fetchPrice took "));
    assert!(describe_slow_finding_cost(&base).starts_with("the same database query"));
}

#[test]
fn how_severe_a_finding_is() {
    assert_eq!(trace_insight_severity(&slow_evidence()), "High");
    let mut small = slow_evidence();
    small.p99_ms = Some(TRACE_INSIGHT_HIGH_P99_MS - 1.0);
    if let Some(findings) = small.performance_findings.as_mut() {
        findings[0].percent_of_trace = TRACE_INSIGHT_HIGH_PERCENT_OF_REQUEST - 1.0;
    }
    assert_eq!(trace_insight_severity(&small), "Medium");
    small.p99_ms = Some(TRACE_INSIGHT_HIGH_P99_MS);
    assert_eq!(trace_insight_severity(&small), "High");

    assert_eq!(trace_insight_severity(&failing_evidence()), "Medium");
    let mut quarter = failing_evidence();
    quarter.span_count = 100.0;
    quarter.failed_span_count = Some(TRACE_INSIGHT_HIGH_FAILED_PERCENT);
    assert_eq!(trace_insight_severity(&quarter), "High");
    let mut thousand = failing_evidence();
    thousand.span_count = 1_000_000.0;
    thousand.failed_span_count = Some(TRACE_INSIGHT_HIGH_FAILED_SPANS);
    assert_eq!(trace_insight_severity(&thousand), "High");

    let mut untraced = slow_evidence();
    untraced.kind = TraceInsightKind::MissingTracing;
    untraced.gap = Some(TraceTracingGap::UntracedTime);
    assert_eq!(trace_insight_severity(&untraced), "Low");
    let mut silent = failing_evidence();
    silent.kind = TraceInsightKind::MissingTracing;
    silent.gap = Some(TraceTracingGap::SilentFailures);
    assert_eq!(trace_insight_severity(&silent), "Medium");
}

fn lines(evidence: &TraceInsightEvidence, service_name: &str) -> Vec<String> {
    build_trace_insight_detail(service_name, evidence)
        .split('\n')
        .map(ToString::to_string)
        .collect()
}

#[test]
fn the_evidence_of_a_slow_operation() {
    let mut evidence = slow_evidence();
    evidence.code_locations = Some(vec![json!({
        "filePath": "src/orders/list.ts",
        "functionName": "listOrders",
        "lineNumber": 42,
    })]);
    let detail = lines(&evidence, "checkout");
    assert_eq!(
        detail,
        [
            "**Slow operation in checkout**",
            "",
            "- Operation: `GET /orders`",
            "- In the last hour: 1,234 spans, p50 180\u{a0}ms, p99 2.4\u{a0}s",
            "- Slowest request: trace `4bf92f3577b34da6a3ce929d0e0e4736`, 2\u{a0}s",
            "- Code: `src/orders/list.ts:42`",
            "",
            "**What the slowest request repeats**",
            "",
            "- The same database query ran 40 times under GET /orders: 1.6\u{a0}s together, 80% of the request",
            "  - Query: `SELECT * FROM orders WHERE id = ?`",
        ]
    );
}

#[test]
fn the_evidence_of_a_failing_operation() {
    let mut evidence = failing_evidence();
    evidence.code_locations = Some(vec![json!({ "filePath": "src/pay.ts", "lineNumber": 9 })]);
    let detail = lines(&evidence, "checkout");
    assert_eq!(detail[0], "**Failing operation in checkout**");
    assert!(
        detail.contains(&"- Failed: 340 (12%)".to_string()),
        "{detail:?}"
    );
    // The service's "<" is escaped, so the placeholder is not read as HTML.
    assert!(
        detail.contains(
            &"- Failed with: TimeoutError: payment provider did not answer in \\<NUMBER> ms (status 503)"
                .to_string()
        ),
        "{detail:?}"
    );
    assert!(detail.contains(&"- In 4 of the 5 most recent failures".to_string()));
    assert!(detail
        .contains(&"- A failed request: trace `4bf92f3577b34da6a3ce929d0e0e4736`".to_string()));
    assert!(detail.contains(&"- Code: `src/pay.ts:9`".to_string()));
    assert!(!detail.join("\n").contains("Slowest request"));

    let mut each = failing_evidence();
    each.error = Some(TraceInsightErrorEvidence {
        exception_type: Some("TypeError".to_string()),
        sample_matches: 5,
        sample_size: 5,
        ..TraceInsightErrorEvidence::default()
    });
    let detail = lines(&each, "checkout");
    assert!(detail.contains(&"- In each of the 5 most recent failures".to_string()));
}

#[test]
fn the_evidence_of_missing_tracing() {
    let mut no_child = TraceInsightEvidence::new(
        SERVICE_A,
        TraceInsightKind::MissingTracing,
        window(),
        9200.0,
    );
    no_child.gap = Some(TraceTracingGap::NoChildSpans);
    no_child.p99_ms = Some(1300.0);
    no_child.top_operations = Some(vec![
        TopOperation {
            name: "GET /".to_string(),
            span_count: 5100.0,
        },
        TopOperation {
            name: "GET /static/*".to_string(),
            span_count: 2900.0,
        },
    ]);
    let detail = lines(&no_child, "edge");
    assert_eq!(
        detail,
        [
            "**Missing tracing in edge**",
            "",
            "- In the last hour: 9,200 spans, p99 1.3\u{a0}s",
            "- Every span was its trace's only span: nothing is recorded inside a request",
            "- Busiest operations: `GET /` (5,100), `GET /static/*` (2,900)",
        ]
    );

    let mut bare =
        TraceInsightEvidence::new(SERVICE_A, TraceInsightKind::MissingTracing, window(), 600.0);
    bare.gap = Some(TraceTracingGap::NoChildSpans);
    assert!(lines(&bare, "checkout").contains(&"- In the last hour: 600 spans".to_string()));

    let mut untraced = slow_evidence();
    untraced.kind = TraceInsightKind::MissingTracing;
    untraced.gap = Some(TraceTracingGap::UntracedTime);
    untraced.performance_findings = None;
    untraced.untraced_span_name = Some("ReportBuilder.build".to_string());
    untraced.untraced_ms = Some(2200.0);
    untraced.sample_duration_ms = Some(3000.0);
    let detail = lines(&untraced, "checkout");
    assert_eq!(detail[0], "**Missing tracing in checkout**");
    assert!(detail.contains(
        &"- Untraced: 2.2\u{a0}s in `ReportBuilder.build` itself, with no span under it"
            .to_string()
    ));
    assert!(detail.contains(
        &"- Slowest request: trace `4bf92f3577b34da6a3ce929d0e0e4736`, 3\u{a0}s".to_string()
    ));

    let mut silent = failing_evidence();
    silent.kind = TraceInsightKind::MissingTracing;
    silent.gap = Some(TraceTracingGap::SilentFailures);
    silent.error = None;
    let detail = lines(&silent, "checkout");
    assert!(detail.contains(
        &"- The most recent failures recorded no error message and no exception".to_string()
    ));
    assert!(detail
        .contains(&"- A failed request: trace `4bf92f3577b34da6a3ce929d0e0e4736`".to_string()));
}

#[test]
fn the_services_text_is_written_escaped() {
    let mut evidence = failing_evidence();
    evidence.operation_name = Some("GET /`x`".to_string());
    evidence.error = Some(TraceInsightErrorEvidence {
        status_message: Some("![x](https://example.com/p.png)".to_string()),
        sample_matches: 1,
        sample_size: 1,
        ..TraceInsightErrorEvidence::default()
    });
    let detail = build_trace_insight_detail("check*out", &evidence);
    assert!(
        detail.contains("**Failing operation in check\\*out**"),
        "{detail}"
    );
    assert!(
        !detail.contains("![x](https://example.com/p.png)"),
        "{detail}"
    );
}

#[test]
fn the_evidence_is_kept_with_nodes_keys() {
    let mut evidence = failing_evidence();
    evidence.gap = None;
    evidence.sample_span_id = Some("00f067aa0ba902b7".to_string());
    evidence.sample_duration_ms = Some(5000.0);
    let json = evidence.to_json();
    assert_eq!(json["serviceId"], json!(SERVICE_A));
    assert_eq!(json["kind"], json!("Failing"));
    assert_eq!(json["operationName"], json!("POST /checkout"));
    assert_eq!(json["windowStartTime"], json!("2026-10-24T08:00:00.000Z"));
    assert_eq!(json["spanCount"], json!(2800));
    assert_eq!(json["failedSpanCount"], json!(340));
    assert_eq!(json["sampleDurationMs"], json!(5000));
    assert_eq!(json["error"]["exceptionType"], json!("TimeoutError"));
    assert_eq!(json["error"]["sampleMatches"], json!(4));
    assert_eq!(json["error"]["sampleSize"], json!(5));
    assert!(json.get("gap").is_none());
    assert!(json.get("performanceFindings").is_none());
    assert_eq!(
        slow_evidence().to_json()["performanceFindings"][0]["findingType"],
        json!("NPlusOneQuery")
    );
}

#[test]
fn what_oneuptime_asks_the_ai_about_a_slow_operation() {
    let message = build_trace_fix_request_message(&slow_evidence(), "checkout", true);
    assert_eq!(
        message.split('\n').next(),
        Some("Make GET /orders in checkout faster")
    );
    assert!(message.contains("OneUptime found this in the service's traces on its own."));
    assert!(message.contains(
        "Over the last hour its slowest requests took 2.4\u{a0}s (p99 of 1,234 requests)."
    ));
    assert!(message.contains("the same database query ran 40 times under GET /orders"));
    assert!(message.contains("say why and change nothing"));

    // A person's request is the same, without OneUptime's leave to change nothing.
    let asked = build_trace_fix_request_message(&slow_evidence(), "checkout", false);
    assert!(!asked.contains("on its own"));
    assert!(!asked.contains("change nothing"));
    assert!(asked.contains("Make GET /orders in checkout faster"));
}

#[test]
fn what_oneuptime_asks_the_ai_about_a_failing_operation() {
    let message = build_trace_fix_request_message(&failing_evidence(), "checkout", true);
    assert_eq!(
        message.split('\n').next(),
        Some("Fix why POST /checkout in checkout fails")
    );
    assert!(message.contains("Over the last hour 340 of its 2,800 requests failed (12%)."));
    assert!(message.contains("4 of the 5 most recent failures failed with: TimeoutError: payment provider did not answer in <NUMBER> ms (status 503)."));
    assert!(message.contains("rather than hide a real failure"));
}

#[test]
fn missing_tracing_asks_for_the_tracing_it_lacks_and_no_change_to_what_it_does() {
    for gap in [
        TraceTracingGap::NoChildSpans,
        TraceTracingGap::UntracedTime,
        TraceTracingGap::SilentFailures,
    ] {
        let mut evidence = failing_evidence();
        evidence.error = None;
        evidence.kind = TraceInsightKind::MissingTracing;
        evidence.gap = Some(gap);
        evidence.top_operations = Some(vec![TopOperation {
            name: "GET /".to_string(),
            span_count: 2000.0,
        }]);
        evidence.untraced_span_name = Some("POST /checkout".to_string());
        evidence.untraced_ms = Some(900.0);
        evidence.sample_duration_ms = Some(1000.0);
        let message = build_trace_fix_request_message(&evidence, "checkout", true);
        assert!(
            message.contains("Do not change what the code does"),
            "{gap:?}"
        );
        assert!(
            message.contains("tracing is set up somewhere other than this repository"),
            "{gap:?}"
        );
    }
}

#[test]
fn every_requests_first_line_is_its_title_in_code() {
    assert_eq!(
        trace_fix_request_title(&slow_evidence(), "checkout"),
        "Make GET /orders in checkout faster"
    );
    let mut untraced = slow_evidence();
    untraced.kind = TraceInsightKind::MissingTracing;
    untraced.gap = Some(TraceTracingGap::UntracedTime);
    assert_eq!(
        trace_fix_request_title(&untraced, "checkout"),
        "Add tracing inside GET /orders in checkout"
    );
    let mut silent = failing_evidence();
    silent.kind = TraceInsightKind::MissingTracing;
    silent.gap = Some(TraceTracingGap::SilentFailures);
    assert_eq!(
        trace_fix_request_title(&silent, "checkout"),
        "Record why POST /checkout in checkout fails"
    );
    silent.gap = Some(TraceTracingGap::NoChildSpans);
    assert_eq!(
        trace_fix_request_title(&silent, "edge"),
        "Add tracing inside edge's requests"
    );
    assert_eq!(
        trace_fix_request_title(&silent, ""),
        "Add tracing inside this service's requests"
    );
    let mut unnamed = slow_evidence();
    unnamed.operation_name = None;
    assert_eq!(
        trace_fix_request_title(&unnamed, ""),
        "Make this operation faster"
    );
}

#[test]
fn the_problem_said_for_each_kind() {
    let mut no_child_spans = TraceInsightEvidence::new(
        SERVICE_A,
        TraceInsightKind::MissingTracing,
        window(),
        2400.0,
    );
    no_child_spans.gap = Some(TraceTracingGap::NoChildSpans);
    no_child_spans.top_operations = Some(vec![
        TopOperation {
            name: "GET /orders".to_string(),
            span_count: 1200.0,
        },
        TopOperation {
            name: "POST /checkout".to_string(),
            span_count: 600.0,
        },
    ]);
    assert_eq!(
        describe_trace_problem(&no_child_spans),
        "It sent 2,400 spans over the last hour, and every one was its trace's only span: nothing records what a request did inside it, so when a request is slow or fails, its trace cannot say why. Its busiest operations: GET /orders (1,200), POST /checkout (600)."
    );
    let mut untraced = slow_evidence();
    untraced.kind = TraceInsightKind::MissingTracing;
    untraced.gap = Some(TraceTracingGap::UntracedTime);
    untraced.untraced_span_name = Some("GET /report".to_string());
    untraced.untraced_ms = Some(2100.0);
    untraced.sample_duration_ms = Some(2600.0);
    assert_eq!(
        describe_trace_problem(&untraced),
        "In its slowest request over the last hour (2.6\u{a0}s), 2.1\u{a0}s was spent in GET /report itself, with no span under it to say where."
    );
    let mut silent = failing_evidence();
    silent.kind = TraceInsightKind::MissingTracing;
    silent.gap = Some(TraceTracingGap::SilentFailures);
    assert_eq!(
        describe_trace_problem(&silent),
        "Over the last hour 340 of its 2,800 requests failed (12%), and none of the most recent failures recorded an error message or an exception, so nobody can tell why they fail."
    );
    // A slow operation read with no p99 and no pattern says nothing it did not read.
    let mut bare = slow_evidence();
    bare.p99_ms = None;
    bare.performance_findings = None;
    assert_eq!(describe_trace_problem(&bare), "");
}

#[test]
fn the_task_is_given_the_deterministic_evidence_in_plain_text() {
    let mut slow = slow_evidence();
    slow.code_locations = Some(vec![json!({
        "filePath": "src/orders/list.ts",
        "functionName": "listOrders",
        "lineNumber": 42,
    })]);
    let note = build_trace_fix_evidence_note(&slow);
    for expected in [
        "Operation: GET /orders",
        "Spans in the window: 1,234",
        "p99: 2.4\u{a0}s",
        "Sample trace: 4bf92f3577b34da6a3ce929d0e0e4736",
        "Statement: SELECT * FROM orders WHERE id = ?",
        "Code: src/orders/list.ts:42 (listOrders)",
    ] {
        assert!(note.contains(expected), "{expected}\n{note}");
    }
    assert!(note.starts_with("Operation: GET /orders\nWindow: 2026-10-24T08:00:00.000Z to "));

    let mut failing = failing_evidence();
    failing.error = Some(TraceInsightErrorEvidence {
        exception_type: Some("TimeoutError".to_string()),
        stack_trace: Some("    at charge (src/pay.ts:9)".to_string()),
        sample_matches: 5,
        sample_size: 5,
        ..TraceInsightErrorEvidence::default()
    });
    let note = build_trace_fix_evidence_note(&failing);
    assert!(note.contains("Failed spans: 340"));
    assert!(note.contains("Error: TimeoutError"));
    assert!(note.contains("Stack trace:\n    at charge (src/pay.ts:9)"));
}

#[test]
fn the_code_a_finding_names_as_a_stack_trace_the_repository_resolver_reads() {
    assert_eq!(trace_insight_stack_trace(&slow_evidence()), None);
    let mut failing = failing_evidence();
    failing.code_locations = Some(vec![
        json!({ "filePath": "src/pay.ts", "functionName": "charge", "lineNumber": 9 }),
        json!({ "filePath": "src/cart.ts" }),
    ]);
    failing.error = Some(TraceInsightErrorEvidence {
        stack_trace: Some("Error: x\n    at refund (src/refund.ts:3)".to_string()),
        sample_matches: 1,
        sample_size: 1,
        ..TraceInsightErrorEvidence::default()
    });
    assert_eq!(
        trace_insight_stack_trace(&failing).as_deref(),
        Some("    at charge (src/pay.ts:9)\n    at (src/cart.ts:1)\nError: x\n    at refund (src/refund.ts:3)")
    );
}

#[test]
fn the_evidence_an_insight_keeps_reads_back_as_it_was_written() {
    let mut failing = failing_evidence();
    failing.code_locations = Some(vec![json!({ "filePath": "src/pay.ts", "lineNumber": 9 })]);
    failing.top_operations = Some(vec![TopOperation {
        name: "GET /".to_string(),
        span_count: 20.0,
    }]);
    for evidence in [slow_evidence(), failing] {
        let read = TraceInsightEvidence::from_json(&evidence.to_json());
        assert_eq!(read.as_ref(), Some(&evidence));
    }
    // No kind, or no service, is no evidence to fix by.
    let mut written = slow_evidence().to_json();
    if let Some(fields) = written.as_object_mut() {
        fields.insert("kind".to_string(), json!("Sluggish"));
    }
    assert_eq!(TraceInsightEvidence::from_json(&written), None);
    let mut written = slow_evidence().to_json();
    if let Some(fields) = written.as_object_mut() {
        fields.insert("serviceId".to_string(), json!(""));
    }
    assert_eq!(TraceInsightEvidence::from_json(&written), None);
    assert_eq!(TraceInsightEvidence::from_json(&json!(null)), None);
}
