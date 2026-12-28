//! How OneUptime signs in to MySQL. sqlx does the talking; where it cannot get an account in, the
//! person who set up the connection reads what to change.

use sqlx_driver::error::{DatabaseError, ErrorKind};
use sqlx_driver::mysql::{MySqlConnectOptions, MySqlConnection, MySqlDatabaseError, MySqlSslMode};
use sqlx_driver::Error;

/// MySQL's number for "Bad handshake".
const BAD_HANDSHAKE: u16 = 1043;

const CLEAR_TEXT_NEEDS_TLS: &str = "MySQL asks for this user's password in plain text \
     (mysql_clear_password), which needs TLS. Turn on TLS for this connection (in a connection \
     string: ssl-mode=VERIFY_IDENTITY).";

/// Without TLS, sqlx asks such a server for its key in place of the login, and MySQL hangs up. An
/// account of `sha256_password` on a server with another default gets in.
const DEFAULT_NEEDS_TLS: &str = "MySQL refused the login (Bad handshake). Without TLS, OneUptime \
     cannot sign in to a server whose own default login is sha256_password. Turn on TLS for this \
     connection (in a connection string: ssl-mode=VERIFY_IDENTITY), or give MySQL's \
     default_authentication_plugin another value.";

/// Opens a connection to MySQL with `options`.
///
/// An account of `mysql_clear_password` (PAM, LDAP) gets in over a connection that is never
/// without TLS. The other accounts' passwords go through TLS as they are, too.
pub(crate) async fn sign_in(options: &MySqlConnectOptions) -> Result<MySqlConnection, Error> {
    let has_tls = matches!(
        options.get_ssl_mode(),
        MySqlSslMode::Required | MySqlSslMode::VerifyCa | MySqlSslMode::VerifyIdentity
    );
    let options = options.clone().enable_cleartext_plugin(has_tls);
    sqlx_driver::ConnectOptions::connect(&options)
        .await
        .map_err(|error| match reason(&error, has_tls) {
            Some(reason) => Error::Database(Box::new(Refused(reason))),
            None => error,
        })
}

/// What to tell a person in place of sqlx's own words for `error`, which name its parts.
fn reason(error: &Error, has_tls: bool) -> Option<String> {
    match error {
        Error::Protocol(said) if said.starts_with("mysql_cleartext_plugin disabled") => {
            Some(CLEAR_TEXT_NEEDS_TLS.to_string())
        }
        Error::Protocol(said) => {
            let kind = said.strip_prefix("unknown authentication plugin: ")?;
            // MySQL's names have at most 64 characters.
            let kind: String = kind.chars().take_while(|c| *c != ' ').take(64).collect();
            Some(format!(
                "This MySQL user signs in with {kind}, which OneUptime does not support. Use a \
                 user that signs in with caching_sha2_password or mysql_native_password."
            ))
        }
        Error::Database(said) if !has_tls => said
            .try_downcast_ref::<MySqlDatabaseError>()
            .is_some_and(|said| said.number() == BAD_HANDSHAKE)
            .then(|| DEFAULT_NEEDS_TLS.to_string()),
        _ => None,
    }
}

/// A login that did not come about, as the database's own refusals are told: in its words alone.
#[derive(Debug)]
struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

impl DatabaseError for Refused {
    fn message(&self) -> &str {
        &self.0
    }

    fn as_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
        self
    }

    fn as_error_mut(&mut self) -> &mut (dyn std::error::Error + Send + Sync + 'static) {
        self
    }

    fn into_error(self: Box<Self>) -> Box<dyn std::error::Error + Send + Sync + 'static> {
        self
    }

    fn kind(&self) -> ErrorKind {
        ErrorKind::Other
    }
}
