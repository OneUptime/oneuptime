//! A DNS server on this machine, for what the lookup of a domain's TXT record finds.

use std::net::SocketAddr;
use tokio::net::UdpSocket;

/// What the server says of the name it knows.
#[derive(Debug, Clone)]
pub(crate) enum Says {
    /// Its TXT records, each of at most 254 characters.
    Txt(Vec<&'static str>),
    /// This return code: 2 that it failed, 3 that there is no such name, 5 that it refuses.
    Code(u8),
}

/// The address of a DNS server that says this of `name`, and of any other that there is no such
/// name, as long as the test runs.
pub(crate) async fn dns_server(name: &'static str, says: Says) -> std::io::Result<SocketAddr> {
    let socket = UdpSocket::bind("127.0.0.1:0").await?;
    let address = socket.local_addr()?;
    tokio::spawn(async move {
        let mut question = [0_u8; 512];
        while let Ok((length, peer)) = socket.recv_from(&mut question).await {
            if let Some(answer) = answer(&question[..length], name, &says) {
                let _ = socket.send_to(&answer, peer).await;
            }
        }
    });
    Ok(address)
}

/// The answer to a question, or `None` when it is no whole one.
fn answer(question: &[u8], name: &str, says: &Says) -> Option<Vec<u8>> {
    let mut labels = Vec::new();
    let mut at = 12;
    loop {
        let length = usize::from(*question.get(at)?);
        at += 1;
        if length == 0 {
            break;
        }
        let label = question.get(at..at + length)?;
        labels.push(String::from_utf8_lossy(label).into_owned());
        at += length;
    }
    let (code, texts) = match says {
        _ if labels.join(".") != name => (3, &[][..]),
        Says::Txt(texts) => (0, texts.as_slice()),
        Says::Code(code) => (*code, &[][..]),
    };
    let records = u8::try_from(texts.len()).ok()?;
    let mut answer = question.get(..2)?.to_vec();
    answer.extend([0x81, 0x80 | code, 0, 1, 0, records, 0, 0, 0, 0]);
    answer.extend(question.get(12..at + 4)?);
    for text in texts {
        // The name asked for, TXT, IN, a minute, and the text as one string.
        let length = u8::try_from(text.len()).ok()?;
        let whole = length.checked_add(1)?;
        answer.extend([0xC0, 12, 0, 16, 0, 1, 0, 0, 0, 60, 0, whole, length]);
        answer.extend(text.as_bytes());
    }
    Some(answer)
}
