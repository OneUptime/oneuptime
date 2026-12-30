//! What a broker may say and do, and what follows from it. How a page arrives at one is tested
//! with the channels it is sent through, in `tests/integration/custom_channel_mqtt.rs`.

use std::future::{pending, Future};
use std::io;
use std::net::{IpAddr, Ipv4Addr};

use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};
use url::Url;

use super::packets::Version::{self, V3, V5};
use super::wire::Wire;
use super::{Broker, MqttChannelConfig, Publication, Refusal};
use crate::mqtt_broker::{self, AskedForFive};

const WELCOME: &[u8] = &[0x20, 3, 0, 0, 0];
const OLD_WELCOME: &[u8] = &[0x20, 2, 0, 0];
const TAKEN: &[u8] = &[0x40, 2, 0, 1];
const RECEIVED: &[u8] = &[0x50, 2, 0, 1];
const DONE: &[u8] = &[0x70, 2, 0, 1];
const HANGS_UP: &[u8] = &[];

/// How a page to the broker at `ips` ends, over the connection that `connect` makes or, without
/// one, over the broker's own.
async fn page<C>(
    ips: Vec<IpAddr>,
    port: u16,
    connect: Option<C>,
    version: Version,
    qos: u8,
) -> Result<String, String>
where
    C: Future<Output = io::Result<Wire>> + Send,
{
    let channel = MqttChannelConfig {
        broker_url: "mqtt://broker.example.com".to_owned(),
        topic_template: "pages".to_owned(),
        qos,
        retain: false,
        client_id_prefix: String::new(),
        username: None,
        password: None,
        ca_cert_pem: None,
        client_cert_pem: None,
        client_key_pem: None,
    };
    let said = |refusal: Refusal| {
        let Refusal { failure, why, next } = refusal;
        format!("{failure:?}, {next:?}: {why}")
    };
    let address = Url::parse(&channel.broker_url).map_err(|error| error.to_string())?;
    let page = Publication::new(&channel, None, "test", &json!({ "version": 1 })).map_err(said)?;
    let broker = Broker::at(address, ips, port, &channel).map_err(said)?;
    let published = match connect {
        Some(connect) => broker.publish_over(connect, version, &page).await,
        None => broker.publish(version, &page).await,
    };
    Ok(published.map_or_else(said, |()| "taken".to_owned()))
}

/// The near end of a connection to a broker that answers each packet with the next of `answers`
/// and then says nothing more.
fn broker_saying(answers: Vec<&'static [u8]>) -> DuplexStream {
    let (near, mut far) = tokio::io::duplex(1024);
    tokio::spawn(async move {
        let mut packet = [0; 1024];
        for answer in answers {
            let heard = far.read(&mut packet).await?;
            if heard == 0 || answer.is_empty() {
                return Ok(());
            }
            far.write_all(answer).await?;
        }
        pending::<io::Result<()>>().await
    });
    near
}

