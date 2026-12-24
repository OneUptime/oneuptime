//! Pages over MQTT to a company's own broker, as they arrive there: with the signature and the
//! event that its pager app checks them with, at every kind of address, and in the older MQTT
//! where a broker speaks no other.

use std::sync::Arc;
use std::time::Duration;

use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::custom_channel::{
    send_custom_channel, CustomChannelConfig, CustomChannelDeliveryOutcome, CustomChannelFailure,
    MqttChannelConfig,
};
use ou_notifications::mqtt_broker::{AskedForFive, Broker, Published};
use ou_testkit::CapturedLog;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::PrivateKeyDer;
use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig};
use serde_json::{json, Value};
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio_rustls::TlsAcceptor;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "the pager app's secret";
const EVENT: &str = "on-call.incident.created";
const TOPIC: &str = "pages/ada@example.com";

/// A channel to the broker at `address`.
fn channel(address: &str) -> MqttChannelConfig {
    MqttChannelConfig {
        broker_url: address.to_owned(),
        topic_template: "pages/{{user.email}}".to_owned(),
        qos: 1,
        retain: false,
        client_id_prefix: "acme".to_owned(),
        username: None,
        password: None,
        ca_cert_pem: None,
        client_cert_pem: None,
        client_key_pem: None,
    }
}

fn payload() -> Value {
    json!({
        "version": 1,
        "event": EVENT,
        "title": "Checkout is down \u{2013} für alle",
        "user": { "id": "1", "name": "Ada", "email": "ada@example.com" },
    })
}

/// Pages Ada through a channel whose broker is on this machine.
async fn page(mqtt: MqttChannelConfig, secret: Option<&str>) -> CustomChannelDeliveryOutcome {
    let policy = SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let channel = CustomChannelConfig {
        id: None,
        name: "Acme Pager".to_owned(),
        transport: "mqtt".to_owned(),
        webhook_url: None,
        secret: secret.map(str::to_owned),
        delivery_health: None,
        mqtt: Some(mqtt),
    };
    let waits = Some([Duration::from_millis(1); 2]);
    send_custom_channel(&policy, &channel, EVENT, &payload(), waits).await
}

/// The one page that came to `broker`.
async fn came_to(broker: &Broker) -> TestResult<Published> {
    match <[Published; 1]>::try_from(broker.published(1).await) {
        Ok([page]) => Ok(page),
        Err(pages) => Err(format!("one page was to come: {pages:?}").into()),
    }
}

/// What lets a company's apps in at its broker: the authority that signed the broker's
/// certificate, and a certificate of its own with its key.
pub(crate) struct Certificates {
    pub(crate) broker: TlsAcceptor,
    pub(crate) authority: String,
    pub(crate) own: String,
    pub(crate) own_key: String,
}

pub(crate) fn certificates() -> TestResult<Certificates> {
    let mut params = CertificateParams::new(Vec::new())?;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    // A certificate whose issuer has its own name counts as signed by itself.
    (params.distinguished_name).push(DnType::CommonName, "Acme Root");
    let authority = CertifiedIssuer::self_signed(params, KeyPair::generate()?)?;
    let signed = |name: &str| -> TestResult<_> {
        let key = KeyPair::generate()?;
        let params = CertificateParams::new(vec![name.to_owned()])?;
        Ok((params.signed_by(&key, &authority)?, key))
    };
    let (of_broker, broker_key) = signed("127.0.0.1")?;
    let (own, own_key) = signed("oneuptime.example.com")?;

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut roots = RootCertStore::empty();
    roots.add(authority.der().clone())?;
    let apps = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone());
    let broker = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(apps.build()?)
        .with_single_cert(
            vec![of_broker.der().clone()],
            PrivateKeyDer::from_pem_slice(broker_key.serialize_pem().as_bytes())?,
        )?;
    Ok(Certificates {
        broker: TlsAcceptor::from(Arc::new(broker)),
        authority: authority.pem(),
        own: own.pem(),
        own_key: own_key.serialize_pem(),
    })
}

