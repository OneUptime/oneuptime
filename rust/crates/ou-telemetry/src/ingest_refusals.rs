//! Telemetry the ingest guards refuse, counted as Node counted it in
//! `telemetry.ingest.rejected.count` (`TelemetryIngestRefusalRecorder` for a key it knows,
//! `TelemetryIngestUnknownKeyRefusals` for a missing or unknown one, at 9d77202ce4e).
//!
//! A refusal of a request's key is counted under `telemetry.signal` `all`, the surface the
//! request came by and the reason, in Node's words (`TelemetryIngestRefusalReason`), and against
//! the key itself when it is known, for its page ([`crate::key_refusals`]). A refusal by the
//! telemetry queue is counted under the surface of the signal it refused, whatever endpoint
//! carried it (`QUEUE_REFUSAL_SURFACE_FOR_SIGNAL`).

use crate::auth::{
    BudgetRefusal, BudgetRefusalKind, BudgetScope, BudgetSignal, TelemetryIngestSurface,
};
use crate::key_refusals::{self, RefusedKey};
use ou_runtime::app_metrics::telemetry_ingest;

/// Why a request whose key is known was refused (`TelemetryIngestRefusalReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TelemetryIngestRefusalReason {
    /// The key's kill switch is off.
    KeyDisabled,
    /// The key's expiry date passed.
    KeyExpired,
    /// A Browser key's request came from an origin it does not list, or none.
    OriginNotAllowed,
    /// A Browser key on a surface only Server keys may use.
    BrowserKeyNotAllowedHere,
    /// A Mobile key where it may not write, or sent from a web page.
    MobileKeyNotAllowedHere,
    /// A key pinned to one service on an identity registration surface.
    PinnedKeyNotAllowedHere,
    /// A Browser key pinned to one application, sent with another's recording or events.
    KeyPinnedToAnotherApp,
    /// Over the key's own requests-per-minute limit.
    KeyRequestsPerMinute,
    /// The key's own daily ingestion budget is used up.
    KeyDailyBudget,
    /// Over the key's own ingestion rate.
    KeyIngestionRate,
    /// The project's daily ingestion budget is used up.
    ProjectDailyBudget,
    /// Over the project's ingestion rate.
    ProjectIngestionRate,
    /// The project has no way to pay.
    PaymentRequired,
    /// An administrator of this install blocked the project.
    ProjectBlocked,
    /// The project has more telemetry waiting to be stored than it may.
    QueueBacklogged,
    /// OneUptime's telemetry queue is nearly full.
    QueueFull,
}

impl TelemetryIngestRefusalReason {
    /// Every reason, in the Dashboard's order.
    pub const ALL: [Self; 16] = [
        Self::KeyDisabled,
        Self::KeyExpired,
        Self::OriginNotAllowed,
        Self::BrowserKeyNotAllowedHere,
        Self::MobileKeyNotAllowedHere,
        Self::PinnedKeyNotAllowedHere,
        Self::KeyPinnedToAnotherApp,
        Self::KeyRequestsPerMinute,
        Self::KeyDailyBudget,
        Self::KeyIngestionRate,
        Self::ProjectDailyBudget,
        Self::ProjectIngestionRate,
        Self::PaymentRequired,
        Self::ProjectBlocked,
        Self::QueueBacklogged,
        Self::QueueFull,
    ];

