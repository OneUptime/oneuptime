//! XCP-ng error code definitions and exact user-facing error classification
//! (`Common/Types/XcpNg/XcpNgCollectionError.ts` and
//! `packages/Probe/Utils/XcpNg/XcpNgCollectionErrors.ts` at `9d77202ce4e`).

use crate::xcp_ng::address::normalize_certificate_fingerprint;
use crate::xcp_ng::http::{XcpNgPresentedCertificate, XcpNgTransportError};
use serde::{Deserialize, Serialize};

/// Stored error code explaining why an XCP-ng collection or connection test failed
/// (`XcpNgCollectionErrorCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum XcpNgCollectionErrorCode {
    InvalidAddress,
    AddressNotAllowed,
    AddressNotFound,
    ConnectionRefused,
    ConnectionTimedOut,
    ConnectionFailed,
    TlsFailed,
    UntrustedCertificate,
    CertificateChanged,
    // Xen Orchestra
    NotXenOrchestra,
    PluginNotLoaded,
    PluginUnavailable,
    WrongSecret,
    TokenRejected,
    TokenExpired,
    TokenNotReadOnly,
    TokenCannotReadAlarms,
    NoPools,
    // XAPI
    NotXapi,
    InvalidLogin,
    NotPoolMaster,
    NoPermission,
    // Common
    ApiError,
    TimedOut,
    PayloadTooLarge,
    ProbeNotAllowed,
    ProbeNotAvailable,
    Internal,
}

/// Classified error ready for reporting to `/probe/xcp-ng/{collection,test}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedXcpNgError {
    /// Machine-readable error code.
    pub code: XcpNgCollectionErrorCode,
    /// Actionable sentence (never contains any secret/password/token).
    pub message: String,
    /// Peer certificate metadata on `UntrustedCertificate` / `CertificateChanged`.
    pub presented_certificate: Option<XcpNgPresentedCertificate>,
}

/// Context describing the endpoint being contacted (`XcpNgErrorContext`).
#[derive(Debug, Clone, Copy)]
pub struct XcpNgErrorContext<'a> {
    /// Target host.
    pub host: &'a str,
    /// Target port.
    pub port: u16,
    /// `"Xen Orchestra"` or `"the pool master"`.
    pub what: &'a str,
}

/// Unified internal error raised across Xen Orchestra and XAPI collectors.
#[derive(Debug, Clone)]
pub enum XcpNgCollectorError {
    /// Explicit collector classification.
    Decision {
        /// Exact error code.
        code: XcpNgCollectionErrorCode,
        /// Exact user-facing sentence.
        message: String,
        /// Optional presented certificate.
        presented_certificate: Option<Box<XcpNgPresentedCertificate>>,
    },
    /// Transport / DNS / TLS / HTTP framing failure.
    Transport(XcpNgTransportError),
    /// XAPI JSON-RPC error response (`XapiError`).
    XapiFault {
        /// XAPI error code (e.g. `HOST_IS_SLAVE`, `SESSION_AUTHENTICATION_FAILED`, `RBAC_PERMISSION_DENIED`).
        code: String,
        /// Error parameters.
        params: Vec<String>,
        /// JSON-RPC method invoked.
        method: String,
    },
    /// Non-XAPI answer on `/jsonrpc` or `/rrd_updates` (`XapiNotXapiError`).
    NotXapi {
        /// Detail sentence (e.g. `"answered HTTP 404 at /jsonrpc"`).
        message: String,
        /// HTTP status code.
        status: u16,
    },
}

impl XcpNgCollectorError {
    /// Convenience constructor for an explicit decision without a certificate.
    pub fn decision(code: XcpNgCollectionErrorCode, message: impl Into<String>) -> Self {
        Self::Decision {
            code,
            message: message.into(),
            presented_certificate: None,
        }
    }
}

impl std::fmt::Display for XcpNgCollectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decision { message, .. } => f.write_str(message),
            Self::Transport(err) => write!(f, "{err}"),
            Self::XapiFault { code, params, .. } => write!(f, "{code}({})", params.join(", ")),
            Self::NotXapi { message, .. } => f.write_str(message),
        }
    }
}