#[tokio::test]
async fn a_page_arrives_with_what_its_app_checks_it_with() -> TestResult {
    let certificates = certificates()?;
    for (scheme, path, is_tls) in [
        ("mqtt", "", false),
        ("mqtts", "", true),
        ("ws", "/mqtt", false),
        ("wss", "/mqtt", true),
    ] {
        for qos in 0..=2 {
            let broker = if is_tls {
                Broker::behind_tls(certificates.broker.clone()).await?
            } else {
                Broker::start(AskedForFive::SpeaksIt).await?
            };
            let mut mqtt = channel(&format!("{scheme}://{}{path}", broker.address));
            (mqtt.qos, mqtt.retain) = (qos, qos == 1);
            if is_tls {
                mqtt.ca_cert_pem = Some(certificates.authority.clone());
                mqtt.client_cert_pem = Some(certificates.own.clone());
                mqtt.client_key_pem = Some(certificates.own_key.clone());
            }

            let sent = page(mqtt, Some(SECRET)).await;
            let case = format!("{scheme}, QoS {qos}: {sent:?}");
            assert_eq!((sent.delivered, sent.attempts), (true, 1), "{case}");
            assert_eq!(sent.mqtt_topic.as_deref(), Some(TOPIC), "{case}");
            let said = format!("Delivered over MQTT (QoS {qos}).");
            assert_eq!(sent.status_message, said, "{case}");

            let came = came_to(&broker).await?;
            assert_eq!(serde_json::from_slice::<Value>(&came.body)?, payload());
            assert_eq!(came.user_property("X-OneUptime-Event"), Some(EVENT));
            assert!(came.is_signed_with(SECRET), "{case}: {came:?}");
            assert!(!came.is_signed_with("another secret"), "{case}: {came:?}");
            let expected = Published {
                version: 5,
                topic: TOPIC.to_owned(),
                qos,
                is_retained: qos == 1,
                content_type: Some("application/json".to_owned()),
                ..came.clone()
            };
            assert_eq!(came, expected, "{case}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_broker_that_speaks_only_the_older_mqtt_gets_its_pages() -> TestResult {
    for (asked_for_five, attempts) in [
        (AskedForFive::SaysNo, 1),
        (AskedForFive::SaysNoInTheOldWay, 1),
        (AskedForFive::TakesItForTheOlder, 1),
        // It may have hung up for another reason, so it is asked once more.
        (AskedForFive::HangsUp, 2),
    ] {
        for scheme in ["mqtt", "ws"] {
            let broker = Broker::start(asked_for_five).await?;
            let address = format!("{scheme}://{}", broker.address);
            let sent = page(channel(&address), Some(SECRET)).await;
            let case = format!("{asked_for_five:?}, {scheme}: {sent:?}");
            assert_eq!((sent.delivered, sent.attempts), (true, attempts), "{case}");

            let came = came_to(&broker).await?;
            assert_eq!(serde_json::from_slice::<Value>(&came.body)?, payload());
            let expected = Published {
                version: 4,
                topic: TOPIC.to_owned(),
                qos: 1,
                is_retained: false,
                content_type: None,
                user_properties: Vec::new(),
                ..came.clone()
            };
            assert_eq!(came, expected, "{case}");
        }
    }
    Ok(())
}

/// That a broker ended two connections without a word says nothing of what it speaks when it did
/// not answer in the older MQTT either: it was away.
#[tokio::test]
async fn a_broker_that_comes_back_gets_its_page_signed() -> TestResult {
    let broker = Broker::start(AskedForFive::SpeaksIt).await?;
    let door = TcpListener::bind("127.0.0.1:0").await?;
    let (address, inside) = (door.local_addr()?, broker.address);
    let opened = tokio::spawn(async move {
        for _ in 0..3 {
            drop(door.accept().await?);
        }
        let (mut from, _) = door.accept().await?;
        let mut to = TcpStream::connect(inside).await?;
        copy_bidirectional(&mut from, &mut to).await
    });
    let sent = page(channel(&format!("mqtt://{address}")), Some(SECRET)).await;
    assert_eq!((sent.delivered, sent.attempts), (true, 3), "{sent:?}");
    let came = came_to(&broker).await?;
    assert_eq!(came.version, 5);
    assert!(came.is_signed_with(SECRET), "{came:?}");
    opened.abort();
    Ok(())
}

/// The user name and the password of a broker may stand in its address. Nobody reads them, nor
/// the address, in what a page that was not sent says, nor in the log.
#[tokio::test]
async fn a_broker_is_signed_in_to_and_nobody_is_told_how() -> TestResult {
    let log = CapturedLog::default();
    let _listening = log.listen();
    let broker = Broker::letting_in("pag:er", "k@y/1").await?;
    let place = broker.address.to_string();
    let mut pages = 0;
    for (address, username, password, is_let_in) in [
        ("mqtt://pag%3Aer:k%40y%2F1@", None, None, true),
        ("mqtt://pag%3Aer:k%40y%2F1@", Some("  "), Some(""), true),
        ("ws://pag%3Aer:k%40y%2F1@", None, None, true),
        ("mqtt://", Some(" pag:er "), Some("k@y/1"), true),
        ("mqtt://ward:lantern@", Some("pag:er"), Some("k@y/1"), true),
        ("mqtt://ward:lantern@", None, None, false),
        ("mqtt://pag%3Aer:k%40y%2F1@", None, Some("lantern"), false),
        ("mqtt://", None, None, false),
    ] {
        let sent = page(
            MqttChannelConfig {
                username: username.map(str::to_owned),
                password: password.map(str::to_owned),
                ..channel(&format!("{address}{place}"))
            },
            Some(SECRET),
        )
        .await;
        let case = format!("{address}, {username:?}, {password:?}: {sent:?}");
        assert_eq!(sent.delivered, is_let_in, "{case}");
        // The same would be refused again.
        assert_eq!(sent.attempts, 1, "{case}");
        if !is_let_in {
            let refused = Some(CustomChannelFailure::AuthenticationFailed);
            assert_eq!(sent.failure, refused, "{case}");
            for told in ["ward", "lantern", "k@y", "k%40y", &place] {
                assert!(!sent.status_message.contains(told), "{case}");
            }
        }
        pages += usize::from(is_let_in);
    }
    assert_eq!(broker.published(pages).await.len(), pages);
    let written = log.lines().join("\n");
    for told in ["ward", "lantern", "k@y", "k%40y", &place] {
        assert!(!written.contains(told), "{written}");
    }
    Ok(())
}

#[tokio::test]
async fn a_channel_that_cannot_be_sent_through_says_why() -> TestResult {
    use CustomChannelFailure::{Certificate, ConnectionRefused, HostNotFound, UrlRefused};
    // Its port is taken, and nobody listens there.
    let taken = TcpSocket::new_v4()?;
    taken.bind("127.0.0.1:0".parse()?)?;
    let deaf = taken.local_addr()?;
    let certificates = certificates()?;
    let broker = Broker::behind_tls(certificates.broker.clone()).await?;
    let tls = format!("mqtts://ward:lantern@{}", broker.address);
    let no_pem = "-----BEGIN CERTIFICATE-----\n!!!\n-----END CERTIFICATE-----".to_owned();

    for (mqtt, failure, attempts, why) in [
        (
            channel("ward:lantern@broker"),
            UrlRefused,
            1,
            "MQTT broker URL must use mqtt, mqtts, ws, or wss protocol.",
        ),
        (
            channel(":::"),
            UrlRefused,
            1,
            "MQTT broker URL is not valid.",
        ),
        (
            channel("https://ward:lantern@127.0.0.1"),
            UrlRefused,
            1,
            "MQTT broker URL must use mqtt, mqtts, ws, or wss protocol.",
        ),
        (
            channel("mqtt:///pages"),
            UrlRefused,
            1,
            "MQTT broker URL has no host.",
        ),
        (
            channel("mqtt://ward:lantern@broker.invalid"),
            HostNotFound,
            1,
            "Host name not found.",
        ),
        // Nobody allowed this address of a private network.
        (
            channel("mqtt://ward:lantern@10.0.0.7"),
            UrlRefused,
            1,
            "URL refused by network safety rules",
        ),
        (
            channel("ws://ward:lantern@10.0.0.7"),
            UrlRefused,
            1,
            "URL refused by network safety rules",
        ),
        (
            MqttChannelConfig {
                topic_template: "pages/#".to_owned(),
                ..channel("mqtt://127.0.0.1")
            },
            UrlRefused,
            1,
            "MQTT topic templates cannot contain wildcards (+, #) or control characters.",
        ),
        (
            channel(&format!("mqtt://ward:lantern@{deaf}")),
            ConnectionRefused,
            3,
            "MQTT connection failed: connection refused.",
        ),
        // An authority that this server does not know.
        (
            channel(&tls),
            Certificate,
            1,
            "MQTT connection failed: TLS certificate rejected.",
        ),
        (
            MqttChannelConfig {
                ca_cert_pem: Some(no_pem.clone()),
                ..channel(&tls)
            },
            Certificate,
            1,
            "Invalid MQTT CA certificate PEM: ",
        ),
        (
            MqttChannelConfig {
                client_cert_pem: Some(no_pem.clone()),
                client_key_pem: Some(certificates.own_key.clone()),
                ..channel(&tls)
            },
            Certificate,
            1,
            "Invalid MQTT client certificate PEM: ",
        ),
        (
            MqttChannelConfig {
                client_cert_pem: Some(certificates.own.clone()),
                client_key_pem: Some(no_pem.clone()),
                ..channel(&tls)
            },
            Certificate,
            1,
            "Invalid MQTT client private key PEM: ",
        ),
    ] {
        let address = mqtt.broker_url.clone();
        let sent = page(mqtt, Some(SECRET)).await;
        let case = format!("{address}: {sent:?}");
        assert!(!sent.delivered, "{case}");
        assert_eq!(
            (sent.failure, sent.attempts),
            (Some(failure), attempts),
            "{case}"
        );
        assert!(sent.status_message.starts_with(why), "{case}");
        for told in ["ward", "lantern"] {
            assert!(!sent.status_message.contains(told), "{case}");
        }
        assert_eq!(sent.mqtt_topic, None, "{case}");
    }
    assert_eq!(broker.published(0).await, []);
    Ok(())
}