    /// The reason as it is stored and counted.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::KeyDisabled => "key-disabled",
            Self::KeyExpired => "key-expired",
            Self::OriginNotAllowed => "origin-not-allowed",
            Self::BrowserKeyNotAllowedHere => "browser-key-not-allowed-here",
            Self::MobileKeyNotAllowedHere => "mobile-key-not-allowed-here",
            Self::PinnedKeyNotAllowedHere => "pinned-key-not-allowed-here",
            Self::KeyPinnedToAnotherApp => "key-pinned-to-another-app",
            Self::KeyRequestsPerMinute => "key-requests-per-minute",
            Self::KeyDailyBudget => "key-daily-budget",
            Self::KeyIngestionRate => "key-ingestion-rate",
            Self::ProjectDailyBudget => "project-daily-budget",
            Self::ProjectIngestionRate => "project-ingestion-rate",
            Self::PaymentRequired => "payment-required",
            Self::ProjectBlocked => "project-blocked",
            Self::QueueBacklogged => "queue-backlogged",
            Self::QueueFull => "queue-full",
        }
    }

    /// The reason a budget's or the telemetry queue's refusal is counted under
    /// (`getTelemetryIngestRefusalReasonForBudget`): the queue's own, else the key's or the
    /// project's daily budget or rate.
    pub fn of_budget(refusal: &BudgetRefusal) -> Self {
        let is_key = match refusal.scope {
            BudgetScope::QueueBacklogged => return Self::QueueBacklogged,
            BudgetScope::QueueFull => return Self::QueueFull,
            BudgetScope::IngestionKey => true,
            BudgetScope::ProjectTotal | BudgetScope::ProjectSignal => false,
        };
        match (refusal.kind, is_key) {
            (BudgetRefusalKind::RateLimited, true) => Self::KeyIngestionRate,
            (BudgetRefusalKind::RateLimited, false) => Self::ProjectIngestionRate,
            (BudgetRefusalKind::DailyBudgetExhausted, true) => Self::KeyDailyBudget,
            (BudgetRefusalKind::DailyBudgetExhausted, false) => Self::ProjectDailyBudget,
        }
    }
}

/// Why a request was refused before any key was known
/// (`UnknownIngestionKeyRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnknownIngestionKeyRefusal {
    /// The request carried no ingestion key.
    Missing,
    /// No ingestion key has the one it carried.
    Unknown,
}

impl UnknownIngestionKeyRefusal {
    /// The reason as Node counts it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Unknown => "unknown",
        }
    }
}

/// The surface a refusal by the telemetry queue is counted under: the signal's own
/// (`QUEUE_REFUSAL_SURFACE_FOR_SIGNAL`). The queue refuses a project's signal, not an endpoint,
/// and OTLP over gRPC carries every signal.
pub const fn queue_refusal_surface(signal: BudgetSignal) -> TelemetryIngestSurface {
    match signal {
        BudgetSignal::Logs => TelemetryIngestSurface::OtelLogs,
        BudgetSignal::Traces => TelemetryIngestSurface::OtelTraces,
        BudgetSignal::Metrics => TelemetryIngestSurface::OtelMetrics,
        BudgetSignal::Profiles => TelemetryIngestSurface::OtelProfiles,
        BudgetSignal::SecurityEvents => TelemetryIngestSurface::SecurityEvents,
    }
}

/// Counts a request refused for `reason` (`TelemetryIngestRefusalRecorder.record`): under every
/// signal, the surface it came by and the reason, and against its key when the key is known, in
/// the process's recorder (`TelemetryIngestionKeyRefusal`).
pub fn count_key_refusal(
    key: Option<RefusedKey<'_>>,
    surface: TelemetryIngestSurface,
    reason: TelemetryIngestRefusalReason,
) {
    telemetry_ingest::count_rejected("all", surface.as_slug(), reason.as_str());
    if let Some(key) = key {
        key_refusals::record(key, reason, surface);
    }
}

/// Counts a request refused before any key was known
/// (`TelemetryIngestUnknownKeyRefusals.record`).
pub fn count_unknown_key_refusal(
    surface: TelemetryIngestSurface,
    refusal: UnknownIngestionKeyRefusal,
) {
    telemetry_ingest::count_rejected("all", surface.as_slug(), refusal.as_str());
}

/// Counts a refusal by a budget or the telemetry queue of `signal`, sent by `surface` with
/// `key`: under the signal's own surface for the queue's, under `surface` for a budget's.
pub fn count_budget_refusal(
    key: Option<RefusedKey<'_>>,
    surface: TelemetryIngestSurface,
    signal: BudgetSignal,
    refusal: &BudgetRefusal,
) {
    let reason = TelemetryIngestRefusalReason::of_budget(refusal);
    let counted_under = match refusal.scope {
        BudgetScope::QueueBacklogged | BudgetScope::QueueFull => queue_refusal_surface(signal),
        BudgetScope::ProjectTotal | BudgetScope::ProjectSignal | BudgetScope::IngestionKey => {
            surface
        }
    };
    count_key_refusal(key, counted_under, reason);
}

