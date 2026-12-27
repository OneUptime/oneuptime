use super::*;
use crate::test_support::BoxError;
use ou_tls::testing::{Certificate, Server, Speaks, Valid, Wanted};
use std::collections::BTreeMap;
use tokio::io::{duplex, join, sink};
use tokio::net::TcpStream;

type TestResult = Result<(), BoxError>;

/// How long a directory may take that answers, and one that does not.
const LONG: Duration = Duration::from_secs(30);
const SHORT: Duration = Duration::from_millis(300);

/// What directories answered to the probe's question, by their names.
fn recorded() -> Result<BTreeMap<String, Vec<u8>>, BoxError> {
    let recorded = include_str!("../../../tests/fixtures/directory_answers.json");
    let recorded: BTreeMap<String, String> = serde_json::from_str(recorded)?;
    let answers = recorded.into_iter();
    answers
        .map(|(directory, answer)| Ok((directory, hex::decode(answer)?)))
        .collect()
}

/// What becomes of a question that is answered with `answer`, after which the connection ends.
async fn asked(answer: &[u8]) -> Result<(), NoAnswer> {
    read_root_entry(join(answer, sink())).await
}

/// A result with `code`, as the server gives one to message `number`.
fn result(number: u8, operation: u8, code: &[u8]) -> Vec<u8> {
    let words = ber_tlv(TEXT, b"in the server's words");
    let content = [ber_tlv(ENUMERATED, code), ber_tlv(TEXT, b""), words];
    message(number, operation, &content.concat())
}

#[tokio::test]
async fn a_directory_is_asked_for_its_root_entry_and_gets_a_goodbye() -> TestResult {
    const QUESTION: &str =
        "3025020101632004000a01000a0100020100020100010100870b6f626a656374436c6173733000";
    const GOODBYE: &str = "30050201024200";
    for (directory, answer) in recorded()? {
        let mut sent = Vec::new();
        let answered = read_root_entry(join(answer.as_slice(), &mut sent)).await;
        assert!(answered.is_ok(), "{directory}: {answered:?}");
        assert_eq!(hex::encode(sent), [QUESTION, GOODBYE].concat());
    }
    Ok(())
}

#[tokio::test]
async fn an_answer_counts_when_all_of_it_has_come() -> TestResult {
    for (directory, answer) in recorded()? {
        for cut in 0..answer.len() {
            let why = asked(&answer[..cut]).await;
            let is_none = matches!(why, Err(NoAnswer::Closed));
            assert!(is_none, "{directory}, {cut} bytes of its answer: {why:?}");
        }
        // A single byte is under way at any time.
        let (probe, mut server) = duplex(1);
        let serving = async {
            server.read_exact(&mut [0; 39]).await?;
            server.write_all(&answer).await?;
            let mut goodbye = Vec::new();
            server.read_to_end(&mut goodbye).await?;
            std::io::Result::Ok(goodbye.len())
        };
        let (answered, goodbye) = tokio::join!(read_root_entry(probe), serving);
        assert!(answered.is_ok(), "{directory}: {answered:?}");
        assert_eq!(goodbye?, 7, "{directory}");
    }
    Ok(())
}

#[tokio::test]
async fn a_directory_that_cannot_serve_has_not_answered() -> TestResult {
    let entry = message(
        1,
        ENTRY,
        &[ber_tlv(TEXT, b""), ber_tlv(SEQUENCE, &[])].concat(),
    );
    for code in 0..=123 {
        let refusal = result(1, RESULT, &[code]);
        for answer in [refusal.clone(), [entry.clone(), refusal].concat()] {
            let why = asked(&answer).await;
            // Busy, unavailable, other.
            if [51, 52, 80].contains(&code) {
                let says_so = matches!(why, Err(NoAnswer::CannotServe(said)) if said == code);
                assert!(says_so, "{code}: {why:?}");
            } else {
                // Also "you have to sign in" (8, 53), "no such entry" (32), "not without TLS" (13).
                assert!(why.is_ok(), "{code}: {why:?}");
            }
        }
    }
    // The notice of disconnection, whose name comes last (RFC 4511, 4.4.1).
    let name = ber_tlv(0x8a, b"1.3.6.1.4.1.1466.20036");
    let content = [
        ber_tlv(ENUMERATED, &[52]),
        ber_tlv(TEXT, b""),
        ber_tlv(TEXT, b""),
        name,
    ];
    let why = asked(&message(0, NOTICE, &content.concat())).await;
    assert!(matches!(why, Err(NoAnswer::CannotServe(52))), "{why:?}");
    Ok(())
}

