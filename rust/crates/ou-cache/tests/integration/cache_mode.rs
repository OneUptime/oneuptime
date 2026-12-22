//! `CacheMode::from_env` reads the cache settings as `EnvironmentConfig.ts` does
//! (`getCacheEnvVar`, `parseCachePortEnvVar`, `ShouldRedisTlsEnable`), and builds a URL
//! that `fred` (what `ValkeyCacheBackend::connect` parses it with) reads back exactly.

use fred::prelude::{Config, ServerConfig};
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

#[test]
fn sentinel_mode_connects_without_valkey_host_and_parses_all_nodes() -> TestResult {
    // Helm's externalValkey.sentinel.enabled: true sets VALKEY_SENTINELS and
    // VALKEY_SENTINEL_NAME without VALKEY_HOST.
    let url = valkey_url(&[
        (
            "VALKEY_SENTINELS",
            "sentinel-0.valkey:26379,sentinel-1.valkey:26380,sentinel-2.valkey",
        ),
        ("VALKEY_SENTINEL_NAME", "mymaster"),
        ("VALKEY_PASSWORD", "primary-secret"),
        ("VALKEY_SENTINEL_PASSWORD", "sentinel-secret"),
        ("VALKEY_DB", "2"),
    ])?;
    assert_eq!(
        url,
        "redis-sentinel://:primary-secret@sentinel-0.valkey:26379/2?sentinelServiceName=mymaster&node=sentinel-1.valkey:26380&node=sentinel-2.valkey:26379&sentinelPassword=sentinel-secret"
    );
    let config = Config::from_url(&url)?;
    assert_eq!(config.password.as_deref(), Some("primary-secret"));
    assert_eq!(config.database, Some(2));
    match config.server {
        ServerConfig::Sentinel {
            hosts,
            service_name,
            username,
            password,
        } => {
            assert_eq!(service_name, "mymaster");
            assert_eq!(username, None);
            assert_eq!(password.as_deref(), Some("sentinel-secret"));
            assert_eq!(hosts.len(), 3);
        }
        other => return Err(format!("expected Sentinel config, got {other:?}").into()),
    }
    Ok(())
}

#[test]
fn sentinel_supports_deprecated_redis_aliases_and_valkey_precedence() -> TestResult {
    let url = valkey_url(&[
        ("VALKEY_SENTINELS", ""),
        ("REDIS_SENTINELS", "old-s0:26379,old-s1:26380"),
        ("REDIS_SENTINEL_NAME", "oldmaster"),
        ("REDIS_SENTINEL_USERNAME", "suser"),
        ("REDIS_SENTINEL_PASSWORD", "spass"),
        ("REDIS_TLS_SENTINEL_MODE", "true"),
    ])?;
    assert_eq!(
        url,
        "rediss-sentinel://old-s0:26379?sentinelServiceName=oldmaster&node=old-s1:26380&sentinelUsername=suser&sentinelPassword=spass"
    );
    // VALKEY_* wins over REDIS_* when both are set, and Sentinel wins over VALKEY_HOST.
    let url = valkey_url(&[
        ("VALKEY_HOST", "standalone.local"),
        ("VALKEY_SENTINELS", "new-s0:26379"),
        ("REDIS_SENTINELS", "old-s0:26379"),
        ("VALKEY_SENTINEL_NAME", "newmaster"),
        ("REDIS_SENTINEL_NAME", "oldmaster"),
        ("VALKEY_TLS_SENTINEL_MODE", "false"),
        ("REDIS_TLS_SENTINEL_MODE", "true"),
    ])?;
    assert_eq!(
        url,
        "redis-sentinel://new-s0:26379?sentinelServiceName=newmaster"
    );
    Ok(())
}

