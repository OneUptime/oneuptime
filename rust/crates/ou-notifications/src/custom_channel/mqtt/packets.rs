//! MQTT's packets, as far as somebody who only publishes needs them: those of 3.1.1, and those of
//! 5.0 with their properties.

use super::Publication;

/// Which MQTT a connection speaks: the protocol level its `CONNECT` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Version {
    /// MQTT 3.1.1.
    V3 = 4,
    /// MQTT 5.0, whose packets have properties.
    V5 = 5,
}

/// What a broker answers a publisher with, by the number of the packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    Connack = 2,
    Puback = 4,
    Pubrec = 5,
    Pubcomp = 7,
}

impl Answer {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Connack => "CONNACK",
            Self::Puback => "PUBACK",
            Self::Pubrec => "PUBREC",
            Self::Pubcomp => "PUBCOMP",
        }
    }
}

/// The number of the packet either side ends a connection with; a broker does only in 5.0.
pub(super) const DISCONNECT: u8 = 14;

/// The identifier of the one message a connection publishes.
pub(super) const PACKET_ID: [u8; 2] = 1_u16.to_be_bytes();

/// Releases a message of QoS 2 that the broker has received.
pub(super) const PUBREL_PACKET: [u8; 4] = [0x62, 0x02, PACKET_ID[0], PACKET_ID[1]];

pub(super) const DISCONNECT_PACKET: [u8; 2] = [DISCONNECT << 4, 0x00];

const KEEP_ALIVE_SECONDS: u16 = 30;

/// The largest answer that is read. A broker's are a few bytes.
const MAX_ANSWER_LENGTH: usize = 65_536;

const CONTENT_TYPE: u8 = 0x03;
const USER_PROPERTY: u8 = 0x26;

/// A packet of the broker's.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Packet {
    pub(super) number: u8,
    pub(super) body: Vec<u8>,
}

/// A length, seven bits to a byte.
fn push_length(out: &mut Vec<u8>, mut length: usize) -> Result<(), String> {
    if length > 268_435_455 {
        return Err("MQTT packet exceeds maximum protocol length.".to_owned());
    }
    loop {
        let more = if length > 0x7f { 0x80 } else { 0 };
        out.push((length % 0x80) as u8 | more);
        length /= 0x80;
        if length == 0 {
            return Ok(());
        }
    }
}

