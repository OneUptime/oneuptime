//! The connection strings people save for Data Observability and Data Security, which the server
//! and a probe read. What one asks of TLS means what it meant to the drivers of the Node release
//! (`pg-connection-string` 2.9, `mysql2` 3.23). sqlx reads some of it otherwise:
//! `sslmode=require` takes any certificate there, `sslmode=no-verify` is refused, and `ssl=true`
//! is passed over.

use crate::js::utf16_prefix;
use crate::session::SessionError;
use ou_tls::{Check, TlsError};
use serde_json::{Map, Value};
use sqlx::mysql::{MySqlConnectOptions, MySqlSslMode};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::ConnectOptions;
use std::error::Error;
use std::io;
use url::Url;

// The names of each setting, the one people know first.
const POSTGRES_MODE: &[&str] = &["sslmode", "ssl-mode"];
const POSTGRES_CA: &[&str] = &["sslrootcert", "ssl-root-cert", "ssl-ca"];
const POSTGRES_CERTIFICATE: &[&str] = &["sslcert", "ssl-cert"];
const POSTGRES_KEY: &[&str] = &["sslkey", "ssl-key"];
const MYSQL_MODE: &[&str] = &["ssl-mode", "sslmode"];
const MYSQL_CA: &[&str] = &["ssl-ca", "sslca"];
const MYSQL_CERTIFICATE: &[&str] = &["ssl-cert", "sslcert"];
const MYSQL_KEY: &[&str] = &["ssl-key", "sslkey"];

/// How much is said of why TLS failed. A stored error has room for 300 characters, and what to
/// change comes last.
const REASON: usize = 130;

/// How the words of some refusals begin, which says nothing the rest does not.
const OPENINGS: [&str; 2] = [
    "TLS failed: ",
    "Hostname/IP does not match certificate's altnames: ",
];

/// How to connect to the PostgreSQL or Redshift database `connection_string` names.
pub async fn postgres_options(connection_string: &str) -> Result<PgConnectOptions, SessionError> {
    let url = parse(connection_string)?;
    let mode = postgres_mode(&url, std::env::var("PGSSLMODE").ok());
    let mode = as_the_installation_checks(mode, Check::of_process());
    let ca = pem_of(&url, POSTGRES_CA).await?;
    let certificate = pem_of(&url, POSTGRES_CERTIFICATE).await?;
    let key = pem_of(&url, POSTGRES_KEY).await?;
    let of_tls = [
        POSTGRES_MODE,
        POSTGRES_CA,
        POSTGRES_CERTIFICATE,
        POSTGRES_KEY,
        &["ssl", "uselibpqcompat"],
    ];
    let mut options = PgConnectOptions::from_url(&without(url, &of_tls.concat()))?.ssl_mode(mode);
    if let Some(ca) = ca {
        options = options.ssl_root_cert_from_pem(ca);
    }
    if let Some(certificate) = certificate {
        options = options.ssl_client_cert_from_pem(certificate);
    }
    if let Some(key) = key {
        options = options.ssl_client_key_from_pem(key);
    }
    Ok(options)
}

/// As [`postgres_options`], of a string that a project gave OneUptime's own servers: they connect
/// with what the string holds alone, never inheriting host `PG*` environment variables, password
/// files (`.pgpass` / `PGPASSFILE`), or local certificate/key files from disk.
pub async fn project_postgres_options(
    connection_string: &str,
) -> Result<PgConnectOptions, SessionError> {
    let url = parse(connection_string)?;
    let mode = postgres_mode(&url, None);
    let mode = as_the_installation_checks(mode, Check::of_process());
    let ca = inline_pem_of(&url, POSTGRES_CA)?;
    let certificate = inline_pem_of(&url, POSTGRES_CERTIFICATE)?;
    let key = inline_pem_of(&url, POSTGRES_KEY)?;
    let has_host =
        url.host_str().is_some_and(|host| !host.is_empty()) || last(&url, &["host"]).is_some();
    let has_port = url.port().is_some() || last(&url, &["port"]).is_some();
    let has_user = !url.username().is_empty() || last(&url, &["user"]).is_some();
    let has_password = url.password().is_some() || last(&url, &["password"]).is_some();
    let has_database =
        !url.path().trim_start_matches('/').is_empty() || last(&url, &["dbname"]).is_some();
    let has_app_name = last(&url, &["application_name"]).is_some();
    let of_tls = [
        POSTGRES_MODE,
        POSTGRES_CA,
        POSTGRES_CERTIFICATE,
        POSTGRES_KEY,
        &["ssl", "uselibpqcompat", "passfile"],
    ];
    let mut sanitized = without(url, &of_tls.concat());
    if !has_password {
        // An explicit password keeps `PgConnectOptions::from_url` from calling `pgpass::load_password`.
        sanitized.query_pairs_mut().append_pair("password", "");
    }
    let mut options = PgConnectOptions::from_url(&sanitized)?.ssl_mode(mode);
    if !has_host {
        options = options.host("");
    }
    if !has_port {
        options = options.port(5432);
    }
    if !has_user {
        options = options.username("");
    }
    if !has_password {
        options = options.password("");
    }
    if !has_database {
        let fallback_db = if options.get_username().is_empty() {
            "postgres".to_string()
        } else {
            options.get_username().to_string()
        };
        options = options.database(&fallback_db);
    }
    if !has_app_name {
        options = options.application_name("");
    }
    // Empty inline placeholders overwrite any `PGSSLROOTCERT`, `PGSSLCERT`, or `PGSSLKEY`
    // inherited from the process environment; `ou-postgres-relay` treats empty inline data as unset.
    options = options
        .ssl_root_cert_from_pem(ca.unwrap_or_default())
        .ssl_client_cert_from_pem(certificate.unwrap_or_default())
        .ssl_client_key_from_pem(key.unwrap_or_default());
    Ok(options)
}

