//! The HTTP requests a OneUptime server answers, and those it makes to other servers, as
//! AppMetrics.ts defines them. `http.route` is the route's pattern, such as
//! `/api/monitor/:id`, or [`UNMATCHED_ROUTE`] for a request no route took: never the address
//! itself. `http.request.method` is one of HTTP's methods, or [`OTHER_METHOD`].

use super::{
    counter, histogram, up_down_counter, Metric, HTTP_BODY_SIZE_BUCKETS_IN_BYTES,
    HTTP_DURATION_BUCKETS_IN_MS,
};

/// The route of a request that matched none (`UNMATCHED_HTTP_ROUTE`).
pub const UNMATCHED_ROUTE: &str = "unmatched";

/// HTTP's methods, as RFC 9110 and RFC 5789 (`PATCH`) name them.
const METHODS: [&str; 9] = [
    "CONNECT", "DELETE", "GET", "HEAD", "OPTIONS", "PATCH", "POST", "PUT", "TRACE",
];

/// The method of a request whose own is none of HTTP's, as OpenTelemetry names it.
pub const OTHER_METHOD: &str = "_OTHER";

/// `method` as the metrics and the traces name it: one of HTTP's, or [`OTHER_METHOD`].
pub fn known_method(method: &str) -> &'static str {
    METHODS
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(method))
        .unwrap_or(OTHER_METHOD)
}

const ANSWERED: &[&str] = &[
    "http.request.method",
    "http.route",
    "http.response.status_code",
    "status_class",
];

pub static SERVER_REQUEST_COUNT: Metric = counter(
    "http.server.request.count",
    "1",
    ANSWERED,
    "Number of HTTP requests handled by the server, partitioned by method, route and status class.",
);
pub static SERVER_REQUEST_DURATION: Metric = histogram(
    "http.server.request.duration",
    "ms",
    ANSWERED,
    HTTP_DURATION_BUCKETS_IN_MS,
    "Duration of HTTP server requests.",
);
pub static SERVER_ACTIVE_REQUESTS: Metric = up_down_counter(
    "http.server.active_requests",
    "1",
    &["http.request.method"],
    "Number of HTTP requests currently being processed.",
);
pub static SERVER_REQUEST_BODY_SIZE: Metric = histogram(
    "http.server.request.body.size",
    "By",
    &["http.request.method", "http.route"],
    HTTP_BODY_SIZE_BUCKETS_IN_BYTES,
    "Size of HTTP server request bodies.",
);
pub static SERVER_RESPONSE_BODY_SIZE: Metric = histogram(
    "http.server.response.body.size",
    "By",
    &["http.request.method", "http.route", "status_class"],
    HTTP_BODY_SIZE_BUCKETS_IN_BYTES,
    "Size of HTTP server response bodies.",
);
pub static CLIENT_REQUEST_COUNT: Metric = counter(
    "http.client.request.count",
    "1",
    &[
        "http.request.method",
        "http.response.status_code",
        "http.response.status_class",
        "http.client.target",
        "http.client.library",
    ],
    "Number of outbound HTTP requests made by OneUptime server processes, partitioned by method, status code/class, target (internal or external), and client library.",
);
pub static CLIENT_REQUEST_DURATION: Metric = histogram(
    "http.client.request.duration",
    "ms",
    &[
        "http.request.method",
        "http.response.status_class",
        "http.client.target",
        "http.client.library",
    ],
    HTTP_DURATION_BUCKETS_IN_MS,
    "Duration of outbound HTTP requests made by OneUptime server processes.",
);

/// Every HTTP metric the Monitor OneUptime page lists, in its order.
pub static ALL: [&Metric; 7] = [
    &SERVER_REQUEST_COUNT,
    &SERVER_REQUEST_DURATION,
    &SERVER_ACTIVE_REQUESTS,
    &SERVER_REQUEST_BODY_SIZE,
    &SERVER_RESPONSE_BODY_SIZE,
    &CLIENT_REQUEST_COUNT,
    &CLIENT_REQUEST_DURATION,
];

/// Those this release does not record yet: none.
pub static NOT_RECORDED: [&Metric; 0] = [];

/// A status code's class, as the metrics say it: `2xx` to `5xx`, or `unknown` for none.
pub fn status_class(status_code: u16) -> String {
    if (100..600).contains(&status_code) {
        format!("{}xx", status_code / 100)
    } else {
        "unknown".to_string()
    }
}

/// Whether an outbound HTTP request went to one of OneUptime's own services or outside
/// (`http.client.target`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientTarget {
    /// One of OneUptime's own hosts (`internal`).
    Internal,
    /// Any other server (`external`).
    External,
}

impl ClientTarget {
    /// The target label as Node records it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::External => "external",
        }
    }
}

/// A client status code's class, as Node's `TraceContextPropagation.recordHttpClientMetrics`
/// records it: `2xx` to `5xx`, or `error` for transport failures and anything outside 200..600.
pub const fn client_status_class(status_code: u16) -> &'static str {
    match status_code {
        200..=299 => "2xx",
        300..=399 => "3xx",
        400..=499 => "4xx",
        500..=599 => "5xx",
        _ => "error",
    }
}

/// Records one outbound HTTP request (`TraceContextPropagation.recordHttpClientMetrics`).
pub fn record_client_request(
    method: &str,
    status_code: u16,
    target: ClientTarget,
    library: &str,
    duration: std::time::Duration,
) {
    let method = match method.trim() {
        "" => "GET",
        method => known_method(method),
    };
    let status_code_str = status_code.to_string();
    let status_class = client_status_class(status_code);
    let library = if library.trim().is_empty() {
        "reqwest"
    } else {
        library.trim()
    };
    let target_str = target.as_str();
    CLIENT_REQUEST_COUNT.add(
        1.0,
        &[
            ("http.request.method", method),
            ("http.response.status_code", status_code_str.as_str()),
            ("http.response.status_class", status_class),
            ("http.client.target", target_str),
            ("http.client.library", library),
        ],
    );
    CLIENT_REQUEST_DURATION.record(
        (duration.as_secs_f64() * 1000.0).max(0.0),
        &[
            ("http.request.method", method),
            ("http.response.status_class", status_class),
            ("http.client.target", target_str),
            ("http.client.library", library),
        ],
    );
}