#[tokio::test]
async fn what_is_no_ldap_is_no_answer() {
    let too_long = [
        &[SEQUENCE, 0x84, 0x7f, 0, 0, 0][..],
        &vec![0; LONGEST_ANSWER],
    ]
    .concat();
    let not_numbered = ber_tlv(
        SEQUENCE,
        &[ber_tlv(TEXT, &[1]), ber_tlv(RESULT, &[])].concat(),
    );
    let snmp = [
        ber_tlv(INTEGER, &[1]),
        ber_tlv(TEXT, b"public"),
        ber_tlv(0xa2, &[]),
    ]
    .concat();
    let others: [(&str, &[u8]); 14] = [
        ("HTTP", b"HTTP/1.1 400 Bad Request\r\n\r\n"),
        ("SSH", b"SSH-2.0-OpenSSH_9.6\r\n"),
        ("SMTP", b"220 mail.example.com ESMTP\r\n"),
        ("an alert of TLS", &[0x15, 3, 1, 0, 2, 2, 70]),
        ("MySQL", b"\x4a\0\0\0\x0a8.4.2\0"),
        ("a text that begins as a message does", b"0\x02hi"),
        ("an empty message", &[SEQUENCE, 0]),
        ("SNMP", &ber_tlv(SEQUENCE, &snmp)),
        ("a message whose number is a text", &not_numbered),
        ("an answer to a sign-in", &result(1, 0x61, &[0])),
        ("an answer to the goodbye", &result(2, RESULT, &[0])),
        ("a result without a code", &message(1, RESULT, &[])),
        ("a code of two bytes", &result(1, RESULT, &[0, 0])),
        ("a message without an end", &too_long),
    ];
    for (what, answer) in others {
        let why = asked(answer).await;
        assert!(matches!(why, Err(NoAnswer::NotLdap)), "{what}: {why:?}");
    }
}

/// What `server` answers when it is asked as the directory at `port` of `host`.
async fn ask_on(
    server: &Server,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<Result<(), NoAnswer>, BoxError> {
    let connection = TcpStream::connect(server.address).await?;
    let deadline = tokio::time::Instant::now() + timeout;
    Ok(ask(connection, host, port, timeout, deadline).await)
}

#[tokio::test]
async fn a_directory_is_asked_over_tls_on_636_and_3269_whatever_its_certificate() -> TestResult {
    // Of nobody known, for another name, and too old.
    let certificate = Certificate::self_signed(Wanted {
        valid: Valid::Expired,
        ..Wanted::default()
    })?;
    for (directory, answer) in recorded()? {
        for (speaks, cipher) in Speaks::SITES {
            let tls = speaks.server(&certificate, None)?;
            let server = Server::answering(tls, answer.clone()).await?;
            for (port, host) in [
                (636, "dc1.corp.example.com"),
                (3269, "dc_1.corp.example.com"),
                (636, "192.0.2.1"),
                (3269, "2001:db8::1"),
            ] {
                let answered = ask_on(&server, host, port, LONG).await?;
                assert!(
                    answered.is_ok(),
                    "{directory}, {cipher}, {host}: {answered:?}"
                );
            }
            // On every other port it is asked without TLS, which this server does not understand.
            for port in [389, 3268, 10636] {
                let why = ask_on(&server, "dc1.corp.example.com", port, LONG).await?;
                let is_none = matches!(why, Err(NoAnswer::NotLdap | NoAnswer::Closed));
                assert!(is_none, "{cipher}, {port}: {why:?}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_directory_that_cannot_be_asked_over_tls_says_why() -> TestResult {
    let certificate = Certificate::self_signed(Wanted::plain_self_signed())?;
    let plain = Server::start(|mut stream| async move {
        let _ = stream.read(&mut [0; 4096]).await;
        let _ = stream.write_all(&result(0, NOTICE, &[2])).await;
    })
    .await?;
    let speaking = |speaks: Speaks, clients| -> Result<_, BoxError> {
        Ok(Server::answering(speaks.server(&certificate, clients)?, ""))
    };
    for (server, words) in [
        (plain, "The server did not answer in TLS. The port may be one for plain HTTP or another protocol."),
        (
            speaking(Speaks::Tls11, None)?.await?,
            "The server offers no TLS version and cipher this probe accepts. It needs TLS 1.2 or 1.3.",
        ),
        // It refuses the probe when the handshake is done.
        (
            speaking(Speaks::Tls13, Some(&certificate))?.await?,
            "The server asks for a client certificate.",
        ),
    ] {
        let why = ask_on(&server, "dc1.corp.example.com", 636, LONG).await?;
        let said = why.err().map(|why| why.to_string());
        let expected = format!(
            "The port took the connection, but the directory could not be asked over TLS. {words}"
        );
        assert_eq!(said, Some(expected));
    }
    Ok(())
}

#[tokio::test]
async fn a_directory_that_hangs_gives_no_answer_in_time() -> TestResult {
    let certificate = Certificate::self_signed(Wanted::plain_self_signed())?;
    let tls = Speaks::Tls13.server(&certificate, None)?;
    // It reads what it is asked, and says nothing.
    let silent = Server::start(|mut stream| async move {
        let _ = stream.read_to_end(&mut Vec::new()).await;
    })
    .await?;
    let silent_after_the_handshake = Server::start(move |stream| {
        let tls = tls.clone();
        async move {
            if let Ok(mut stream) = ou_tls::testing::accept(&tls, stream).await {
                let _ = stream.read_to_end(&mut Vec::new()).await;
            }
        }
    })
    .await?;
    for (server, port) in [
        (&silent, 389),
        (&silent, 636),
        (&silent_after_the_handshake, 636),
    ] {
        let why = ask_on(server, "dc1.corp.example.com", port, SHORT).await?;
        assert_eq!(
            why.err().map(|why| why.to_string()).as_deref(),
            Some("The port took the connection, but no LDAP answer came within 0.3 seconds.")
        );
    }
    Ok(())
}
