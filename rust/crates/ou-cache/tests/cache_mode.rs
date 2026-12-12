//! `CacheMode::from_env` reads the cache settings as `EnvironmentConfig.ts` does
//! (`getCacheEnvVar`, `parseCachePortEnvVar`, `ShouldRedisTlsEnable`), and builds a URL
//! that `fred` (what `ValkeyCacheBackend::connect` parses it with) reads back exactly.

use fred::prelude::Config;
use ou_cache::{CacheMode, ValkeyTls};
use ou_config::{ConfigError, EnvSource};
use std::net::SocketAddr;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn valkey_mode(pairs: &[(&str, &str)]) -> Result<(String, ValkeyTls), Box<dyn std::error::Error>> {
    match CacheMode::from_env(&EnvSource::from_pairs(pairs.iter().copied()))? {
        CacheMode::Valkey { url, tls } => Ok((url, tls)),
        other => Err(format!("expected Valkey mode, got {other:?}").into()),
    }
}

fn valkey_url(pairs: &[(&str, &str)]) -> Result<String, Box<dyn std::error::Error>> {
    Ok(valkey_mode(pairs)?.0)
}

#[test]
fn no_cache_host_means_the_in_process_cache() -> TestResult {
    let in_process = CacheMode::InProcess {
        max_capacity: 100_000,
    };
    assert_eq!(CacheMode::from_env(&EnvSource::new())?, in_process);
    // Compose writes every listed variable, unset ones as empty strings.
    assert_eq!(
        CacheMode::from_env(&EnvSource::from_pairs([
            ("VALKEY_HOST", ""),
            ("REDIS_HOST", "  "),
            ("VALKEY_PORT", "6379"),
        ]))?,
        in_process
    );
    Ok(())
}

#[test]
fn deprecated_redis_names_are_read_when_valkey_ones_are_unset_or_empty() -> TestResult {
    assert_eq!(
        valkey_url(&[("REDIS_HOST", "redis.local"), ("REDIS_PORT", "6380")])?,
        "redis://redis.local:6380"
    );
    assert_eq!(
        valkey_url(&[
            ("VALKEY_HOST", ""),
            ("REDIS_HOST", "redis.local"),
            ("VALKEY_PASSWORD", ""),
            ("REDIS_PASSWORD", "old-secret"),
        ])?,
        "redis://:old-secret@redis.local:6379"
    );
    // VALKEY_* wins when both are set.
    assert_eq!(
        valkey_url(&[
            ("VALKEY_HOST", "valkey.local"),
            ("REDIS_HOST", "redis.local"),
            ("VALKEY_PORT", "6390"),
            ("REDIS_PORT", "6380"),
        ])?,
        "redis://valkey.local:6390"
    );
    Ok(())
}

#[test]
fn a_service_link_in_valkey_port_does_not_hide_the_port_in_redis_port() -> TestResult {
    // Kubernetes writes VALKEY_PORT=tcp://<ip>:<port> into every pod of a namespace that
    // has a Service called valkey; parseCachePortEnvVar then reads REDIS_PORT.
    assert_eq!(
        valkey_url(&[
            ("VALKEY_HOST", "valkey.local"),
            ("VALKEY_PORT", "tcp://10.96.12.7:6379"),
            ("REDIS_PORT", "6380"),
        ])?,
        "redis://valkey.local:6380"
    );
    // Neither holds a port: the default.
    assert_eq!(
        valkey_url(&[
            ("VALKEY_HOST", "valkey.local"),
            ("VALKEY_PORT", "tcp://10.96.12.7:6379"),
            ("REDIS_PORT", "not-a-port"),
        ])?,
        "redis://valkey.local:6379"
    );
    Ok(())
}

#[test]
fn tls_follows_the_tls_settings_the_server_ships() -> TestResult {
    let host = ("VALKEY_HOST", "cache.example.com");
    for tls_settings in [
        vec![("VALKEY_TLS_ENABLED", "true")],
        vec![("VALKEY_TLS_ENABLED", "TRUE")],
        vec![("REDIS_TLS_ENABLED", "true")],
        vec![("VALKEY_TLS_CA", "-----BEGIN CERTIFICATE-----")],
        vec![("REDIS_TLS_CA", "-----BEGIN CERTIFICATE-----")],
        vec![("VALKEY_TLS_CERT", "cert"), ("VALKEY_TLS_KEY", "key")],
    ] {
        let mut pairs = vec![host];
        pairs.extend(tls_settings.iter().copied());
        assert_eq!(valkey_url(&pairs)?, "rediss://cache.example.com:6379");
    }
    for plain_settings in [
        vec![],
        vec![("VALKEY_TLS_ENABLED", "")],
        vec![("VALKEY_TLS_ENABLED", "false")],
        // A certificate without its key turns nothing on (ShouldRedisTlsEnable).
        vec![("VALKEY_TLS_CERT", "cert")],
    ] {
        let mut pairs = vec![host];
        pairs.extend(plain_settings.iter().copied());
        assert_eq!(valkey_url(&pairs)?, "redis://cache.example.com:6379");
    }
    Ok(())
}

