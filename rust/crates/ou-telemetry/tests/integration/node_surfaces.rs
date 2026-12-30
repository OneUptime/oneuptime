//! The ingest surfaces and the mobile-key session replay rules, against the
//! answers Node's own code gives (`TelemetryIngestSurface.ts`,
//! `TelemetryIngestionKeyGuard.ts`, `TelemetryIngestionBudgetHttp.ts` and
//! `Rum/SessionReplay.ts`, run with the values below).

use http::{HeaderMap, HeaderName, HeaderValue};
use ou_telemetry::auth::{
    browser_key_origin_refusal, browser_key_refusal, browser_key_surface_refusal_message,
    is_browser_key_pinned_to_another_app, is_mobile_key_pinned_to_app, mobile_key_refusal_message,
    mobile_key_session_replay_refusal, mobile_key_surface_refusal_message,
    parse_session_replay_recorder_kind, resolve_telemetry_client_origin, BudgetSignal,
    TelemetryIngestSurface, BROWSER_KEY_OTHER_APP_MESSAGE, BROWSER_KEY_WITHOUT_ORIGIN_MESSAGE,
    HEADER_SESSION_REPLAY_APP_ID, HEADER_SESSION_REPLAY_MOBILE_APP_ID,
    HEADER_SESSION_REPLAY_RECORDER_KIND, MOBILE_KEY_FROM_WEB_PAGE_MESSAGE,
    MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE, MOBILE_KEY_SESSION_REPLAY_WEB_RECORDER_MESSAGE,
};

use ou_telemetry::ingest_refusals::TelemetryIngestRefusalReason;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn headers(pairs: &[(&str, &str)]) -> Result<HeaderMap, Box<dyn std::error::Error>> {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.insert(
            HeaderName::from_bytes(name.as_bytes())?,
            HeaderValue::from_str(value)?,
        );
    }
    Ok(map)
}

/// Node's surfaces in its order: slug, readable name, whether a browser key
/// and a mobile key may write there, and the budget signal it is metered as.
const NODE_SURFACES: [(&str, &str, bool, bool, Option<BudgetSignal>); 29] = [
    (
        "otel-traces",
        "OTLP trace ingest",
        true,
        true,
        Some(BudgetSignal::Traces),
    ),
    (
        "otel-logs",
        "OTLP log ingest",
        true,
        true,
        Some(BudgetSignal::Logs),
    ),
    (
        "otel-metrics",
        "OTLP metric ingest",
        true,
        true,
        Some(BudgetSignal::Metrics),
    ),
    (
        "otel-profiles",
        "OTLP profile ingest",
        false,
        false,
        Some(BudgetSignal::Profiles),
    ),
    ("session-replay", "session replay ingest", true, true, None),
    ("source-map", "source map upload", false, false, None),
    ("dsym", "dSYM upload", false, false, None),
    (
        "syslog",
        "syslog ingest",
        false,
        false,
        Some(BudgetSignal::Logs),
    ),
    (
        "fluent",
        "Fluentd / Fluent Bit ingest",
        false,
        false,
        Some(BudgetSignal::Logs),
    ),
    (
        "vercel-log-drain",
        "Vercel log drain ingest",
        false,
        false,
        Some(BudgetSignal::Logs),
    ),
    (
        "pyroscope",
        "Pyroscope profile ingest",
        false,
        false,
        Some(BudgetSignal::Profiles),
    ),
    (
        "kubernetes-cost",
        "Kubernetes cost ingest",
        false,
        false,
        None,
    ),
    ("change-events", "change event ingest", false, false, None),
    (
        "openlineage",
        "OpenLineage event ingest",
        false,
        false,
        None,
    ),
    ("dbt-artifacts", "dbt artifacts upload", false, false, None),
    (
        "sync-webhooks",
        "Fivetran and Airbyte sync webhooks",
        false,
        false,
        None,
    ),
    (
        "security-events",
        "security event ingest",
        false,
        false,
        Some(BudgetSignal::SecurityEvents),
    ),
    (
        "prometheus-remote-write",
        "Prometheus remote write",
        false,
        false,
        Some(BudgetSignal::Metrics),
    ),
    ("loki", "Loki push", false, false, Some(BudgetSignal::Logs)),
    (
        "splunk-hec",
        "Splunk HTTP Event Collector",
        false,
        false,
        None,
    ),
    ("datadog", "Datadog intake", false, false, None),
    ("sentry", "Sentry ingest", true, false, None),
    ("grpc", "gRPC ingest", false, false, None),
    ("mqtt", "MQTT ingest", false, false, None),
    (
        "kubernetes-agent-runner",
        "Kubernetes agent Runner registration",
        false,
        false,
        None,
    ),
    (
        "kubernetes-ai-agent",
        "Kubernetes AI agent registration",
        false,
        false,
        None,
    ),
    (
        "resource-ai-agent",
        "infrastructure AI agent registration",
        false,
        false,
        None,
    ),
    (
        "host-collector-management",
        "host collector management (OpAMP)",
        false,
        false,
        None,
    ),
    (
        "android-agent-log-sessions",
        "Android agent log sessions",
        false,
        false,
        None,
    ),
];

