//! How long the phases of a Website or API check took (`HttpTimingAgents.ts`).

use crate::wire::HttpPhaseTimings;
use parking_lot::Mutex;
use rustls::client::{ClientSessionStore, Tls12ClientSessionValue, Tls13ClientSessionValue};
use rustls::pki_types::ServerName;
use rustls::NamedGroup;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tower::{Layer, Service};

/// When a connection was opened, when its TLS handshake began and when it was ready.
#[derive(Debug, Clone, Copy, Default)]
struct Moments {
    opened: Option<Instant>,
    handshake_began: Option<Instant>,
    ready: Option<Instant>,
}

/// Notes the moments of the connection a request is sent over, which the HTTP client does not
/// tell: it is a layer around the client's connecting, and the session store of its TLS, which
/// is asked for a saved session as a handshake begins. It keeps none: a check connects anew.
#[derive(Debug, Clone, Default)]
pub(super) struct ConnectClock(Arc<Mutex<Moments>>);

impl<S> Layer<S> for ConnectClock {
    type Service = TimedConnector<S>;

    fn layer(&self, connector: S) -> Self::Service {
        TimedConnector {
            connector,
            clock: self.clone(),
        }
    }
}

/// The HTTP client's connector, timed by a [`ConnectClock`].
#[derive(Debug, Clone)]
pub(super) struct TimedConnector<S> {
    connector: S,
    clock: ConnectClock,
}

impl<S, Target> Service<Target> for TimedConnector<S>
where
    S: Service<Target>,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<S::Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.connector.poll_ready(cx)
    }

    fn call(&mut self, target: Target) -> Self::Future {
        let moments = Arc::clone(&self.clock.0);
        moments.lock().opened = Some(Instant::now());
        let connecting = self.connector.call(target);
        Box::pin(async move {
            let connection = connecting.await?;
            moments.lock().ready = Some(Instant::now());
            Ok(connection)
        })
    }
}

impl ClientSessionStore for ConnectClock {
    fn set_kx_hint(&self, _server_name: ServerName<'static>, _group: NamedGroup) {}

    fn kx_hint(&self, _server_name: &ServerName<'_>) -> Option<NamedGroup> {
        None
    }

    fn set_tls12_session(
        &self,
        _server_name: ServerName<'static>,
        _session: Tls12ClientSessionValue,
    ) {
    }

    fn tls12_session(&self, _server_name: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        None
    }

    fn remove_tls12_session(&self, _server_name: &ServerName<'static>) {}

    fn insert_tls13_ticket(
        &self,
        _server_name: ServerName<'static>,
        _ticket: Tls13ClientSessionValue,
    ) {
    }

    fn take_tls13_ticket(
        &self,
        _server_name: &ServerName<'static>,
    ) -> Option<Tls13ClientSessionValue> {
        self.0.lock().handshake_began = Some(Instant::now());
        None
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