/// The TLS `url` asks for or, where it says nothing, `environment`: `PGSSLMODE`. Whoever asks for
/// TLS gets the certificate checked, and the name in it, unless `uselibpqcompat=true` says that a
/// mode is to mean what it means to libpq.
fn postgres_mode(url: &Url, environment: Option<String>) -> PgSslMode {
    let has_ca = last(url, POSTGRES_CA).is_some();
    let names_files =
        has_ca || last(url, POSTGRES_CERTIFICATE).is_some() || last(url, POSTGRES_KEY).is_some();
    let ssl = last(url, &["ssl"]).map(|ssl| match ssl.as_str() {
        "0" | "false" => "disable".to_string(),
        "no-verify" => ssl,
        _ => "verify-full".to_string(),
    });
    let asked = last(url, POSTGRES_MODE)
        .or_else(|| names_files.then(|| "verify-full".to_string()))
        .or(ssl)
        .or(environment);
    let Some(asked) = asked else {
        return PgSslMode::Prefer;
    };
    let is_as_libpq = last(url, &["uselibpqcompat"]).as_deref() == Some("true");
    match asked.to_ascii_lowercase().as_str() {
        "disable" => PgSslMode::Disable,
        "no-verify" => PgSslMode::Require,
        "prefer" if is_as_libpq => PgSslMode::Prefer,
        "require" | "verify-ca" if is_as_libpq && has_ca => PgSslMode::VerifyCa,
        "require" if is_as_libpq => PgSslMode::Require,
        _ => PgSslMode::VerifyFull,
    }
}

/// `mode` where the installation has `NODE_TLS_REJECT_UNAUTHORIZED=0`: a certificate is asked for
/// and not checked, whatever authority it names, as in Node (#17957).
fn as_the_installation_checks(mode: PgSslMode, check: Check) -> PgSslMode {
    match (check, mode) {
        (Check::Skipped, PgSslMode::VerifyCa | PgSslMode::VerifyFull) => PgSslMode::Require,
        (_, mode) => mode,
    }
}

/// How to connect to the MySQL or MariaDB database `connection_string` names. Its certificate is
/// checked for the host named there, also when the options are given an address in its place.
pub async fn mysql_options(connection_string: &str) -> Result<MySqlConnectOptions, SessionError> {
    let url = parse(connection_string)?;
    let mode = last(&url, MYSQL_MODE);
    let ssl = last(&url, &["ssl"]);
    let names_server = last(&url, &["tls-sni-servername"]).is_some();
    let ca = pem_of(&url, MYSQL_CA).await?;
    let certificate = pem_of(&url, MYSQL_CERTIFICATE).await?;
    let key = pem_of(&url, MYSQL_KEY).await?;
    let of_tls = [MYSQL_MODE, MYSQL_CA, MYSQL_CERTIFICATE, MYSQL_KEY, &["ssl"]];
    let mut options = MySqlConnectOptions::from_url(&without(url, &of_tls.concat()))?;
    if !names_server {
        let host = options.get_host().trim_matches(['[', ']']).to_string();
        options = options.tls_sni_servername(&host);
    }
    // MySQL's own setting goes before the one of `mysql2`.
    if let Some(mode) = mode {
        options = options.ssl_mode(mysql_mode(&mode, ca.is_some())?);
    } else if let Some(ssl) = ssl {
        options = with_ssl(options, &ssl)?;
    } else if ca.is_some() {
        options = options.ssl_mode(MySqlSslMode::VerifyCa);
    }
    Ok(with_files(options, ca, certificate, key))
}