#[test]
fn every_surface_is_named_and_allowed_as_node_names_and_allows_it() {
    assert_eq!(TelemetryIngestSurface::ALL.len(), NODE_SURFACES.len());
    for (surface, (slug, name, browser, mobile, signal)) in
        TelemetryIngestSurface::ALL.into_iter().zip(NODE_SURFACES)
    {
        assert_eq!(surface.as_slug(), slug);
        assert_eq!(surface.readable_name(), name, "{slug}");
        assert_eq!(surface.is_browser_allowed(), browser, "{slug}");
        assert_eq!(surface.is_mobile_allowed(), mobile, "{slug}");
        assert_eq!(surface.budget_signal(), signal, "{slug}");
    }
    assert_eq!(
        browser_key_surface_refusal_message(TelemetryIngestSurface::Datadog),
        "A browser ingestion key cannot be used for Datadog intake. Use a server ingestion key."
    );
    assert_eq!(
        mobile_key_surface_refusal_message(Some(TelemetryIngestSurface::SourceMap)),
        "A mobile ingestion key cannot be used for source map upload: it sends only a mobile app's OTLP traces, logs and metrics over HTTP, and its session replays. Use a server ingestion key here."
    );
    assert_eq!(
        mobile_key_surface_refusal_message(None),
        "A mobile ingestion key cannot be used for this ingest endpoint: it sends only a mobile app's OTLP traces, logs and metrics over HTTP, and its session replays. Use a server ingestion key here."
    );
}

#[test]
fn the_session_replay_headers_are_the_ones_node_reads() {
    assert_eq!(HEADER_SESSION_REPLAY_APP_ID, "x-oneuptime-app-identifier");
    assert_eq!(
        HEADER_SESSION_REPLAY_RECORDER_KIND,
        "x-oneuptime-replay-recorder-kind"
    );
    assert_eq!(
        HEADER_SESSION_REPLAY_MOBILE_APP_ID,
        "x-oneuptime-mobile-app-identifier"
    );
}

/// A mobile key's replay request: the key's pinned service name, the app
/// identifier and recorder kind headers sent, and Node's refusal.
type ReplayCase = (
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
);