/// A text, its length before it.
fn push_text(out: &mut Vec<u8>, text: &str) -> Result<(), String> {
    let length = u16::try_from(text.len())
        .map_err(|_| "MQTT UTF-8 field exceeds 65535 bytes.".to_owned())?;
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

fn packet(first: u8, body: &[u8]) -> Result<Vec<u8>, String> {
    let mut packet = Vec::with_capacity(5 + body.len());
    packet.push(first);
    push_length(&mut packet, body.len())?;
    packet.extend_from_slice(body);
    Ok(packet)
}

/// Asks for a new session.
pub(super) fn connect(
    version: Version,
    client_id: &str,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<Vec<u8>, String> {
    let mut body = Vec::with_capacity(64);
    push_text(&mut body, "MQTT")?;
    body.push(version as u8);
    let mut flags = 0x02;
    if username.is_some() {
        flags |= 0x80;
    }
    if password.is_some() {
        flags |= 0x40;
    }
    body.push(flags);
    body.extend_from_slice(&KEEP_ALIVE_SECONDS.to_be_bytes());
    if version == Version::V5 {
        push_length(&mut body, 0)?;
    }
    push_text(&mut body, client_id)?;
    for text in [username, password].into_iter().flatten() {
        push_text(&mut body, text)?;
    }
    packet(0x10, &body)
}

/// Publishes a page. Only 5.0 has a place for its signature and its event.
pub(super) fn publish(version: Version, page: &Publication) -> Result<Vec<u8>, String> {
    let mut body = Vec::with_capacity(page.topic.len() + page.body.len() + 256);
    push_text(&mut body, &page.topic)?;
    if page.qos > 0 {
        body.extend_from_slice(&PACKET_ID);
    }
    if version == Version::V5 {
        let mut properties = vec![CONTENT_TYPE];
        push_text(&mut properties, "application/json")?;
        for (name, value) in &page.properties {
            properties.push(USER_PROPERTY);
            push_text(&mut properties, name)?;
            push_text(&mut properties, value)?;
        }
        push_length(&mut body, properties.len())?;
        body.append(&mut properties);
    }
    body.extend_from_slice(&page.body);
    packet(0x30 | (page.qos << 1) | u8::from(page.retain), &body)
}

/// The first packet of what came, taken out of it; none while it has not come whole.
pub(super) fn take(read: &mut Vec<u8>) -> Result<Option<Packet>, String> {
    let Some((&first, rest)) = read.split_first() else {
        return Ok(None);
    };
    let mut length = 0;
    for (place, byte) in rest.iter().take(4).enumerate() {
        length |= usize::from(byte & 0x7f) << (7 * place);
        if byte & 0x80 != 0 {
            continue;
        }
        if length > MAX_ANSWER_LENGTH {
            return Err("MQTT broker reply packet too large.".to_owned());
        }
        let start = place + 2;
        let Some(body) = read.get(start..start + length).map(<[u8]>::to_vec) else {
            return Ok(None);
        };
        read.drain(..start + length);
        return Ok(Some(Packet {
            number: first >> 4,
            body,
        }));
    }
    if rest.len() < 4 {
        Ok(None)
    } else {
        Err("MQTT broker reply has no readable length.".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(qos: u8, retain: bool) -> Publication {
        Publication {
            topic: "pages/ada".to_owned(),
            body: br#"{"version":1}"#.to_vec(),
            qos,
            retain,
            properties: vec![("X-OneUptime-Signature", "sha256=ab".to_owned())],
        }
    }

    #[test]
    fn a_session_is_asked_for_in_either_version() {
        let older = connect(Version::V3, "ou-1", Some("pager"), Some("key"));
        assert_eq!(
            older.as_deref(),
            Ok(
                b"\x10\x1c\x00\x04MQTT\x04\xc2\x00\x1e\x00\x04ou-1\x00\x05pager\x00\x03key"
                    .as_slice()
            )
        );
        let newer = connect(Version::V5, "ou-1", None, None);
        assert_eq!(
            newer.as_deref(),
            Ok(b"\x10\x11\x00\x04MQTT\x05\x02\x00\x1e\x00\x00\x04ou-1".as_slice())
        );
    }

    #[test]
    fn only_the_newer_version_carries_properties() {
        let older = publish(Version::V3, &page(1, false));
        assert_eq!(
            older.as_deref(),
            Ok(b"\x32\x1a\x00\x09pages/ada\x00\x01{\"version\":1}".as_slice())
        );
        let newer = publish(Version::V5, &page(0, true));
        let expected = b"\x31\x4f\x00\x09pages/ada\x36\x03\x00\x10application/json\x26\x00\x15X-OneUptime-Signature\x00\x09sha256=ab{\"version\":1}";
        assert_eq!(newer.as_deref(), Ok(expected.as_slice()));
    }

    #[test]
    fn what_no_packet_can_hold_is_refused() {
        let long = "x".repeat(66_000);
        assert!(connect(Version::V5, &long, None, None).is_err());
        let too_long = Publication {
            topic: long,
            ..page(0, false)
        };
        assert!(publish(Version::V5, &too_long).is_err());
        assert!(push_length(&mut Vec::new(), 268_435_456).is_err());
    }

    #[test]
    fn an_answer_is_read_once_it_is_whole() {
        let mut read = vec![0x20];
        assert_eq!(take(&mut read), Ok(None));
        read.extend([0x03, 0x00, 0x00]);
        assert_eq!(take(&mut read), Ok(None));
        read.extend([0x00, 0x40, 0x02, 0x00, 0x01]);
        let packet = |number: u8, body: &[u8]| {
            Ok(Some(Packet {
                number,
                body: body.to_vec(),
            }))
        };
        assert_eq!(take(&mut read), packet(2, &[0, 0, 0]));
        assert_eq!(take(&mut read), packet(4, &[0, 1]));
        assert_eq!((take(&mut read), read.len()), (Ok(None), 0));

        let mut long = vec![0x20, 0x80, 0x02];
        long.extend([7; 256]);
        assert_eq!(take(&mut long), packet(2, &[7; 256]));
        // A broker says nothing that long.
        assert!(take(&mut vec![0x20, 0xff, 0xff, 0xff, 0x7f]).is_err());
        assert!(take(&mut vec![0x20, 0xff, 0xff, 0xff, 0xff]).is_err());
    }
}
