//! Why an NTP check failed, and why a server that answered is not synchronized: the Node probe's
//! sentences, word for word. The Dashboard knows them by heart and shows them in the reader's
//! language (`ProbeFailureCauses.ts`, `RequestFailureDescriptions.ts`).

use crate::monitors::network::{
    could_not_send, describe_probe_network_failure, io_error_code, write_probe_seconds, NtpError,
    NtpPacket,
};
use crate::unreadable::Unreadable;
use crate::wire::{NtpLeapIndicator, NtpMonitorResponse, RequestFailedDetails, RequestFailedPhase};
use std::io::{Error, ErrorKind};
use std::net::SocketAddr;
use std::time::Duration;

/// What each failure means, under Error Details.
const LOOKUP_TIMED_OUT: &str =
    "The DNS lookup of the NTP server did not finish before the timeout.";
const NO_REPLY: &str = "The request was sent, but no NTP reply came back before the timeout. A firewall dropping UDP port 123, a server that is down, or a server that only answers some networks all look like this.";
const NAME_NOT_RESOLVED: &str =
    "The NTP server's name did not resolve to an address, so no request was sent.";
const PORT_UNREACHABLE: &str = "The host is reachable, but answered that no service listens on this UDP port: the NTP daemon is stopped, or listens on another port.";
const PROBE_COULD_NOT_SEND: &str = "The probe could not send the request from its own side, so the NTP server was never contacted. The failure is on the probe, not on the server.";
const NETWORK_ERROR: &str = "The NTP check failed because of a network error.";

/// What the code means that a server sends instead of the time (RFC 5905, section 7.4).
const KISS_CODES: [(&str, &str); 15] = [
    ("ACST", "the association belongs to a unicast server"),
    ("AUTH", "server authentication failed"),
    ("AUTO", "the Autokey sequence failed"),
    ("BCST", "the association belongs to a broadcast server"),
    (
        "CRYP",
        "cryptographic authentication or identification failed",
    ),
    ("DENY", "the server denies access to this probe"),
    ("DROP", "the server lost the association"),
    ("RSTR", "the server's access rules refuse this probe"),
    (
        "INIT",
        "the server has not synchronized its clock for the first time yet",
    ),
    (
        "MCST",
        "the association belongs to a dynamically discovered server",
    ),
    ("NKEY", "no authentication key was found for this probe"),
    (
        "NTSN",
        "the server refused the Network Time Security (NTS) cookie",
    ),
    (
        "RATE",
        "the server is rate-limiting this probe and asks it to poll less often",
    ),
    ("RMOT", "the association was altered by a remote host"),
    (
        "STEP",
        "the server's clock was just stepped and has not resynchronized yet",
    ),
];

/// Why the server that sent `reply` is not synchronized (`describeWhyNotSynchronized`); `None`
/// when it is.
pub(super) fn why_not_synchronized(reply: &NtpPacket, has_usable_time: bool) -> Option<String> {
    Some(match (reply.stratum, reply.kiss_code()) {
        (0, Some(code)) => match KISS_CODES.iter().find(|(known, _)| *known == code) {
            Some((_, meaning)) => {
                format!("The server answered with a kiss-o'-death ({code}): {meaning}.")
            }
            None => format!("The server answered with a kiss-o'-death ({code}): the server answered with the kiss code {code} instead of the time."),
        },
        (0, None) => "The server answered with stratum 0: it does not know its stratum, so it is not synchronized.".to_string(),
        _ if !has_usable_time => {
            "The server answered, but its reply carried no usable time.".to_string()
        }
        _ if reply.leap_indicator == NtpLeapIndicator::Unsynchronized => {
            "The server reports its clock as not synchronized (leap indicator 3, alarm).".to_string()
        }
        (stratum @ 16.., _) => format!(
            "The server reports stratum {stratum}: it is not synchronized to a time source."
        ),
        _ => return None,
    })
}

/// Why an SNTP exchange failed.
#[derive(Debug)]
pub(super) struct NtpFailure {
    cause: String,
    /// `None` where nothing is to be said beyond the cause.
    meaning: Option<&'static str>,
    is_timeout: bool,
    phase: RequestFailedPhase,
    error_code: Option<String>,
    raw_error_message: Option<String>,
    /// The request could not leave this probe (`EADDRNOTAVAIL`, `EAFNOSUPPORT`,
    /// `ENETUNREACH`): the only failure the TS `NtpMonitor` tries another address after.
    pub(super) could_not_send: bool,
}

impl From<Unreadable> for NtpFailure {
    fn from(unreadable: Unreadable) -> Self {
        Self::new(unreadable.to_string(), RequestFailedPhase::Unknown)
    }
}

impl NtpFailure {
    fn new(cause: String, phase: RequestFailedPhase) -> Self {
        Self {
            cause,
            meaning: None,
            is_timeout: false,
            phase,
            error_code: None,
            raw_error_message: None,
            could_not_send: false,
        }
    }