#[tokio::test(start_paused = true)]
async fn what_a_broker_says_decides_what_follows() -> Result<(), String> {
    for (version, qos, answers, follows) in [
        (V5, 0, vec![WELCOME], "taken"),
        (V5, 1, vec![WELCOME, TAKEN], "taken"),
        // Nobody listens there yet: the broker has the page all the same.
        (V5, 1, vec![WELCOME, &[0x40, 3, 0, 1, 0x10]], "taken"),
        (V5, 2, vec![WELCOME, RECEIVED, DONE], "taken"),
        (V3, 1, vec![OLD_WELCOME, TAKEN], "taken"),
        (V3, 2, vec![OLD_WELCOME, RECEIVED, DONE], "taken"),
        // It speaks only the older MQTT.
        (
            V5,
            1,
            vec![&[0x20, 3, 0, 0x84, 0]],
            "BrokerRefused, SpeakOlder: MQTT broker does not speak MQTT 5.0.",
        ),
        (
            V5,
            1,
            vec![&[0x20, 2, 0, 1]],
            "BrokerRefused, SpeakOlder: MQTT broker does not speak MQTT 5.0.",
        ),
        (
            V5,
            1,
            vec![OLD_WELCOME],
            "BrokerRefused, SpeakOlder: MQTT broker does not speak MQTT 5.0.",
        ),
        // It does not let OneUptime in.
        (
            V5,
            1,
            vec![HANGS_UP],
            "NoAnswer, TryAgainOrOlder: MQTT CONNACK failed: no answer.",
        ),
        (V5, 1, vec![], "Timeout, TryAgain: MQTT CONNACK timed out."),
        (
            V5,
            1,
            vec![&[0x20, 3, 0, 0x86, 0]],
            "AuthenticationFailed, GiveUp: MQTT broker refused the connection (code 0x86).",
        ),
        (
            V5,
            1,
            vec![&[0x20, 3, 0, 0x97, 0]],
            "BrokerRefused, TryAgain: MQTT broker refused the connection (code 0x97).",
        ),
        (
            V5,
            1,
            vec![&[0x20, 3, 0, 0x8a, 0]],
            "BrokerRefused, GiveUp: MQTT broker refused the connection (code 0x8a).",
        ),
        (
            V3,
            1,
            vec![&[0x20, 2, 0, 4]],
            "AuthenticationFailed, GiveUp: MQTT broker refused the connection (code 4).",
        ),
        (
            V3,
            1,
            vec![&[0x20, 2, 0, 5]],
            "AuthenticationFailed, GiveUp: MQTT broker refused the connection (code 5).",
        ),
        (
            V3,
            1,
            vec![&[0x20, 2, 0, 3]],
            "BrokerRefused, TryAgain: MQTT broker refused the connection (code 3).",
        ),
        (
            V3,
            1,
            vec![&[0x20, 2, 0, 2]],
            "BrokerRefused, GiveUp: MQTT broker refused the connection (code 2).",
        ),
        (
            V3,
            1,
            vec![HANGS_UP],
            "NoAnswer, TryAgain: MQTT CONNACK failed: no answer.",
        ),
        // What it says is no answer to CONNECT.
        (
            V5,
            1,
            vec![&[0xd0, 0]],
            "BrokerRefused, TryAgain: MQTT broker did not reply with CONNACK.",
        ),
        (
            V5,
            1,
            vec![&[0x20, 1, 0]],
            "BrokerRefused, TryAgain: MQTT broker did not reply with CONNACK.",
        ),
        (
            V5,
            1,
            vec![&[0x20, 0xff, 0xff, 0xff, 0x7f]],
            "BrokerRefused, TryAgain: MQTT CONNACK failed: broker refused delivery.",
        ),
        // It does not take the page.
        (
            V5,
            1,
            vec![WELCOME],
            "Timeout, TryAgain: MQTT PUBACK timed out.",
        ),
        (
            V5,
            1,
            vec![WELCOME, HANGS_UP],
            "NoAnswer, TryAgain: MQTT PUBACK failed: no answer.",
        ),
        (
            V5,
            1,
            vec![WELCOME, &[0x40, 2, 0, 99]],
            "BrokerRefused, TryAgain: MQTT broker did not reply with PUBACK.",
        ),
        (
            V5,
            1,
            vec![WELCOME, &[0x40, 4, 0, 1, 0x87, 0]],
            "AuthenticationFailed, GiveUp: MQTT broker refused the message (code 0x87).",
        ),
        (
            V5,
            1,
            vec![WELCOME, &[0x40, 3, 0, 1, 0x97]],
            "BrokerRefused, TryAgain: MQTT broker refused the message (code 0x97).",
        ),
        (
            V5,
            1,
            vec![WELCOME, &[0xe0, 1, 0x8b]],
            "BrokerRefused, TryAgain: MQTT broker refused to go on (code 0x8b).",
        ),
        (
            V5,
            1,
            vec![WELCOME, &[0xe0, 1, 0x87]],
            "AuthenticationFailed, GiveUp: MQTT broker refused to go on (code 0x87).",
        ),
        (
            V5,
            2,
            vec![WELCOME],
            "Timeout, TryAgain: MQTT PUBREC timed out.",
        ),
        (
            V5,
            2,
            vec![WELCOME, HANGS_UP],
            "NoAnswer, TryAgain: MQTT PUBREC failed: no answer.",
        ),
        (
            V5,
            2,
            vec![WELCOME, &[0x50, 3, 0, 1, 0x99]],
            "BrokerRefused, GiveUp: MQTT broker refused the message (code 0x99).",
        ),
        (
            V5,
            2,
            vec![WELCOME, RECEIVED],
            "Timeout, TryAgain: MQTT PUBCOMP timed out.",
        ),
        (
            V5,
            2,
            vec![WELCOME, RECEIVED, HANGS_UP],
            "NoAnswer, TryAgain: MQTT PUBCOMP failed: no answer.",
        ),
        (
            V5,
            2,
            vec![WELCOME, RECEIVED, &[0x70, 2, 0, 99]],
            "BrokerRefused, TryAgain: MQTT broker did not reply with PUBCOMP.",
        ),
    ] {
        let case = format!("{version:?}, QoS {qos}: {answers:02x?}");
        let connect = async { Ok(Wire::over(Box::new(broker_saying(answers)))) };
        let ended = page(Vec::new(), 1883, Some(connect), version, qos).await?;
        assert_eq!(ended, follows, "{case}");
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn what_answers_may_be_no_broker() -> Result<(), String> {
    for (answer, follows) in [
        (
            b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n".as_slice(),
            "BrokerRefused, TryAgain: MQTT connection failed: broker refused delivery.",
        ),
        (
            HANGS_UP,
            "NoAnswer, TryAgain: MQTT connection failed: no answer.",
        ),
    ] {
        let near = Box::new(broker_saying(vec![answer]));
        let connect = Wire::over_web_socket(near, "ws://broker.example.com/mqtt");
        let ended = page(Vec::new(), 80, Some(connect), V5, 1).await?;
        assert_eq!(ended, follows);
    }
    let ended = page(Vec::new(), 1883, Some(pending()), V5, 1).await?;
    assert_eq!(ended, "Timeout, TryAgain: MQTT connection timed out.");
    Ok(())
}

#[tokio::test]
async fn a_page_reaches_a_broker_whose_first_addresses_are_dead(
) -> Result<(), Box<dyn std::error::Error>> {
    let broker = mqtt_broker::Broker::start(AskedForFive::SpeaksIt).await?;
    let ips = vec![
        // Refuses every connection.
        IpAddr::from([127, 0, 0, 2]),
        // Nobody's: it never answers.
        IpAddr::from([192, 0, 2, 1]),
        IpAddr::from(Ipv4Addr::LOCALHOST),
    ];
    let own = None::<std::future::Pending<_>>;
    let ended = page(ips, broker.address.port(), own, V5, 1).await?;
    assert_eq!(ended, "taken");
    assert_eq!(broker.published(1).await.len(), 1);
    Ok(())
}
