//! What is wrong with an agent's TLS connection to its database, and what to change.

use ou_http_kit::TlsError;
use ou_resource_policy::database::DatabaseEngine;

/// Why the TLS connection to a database of `engine` failed, and what the person who runs the
/// agent changes. `None` where it is not about a certificate: nothing there speaks TLS, or the
/// server closed the connection.
pub fn refused_tls(reason: &TlsError, engine: DatabaseEngine) -> Option<String> {
    let said = reason.in_full();
    if reason.is_of_unknown_signer() {
        let its_own = match engine {
            DatabaseEngine::MySql => " (the server's own is ca.pem in its data directory)",
            _ => ", or to the certificate itself where the server made its own",
        };
        return Some(format!("the server's TLS certificate is not trusted ({said}). Set ONEUPTIME_AI_DATABASE_CA_FILE to the CA bundle that signed it{its_own}, or DATABASE_TLS_INSECURE_SKIP_VERIFY=true to accept it without verification."));
    }
    if reason.is_of_dates() {
        return Some(format!("the server's TLS certificate is not valid today ({said}). Renew it or, if it is, set the clock of the agent's machine."));
    }
    let lets_the_agent_in = match engine {
        DatabaseEngine::Redis => " (tls-auth-clients no)",
        DatabaseEngine::MongoDb => " (net.tls.allowConnectionsWithoutCertificates: true)",
        DatabaseEngine::PostgreSql | DatabaseEngine::MySql => "",
    };
    match reason {
        TlsError::Name(mismatch) => {
            let wanted = mismatch.wanted();
            Some(format!("the server's TLS certificate is for another name ({said}). Set DATABASE_ENDPOINT to a name it has, make a certificate for this one (with openssl: -addext \"subjectAltName={wanted}\"), or set DATABASE_TLS_INSECURE_SKIP_VERIFY=true to accept it without verification."))
        }
        TlsError::Certificate(_) => Some(format!("the server's TLS certificate cannot be used ({said}). Give the server another one, or set DATABASE_TLS_INSECURE_SKIP_VERIFY=true to accept it without verification.")),
        reason if reason.is_of_clients_certificate() => Some(format!("the server asks for a client certificate, and the agent has none ({said}). Have the server let the agent's login in without one{lets_the_agent_in}.")),
        TlsError::Alert(_) => Some(format!("the server refused the TLS connection ({said}). It may ask for a client certificate, which the agent does not have{lets_the_agent_in}, or allow no version or cipher that the agent uses (TLS 1.3, or TLS 1.2 with ECDHE).")),
        _ => None,
    }
}