impl From<XcpNgTransportError> for XcpNgCollectorError {
    fn from(err: XcpNgTransportError) -> Self {
        Self::Transport(err)
    }
}

/// Formats a TLS certificate refusal sentence in the words of `what` (`describeCertificateRefusal`).
pub fn describe_certificate_refusal(
    is_changed: bool,
    presented: &XcpNgPresentedCertificate,
    where_str: &str,
    what: &str,
    trusted_fingerprint: Option<&str>,
) -> String {
    if is_changed {
        let trusted = trusted_fingerprint.and_then(normalize_certificate_fingerprint);
        let trusted_part = trusted
            .map(|fp| format!(", trusted {fp}"))
            .unwrap_or_default();
        return format!(
            "{where_str} presented a different certificate from the one trusted for it (SHA-256 {}{trusted_part}). Nothing was sent. If {what}'s certificate was renewed, check the new fingerprint and trust it.",
            presented.fingerprint256
        );
    }

    let auth_err = presented
        .verification_error
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("verification failed");
    let subject = if presented.subject.is_empty() {
        "an unnamed subject"
    } else {
        presented.subject.as_str()
    };
    let issuer = if presented.issuer.is_empty() {
        "an unnamed issuer"
    } else {
        presented.issuer.as_str()
    };
    format!(
        "{where_str}'s certificate is not trusted by the probe ({auth_err}). Issued to {subject} by {issuer}, SHA-256 {}. Nothing was sent. Check this fingerprint against {what}'s certificate and trust it.",
        presented.fingerprint256
    )
}

