use super::local_backend::*;
use super::valkey_backend::*;
use super::*;
use fred::prelude::*;
use std::time::{Duration, Instant};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A certificate made for one test, and its key, as PEM.
fn certificate(name: &str) -> Result<(String, String), rcgen::Error> {
    let made = rcgen::generate_simple_self_signed(vec![name.to_string()])?;
    Ok((made.cert.pem(), made.signing_key.serialize_pem()))
}

#[test]
fn a_ca_replaces_the_web_pki_roots_rather_than_adding_to_them() -> TestResult {
    assert_eq!(
        trusted_roots(None)?.len(),
        webpki_roots::TLS_SERVER_ROOTS.len()
    );
    let (first, _) = certificate("first.ca.test")?;
    let (second, _) = certificate("second.ca.test")?;
    assert_eq!(trusted_roots(Some(&format!("{first}{second}")))?.len(), 2);
    Ok(())
}

#[test]
fn a_client_certificate_is_presented_with_its_key_whether_or_not_a_ca_is_set() -> TestResult {
    let (ca, _) = certificate("ca.test")?;
    let (cert, key) = certificate("client.test")?;
    let presents = |tls: ValkeyTls| -> Result<bool, fred::error::Error> {
        Ok(tls_client_config(&tls)?
            .client_auth_cert_resolver
            .has_certs())
    };
    assert!(presents(ValkeyTls {
        ca: None,
        cert: Some(cert.clone()),
        key: Some(key.clone()),
    })?);
    assert!(presents(ValkeyTls {
        ca: Some(ca),
        cert: Some(cert.clone()),
        key: Some(key.clone()),
    })?);
    // Half a pair presents nothing: OpenSSL presents no certificate without its key.
    assert!(!presents(ValkeyTls {
        cert: Some(cert),
        ..ValkeyTls::default()
    })?);
    assert!(!presents(ValkeyTls {
        key: Some(key),
        ..ValkeyTls::default()
    })?);
    Ok(())
}

#[test]
fn tls_servers_given_as_ipv6_literals_are_named_by_their_address() -> TestResult {
    let names = |url: &str| -> Result<Vec<Option<String>>, CacheError> {
        Ok(valkey_config(url, &ValkeyTls::default())?
            .server
            .hosts()
            .iter()
            .map(|server| server.tls_server_name.as_deref().map(str::to_string))
            .collect())
    };
    for url in [
        "rediss://[fd00::5]:6380",
        "rediss-cluster://[fd00::5]:6380",
        "valkeys-sentinel://[fd00::5]:26379?sentinelServiceName=primary",
    ] {
        assert_eq!(names(url)?, [Some("fd00::5".to_string())], "{url}");
    }
    // A DNS name or an IPv4 address already is a TLS server name, and a connection
    // without TLS needs none.
    assert_eq!(names("rediss://cache.example.com:6380")?, [None]);
    assert_eq!(names("rediss://10.0.0.5:6380")?, [None]);
    assert_eq!(names("redis://[fd00::5]:6380")?, [None]);
    // Multi-node IPv6 Sentinel URLs strip brackets for every Sentinel host's TLS server name.
    assert_eq!(
        names(
            "rediss-sentinel://[fd00::1]:26379?sentinelServiceName=mymaster&node=[fd00::2]:26380&node=[fd00::3]:26381"
        )?,
        [
            Some("fd00::1".to_string()),
            Some("fd00::2".to_string()),
            Some("fd00::3".to_string()),
        ]
    );
    Ok(())
}

#[test]
fn parse_valkey_sentinels_matches_node_rules() {
    assert_eq!(
        parse_valkey_sentinels("sentinel-0.valkey:26379, sentinel-1.valkey:26380, sentinel-2"),
        vec![
            SentinelEndpoint {
                host: "sentinel-0.valkey".to_string(),
                port: 26379,
            },
            SentinelEndpoint {
                host: "sentinel-1.valkey".to_string(),
                port: 26380,
            },
            SentinelEndpoint {
                host: "sentinel-2".to_string(),
                port: DEFAULT_SENTINEL_PORT,
            },
        ]
    );
    // IPv6 literals, blank/trailing commas, invalid ports, and unclosed brackets.
    assert_eq!(
        parse_valkey_sentinels(
            " , [::1]:26380, [fd00::5], [fd00::6]:bad, [unclosed:26379, :26379, fd00::7, host:0, host:70000, "
        ),
        vec![
            SentinelEndpoint {
                host: "::1".to_string(),
                port: 26380,
            },
            SentinelEndpoint {
                host: "fd00::5".to_string(),
                port: DEFAULT_SENTINEL_PORT,
            },
            SentinelEndpoint {
                host: "fd00::6".to_string(),
                port: DEFAULT_SENTINEL_PORT,
            },
            SentinelEndpoint {
                host: "fd00::7".to_string(),
                port: DEFAULT_SENTINEL_PORT,
            },
            SentinelEndpoint {
                host: "host".to_string(),
                port: DEFAULT_SENTINEL_PORT,
            },
            SentinelEndpoint {
                host: "host".to_string(),
                port: DEFAULT_SENTINEL_PORT,
            },
        ]
    );
}

