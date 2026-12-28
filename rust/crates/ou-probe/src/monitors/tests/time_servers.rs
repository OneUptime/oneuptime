//! What the check of a time server says when it fails, and when the server answers without being
//! synchronized (#18152): the sentences that the Dashboard knows and shows in the reader's
//! language.

use super::*;
use crate::monitors::network::{query_ntp, HostResolver, NtpPacket};
use crate::monitors::ntp_failures::NtpServer;
use crate::test_support::FakeResolver;
use ou_testkit::FailureSentences;
use std::io::{Error, ErrorKind};
use std::time::Duration;

/// The reply of a synchronized server to `request`.
fn reply_to(request: &[u8]) -> Vec<u8> {
    let mut reply = vec![0; 48];
    // Version 4, from a server.
    reply[0] = (4 << 3) | 4;
    reply[1] = 2;
    reply[12..16].copy_from_slice(&[192, 0, 2, 1]);
    reply[24..32].copy_from_slice(&request[40..48]);
    let now = NtpPacket::unix_ms_to_ntp_timestamp(Utc::now().timestamp_millis());
    reply[32..40].copy_from_slice(&now);
    reply[40..48].copy_from_slice(&now);
    reply
}

/// The port of a server that sends `replies` of each request back.
async fn time_server(
    replies: impl Fn(&[u8]) -> Vec<Vec<u8>> + Send + 'static,
) -> std::io::Result<u16> {
    let socket = UdpSocket::bind("127.0.0.1:0").await?;
    let port = socket.local_addr()?.port();
    tokio::spawn(async move {
        let mut request = [0; 48];
        while let Ok((_, client)) = socket.recv_from(&mut request).await {
            for reply in replies(&request) {
                let _ = socket.send_to(&reply, client).await;
            }
        }
    });
    Ok(port)
}

#[tokio::test]
async fn a_server_that_is_not_synchronized_says_why() -> TestResult {
    let lists = FailureSentences::read()?;
    let cause = |name: &str, values: &[(&str, &str)]| {
        lists.cause(name, values).ok_or_else(|| name.to_string())
    };
    // The leap indicator, the stratum, the reference ID and whether the reply has the time.
    let mut servers = vec![
        ((0, 2, [192, 0, 2, 1], true), String::new()),
        (
            (0, 0, *b"XTRA", false),
            cause("NtpUnknownKissCode", &[("kissCode", "XTRA")])?,
        ),
        ((3, 0, [0; 4], false), cause("NtpStratumZero", &[])?),
        ((3, 0, [1, 2, 3, 4], true), cause("NtpStratumZero", &[])?),
        (
            (0, 2, [192, 0, 2, 1], false),
            cause("NtpNoUsableTime", &[])?,
        ),
        ((3, 2, [192, 0, 2, 1], true), cause("NtpLeapAlarm", &[])?),
        ((3, 16, *b"INIT", true), cause("NtpLeapAlarm", &[])?),
        (
            (0, 16, *b"INIT", true),
            cause("NtpStratumTooHigh", &[("stratum", "16")])?,
        ),
    ];
    for (code, meaning) in &lists.kiss_codes {
        let values = [("kissCode", code.as_str()), ("meaning", meaning)];
        let reference = <[u8; 4]>::try_from(code.as_bytes())?;
        servers.push(((3, 0, reference, false), cause("NtpKissOfDeath", &values)?));
    }
    for (server, why) in servers {
        let (leap, stratum, reference, has_time) = server;
        let port = time_server(move |request| {
            let mut reply = reply_to(request);
            reply[0] |= leap << 6;
            reply[1] = stratum;
            reply[12..16].copy_from_slice(&reference);
            if !has_time {
                reply[32..48].fill(0);
            }
            vec![reply]
        })
        .await?;
        let step = json!({ "monitorDestination": "127.0.0.1", "monitorDestinationPort": port });
        let result = run_step(&executor()?, "NTP", step).await?;
        assert_eq!(result.is_online, Some(true), "{server:?}");
        assert_eq!(result.failure_cause, why, "{server:?}");
        // It answered: the request did not fail.
        assert!(result.request_failed_details.is_none(), "{server:?}");
        let attempts = result.probe_attempts.unwrap_or_default();
        assert!(attempts.iter().all(|a| a.failure_cause.is_none()));
        let answer = result.ntp_response.ok_or("no answer")?;
        assert_eq!(answer.failure_cause, why, "{server:?}");
        assert_eq!(answer.is_synchronized, why.is_empty(), "{server:?}");
    }
    Ok(())
}

