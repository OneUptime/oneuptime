//! How long the phases of a Website or API check took (`HttpTimingAgents.ts`).

use crate::wire::HttpPhaseTimings;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// When a connection was opened, when its TLS handshake began and when it was ready.
#[derive(Debug, Clone, Copy, Default)]
struct Moments {
    opened: Option<Instant>,
    handshake_began: Option<Instant>,
    ready: Option<Instant>,
}

/// Notes the moments of the connection a request is sent over: TCP open, TLS handshake,
/// and ready-to-send.
#[derive(Debug, Clone, Default)]
pub(super) struct ConnectClock(Arc<Mutex<Moments>>);

impl ConnectClock {
    /// Notes that TCP dialing began now.
    pub(super) fn mark_opened(&self) {
        self.0.lock().opened = Some(Instant::now());
    }

    /// Notes that the connection (including TLS handshake, if any) is ready to send.
    pub(super) fn mark_ready(&self) {
        self.0.lock().ready = Some(Instant::now());
    }

    /// Notes that a TLS handshake ended now, and took `took`.
    pub(super) fn handshake_done(&self, took: Duration) {
        self.0.lock().handshake_began = Instant::now().checked_sub(took);
    }
}

/// The first request of an attempt that was answered. The numbers are of its connection, the
/// one to the monitored target: a redirect's requests are part of the download.
#[derive(Debug)]
pub(super) struct FirstAnswer {
    connection: Moments,
    sent: Instant,
    answered: Instant,
}

impl FirstAnswer {
    /// An answer that came just now to a request sent at `sent`. `clock` timed its connection,
    /// unless that was one to a proxy, which says nothing about the target.
    pub(super) fn now(sent: Instant, clock: Option<&ConnectClock>) -> Self {
        Self {
            connection: clock.map(|clock| *clock.0.lock()).unwrap_or_default(),
            sent,
            answered: Instant::now(),
        }
    }

    /// The phases of an attempt whose name took `dns_lookup` to look up, if it was one, and
    /// whose last answer was read at `ended`.
    pub(super) fn timings(&self, dns_lookup: Option<Duration>, ended: Instant) -> HttpPhaseTimings {
        let Moments {
            opened,
            handshake_began,
            ready,
        } = self.connection;
        let phase = |from: Option<Instant>, to: Option<Instant>| {
            Some(in_ms(to?.saturating_duration_since(from?)))
        };
        HttpPhaseTimings {
            dns_lookup_in_ms: dns_lookup.map(in_ms),
            tcp_connect_in_ms: phase(opened, handshake_began.or(ready)),
            tls_handshake_in_ms: phase(handshake_began, ready),
            time_to_first_byte_in_ms: phase(ready.or(Some(self.sent)), Some(self.answered)),
            download_in_ms: phase(Some(self.answered), Some(ended)),
        }
    }
}

/// `duration` in milliseconds, to the hundredth.
fn in_ms(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 100_000.0).round() / 100.0
}