/// What `asked`, MySQL's own setting, means to its clients. Node passed over the setting, so a
/// string may hold a mode of PostgreSQL's as well.
fn mysql_mode(asked: &str, has_ca: bool) -> Result<MySqlSslMode, SessionError> {
    Ok(match asked.to_ascii_lowercase().replace('-', "_").as_str() {
        "disabled" | "disable" => MySqlSslMode::Disabled,
        "preferred" | "prefer" | "allow" => MySqlSslMode::Preferred,
        "required" | "require" | "no_verify" => MySqlSslMode::Required,
        "verify_ca" if has_ca => MySqlSslMode::VerifyCa,
        // A public authority signs for anybody, so its signature alone says nothing.
        "verify_ca" | "verify_identity" | "verify_full" => MySqlSslMode::VerifyIdentity,
        _ => {
            return Err(SessionError("ssl-mode in the connection string has to be DISABLED, PREFERRED, REQUIRED, VERIFY_CA or VERIFY_IDENTITY.".to_string()))
        }
    })
}

/// `options` with the TLS of `ssl`, the setting of `mysql2`: those of Node's TLS, as JSON. It
/// looked at the name in a certificate only where `verifyIdentity` asks for it.
fn with_ssl(options: MySqlConnectOptions, ssl: &str) -> Result<MySqlConnectOptions, SessionError> {
    match ssl {
        "0" | "false" => return Ok(options.ssl_mode(MySqlSslMode::Disabled)),
        "1" | "true" => return Ok(options.ssl_mode(MySqlSslMode::VerifyIdentity)),
        _ => {}
    }
    // The one name `mysql2` knew in place of JSON is `Amazon RDS`, whose CAs it brought along.
    let settings: Map<String, Value> = serde_json::from_str(ssl).map_err(|_| {
        SessionError("The ssl setting of the connection string is not one OneUptime knows. Set ssl-mode=REQUIRED in its place to take any certificate, or, through a probe, ssl-mode=VERIFY_IDENTITY and ssl-ca to the file of the database's CA.".to_string())
    })?;
    let is = |name: &str, value: bool| settings.get(name) == Some(&Value::Bool(value));
    let mode = if is("rejectUnauthorized", false) {
        MySqlSslMode::Required
    } else if is("verifyIdentity", true) {
        MySqlSslMode::VerifyIdentity
    } else {
        MySqlSslMode::VerifyCa
    };
    let pem = |name: &str| {
        let pem = settings.get(name).and_then(Value::as_str);
        pem.map(|pem| pem.as_bytes().to_vec())
    };
    let options = options.ssl_mode(mode);
    Ok(with_files(options, pem("ca"), pem("cert"), pem("key")))
}

fn with_files(
    mut options: MySqlConnectOptions,
    ca: Option<Vec<u8>>,
    certificate: Option<Vec<u8>>,
    key: Option<Vec<u8>>,
) -> MySqlConnectOptions {
    if let Some(ca) = ca {
        options = options.ssl_ca_from_pem(ca);
    }
    if let Some(certificate) = certificate {
        options = options.ssl_client_cert_from_pem(certificate);
    }
    if let Some(key) = key {
        options = options.ssl_client_key_from_pem(key);
    }
    options
}

/// Why the PostgreSQL or Redshift database of a connection string was not reached and, where its
/// TLS is why, which setting to change.
pub fn postgres_error(error: sqlx::Error) -> SessionError {
    explained(
        error,
        [
            "sslmode=disable",
            "sslmode=no-verify",
            "sslrootcert",
            "sslcert and sslkey",
        ],
    )
}

/// As [`postgres_error`], of a MySQL or MariaDB database.
pub fn mysql_error(error: sqlx::Error) -> SessionError {
    explained(
        error,
        [
            "ssl-mode=DISABLED",
            "ssl-mode=REQUIRED",
            "ssl-ca",
            "ssl-cert and ssl-key",
        ],
    )
}