/// Classifies any XCP-ng collector error (`classifyXcpNgError` + `XapiCollector.fail`).
pub fn classify_xcp_ng_error(
    error: &XcpNgCollectorError,
    ctx: XcpNgErrorContext<'_>,
    trusted_fingerprint: Option<&str>,
) -> ClassifiedXcpNgError {
    let where_str = format!("{}:{}", ctx.host, ctx.port);
    match error {
        XcpNgCollectorError::Decision {
            code,
            message,
            presented_certificate,
        } => ClassifiedXcpNgError {
            code: *code,
            message: message.clone(),
            presented_certificate: presented_certificate.as_deref().cloned(),
        },
        XcpNgCollectorError::XapiFault {
            code,
            params,
            method,
        } => {
            if code == "RBAC_PERMISSION_DENIED" {
                ClassifiedXcpNgError {
                    code: XcpNgCollectionErrorCode::NoPermission,
                    message: format!(
                        "The account may not read the pool (RBAC_PERMISSION_DENIED for {method}). Give the Active Directory user the read-only role on the pool."
                    ),
                    presented_certificate: None,
                }
            } else {
                ClassifiedXcpNgError {
                    code: XcpNgCollectionErrorCode::ApiError,
                    message: format!(
                        "XAPI at {where_str} answered {method} with {code}({}).",
                        params.join(", ")
                    ),
                    presented_certificate: None,
                }
            }
        }
        XcpNgCollectorError::NotXapi { message, .. } => ClassifiedXcpNgError {
            code: XcpNgCollectionErrorCode::NotXapi,
            message: format!(
                "{where_str} is not an XCP-ng host's XAPI: it {message}. Enter the pool master's address."
            ),
            presented_certificate: None,
        },
        XcpNgCollectorError::Transport(t) => match t {
            XcpNgTransportError::CertificateUntrusted { cert, .. } => ClassifiedXcpNgError {
                code: XcpNgCollectionErrorCode::UntrustedCertificate,
                message: describe_certificate_refusal(
                    false,
                    cert,
                    &where_str,
                    ctx.what,
                    trusted_fingerprint,
                ),
                presented_certificate: Some((**cert).clone()),
            },
            XcpNgTransportError::CertificateChanged { cert, .. } => ClassifiedXcpNgError {
                code: XcpNgCollectionErrorCode::CertificateChanged,
                message: describe_certificate_refusal(
                    true,
                    cert,
                    &where_str,
                    ctx.what,
                    trusted_fingerprint,
                ),
                presented_certificate: Some((**cert).clone()),
            },
            XcpNgTransportError::AddressNotFound(msg) => ClassifiedXcpNgError {
                code: XcpNgCollectionErrorCode::AddressNotFound,
                message: msg.clone(),
                presented_certificate: None,
            },
            XcpNgTransportError::AddressNotAllowed(msg) => ClassifiedXcpNgError {
                code: XcpNgCollectionErrorCode::AddressNotAllowed,
                message: msg.clone(),
                presented_certificate: None,
            },
            XcpNgTransportError::ConnectionRefused(_) => ClassifiedXcpNgError {
                code: XcpNgCollectionErrorCode::ConnectionRefused,
                message: format!(
                    "{where_str} refused the connection: nothing listens on port {} there. {} serves HTTPS on port 443 unless it was changed.",
                    ctx.port, ctx.what
                ),
                presented_certificate: None,
            },
            XcpNgTransportError::ConnectionTimedOut(_) => ClassifiedXcpNgError {
                code: XcpNgCollectionErrorCode::ConnectionTimedOut,
                message: format!(
                    "The probe got no answer from {where_str}: it did not complete a TLS connection in time. Allow the probe's machine to reach {} on TCP {}, or pick a probe in its network.",
                    ctx.what, ctx.port
                ),
                presented_certificate: None,
            },
            XcpNgTransportError::ConnectionFailed { code, message } => ClassifiedXcpNgError {
                code: XcpNgCollectionErrorCode::ConnectionFailed,
                message: format!("The probe could not connect to {where_str} ({code}): {message}"),
                presented_certificate: None,
            },
            XcpNgTransportError::TlsFailed(msg) => ClassifiedXcpNgError {
                code: XcpNgCollectionErrorCode::TlsFailed,
                message: if msg.starts_with("The secure connection") {
                    format!("{msg} Check that the address points at an HTTPS port.")
                } else {
                    format!(
                        "The secure connection to {where_str} failed: {msg} Check that the address points at an HTTPS port."
                    )
                },
                presented_certificate: None,
            },
            XcpNgTransportError::RequestTimedOut(_) => ClassifiedXcpNgError {
                code: XcpNgCollectionErrorCode::TimedOut,
                message: format!(
                    "{} at {where_str} did not answer in time. It may be overloaded; collect less often, or check its health.",
                    ctx.what
                ),
                presented_certificate: None,
            },
            XcpNgTransportError::ResponseTooLarge(_) => ClassifiedXcpNgError {
                code: XcpNgCollectionErrorCode::PayloadTooLarge,
                message: format!(
                    "{} at {where_str} answered with more than one probe reads at once. Use the XCP-ng Agent for it.",
                    ctx.what
                ),
                presented_certificate: None,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_xapi_and_transport_errors_accurately() {
        let ctx = XcpNgErrorContext {
            host: "10.0.0.10",
            port: 443,
            what: "the pool master",
        };
        let rbac = classify_xcp_ng_error(
            &XcpNgCollectorError::XapiFault {
                code: "RBAC_PERMISSION_DENIED".to_string(),
                params: vec!["pool.get_all_records".to_string()],
                method: "pool.get_all_records".to_string(),
            },
            ctx,
            None,
        );
        assert_eq!(rbac.code, XcpNgCollectionErrorCode::NoPermission);
        assert!(rbac.message.contains("read-only role"));

        let large = classify_xcp_ng_error(
            &XcpNgCollectorError::Transport(XcpNgTransportError::ResponseTooLarge(
                "too big".to_string(),
            )),
            ctx,
            None,
        );
        assert_eq!(large.code, XcpNgCollectionErrorCode::PayloadTooLarge);
        assert!(large.message.contains("Use the XCP-ng Agent"));
    }
}