    fn timed_out(cause: String, meaning: &'static str, phase: RequestFailedPhase) -> Self {
        Self {
            meaning: Some(meaning),
            is_timeout: true,
            error_code: Some("TIMEOUT".to_string()),
            ..Self::new(cause, phase)
        }
    }

    /// What the check reports of the server.
    pub(super) fn into_response(self) -> NtpMonitorResponse {
        let meaning = self.meaning.map(ToString::to_string);
        NtpMonitorResponse {
            is_timeout: Some(self.is_timeout),
            request_failed_details: Some(RequestFailedDetails {
                failed_phase: self.phase,
                error_code: self.error_code,
                error_description: meaning.unwrap_or_else(|| self.cause.clone()),
                raw_error_message: self.raw_error_message,
            }),
            failure_cause: self.cause,
            ..NtpMonitorResponse::default()
        }
    }
}

/// The server that a check asks, as its monitor names it.
#[derive(Debug, Clone, Copy)]
pub(super) struct NtpServer<'a> {
    pub(super) host: &'a str,
    pub(super) port: u16,
    /// How long one attempt may take, with the lookup of the name.
    pub(super) timeout: Duration,
}

impl NtpServer<'_> {
    /// `host:port`, with an IPv6 address in brackets (`HostAddressUtil.formatHostAndPort`).
    fn target(&self) -> String {
        let Self { host, port, .. } = self;
        if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        }
    }

    /// Looking its name up took all the time there was.
    pub(super) fn lookup_timed_out(&self) -> NtpFailure {
        let (host, seconds) = (self.host, write_probe_seconds(self.timeout));
        NtpFailure::timed_out(
            format!("Looking up {host} did not finish within {seconds}."),
            LOOKUP_TIMED_OUT,
            RequestFailedPhase::DnsResolution,
        )
    }

    /// Its name was not found: the lookup failed with `error`, or found no address.
    pub(super) fn not_resolved(&self, error: Option<&Error>) -> NtpFailure {
        let host = self.host;
        let said = error.map(ToString::to_string).unwrap_or_default();
        // The probe's own policy let no address through, and says so itself.
        let is_refusal = |error: &Error| {
            matches!(
                error.kind(),
                ErrorKind::PermissionDenied | ErrorKind::HostUnreachable
            )
        };
        if error.is_some_and(is_refusal) {
            return NtpFailure::new(said, RequestFailedPhase::TargetResolution);
        }
        // The system tells these apart by its words only.
        let code = if said.contains("Temporary failure in name resolution") {
            "EAI_AGAIN"
        } else if said.contains("Non-recoverable failure in name resolution") {
            "EAI_FAIL"
        } else {
            "ENOTFOUND"
        };
        NtpFailure {
            meaning: Some(NAME_NOT_RESOLVED),
            error_code: Some(code.to_string()),
            raw_error_message: Some(format!("getaddrinfo {code} {host}")),
            ..NtpFailure::new(
                format!("Could not resolve {host} ({code})."),
                RequestFailedPhase::DnsResolution,
            )
        }
    }

    /// No reply came in time. `ignored` is why the first packet that came was none, and how
    /// many such packets there were.
    pub(super) fn no_reply(&self, ignored: Option<(NtpError, usize)>) -> NtpFailure {
        let (target, seconds) = (self.target(), write_probe_seconds(self.timeout));
        let cause = match ignored {
            None => format!("No NTP reply from {target} within {seconds}."),
            Some((reason, 1)) => format!(
                "No NTP reply from {target} within {seconds}. The probe ignored a packet that did not answer its request: {reason}."
            ),
            Some((reason, count)) => format!(
                "No NTP reply from {target} within {seconds}. The probe ignored {count} packets that did not answer its request: {reason}."
            ),
        };
        NtpFailure::timed_out(cause, NO_REPLY, RequestFailedPhase::RequestTimeout)
    }

    /// Asking it at `address` failed with `error`.
    pub(super) fn not_asked(&self, address: SocketAddr, error: &Error) -> NtpFailure {
        let (target, port) = (self.target(), self.port);
        let error_code = io_error_code(error);
        let raw = error.to_string();
        let (cause, meaning) = if error.kind() == ErrorKind::ConnectionRefused {
            let cause = format!("{target} refused the request: nothing is listening for NTP on UDP port {port} there (ICMP port unreachable).");
            (cause, PORT_UNREACHABLE)
        } else if let Some(cause) =
            describe_probe_network_failure(self.host, error, Some(address), false)
        {
            (cause, PROBE_COULD_NOT_SEND)
        } else {
            // The code says what the number of the error does.
            let message = raw.split(" (os error ").next().unwrap_or(&raw);
            let cause = match &error_code {
                Some(code) => format!("The NTP request to {target} failed: {message} ({code})."),
                None => format!("The NTP request to {target} failed: {message}."),
            };
            (cause, NETWORK_ERROR)
        };
        NtpFailure {
            meaning: Some(meaning),
            error_code,
            raw_error_message: Some(raw),
            could_not_send: could_not_send(error),
            ..NtpFailure::new(cause, RequestFailedPhase::NetworkError)
        }
    }
}