fn explained(error: sqlx::Error, [no_tls, no_check, ca, own]: [&str; 4]) -> SessionError {
    let reason: &(dyn Error + Send + Sync + 'static) = match &error {
        sqlx::Error::Tls(reason) => reason.as_ref(),
        // With TLS 1.3 a server says what it has against a client only after the handshake.
        sqlx::Error::Io(reason) if TlsError::of(reason).is_some() => reason,
        _ => return error.into(),
    };
    let words = reason.to_string();
    if words == "server does not support TLS" {
        return SessionError(format!(
            "The database offers no TLS. Set {no_tls} in the connection string to connect without it."
        ));
    }
    let shorter = OPENINGS.iter().find_map(|start| words.strip_prefix(start));
    let words = utf16_prefix(shorter.unwrap_or(&words), REASON);
    let refusal = tls_error(reason);
    let to_change = match refusal {
        Some(refusal) if refusal.is_of_unknown_signer() => format!(" Set {no_check} in the connection string to take any certificate, or, through a probe, {ca} to the file of your own CA."),
        Some(refusal) if refusal.is_of_certificate() => {
            format!(" Set {no_check} in the connection string to take any certificate.")
        }
        Some(refusal) if refusal.is_of_clients_certificate() => format!(" Through a probe, set {own} in the connection string to the files of a client certificate this database takes."),
        Some(
            TlsError::NoCommonCipher(_)
            | TlsError::NoCommonVersion(_)
            | TlsError::WeakKeyExchange
            | TlsError::NotTls
            | TlsError::Closed,
        ) => format!(" Set {no_tls} in the connection string to connect without TLS."),
        _ => String::new(),
    };
    SessionError(format!("TLS failed: {words}.{to_change}"))
}