#[test]
fn the_tls_ca_certificate_and_key_are_handed_on_for_the_connection() -> TestResult {
    let (_, tls) = valkey_mode(&[
        ("VALKEY_HOST", "cache.example.com"),
        ("VALKEY_TLS_CA", "ca pem"),
        ("VALKEY_TLS_CERT", "cert pem"),
        ("VALKEY_TLS_KEY", "key pem"),
    ])?;
    assert_eq!(
        tls,
        ValkeyTls {
            ca: Some("ca pem".to_string()),
            cert: Some("cert pem".to_string()),
            key: Some("key pem".to_string()),
        }
    );
    // The deprecated names, while the new ones are unset or empty (getCacheEnvVar).
    let (_, tls) = valkey_mode(&[
        ("VALKEY_HOST", "cache.example.com"),
        ("VALKEY_TLS_CA", ""),
        ("REDIS_TLS_CA", "old ca pem"),
        ("REDIS_TLS_CERT", "old cert pem"),
    ])?;
    assert_eq!(
        tls,
        ValkeyTls {
            ca: Some("old ca pem".to_string()),
            cert: Some("old cert pem".to_string()),
            key: None,
        }
    );
    let (_, tls) = valkey_mode(&[("VALKEY_HOST", "cache.example.com")])?;
    assert_eq!(tls, ValkeyTls::default());
    Ok(())
}

#[test]
fn credentials_with_url_delimiters_reach_fred_unchanged() -> TestResult {
    // A generated password holds "/", "+", "=", and may hold "@", "#", "?", ":" or "%41";
    // each must reach the server as typed, not end the URL's user part early.
    let password = "p@ss/w:rd#?%41+=";
    let url = valkey_url(&[
        ("VALKEY_HOST", "valkey.local"),
        ("VALKEY_USERNAME", "ops team"),
        ("VALKEY_PASSWORD", password),
    ])?;
    let config = Config::from_url(&url)?;
    assert_eq!(config.username.as_deref(), Some("ops team"));
    assert_eq!(config.password.as_deref(), Some(password));
    let servers = config.server.hosts();
    assert_eq!(servers.len(), 1);
    assert_eq!(&*servers[0].host, "valkey.local");
    assert_eq!(servers[0].port, 6379);
    Ok(())
}

#[test]
fn shipped_default_username_is_sent_with_the_password() -> TestResult {
    // config.example.env ships VALKEY_USERNAME=default next to the password, which
    // ioredis sends as AUTH default <password>.
    let url = valkey_url(&[
        ("VALKEY_HOST", "valkey"),
        ("VALKEY_USERNAME", "default"),
        ("VALKEY_PASSWORD", "secret"),
    ])?;
    assert_eq!(url, "redis://default:secret@valkey:6379");
    // A username alone has no password to send, so the URL carries no credentials.
    assert_eq!(
        valkey_url(&[("VALKEY_HOST", "valkey"), ("VALKEY_USERNAME", "default")])?,
        "redis://valkey:6379"
    );
    Ok(())
}

#[test]
fn database_index_is_selected_through_the_url() -> TestResult {
    let url = valkey_url(&[("VALKEY_HOST", "valkey"), ("VALKEY_DB", "3")])?;
    assert_eq!(url, "redis://valkey:6379/3");
    assert_eq!(Config::from_url(&url)?.database, Some(3));
    assert_eq!(
        valkey_url(&[("VALKEY_HOST", "valkey"), ("REDIS_DB", "2")])?,
        "redis://valkey:6379/2"
    );
    // The shipped VALKEY_DB=0, and a value that is not a database index, use database 0.
    for db in ["0", "", "-1", "two"] {
        assert_eq!(
            valkey_url(&[("VALKEY_HOST", "valkey"), ("VALKEY_DB", db)])?,
            "redis://valkey:6379"
        );
    }
    Ok(())
}

#[test]
fn a_database_above_255_is_refused_naming_its_setting() -> TestResult {
    // fred selects a database by a byte, so it could not select one past 255.
    let url = valkey_url(&[("VALKEY_HOST", "valkey"), ("VALKEY_DB", "255")])?;
    assert_eq!(url, "redis://valkey:6379/255");
    assert_eq!(Config::from_url(&url)?.database, Some(255));
    for (name, value) in [("VALKEY_DB", "256"), ("REDIS_DB", "4096")] {
        let refused = CacheMode::from_env(&EnvSource::from_pairs([
            ("VALKEY_HOST", "valkey"),
            (name, value),
        ]));
        assert_eq!(
            refused,
            Err(ConfigError::InvalidValue {
                key: name.to_string(),
                reason: format!(
                    "database {value} is above 255, the highest this client can select"
                ),
            })
        );
    }
    Ok(())
}

#[test]
fn ipv6_literal_host_is_bracketed_in_the_url() -> TestResult {
    let url = valkey_url(&[("VALKEY_HOST", "fd00::5"), ("VALKEY_PORT", "6380")])?;
    assert_eq!(url, "redis://[fd00::5]:6380");
    // fred resolves "<host>:<port>", which for an IPv6 literal needs the brackets it keeps.
    let servers = Config::from_url(&url)?.server.hosts();
    let addr: SocketAddr = format!("{}:{}", servers[0].host, servers[0].port).parse()?;
    assert_eq!(addr, "[fd00::5]:6380".parse::<SocketAddr>()?);
    // Already bracketed: left as it is.
    assert_eq!(
        valkey_url(&[("VALKEY_HOST", "[fd00::5]")])?,
        "redis://[fd00::5]:6379"
    );
    Ok(())
}
