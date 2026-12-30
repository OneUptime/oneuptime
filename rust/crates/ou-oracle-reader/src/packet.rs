//! What a client and a listener say to each other until the database has accepted the client.

use std::io::{self, ErrorKind};
use tokio::io::{AsyncRead, AsyncReadExt};

/// The types of packets there are until then.
pub(crate) const CONNECT: u8 = 1;
pub(crate) const ACCEPT: u8 = 2;
pub(crate) const REFUSE: u8 = 4;
pub(crate) const REDIRECT: u8 = 5;
pub(crate) const DATA: u8 = 6;
pub(crate) const RESEND: u8 = 11;

/// A flag of [`RESEND`]: the client begins TLS anew first, with the database itself.
pub(crate) const ANEW: u8 = 0x08;
/// A flag of [`CONNECT`]: a listener has sent the client here.
const SENT_ON: u8 = 0x04;

/// The head of a packet: its length, a checksum, its type, its flags and another checksum.
const HEAD: usize = 8;
/// What stands before the data in a packet of data.
const DATA_FLAGS: usize = 2;
/// What a client tells of itself in a connect packet, before what it wants of the database.
const CONNECT_FIELDS: usize = 66;
/// Where the length of what it wants stands in it.
const CONNECT_LENGTH: std::ops::Range<usize> = 16..18;
/// The most of what a client wants that a connect packet has room for. More of it follows in
/// packets of data.
const MAX_IN_CONNECT: usize = 230;
/// The longest packet of data that is sent.
const MAX_PACKET: usize = 8192;

#[derive(Debug)]
pub(crate) struct Packet {
    pub(crate) kind: u8,
    pub(crate) flags: u8,
    pub(crate) body: Vec<u8>,
}

impl Packet {
    pub(crate) async fn read(from: &mut (impl AsyncRead + Unpin)) -> io::Result<Self> {
        let mut head = [0; HEAD];
        from.read_exact(&mut head).await?;
        let length = usize::from(u16::from_be_bytes([head[0], head[1]]));
        let length = length.checked_sub(HEAD).ok_or_else(unreadable)?;
        let mut body = vec![0; length];
        from.read_exact(&mut body).await?;
        Ok(Self {
            kind: head[4],
            flags: head[5],
            body,
        })
    }

    /// It as it is sent.
    pub(crate) fn bytes(&self) -> io::Result<Vec<u8>> {
        let length = u16::try_from(HEAD + self.body.len()).map_err(|_| unreadable())?;
        let [high, low] = length.to_be_bytes();
        let mut bytes = vec![high, low, 0, 0, self.kind, self.flags, 0, 0];
        bytes.extend_from_slice(&self.body);
        Ok(bytes)
    }

    fn of_data(data: &[u8]) -> Self {
        Self {
            kind: DATA,
            flags: 0,
            body: [&[0; DATA_FLAGS], data].concat(),
        }
    }
}

/// Text of `length` bytes: what is `there` already, or what the packets of data after it bring.
async fn text(
    length: usize,
    there: &[u8],
    from: &mut (impl AsyncRead + Unpin),
) -> io::Result<String> {
    let mut text = there.to_vec();
    while text.len() < length {
        let more = Packet::read(from).await?;
        let more = more.body.get(DATA_FLAGS..).filter(|_| more.kind == DATA);
        text.extend_from_slice(
            more.filter(|more| !more.is_empty())
                .ok_or_else(unreadable)?,
        );
    }
    text.truncate(length);
    String::from_utf8(text).map_err(|_| unreadable())
}

fn length_at(body: &[u8], at: std::ops::Range<usize>) -> Option<usize> {
    let length = body.get(at)?.try_into().ok()?;
    Some(usize::from(u16::from_be_bytes(length)))
}

/// What a client says first.
#[derive(Debug)]
pub(crate) struct Connect {
    /// What it tells of itself.
    fields: Vec<u8>,
    /// What it wants of the database, as a descriptor.
    pub(crate) wants: String,
    is_sent_on: bool,
}

impl Connect {
    pub(crate) async fn read(from: &mut (impl AsyncRead + Unpin)) -> io::Result<Self> {
        let first = Packet::read(from).await?;
        let length = length_at(&first.body, CONNECT_LENGTH);
        let parts = first.body.split_at_checked(CONNECT_FIELDS);
        let (Some(length), Some((fields, there)), CONNECT) = (length, parts, first.kind) else {
            return Err(unreadable());
        };
        Ok(Self {
            fields: fields.to_vec(),
            wants: text(length, there, from).await?,
            is_sent_on: false,
        })
    }

    /// The same for a database that a listener sent the client on to, which may say itself what
    /// the client is to want there.
    pub(crate) fn sent_on(self, wants: Option<String>) -> Self {
        Self {
            wants: wants.unwrap_or(self.wants),
            is_sent_on: true,
            ..self
        }
    }

    /// The packets that say it.
    pub(crate) fn bytes(&self) -> io::Result<Vec<u8>> {
        let wants = self.wants.as_bytes();
        let length = u16::try_from(wants.len()).map_err(|_| unreadable())?;
        let mut body = self.fields.clone();
        body[CONNECT_LENGTH].copy_from_slice(&length.to_be_bytes());
        let is_short = wants.len() <= MAX_IN_CONNECT;
        if is_short {
            body.extend_from_slice(wants);
        }
        let first = Packet {
            kind: CONNECT,
            flags: if self.is_sent_on { SENT_ON } else { 0 },
            body,
        };
        let mut bytes = first.bytes()?;
        if !is_short {
            for part in wants.chunks(MAX_PACKET - HEAD - DATA_FLAGS) {
                bytes.extend(Packet::of_data(part).bytes()?);
            }
        }
        Ok(bytes)
    }
}