#[test]
fn a_mobile_key_records_only_its_own_apps_react_native_sessions() -> TestResult {
    let cases: [ReplayCase; 8] = [
        (
            Some("com.example.shop"),
            Some("com.example.shop"),
            Some("rn-view-tree"),
            None,
        ),
        (
            Some(" COM.Example.Shop "),
            Some("com.example.shop"),
            Some("rn-view-tree"),
            None,
        ),
        (
            Some("com.example.shop"),
            Some("com.example.other"),
            Some("rn-view-tree"),
            Some(MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE),
        ),
        (
            None,
            Some("com.example.shop"),
            Some("rn-view-tree"),
            Some(MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE),
        ),
        (
            Some(""),
            None,
            Some("rn-view-tree"),
            Some(MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE),
        ),
        (
            Some("com.example.shop"),
            Some("com.example.shop"),
            None,
            Some(MOBILE_KEY_SESSION_REPLAY_WEB_RECORDER_MESSAGE),
        ),
        (
            Some("com.example.shop"),
            Some("com.example.shop"),
            Some("dom"),
            Some(MOBILE_KEY_SESSION_REPLAY_WEB_RECORDER_MESSAGE),
        ),
        (
            Some("com.example.shop"),
            Some("com.example.shop"),
            Some("canvas"),
            Some(MOBILE_KEY_SESSION_REPLAY_WEB_RECORDER_MESSAGE),
        ),
    ];
    for (pinned, app, kind, refusal) in cases {
        let mut pairs = Vec::new();
        if let Some(app) = app {
            pairs.push((HEADER_SESSION_REPLAY_APP_ID, app));
        }
        if let Some(kind) = kind {
            pairs.push((HEADER_SESSION_REPLAY_RECORDER_KIND, kind));
        }
        let request = headers(&pairs)?;
        let recorder = parse_session_replay_recorder_kind(&request);
        assert_eq!(
            mobile_key_session_replay_refusal(pinned, app, recorder),
            refusal,
            "{pinned:?} {app:?} {kind:?}"
        );
        assert_eq!(
            mobile_key_refusal_message(&request, TelemetryIngestSurface::SessionReplay, pinned)
                .as_deref(),
            refusal,
            "{pinned:?} {app:?} {kind:?}"
        );
    }

    assert_eq!(
        MOBILE_KEY_SESSION_REPLAY_WEB_RECORDER_MESSAGE,
        "A mobile ingestion key can send session replays only from a React Native app's recorder. Use a browser ingestion key in a web page."
    );
    assert_eq!(
        MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE,
        "A mobile ingestion key can send session replays only for the app it is pinned to. Set the recorder's appIdentifier to the key's Pinned Service Name, or send with that app's own mobile ingestion key."
    );
    assert!(is_mobile_key_pinned_to_app(
        Some("App.One"),
        Some(" app.one")
    ));
    assert!(!is_mobile_key_pinned_to_app(Some("  "), Some("  ")));
    Ok(())
}

#[test]
fn a_mobile_key_is_refused_from_a_page_and_off_its_surfaces_before_its_app_is_asked() -> TestResult
{
    // An Origin header is a web page's, whatever recorder headers it sends.
    let from_page = headers(&[
        ("origin", "https://shop.example.com"),
        (HEADER_SESSION_REPLAY_RECORDER_KIND, "rn-view-tree"),
        (HEADER_SESSION_REPLAY_APP_ID, "com.example.shop"),
    ])?;
    assert_eq!(
        mobile_key_refusal_message(
            &from_page,
            TelemetryIngestSurface::SessionReplay,
            Some("com.example.shop")
        )
        .as_deref(),
        Some(MOBILE_KEY_FROM_WEB_PAGE_MESSAGE)
    );
    // OTLP takes a mobile key with no app named, and no Origin.
    assert_eq!(
        mobile_key_refusal_message(&HeaderMap::new(), TelemetryIngestSurface::OtelLogs, None),
        None
    );
    assert_eq!(
        mobile_key_refusal_message(&from_page, TelemetryIngestSurface::Sentry, None),
        Some(mobile_key_surface_refusal_message(Some(
            TelemetryIngestSurface::Sentry
        )))
    );
    Ok(())
}