/// A check that fails: how the name is found, whom it asks, and the names of its two sentences
/// in the Dashboard's lists, with the values of the first.
struct FailedCheck {
    resolver: FakeResolver,
    host: &'static str,
    port: u16,
    cause: &'static str,
    values: Vec<(&'static str, String)>,
    meaning: &'static str,
}

#[tokio::test]
async fn a_check_that_fails_says_why_in_the_dashboards_words() -> TestResult {
    const NAME: &str = "time.example.com";
    let lists = FailureSentences::read()?;
    let silent = time_server(|_| Vec::new()).await?;
    // Nobody listens on the port of a socket that is closed again.
    let closed = std::net::UdpSocket::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let second = || ("seconds", "1 second".to_string());
    let check = |resolver, port: u16, cause, values, meaning| FailedCheck {
        resolver,
        host: NAME,
        port,
        cause,
        values,
        meaning,
    };
    let found = || FakeResolver::answering(&[Ipv4Addr::LOCALHOST.into()]);
    let mut checks = vec![
        check(
            FakeResolver::hanging(),
            123,
            "NtpLookupTimedOut",
            vec![("host", NAME.to_string()), second()],
            "NtpLookupTimedOut",
        ),
        check(
            found(),
            silent,
            "NtpNoReply",
            vec![("target", format!("{NAME}:{silent}")), second()],
            "NtpNoReply",
        ),
        check(
            found(),
            closed,
            "NtpPortUnreachable",
            vec![
                ("target", format!("{NAME}:{closed}")),
                ("port", closed.to_string()),
            ],
            "NtpPortUnreachable",
        ),
        // The broadcast address, which a socket may not send to unasked.
        FailedCheck {
            host: "255.255.255.255",
            ..check(
                found(),
                123,
                "NtpRequestFailedWithCode",
                vec![
                    ("target", "255.255.255.255:123".to_string()),
                    ("message", "Permission denied".to_string()),
                    ("code", "EACCES".to_string()),
                ],
                "NtpNetworkError",
            )
        },
    ];
    for (resolver, code) in [
        (FakeResolver::answering(&[]), "ENOTFOUND"),
        (
            FakeResolver::failing("Name or service not known"),
            "ENOTFOUND",
        ),
        (
            FakeResolver::failing("Temporary failure in name resolution"),
            "EAI_AGAIN",
        ),
        (
            FakeResolver::failing("Non-recoverable failure in name resolution"),
            "EAI_FAIL",
        ),
    ] {
        let values = vec![("host", NAME.to_string()), ("code", code.to_string())];
        let name = "NtpNameDidNotResolve";
        checks.push(check(resolver, 123, name, values, name));
    }
    // What comes back without being the answer to the request.
    type Change = fn(&mut Vec<u8>);
    let ignored: [(Change, &str); 4] = [
        (
            |reply| reply.truncate(10),
            "a 10-byte packet, shorter than an NTP packet (48 bytes)",
        ),
        (
            |reply| reply[0] = (4 << 3) | 3,
            "a packet in NTP mode 3, not a server reply (mode 4)",
        ),
        (
            |reply| reply[0] = (5 << 3) | 4,
            "a reply in NTP version 5, which is not a version this probe reads",
        ),
        (
            |reply| reply[24] ^= 1,
            "a reply to a different request (its origin timestamp does not match), so a stale or spoofed packet",
        ),
    ];
    for (change, reason) in ignored {
        for count in [1, 3] {
            let port = time_server(move |request| {
                let mut reply = reply_to(request);
                change(&mut reply);
                // The first one is told of.
                let others = std::iter::repeat_n(vec![0; 5], count - 1);
                std::iter::once(reply).chain(others).collect()
            })
            .await?;
            let mut values = vec![
                ("target", format!("{NAME}:{port}")),
                second(),
                ("reply", reason.to_string()),
            ];
            let mut cause = "NtpNoReplyIgnoredPackets_one";
            if count > 1 {
                cause = "NtpNoReplyIgnoredPackets";
                values.push(("count", count.to_string()));
            }
            checks.push(check(found(), port, cause, values, "NtpNoReply"));
        }
    }

    let results = checks.iter().map(|check| {
        let (resolver, time): (&dyn HostResolver, _) = (&check.resolver, Duration::from_secs(1));
        query_ntp(resolver, check.host, check.port, time, 0, None)
    });
    let results = futures::future::join_all(results).await;
    for (check, result) in checks.iter().zip(results) {
        let result = result.ok_or("no result")?;
        let values: Vec<(&str, &str)> = check
            .values
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let cause = lists.cause(check.cause, &values);
        assert_eq!(Some(result.failure_cause), cause, "{}", check.cause);
        let details = result.request_failed_details.ok_or("no details")?;
        let meaning = lists.meanings.get(check.meaning);
        assert_eq!(Some(&details.error_description), meaning, "{}", check.cause);
    }
    Ok(())
}

/// A probe that cannot send the request says so, and not that the server is down.
#[test]
fn a_request_that_cannot_leave_the_probe_is_told_of_in_the_dashboards_words() -> TestResult {
    let lists = FailureSentences::read()?;
    let host = "time.example.com";
    let server = NtpServer {
        host,
        port: 123,
        timeout: Duration::from_secs(1),
    };
    let (no_route, no_address) = ("network unreachable", "address not available");
    for (address, kind, cause, detail) in [
        (
            "[2001:db8::1]:123",
            ErrorKind::NetworkUnreachable,
            "ProbeCannotSendIPv6",
            no_route,
        ),
        (
            "192.0.2.1:123",
            ErrorKind::NetworkUnreachable,
            "ProbeHasNoRoute",
            no_route,
        ),
        (
            "192.0.2.1:123",
            ErrorKind::AddrNotAvailable,
            "ProbeCouldNotSendTraffic",
            no_address,
        ),
    ] {
        let failure = server.not_asked(address.parse()?, &kind.into());
        assert!(failure.could_not_send);
        let result = failure.into_response();
        let expected = lists.cause(cause, &[("host", host), ("detail", detail)]);
        assert_eq!(Some(result.failure_cause), expected, "{cause}");
        let details = result.request_failed_details.ok_or("no details")?;
        let meaning = &lists.meanings["NtpProbeCouldNotSend"];
        assert_eq!(&details.error_description, meaning);
    }

    // An error that has no code of its own.
    let failure = server.not_asked("192.0.2.1:123".parse()?, &Error::other("nothing sent"));
    let values = [
        ("target", "time.example.com:123"),
        ("message", "nothing sent"),
    ];
    let expected = lists.cause("NtpRequestFailed", &values);
    assert_eq!(Some(failure.into_response().failure_cause), expected);
    Ok(())
}