/// The reason of TLS in `error`, which the driver holds in one way and the relay in others.
fn tls_error<'a>(error: &'a (dyn Error + Send + Sync + 'static)) -> Option<&'a TlsError> {
    let of_driver = error.downcast_ref::<native_tls::Error>();
    let told = of_driver
        .map(native_tls::Error::get_ref)
        .or_else(|| error.downcast_ref::<io::Error>());
    told.and_then(TlsError::of).or_else(|| error.downcast_ref())
}

fn parse(connection_string: &str) -> Result<Url, SessionError> {
    let url = Url::parse(connection_string.trim());
    url.map_err(|error| sqlx::Error::Configuration(error.into()).into())
}

/// What `url` sets last under one of `names`: the drivers go by the last too.
fn last(url: &Url, names: &[&str]) -> Option<String> {
    let set = url.query_pairs();
    let set = set.filter(|(name, value)| names.contains(&name.as_ref()) && !value.is_empty());
    set.last().map(|(_, value)| value.into_owned())
}

/// `url` without the settings `names`.
fn without(mut url: Url, names: &[&str]) -> Url {
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .into_owned()
        .filter(|(name, _)| !names.contains(&name.as_str()))
        .collect();
    url.query_pairs_mut().clear().extend_pairs(kept);
    url
}

/// Inline PEM certificates or keys `url` sets under one of `names`; rejects local file paths so
/// project-supplied connection strings cannot read files from OneUptime's servers.
fn inline_pem_of(url: &Url, names: &[&str]) -> Result<Option<Vec<u8>>, SessionError> {
    let Some(set) = last(url, names) else {
        return Ok(None);
    };
    if set.trim_start().starts_with("-----BEGIN") {
        return Ok(Some(set.into_bytes()));
    }
    let name = names.first().copied().unwrap_or_default();
    Err(SessionError(format!(
        "The {name} setting cannot read a local file on OneUptime's servers."
    )))
}

/// The certificates or the key `url` sets under one of `names`: the text itself, or that of the
/// file it names.
async fn pem_of(url: &Url, names: &[&str]) -> Result<Option<Vec<u8>>, SessionError> {
    let Some(set) = last(url, names) else {
        return Ok(None);
    };
    if set.trim_start().starts_with("-----BEGIN") {
        return Ok(Some(set.into_bytes()));
    }
    let pem = tokio::fs::read(&set).await.map_err(|error| {
        let name = names.first().copied().unwrap_or_default();
        SessionError(format!(
            "The file {set}, which {name} in the connection string names, cannot be read: {error}."
        ))
    })?;
    Ok(Some(pem))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_tls::testing::{
        cases, postgres_over_tls, Certificate, Speaks, TestError, Wanted, NO_USER_IS_LET_IN,
    };

    type TestResult = Result<(), TestError>;

    const PEM: &str = "-----BEGIN CERTIFICATE-----\nMA==\n-----END CERTIFICATE-----";

    /// `mode` as text. The drivers' modes cannot be compared.
    fn told(mode: impl std::fmt::Debug) -> String {
        format!("{mode:?}")
    }

    /// With `NODE_TLS_REJECT_UNAUTHORIZED=0` a certificate that would be checked is only asked
    /// for (#17957).
    #[test]
    fn where_no_certificate_is_checked_a_string_that_asks_for_one_takes_any() {
        use PgSslMode::{Disable, Prefer, Require, VerifyCa, VerifyFull};
        for (mode, unchecked) in [
            (Disable, "Disable"),
            (Prefer, "Prefer"),
            (Require, "Require"),
            (VerifyCa, "Require"),
            (VerifyFull, "Require"),
        ] {
            let as_asked = told(as_the_installation_checks(mode, Check::Required));
            assert_eq!(as_asked, told(mode));
            assert_eq!(
                told(as_the_installation_checks(mode, Check::Skipped)),
                unchecked
            );
        }
    }

    /// Each setting of a PostgreSQL string, and the mode of the driver that does what Node's
    /// driver did with it. `Require` takes any certificate, `VerifyCa` one for any name.
    #[tokio::test]
    async fn what_a_postgresql_string_asks_of_tls_means_what_it_meant_to_node() -> TestResult {
        let ca = format!("sslrootcert={PEM}");
        for (settings, expected) in [
            ("sslmode=disable", "Disable"),
            ("sslmode=allow", "VerifyFull"),
            ("sslmode=prefer", "VerifyFull"),
            ("sslmode=require", "VerifyFull"),
            ("ssl-mode=REQUIRE", "VerifyFull"),
            ("sslmode=verify-ca", "VerifyFull"),
            ("sslmode=verify-full", "VerifyFull"),
            ("sslmode=another", "VerifyFull"),
            ("sslmode=no-verify", "Require"),
            ("ssl=true", "VerifyFull"),
            ("ssl=1", "VerifyFull"),
            ("ssl=no-verify", "Require"),
            ("ssl=0", "Disable"),
            // Node's driver ended in an error over this one.
            ("ssl=false", "Disable"),
            ("ssl=true&sslmode=disable", "Disable"),
            ("sslmode=disable&sslmode=require", "VerifyFull"),
            (ca.as_str(), "VerifyFull"),
            ("uselibpqcompat=true&sslmode=prefer", "Prefer"),
            ("uselibpqcompat=true&sslmode=require", "Require"),
            (
                format!("uselibpqcompat=true&sslmode=require&{ca}").as_str(),
                "VerifyCa",
            ),
            (
                format!("uselibpqcompat=true&sslmode=verify-ca&{ca}").as_str(),
                "VerifyCa",
            ),
            ("uselibpqcompat=true&sslmode=verify-ca", "VerifyFull"),
            ("uselibpqcompat=true&sslmode=verify-full", "VerifyFull"),
            // Node used no TLS then. Where the database offers it, it is used.
            ("", "Prefer"),
        ] {
            let url = format!("postgres://reader:p%40ss@db.example.com:5433/shop?{settings}");
            let options = postgres_options(&url).await?;
            assert_eq!(told(options.get_ssl_mode()), expected, "{settings}");
        }
        Ok(())
    }

    #[test]
    fn the_mode_of_the_environment_counts_where_the_string_says_nothing() -> TestResult {
        let mode = |url: &str, environment: &str| -> Result<String, SessionError> {
            let environment = Some(environment.to_string());
            Ok(told(postgres_mode(&parse(url)?, environment)))
        };
        let silent = "postgres://db.example.com/shop";
        assert_eq!(mode(silent, "require")?, "VerifyFull");
        assert_eq!(mode(silent, "disable")?, "Disable");
        let asks = "postgres://db.example.com/shop?sslmode=no-verify";
        assert_eq!(mode(asks, "require")?, "Require");
        Ok(())
    }

    /// Each setting of a MySQL string, and the mode of the driver. `Required` takes any
    /// certificate, `VerifyCa` one for any name.
    #[tokio::test]
    async fn what_a_mysql_string_asks_of_tls_means_what_it_says() -> TestResult {
        let ca = format!("ssl-ca={PEM}");
        for (settings, expected) in [
            ("ssl-mode=DISABLED", "Disabled"),
            ("ssl-mode=PREFERRED", "Preferred"),
            ("ssl-mode=REQUIRED", "Required"),
            ("ssl-mode=verify_identity", "VerifyIdentity"),
            (format!("ssl-mode=VERIFY_CA&{ca}").as_str(), "VerifyCa"),
            // Public authorities sign for anybody.
            ("ssl-mode=VERIFY_CA", "VerifyIdentity"),
            (ca.as_str(), "VerifyCa"),
            // PostgreSQL's names, which Node's driver passed over.
            ("sslmode=disable", "Disabled"),
            ("sslmode=prefer", "Preferred"),
            ("sslmode=require", "Required"),
            ("sslmode=no-verify", "Required"),
            ("sslmode=verify-full", "VerifyIdentity"),
            // What Node's driver knew.
            (r#"ssl={"rejectUnauthorized":true}"#, "VerifyCa"),
            ("ssl={}", "VerifyCa"),
            (r#"ssl={"verifyIdentity":true}"#, "VerifyIdentity"),
            (
                r#"ssl={"rejectUnauthorized":false,"verifyIdentity":true}"#,
                "Required",
            ),
            ("ssl=false", "Disabled"),
            ("ssl={}&ssl-mode=DISABLED", "Disabled"),
            // It ended in an error over this one.
            ("ssl=true", "VerifyIdentity"),
            // It used no TLS then. Where the database offers it, it is used.
            ("", "Preferred"),
        ] {
            for scheme in ["mysql", "MariaDB"] {
                let url = format!("{scheme}://reader:p%40ss@db.example.com:3307/shop?{settings}");
                let options = mysql_options(&url).await?;
                assert_eq!(told(options.get_ssl_mode()), expected, "{settings}");
            }
        }
        for settings in ["ssl-mode=ON", "ssl=Amazon RDS", "ssl=[1]"] {
            let url = format!("mysql://reader@db.example.com/shop?{settings}");
            let refused = mysql_options(&url).await.err().ok_or("it is taken")?;
            assert!(refused.0.contains("ssl-mode"), "{settings}: {refused}");
            assert!(refused.0.len() <= 300, "{settings}: {refused}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_rest_of_a_string_stays_what_it_is() -> TestResult {
        let url = " postgres://reader%40eu:p%26ss@db.example.com:5433/my%20shop?sslmode=require&application_name=a%2Bb&ssl=true ";
        let options = postgres_options(url).await?;
        assert_eq!(options.get_host(), "db.example.com");
        assert_eq!(options.get_port(), 5433);
        assert_eq!(options.get_username(), "reader@eu");
        assert_eq!(options.get_database(), Some("my shop"));
        assert_eq!(options.get_application_name(), Some("a+b"));
        let url = "mysql://reader:p%26ss@db.example.com:3307/shop?ssl=true&charset=latin1";
        let options = mysql_options(url).await?;
        assert_eq!(options.get_host(), "db.example.com");
        assert_eq!(options.get_port(), 3307);
        assert_eq!(options.get_database(), Some("shop"));
        assert_eq!(options.get_charset(), "latin1");
        Ok(())
    }

    #[tokio::test]
    async fn a_projects_string_signs_in_with_what_it_holds_alone() -> TestResult {
        for (login, sent) in [
            ("reader@db.example.com/shop", ""),
            ("reader:@db.example.com/shop", ""),
            ("db.example.com/shop?user=reader", ""),
            ("reader:p%26ss@db.example.com/shop", "p&ss"),
            (
                "db.example.com/shop?user=reader&password=of-the-string",
                "of-the-string",
            ),
        ] {
            let options = project_postgres_options(&format!("postgres://{login}")).await?;
            let told = format!("{options:?}");
            let expected = format!("password: Some({sent:?})");
            assert!(told.contains(&expected), "{login}: {told}");
            assert_eq!(options.get_username(), "reader", "{login}");
        }
        // Local certificate/key files are refused; inline PEMs are accepted.
        let refused =
            project_postgres_options("postgres://db.example.com/shop?sslrootcert=/etc/ca.pem")
                .await
                .err()
                .ok_or("local file path should be refused")?;
        assert!(refused.0.contains("cannot read a local file"), "{refused}");
        let encoded_pem: String = url::form_urlencoded::byte_serialize(PEM.as_bytes()).collect();
        let inline = project_postgres_options(&format!(
            "postgres://db.example.com/shop?sslrootcert={encoded_pem}"
        ))
        .await?;
        assert_eq!(
            last(&inline.to_url_lossy(), &["sslrootcert"]).as_deref(),
            Some(PEM)
        );
        Ok(())
    }

    #[tokio::test]
    async fn project_postgres_options_ignores_process_pg_env_and_pgpass() -> TestResult {
        const CHILD_ENV: &str = "OU_TEST_PROJECT_PG_ENV_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let dir = tempfile::tempdir()?;
            let pgpass = dir.path().join("pgpass");
            let cert_file = dir.path().join("cert.pem");
            std::fs::write(&pgpass, "*:*:*:*:pgpass_secret\n")?;
            std::fs::write(&cert_file, PEM)?;
            let exe = std::env::current_exe()?;
            let output = std::process::Command::new(exe)
                .args([
                    "--exact",
                    "connection_string::tests::project_postgres_options_ignores_process_pg_env_and_pgpass",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("PGHOST", "host-from-env.invalid")
                .env("PGPORT", "65432")
                .env("PGHOSTADDR", "127.0.0.2")
                .env("PGUSER", "env_admin")
                .env("PGPASSWORD", "env_secret")
                .env("PGDATABASE", "env_db")
                .env("PGAPPNAME", "env_app")
                .env("PGSSLMODE", "disable")
                .env("PGSSLROOTCERT", &cert_file)
                .env("PGSSLCERT", &cert_file)
                .env("PGSSLKEY", &cert_file)
                .env("PGOPTIONS", "-c role=env_admin")
                .env("PGPASSFILE", &pgpass)
                .output()?;
            assert!(
                output.status.success(),
                "child failed:\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(());
        }

        let bare = project_postgres_options("postgres://db.example.com").await?;
        let bare_dbg = format!("{bare:?}");
        assert_eq!(bare.get_host(), "db.example.com");
        assert_eq!(bare.get_port(), 5432);
        assert_eq!(bare.get_username(), "");
        assert!(bare_dbg.contains(r#"password: Some("")"#), "{bare_dbg}");
        assert_eq!(bare.get_database(), Some("postgres"));
        assert_eq!(bare.get_application_name(), Some(""));
        assert_eq!(told(bare.get_ssl_mode()), "Prefer");
        let bare_url = bare.to_url_lossy();
        for key in ["sslrootcert", "sslcert", "sslkey"] {
            assert_eq!(last(&bare_url, &[key]), None, "{key} leaked: {bare_url}");
        }

        // User-only URL defaults database to username (not PGDATABASE) and keeps router options.
        let with_router = project_postgres_options(
            "postgres://tenant@ep-123.example.com?options=endpoint%3Dep-123",
        )
        .await?;
        let router_dbg = format!("{with_router:?}");
        assert_eq!(with_router.get_username(), "tenant");
        assert_eq!(with_router.get_database(), Some("tenant"));
        assert_eq!(with_router.get_port(), 5432);
        assert!(router_dbg.contains(r#"password: Some("")"#), "{router_dbg}");
        assert!(
            router_dbg.contains("endpoint=ep-123"),
            "router option should be preserved: {router_dbg}"
        );
        Ok(())
    }

    /// The certificates and keys of a string are those of the files it names, and a file that
    /// cannot be read is named with its setting.
    #[tokio::test]
    async fn the_files_a_string_names_are_read() -> TestResult {
        let file = tempfile::NamedTempFile::new()?;
        std::fs::write(file.path(), PEM)?;
        let path = file.path().display();
        let url = format!(
            "postgres://db.example.com/shop?sslrootcert={path}&sslcert={path}&sslkey={path}"
        );
        let told_by = postgres_options(&url).await?.to_url_lossy();
        for name in ["sslrootcert", "sslcert", "sslkey"] {
            let set = last(&told_by, &[name]);
            assert_eq!(set.as_deref(), Some(PEM), "{name}");
        }
        let url =
            format!("mysql://db.example.com/shop?ssl-ca={path}&ssl-cert={path}&ssl-key={path}");
        let told_by = mysql_options(&url).await?.to_url_lossy();
        for name in ["ssl-ca", "ssl-cert", "ssl-key"] {
            let set = last(&told_by, &[name]);
            assert_eq!(set.as_deref(), Some(PEM), "{name}");
        }
        let inside = url::form_urlencoded::byte_serialize(PEM.as_bytes()).collect::<String>();
        let url = format!(
            r#"mysql://db.example.com/shop?ssl={{"ca":"{}"}}"#,
            inside.replace("%0A", "%5Cn")
        );
        let told_by = mysql_options(&url).await?.to_url_lossy();
        assert_eq!(last(&told_by, &["ssl-ca"]).as_deref(), Some(PEM));

        for (engine, name) in [("postgres", "sslrootcert"), ("mysql", "ssl-ca")] {
            let url = format!("{engine}://db.example.com/shop?{name}=/no/such/ca.pem");
            let refused = match engine {
                "mysql" => mysql_options(&url).await.err(),
                _ => postgres_options(&url).await.err(),
            };
            let refused = refused.ok_or("there is no such file")?.0;
            let expected =
                format!("The file /no/such/ca.pem, which {name} in the connection string names, cannot be read: ");
            assert!(refused.starts_with(&expected), "{refused}");
        }
        Ok(())
    }

    const ANY: &str = ". Set sslmode=no-verify in the connection string to take any certificate";
    const OWN_CA: &str = ", or, through a probe, sslrootcert to the file of your own CA.";

    /// What is said of a database that `certificate` and `speaks` are of, when a connection
    /// string holds the text of `ca` as its CA. With `clients`, the database takes only a client
    /// whose certificate that authority signed.
    async fn said_of(
        speaks: Speaks,
        certificate: &Certificate,
        ca: &str,
        clients: Option<&Certificate>,
    ) -> Result<String, TestError> {
        let server = postgres_over_tls(speaks, certificate, clients).await?;
        let mut url = Url::parse("postgres://reader@localhost/shop?sslmode=require")?;
        url.set_port(Some(server.port())).map_err(|()| "no port")?;
        url.query_pairs_mut().append_pair("sslrootcert", ca);
        let options = postgres_options(url.as_str()).await?;
        let refused = ou_postgres_relay::connect(&options).await.err();
        Ok(postgres_error(refused.ok_or("a user is let in")?).0)
    }

    /// One's own CA is the answer to a signer nobody knows, not to a certificate that expired.
    #[tokio::test]
    async fn a_refusal_names_the_setting_to_change() -> Result<(), TestError> {
        for case in cases()? {
            let said = said_of(Speaks::Tls13, &case.certificate, &case.ca.pem()?, None).await?;
            let Some(words) = case.refused else {
                assert_eq!(said, NO_USER_IS_LET_IN, "{}", case.kind);
                continue;
            };
            let to_change = match case.kind {
                "of another CA" => [ANY, OWN_CA].concat(),
                _ => [ANY, "."].concat(),
            };
            assert!(said.starts_with("TLS failed: "), "{}: {said}", case.kind);
            assert!(said.contains(words), "{}: {said}", case.kind);
            assert!(said.ends_with(&to_change), "{}: {said}", case.kind);
        }
        let own = Certificate::self_signed(Wanted {
            common_name: "localhost",
            ..Wanted::plain_self_signed()
        })?;
        let said = said_of(Speaks::Tls11, &own, &own.pem()?, None).await?;
        assert!(
            said.starts_with("TLS failed: no common TLS version"),
            "{said}"
        );
        let to_change = ". Set sslmode=disable in the connection string to connect without TLS.";
        assert!(said.ends_with(to_change), "{said}");
        // Neither would help here: the database wants a certificate of the client's. It says so
        // only once the connection stands.
        let said = said_of(Speaks::Tls13, &own, &own.pem()?, Some(&own)).await?;
        assert_eq!(
            said,
            "TLS failed: the server ended the TLS connection (alert 116, certificate required). \
             Through a probe, set sslcert and sslkey in the connection string to the files of a \
             client certificate this database takes."
        );
        Ok(())
    }

    /// MySQL's driver tells such a refusal as an error of the connection.
    #[test]
    fn a_refusal_that_comes_after_the_handshake_is_one_of_tls_too() {
        let said = mysql_error(sqlx::Error::Io(TlsError::Closed.into()));
        assert_eq!(
            said.0,
            "TLS failed: the server closed the connection before the TLS handshake was done. \
             Set ssl-mode=DISABLED in the connection string to connect without TLS."
        );
        let network = mysql_error(sqlx::Error::Io(io::ErrorKind::ConnectionReset.into()));
        assert_eq!(
            network.0,
            "error communicating with database: connection reset"
        );
    }

    /// A stored error keeps 300 characters, so what to change has to be among them.
    #[test]
    fn a_long_refusal_leaves_room_for_what_to_change() {
        let said = postgres_error(sqlx::Error::Tls("x".repeat(1000).into()));
        assert_eq!(said.0, format!("TLS failed: {}.", "x".repeat(REASON)));
        assert!(said.0.len() + ANY.len() + OWN_CA.len() <= 300);
    }
}
