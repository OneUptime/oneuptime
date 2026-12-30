//! The check of a server's certificates: OpenSSL's of the chain and Node's of the name, with
//! Node's way of telling what was found.
//!
//! OpenSSL would stop at the first problem. Node let it go on and reported the last one, so an
//! expired certificate is called expired whoever signed it, and the words and codes people know
//! come from that. The same is done here, but the verdict falls inside the handshake: a server
//! that is refused gets neither the client's certificate nor a byte of what was to be sent.

use crate::error::{ChainProblem, TlsError};
use crate::limits::{self, Limits};
use crate::name::names;
use crate::options::{Check, Options, Watcher};
use crate::stream::Session;
use openssl::ssl::{Error as SslError, Ssl, SslContext, SslMethod, SslRef, SslVerifyMode};
use openssl::x509::{X509StoreContextRef, X509VerifyResult, X509};
use ou_connect::{Host, NameMismatch};
use parking_lot::Mutex;
use std::io;
use std::sync::Arc;
use std::time::Instant;

/// Where a handshake that failed had got to.
#[derive(Debug)]
pub(crate) struct Stop {
    /// Why the server's certificates were refused, if they were.
    refusal: Option<TlsError>,
    /// Whether the server had chosen a cipher.
    chosen: bool,
}

impl Stop {
    /// Why the handshake failed, `error` being OpenSSL's.
    pub(crate) fn because(self, error: SslError) -> io::Error {
        match self.refusal {
            Some(refusal) => refusal.into(),
            None => TlsError::of_handshake(error, self.chosen),
        }
    }
}

/// The check of one connection.
#[derive(Debug)]
pub(crate) struct Judge {
    check: Check,
    findings: Arc<Mutex<Findings>>,
    watcher: Option<Watcher>,
    /// When the handshake began.
    began: Instant,
}

/// What was found so far.
#[derive(Debug, Default)]
struct Findings {
    /// The last problem of the chain.
    chain: Option<ChainProblem>,
    /// Whether the server sent its own certificate alone and nothing trusted signed it.
    alone: bool,
    /// Why the server's own certificate does not name the host, or may not, if so.
    name: Option<TlsError>,
    /// Whether OpenSSL got through the chain to the server's own certificate.
    judged: bool,
}

impl Findings {
    fn add(&mut self, context: &X509StoreContextRef) {
        let problem = ChainProblem::at(context.error(), context.error_depth());
        self.alone |= problem.is_unknown_issuer() && context.error_depth() == 0;
        self.chain = Some(problem);
    }

    /// What is wrong, if anything: the chain first, the name only of a chain that is good.
    fn problem(&self) -> Option<TlsError> {
        let chain = self.chain.map(|last| {
            if self.alone && !last.is_of_time() {
                ChainProblem::FIRST_UNVERIFIED
            } else {
                last
            }
        });
        chain
            .map(TlsError::Certificate)
            .or_else(|| self.name.clone())
    }
}

impl Judge {
    /// Has `ssl` check the server's certificates as `options` say. `host` is what the server's
    /// own is to name, or why none can name it, and `limited` the authorities that are trusted
    /// for some names alone.
    pub(crate) fn watch(
        ssl: &mut Ssl,
        options: &Options,
        host: Result<Host, TlsError>,
        limited: Arc<[(X509, Limits)]>,
    ) -> Self {
        let check = options.check;
        let mode = match check {
            Check::Required | Check::ChainOnly => SslVerifyMode::PEER,
            Check::Skipped => SslVerifyMode::NONE,
        };
        let findings = Arc::new(Mutex::new(Findings::default()));
        let found = Arc::clone(&findings);
        // OpenSSL calls this for each problem, and then once for each certificate that is done,
        // the server's own last.
        ssl.set_verify_callback(mode, move |good, context| {
            let mut found = found.lock();
            if !good {
                found.add(context);
            } else if context.error_depth() == 0 {
                found.judged = true;
                found.name = match &host {
                    _ if check == Check::ChainOnly => None,
                    Ok(host) => {
                        let names = context.current_cert().map(names).unwrap_or_default();
                        let mismatch = NameMismatch::between(host, &names).map(TlsError::Name);
                        mismatch.or_else(|| beyond_limits(host, context, &limited))
                    }
                    Err(no_name) => Some(no_name.clone()),
                };
            }
            // After the verdict the first problem ends the check at once. OpenSSL would go on, and
            // compares the addresses of some certificates for a minute (CVE-2026-120664).
            let goes_on = !found.judged || found.problem().is_none();
            // It ends the handshake as well, unless the check is skipped.
            if !goes_on && check != Check::Skipped {
                refuse(context);
            }
            goes_on
        });
        Self {
            check,
            findings,
            watcher: options.watcher.clone(),
            began: Instant::now(),
        }
    }

    /// Where the handshake of `ssl`, which failed, had got to.
    pub(crate) fn stopped(&self, ssl: &SslRef) -> Stop {
        Stop {
            refusal: self.problem(ssl).filter(|_| self.check != Check::Skipped),
            chosen: ssl.current_cipher().is_some(),
        }
    }

    /// Whether the connection, whose handshake is done, may be used, and what a check would have
    /// said of the certificates of one that skips it.
    pub(crate) fn done(&self, ssl: &SslRef) -> Result<Option<TlsError>, TlsError> {
        let is_judged = self.findings.lock().judged;
        // A client can ask for an anonymous cipher. Then no certificate comes, and none is checked.
        let problem = self
            .problem(ssl)
            .or_else(|| (!is_judged).then(|| TlsError::other("the server showed no certificate")));
        if self.check != Check::Skipped {
            if let Some(refusal) = problem {
                return Err(refusal);
            }
        }
        if let Some(watcher) = &self.watcher {
            watcher.show(Session::of(ssl), self.began.elapsed());
        }
        Ok(problem)
    }

    /// What is wrong with the server's certificates, if anything.
    fn problem(&self, ssl: &SslRef) -> Option<TlsError> {
        let found = self.findings.lock();
        let problem = found.judged.then(|| found.problem()).flatten();
        let result = ssl.verify_result();
        problem.or_else(|| {
            (result != X509VerifyResult::OK)
                .then(|| TlsError::Certificate(ChainProblem::at(result, 0)))
        })
    }
}

/// Whether an authority above the server's own certificate, which names `host`, may not sign for
/// it. An address counts in the `subjectAltName` alone, which OpenSSL holds against them itself.
fn beyond_limits(
    host: &Host,
    context: &X509StoreContextRef,
    limited: &[(X509, Limits)],
) -> Option<TlsError> {
    let Host::Dns(host) = host else {
        return None;
    };
    limits::problem(host, context.chain()?, limited).map(TlsError::Certificate)
}

/// Prepares OpenSSL for the end of a handshake whose certificates are refused.
fn refuse(context: &mut X509StoreContextRef) {
    if context.error() == X509VerifyResult::OK {
        // The name is wrong, of which OpenSSL knows nothing. The server is told that a handshake
        // failed, not of an internal error.
        context.set_error(X509VerifyResult::APPLICATION_VERIFICATION);
    }
    // OpenSSL's list of errors may quote the certificate, and the openssl crate panics on a
    // quote that is no UTF-8. The crate has no call that only empties the list. This one begins
    // with it, and takes back what it then says of the file, of which there is none.
    if let Ok(mut emptying) = SslContext::builder(SslMethod::tls_client()) {
        let _ = emptying.set_certificate_chain_file("");
    }
}