#[test]
fn sentinel_config_preserves_order_ipv6_nodes_and_separate_auth() -> TestResult {
    let config = valkey_config(
        "redis-sentinel://appuser:app%40pass@[fd00::1]:26379/4?sentinelServiceName=my%20master&node=[fd00::2]:26380&node=sentinel-3.local:26381&sentinelUsername=suser&sentinelPassword=s%3Apass",
        &ValkeyTls::default(),
    )?;
    assert_eq!(config.username.as_deref(), Some("appuser"));
    assert_eq!(config.password.as_deref(), Some("app@pass"));
    assert_eq!(config.database, Some(4));
    match config.server {
        ServerConfig::Sentinel {
            hosts,
            service_name,
            username,
            password,
        } => {
            let pairs: Vec<(&str, u16)> = hosts.iter().map(|s| (&*s.host, s.port)).collect();
            assert_eq!(
                pairs,
                vec![
                    ("[fd00::1]", 26379),
                    ("[fd00::2]", 26380),
                    ("sentinel-3.local", 26381),
                ]
            );
            assert_eq!(service_name, "my master");
            assert_eq!(username.as_deref(), Some("suser"));
            assert_eq!(password.as_deref(), Some("s:pass"));
        }
        other => return Err(format!("expected Sentinel server config, got {other:?}").into()),
    }
    // Malformed node query parameter fails cleanly.
    for bad in [
        "redis-sentinel://s0:26379?sentinelServiceName=m&node=no-port",
        "redis-sentinel://s0:26379?sentinelServiceName=m&node=s1:0",
        "redis-sentinel://s0:26379?sentinelServiceName=m&node=[::1",
        "redis-sentinel://s0:26379?sentinelServiceName=m&node=[::1]",
        "redis-sentinel://s0:26379?sentinelServiceName=m&node=:26379",
    ] {
        assert!(
            matches!(
                valkey_config(bad, &ValkeyTls::default()),
                Err(CacheError::Backend(_))
            ),
            "expected error for {bad}"
        );
    }
    Ok(())
}

/// The id Valkey knows `client`'s connection by (`CLIENT ID`).
async fn connection_id(client: &impl ClientLike) -> Result<i64, fred::error::Error> {
    client
        .custom(
            fred::types::CustomCommand::new_static(
                "CLIENT",
                fred::types::ClusterHash::Random,
                false,
            ),
            vec!["ID".to_string()],
        )
        .await
}

/// Closes the connection Valkey knows by `id` (`CLIENT KILL ID`), from `other`: no other
/// client of a shared Valkey is touched.
async fn close_connection(other: &Client, id: i64) -> Result<(), fred::error::Error> {
    let _: i64 = other
        .custom(
            fred::types::CustomCommand::new_static(
                "CLIENT",
                fred::types::ClusterHash::Random,
                false,
            ),
            vec!["KILL".to_string(), "ID".to_string(), id.to_string()],
        )
        .await?;
    Ok(())
}

/// Both clients reconnect after their connection is closed, and the subscriber subscribes
/// its channels again (#15571): commands go through, and what is published still arrives.
#[tokio::test]
async fn both_clients_reconnect_and_the_subscriber_subscribes_again() -> TestResult {
    let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
        return Ok(());
    };
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    let other = ValkeyCacheBackend::connect(&url).await?;
    let channel = format!("test-resubscribe-{}", Uuid::new_v4().simple());
    // Asked before it subscribes: a subscribed connection answers nothing else.
    let subscriber_id = connection_id(&valkey.subscriber).await?;
    let mut messages = valkey.subscribe(&channel).await?;

    close_connection(other.client(), connection_id(&valkey.client).await?).await?;
    close_connection(other.client(), subscriber_id).await?;

    // The command client answers again.
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut answered = false;
    while !answered && Instant::now() < deadline {
        answered = valkey.get(&channel).await.is_ok();
        if !answered {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    assert!(answered, "the command client did not reconnect");

    // And the subscriber hears the channel again.
    let mut heard = None;
    while heard.is_none() && Instant::now() < deadline {
        valkey.publish(&channel, "after".to_string()).await?;
        heard = tokio::time::timeout(Duration::from_millis(200), messages.recv())
            .await
            .ok()
            .flatten();
    }
    assert_eq!(heard.as_deref(), Some("after"));
    Ok(())
}

#[tokio::test]
async fn increment_if_exists_and_set_if_changed_work_on_local_and_live_valkey() -> TestResult {
    async fn exercise<C: CacheBackend + AtomicCacheBackend>(cache: &C, prefix: &str) -> TestResult {
        let counter = format!("{prefix}:counter");
        assert_eq!(cache.increment_if_exists(&counter).await?, None);
        assert!(
            cache
                .set_if_absent(&counter, "5".to_string(), Duration::from_secs(30))
                .await?
        );
        assert_eq!(cache.increment_if_exists(&counter).await?, Some(6));
        assert_eq!(cache.increment_if_exists(&counter).await?, Some(7));
        // Subsequent NX seed must not clobber incremented counter.
        assert!(
            !cache
                .set_if_absent(&counter, "5".to_string(), Duration::from_secs(30))
                .await?
        );
        assert_eq!(cache.get(&counter).await?.as_deref(), Some("7"));

        let fence = format!("{prefix}:fence");
        assert!(
            cache
                .set_if_changed(&fence, "fp-a".to_string(), Duration::from_millis(80))
                .await?
        );
        assert!(
            !cache
                .set_if_changed(&fence, "fp-a".to_string(), Duration::from_millis(80))
                .await?
        );
        assert!(
            cache
                .set_if_changed(&fence, "fp-b".to_string(), Duration::from_millis(80))
                .await?
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            cache
                .set_if_changed(&fence, "fp-b".to_string(), Duration::from_millis(80))
                .await?
        );
        cache.delete(&counter).await?;
        cache.delete(&fence).await?;
        Ok(())
    }

    let local = LocalCacheBackend::new(64);
    exercise(&local, &format!("local-{}", Uuid::new_v4().simple())).await?;

    if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
        let valkey = ValkeyCacheBackend::connect(&url).await?;
        exercise(&valkey, &format!("valkey-{}", Uuid::new_v4().simple())).await?;
    }
    Ok(())
}