#[test]
fn incomplete_sentinel_settings_fall_back_to_host_or_in_process() -> TestResult {
    // Missing SENTINEL_NAME or empty/invalid SENTINELS does not enter Sentinel mode.
    assert_eq!(
        CacheMode::from_env(&EnvSource::from_pairs([(
            "VALKEY_SENTINELS",
            "sentinel-0:26379",
        )]))?,
        CacheMode::InProcess {
            max_capacity: 100_000,
        }
    );
    assert_eq!(
        CacheMode::from_env(&EnvSource::from_pairs([(
            "VALKEY_SENTINEL_NAME",
            "mymaster",
        )]))?,
        CacheMode::InProcess {
            max_capacity: 100_000,
        }
    );
    assert_eq!(
        CacheMode::from_env(&EnvSource::from_pairs([
            ("VALKEY_SENTINELS", " , [broken "),
            ("VALKEY_SENTINEL_NAME", "mymaster"),
        ]))?,
        CacheMode::InProcess {
            max_capacity: 100_000,
        }
    );
    assert_eq!(
        valkey_url(&[
            ("VALKEY_SENTINELS", "sentinel-0:26379"),
            ("VALKEY_HOST", "standalone.local"),
        ])?,
        "redis://standalone.local:6379"
    );
    Ok(())
}

#[test]
fn sentinel_credentials_and_name_with_special_characters_round_trip() -> TestResult {
    let primary_pass = "p@ss/w:rd#?%41+=&";
    let sentinel_pass = "s@nt/n:l#?%2B+=& ";
    let url = valkey_url(&[
        ("VALKEY_SENTINELS", "sentinel-0:26379"),
        ("VALKEY_SENTINEL_NAME", "primary+group &1"),
        ("VALKEY_USERNAME", "app user"),
        ("VALKEY_PASSWORD", primary_pass),
        ("VALKEY_SENTINEL_USERNAME", "sentinel user"),
        ("VALKEY_SENTINEL_PASSWORD", sentinel_pass),
    ])?;
    let config = Config::from_url(&url)?;
    assert_eq!(config.username.as_deref(), Some("app user"));
    assert_eq!(config.password.as_deref(), Some(primary_pass));
    match config.server {
        ServerConfig::Sentinel {
            service_name,
            username,
            password,
            ..
        } => {
            assert_eq!(service_name, "primary+group &1");
            assert_eq!(username.as_deref(), Some("sentinel user"));
            assert_eq!(password.as_deref(), Some(sentinel_pass));
        }
        other => return Err(format!("expected Sentinel config, got {other:?}").into()),
    }
    // Sentinel username without password omits sentinel auth, matching primary credentials.
    let no_pw_url = valkey_url(&[
        ("VALKEY_SENTINELS", "sentinel-0:26379"),
        ("VALKEY_SENTINEL_NAME", "mymaster"),
        ("VALKEY_SENTINEL_USERNAME", "sentinel-user"),
    ])?;
    assert_eq!(
        no_pw_url,
        "redis-sentinel://sentinel-0:26379?sentinelServiceName=mymaster"
    );
    Ok(())
}

#[test]
fn sentinel_tls_and_database_validation() -> TestResult {
    for tls_pair in [
        vec![("VALKEY_TLS_ENABLED", "true")],
        vec![("VALKEY_TLS_SENTINEL_MODE", "true")],
        vec![
            ("VALKEY_TLS_ENABLED", "true"),
            ("VALKEY_TLS_SENTINEL_MODE", "true"),
        ],
        vec![("VALKEY_TLS_CA", "ca-pem")],
        vec![
            ("VALKEY_TLS_CERT", "cert-pem"),
            ("VALKEY_TLS_KEY", "key-pem"),
        ],
    ] {
        let mut pairs = vec![
            ("VALKEY_SENTINELS", "sentinel-0:26379"),
            ("VALKEY_SENTINEL_NAME", "mymaster"),
        ];
        pairs.extend(tls_pair);
        let url = valkey_url(&pairs)?;
        assert!(url.starts_with("rediss-sentinel://"), "{url}");
    }
    // Database > 255 is refused in Sentinel mode just like standalone.
    let refused = CacheMode::from_env(&EnvSource::from_pairs([
        ("VALKEY_SENTINELS", "sentinel-0:26379"),
        ("VALKEY_SENTINEL_NAME", "mymaster"),
        ("VALKEY_DB", "256"),
    ]));
    assert_eq!(
        refused,
        Err(ConfigError::InvalidValue {
            key: "VALKEY_DB".to_string(),
            reason: "database 256 is above 255, the highest this client can select".to_string(),
        })
    );
    Ok(())
}