#[test]
fn a_browser_key_is_held_to_its_origins_and_a_react_native_recorder_to_its_app() -> TestResult {
    let allowed = vec![
        "https://shop.example.com".to_string(),
        "app://com.example.shop".to_string(),
    ];
    assert_eq!(
        browser_key_origin_refusal(None, &allowed).as_deref(),
        Some(BROWSER_KEY_WITHOUT_ORIGIN_MESSAGE)
    );
    assert_eq!(
        browser_key_origin_refusal(Some(""), &allowed).as_deref(),
        Some(BROWSER_KEY_WITHOUT_ORIGIN_MESSAGE)
    );
    assert_eq!(
        browser_key_origin_refusal(Some("https://evil.example.com"), &allowed).as_deref(),
        Some("Origin https://evil.example.com is not allowed for this browser ingestion key.")
    );
    assert_eq!(
        browser_key_origin_refusal(Some("https://shop.example.com"), &allowed),
        None
    );
    assert_eq!(
        browser_key_origin_refusal(Some("https://shop.example.com"), &[]).as_deref(),
        Some("Origin https://shop.example.com is not allowed for this browser ingestion key.")
    );

    // Off its surfaces, from a page it does not list, and, once it is pinned to an application,
    // for the session replay of another: in this order, and counted under a reason each.
    let replay = TelemetryIngestSurface::SessionReplay;
    let sent = |origin: &str, application: &str| {
        headers(&[
            ("origin", origin),
            (HEADER_SESSION_REPLAY_APP_ID, application),
        ])
    };
    let refusal = |surface, headers: &HeaderMap, pinned: Option<&str>| {
        browser_key_refusal(headers, surface, &allowed, pinned)
    };
    let from_shop = sent("https://shop.example.com", "checkout")?;
    let from_elsewhere = sent("https://evil.example.com", "checkout")?;
    assert_eq!(
        refusal(
            TelemetryIngestSurface::Datadog,
            &from_elsewhere,
            Some("shop")
        ),
        Some((
            TelemetryIngestRefusalReason::BrowserKeyNotAllowedHere,
            browser_key_surface_refusal_message(TelemetryIngestSurface::Datadog)
        ))
    );
    assert_eq!(
        refusal(replay, &from_elsewhere, Some("shop")),
        Some((
            TelemetryIngestRefusalReason::OriginNotAllowed,
            "Origin https://evil.example.com is not allowed for this browser ingestion key."
                .to_string()
        ))
    );
    assert_eq!(
        refusal(replay, &from_shop, Some("shop")),
        Some((
            TelemetryIngestRefusalReason::KeyPinnedToAnotherApp,
            BROWSER_KEY_OTHER_APP_MESSAGE.to_string()
        ))
    );
    // What it sends over OTLP is filed under the pinned name, whatever the page calls itself.
    assert_eq!(
        refusal(TelemetryIngestSurface::OtelTraces, &from_shop, Some("shop")),
        None
    );
    for pinned in [Some(" Checkout "), Some("  "), Some(""), None] {
        assert_eq!(refusal(replay, &from_shop, pinned), None, "{pinned:?}");
    }
    // A recorder keeps at most 256 characters of a sentence in its diagnostics.
    assert!(BROWSER_KEY_OTHER_APP_MESSAGE.chars().count() <= 256);
    for (pinned, named, is_another) in [
        (Some("shop"), Some("checkout"), true),
        (Some("shop"), Some(" SHOP "), false),
        // A request that names no application is told so by its route.
        (Some("shop"), Some(" "), false),
        (Some("shop"), None, false),
        (None, Some("checkout"), false),
    ] {
        assert_eq!(
            is_browser_key_pinned_to_another_app(pinned, named),
            is_another,
            "{pinned:?} {named:?}"
        );
    }

    // A React Native recorder with no Origin is its app's app:// origin, read
    // from the headers Node reads.
    let native = headers(&[
        (HEADER_SESSION_REPLAY_RECORDER_KIND, "rn-view-tree"),
        (HEADER_SESSION_REPLAY_MOBILE_APP_ID, "com.example.Shop"),
    ])?;
    assert_eq!(
        resolve_telemetry_client_origin(&native, TelemetryIngestSurface::SessionReplay, true)
            .as_deref(),
        Some("app://com.example.shop")
    );
    Ok(())
}