#[cfg(test)]
impl Connect {
    /// One that tells numbers of itself.
    pub(crate) fn asking_for(wants: &str) -> Self {
        Self {
            fields: (0..).take(CONNECT_FIELDS).collect(),
            wants: wants.to_string(),
            is_sent_on: false,
        }
    }
}

/// Where a listener sends a client on to, in the words of `packet` and those after it: the
/// address, and what the client is to want there if the listener says so.
pub(crate) async fn sent_on_to(
    packet: &Packet,
    from: &mut (impl AsyncRead + Unpin),
) -> io::Result<(String, Option<String>)> {
    let length = length_at(&packet.body, 0..2).ok_or_else(unreadable)?;
    let said = text(length, &packet.body[2..], from).await?;
    Ok(match said.split_once('\0') {
        Some((address, wants)) => (address.to_string(), Some(wants.to_string())),
        None => (said, None),
    })
}

fn unreadable() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "it does not speak as Oracle does")
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn what_a_client_wants_is_read_as_it_was_written() -> TestResult {
        // Beside the fields, in a packet of data, and in several.
        for (length, packets) in [(0, 1), (1, 1), (230, 1), (231, 2), (8182, 2), (8183, 3)] {
            let wants = "w".repeat(length);
            let bytes = Connect::asking_for(&wants).bytes()?;
            let read = Connect::read(&mut bytes.as_slice()).await?;
            assert_eq!(read.wants, wants, "{length}");
            let written = Connect::asking_for(&wants).fields;
            assert_eq!(read.fields[..16], written[..16]);
            assert_eq!(read.fields[18..], written[18..]);
            assert_eq!(read.bytes()?, bytes, "{length}");

            let mut rest = bytes.as_slice();
            let mut sent = Vec::new();
            while !rest.is_empty() {
                sent.push(Packet::read(&mut rest).await?);
            }
            assert_eq!(sent.len(), packets, "{length}");
            assert_eq!((sent[0].kind, sent[0].flags), (CONNECT, 0));
            assert!(sent[1..].iter().all(|packet| packet.kind == DATA));
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_client_that_was_sent_on_says_so_and_wants_what_it_was_told() -> TestResult {
        for (told, wanted) in [(None, "before"), (Some("after"), "after")] {
            let sent_on = Connect::asking_for("before").sent_on(told.map(String::from));
            let bytes = sent_on.bytes()?;
            let packet = Packet::read(&mut bytes.as_slice()).await?;
            assert_eq!(packet.flags, 4);
            assert_eq!(Connect::read(&mut bytes.as_slice()).await?.wants, wanted);
        }
        Ok(())
    }

    #[tokio::test]
    async fn where_a_listener_sends_a_client_is_read_in_one_packet_and_in_several() -> TestResult {
        let address = "(ADDRESS=(PROTOCOL=TCP)(HOST=node1.example.com)(PORT=1522))";
        let said = format!("{address}\0(DESCRIPTION=)");
        let length = u16::try_from(said.len())?.to_be_bytes();
        let redirect = |inside: &str| Packet {
            kind: REDIRECT,
            flags: 0,
            body: [&length, inside.as_bytes()].concat(),
        };
        let (half, other) = said.split_at(20);
        let packets = |parts: &[&str]| -> io::Result<Vec<u8>> {
            let bytes = parts
                .iter()
                .map(|part| Packet::of_data(part.as_bytes()).bytes());
            Ok(bytes.collect::<io::Result<Vec<_>>>()?.concat())
        };
        for (inside, after) in [
            (said.as_str(), Vec::new()),
            ("", packets(&[&said])?),
            ("", packets(&[half, other])?),
            (half, packets(&[other])?),
        ] {
            let read = sent_on_to(&redirect(inside), &mut after.as_slice()).await?;
            assert_eq!(
                read,
                (address.to_string(), Some("(DESCRIPTION=)".to_string()))
            );
        }
        let alone = Packet {
            kind: REDIRECT,
            flags: 0,
            body: b"\0\x01a".to_vec(),
        };
        let read = sent_on_to(&alone, &mut [].as_slice()).await?;
        assert_eq!(read, ("a".to_string(), None));
        Ok(())
    }

    #[tokio::test]
    async fn what_is_no_packet_is_an_error() -> TestResult {
        let short = [0, 7, 0, 0, 2, 0, 0, 0];
        assert!(Packet::read(&mut short.as_slice()).await.is_err());
        let ends = [0, 12, 0, 0, 2, 0, 0, 0, 1, 2];
        assert!(Packet::read(&mut ends.as_slice()).await.is_err());

        let bytes = Connect::asking_for(&"w".repeat(300)).bytes()?;
        // The data does not come, or something else does, or nothing in it.
        let (first, _) = bytes.split_at(74);
        assert!(Connect::read(&mut &*first).await.is_err());
        for (kind, body) in [(MARKER, vec![0, 0, 1]), (DATA, vec![0, 0]), (DATA, vec![0])] {
            let packet = Packet {
                kind,
                flags: 0,
                body,
            };
            let bytes = [first, &packet.bytes()?].concat();
            assert!(
                Connect::read(&mut bytes.as_slice()).await.is_err(),
                "{kind}"
            );
        }
        let accept = Packet {
            kind: ACCEPT,
            flags: 0,
            body: Connect::asking_for("").fields,
        };
        assert!(Connect::read(&mut accept.bytes()?.as_slice())
            .await
            .is_err());
        let nothing = Packet {
            kind: REDIRECT,
            flags: 0,
            body: vec![1],
        };
        assert!(sent_on_to(&nothing, &mut [].as_slice()).await.is_err());
        Ok(())
    }

    /// A packet that says something in the middle of others.
    const MARKER: u8 = 12;
}