/// Counts a request answered while telemetry ingestion is switched off
/// (`TelemetryIngestionDisabled.middleware`): every signal, over HTTP.
pub fn count_switched_off() {
    telemetry_ingest::count_rejected("all", "http", "disabled");
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use ou_runtime::app_metrics::telemetry_ingest::REJECTED_COUNT;
    use BudgetRefusalKind::{DailyBudgetExhausted, RateLimited};
    use TelemetryIngestRefusalReason as Reason;

    fn refusal(kind: BudgetRefusalKind, scope: BudgetScope) -> BudgetRefusal {
        BudgetRefusal {
            kind,
            scope,
            message: String::new(),
            resets_at: Utc::now(),
            retry_after_seconds: None,
        }
    }

    #[test]
    fn each_reason_is_the_one_the_dashboard_reads() {
        let words: Vec<&str> = TelemetryIngestRefusalReason::ALL
            .iter()
            .map(|reason| reason.as_str())
            .collect();
        assert_eq!(
            words,
            [
                "key-disabled",
                "key-expired",
                "origin-not-allowed",
                "browser-key-not-allowed-here",
                "mobile-key-not-allowed-here",
                "pinned-key-not-allowed-here",
                "key-pinned-to-another-app",
                "key-requests-per-minute",
                "key-daily-budget",
                "key-ingestion-rate",
                "project-daily-budget",
                "project-ingestion-rate",
                "payment-required",
                "project-blocked",
                "queue-backlogged",
                "queue-full",
            ]
        );
        assert_eq!(UnknownIngestionKeyRefusal::Missing.as_str(), "missing");
        assert_eq!(UnknownIngestionKeyRefusal::Unknown.as_str(), "unknown");
    }

    #[test]
    fn a_budgets_refusal_is_the_keys_the_projects_or_the_queues() {
        let cases = [
            (
                RateLimited,
                BudgetScope::IngestionKey,
                Reason::KeyIngestionRate,
            ),
            (
                DailyBudgetExhausted,
                BudgetScope::IngestionKey,
                Reason::KeyDailyBudget,
            ),
            (
                RateLimited,
                BudgetScope::ProjectSignal,
                Reason::ProjectIngestionRate,
            ),
            (
                RateLimited,
                BudgetScope::ProjectTotal,
                Reason::ProjectIngestionRate,
            ),
            (
                DailyBudgetExhausted,
                BudgetScope::ProjectTotal,
                Reason::ProjectDailyBudget,
            ),
            (RateLimited, BudgetScope::QueueFull, Reason::QueueFull),
            (
                RateLimited,
                BudgetScope::QueueBacklogged,
                Reason::QueueBacklogged,
            ),
        ];
        for (kind, scope, reason) in cases {
            assert_eq!(
                Reason::of_budget(&refusal(kind, scope)),
                reason,
                "{scope:?}"
            );
        }
    }

    #[test]
    fn a_queues_refusal_is_counted_under_its_signals_surface_and_a_budgets_under_its_own() {
        count_budget_refusal(
            None,
            TelemetryIngestSurface::Grpc,
            BudgetSignal::Logs,
            &refusal(RateLimited, BudgetScope::QueueBacklogged),
        );
        count_budget_refusal(
            None,
            TelemetryIngestSurface::Grpc,
            BudgetSignal::Logs,
            &refusal(DailyBudgetExhausted, BudgetScope::ProjectSignal),
        );
        assert_eq!(
            REJECTED_COUNT.sum_of(&[
                ("telemetry.signal", "all"),
                ("telemetry.surface", "otel-logs"),
                ("reason", "queue-backlogged"),
            ]),
            1.0
        );
        assert_eq!(
            REJECTED_COUNT.sum_of(&[
                ("telemetry.signal", "all"),
                ("telemetry.surface", "grpc"),
                ("reason", "project-daily-budget"),
            ]),
            1.0
        );
        count_unknown_key_refusal(
            TelemetryIngestSurface::Fluent,
            UnknownIngestionKeyRefusal::Missing,
        );
        count_switched_off();
        assert_eq!(
            REJECTED_COUNT.sum_of(&[
                ("telemetry.signal", "all"),
                ("telemetry.surface", "fluent"),
                ("reason", "missing"),
            ]),
            1.0
        );
        assert_eq!(
            REJECTED_COUNT.sum_of(&[
                ("telemetry.signal", "all"),
                ("telemetry.surface", "http"),
                ("reason", "disabled"),
            ]),
            1.0
        );
    }
}
