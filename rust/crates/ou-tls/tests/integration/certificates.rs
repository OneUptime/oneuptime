//! Which certificates are taken: the four people make themselves (#17370) and all the others
//! Node was measured with.

use crate::{client, reach, serving, taking_any, told_reason, trusting};
use crate::{Extensions, TestResult, ALTNAMES, PRINCIPAL};
use ou_tls::testing::{
    cases, tagged, Certificate, Digest, Key, Speaks, TestError, UsedBy, Valid, Wanted, HOST,
};
use ou_tls::{Check, Options, TlsError};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;

const TAKEN: &str = "TLS_AES_256_GCM_SHA384";
const FIRST_UNVERIFIED: &str =
    "UNABLE_TO_VERIFY_LEAF_SIGNATURE: unable to verify the first certificate";
const SELF_SIGNED: &str = "DEPTH_ZERO_SELF_SIGNED_CERT: self-signed certificate";
const ISSUER_UNKNOWN: &str =
    "UNABLE_TO_GET_ISSUER_CERT_LOCALLY: unable to get local issuer certificate";
const SELF_SIGNED_IN_CHAIN: &str =
    "SELF_SIGNED_CERT_IN_CHAIN: self-signed certificate in certificate chain";
const EXPIRED: &str = "CERT_HAS_EXPIRED: certificate has expired";
const NOT_YET: &str =
    "CERT_NOT_YET_VALID: certificate is not yet valid or the system clock is incorrect";
const WEAK_KEY: &str = "UNSPECIFIED: EE certificate key too weak";
const NO_CERTIFICATE: &str = "TLS failed: the server showed no certificate";
const PURPOSE: &str = "INVALID_PURPOSE: unsuitable certificate purpose";
const NOT_PERMITTED: &str = "UNSPECIFIED: permitted subtree violation";
const EXCLUDED: &str = "UNSPECIFIED: excluded subtree violation";
const INVALID_EXTENSION: &str = "UNSPECIFIED: invalid or inconsistent certificate extension";
/// The extension `nameConstraints`.
const MAY_SIGN_FOR: &str = "2.5.29.30";
/// The extension `IPAddrBlocks` of RFC 3779: the addresses a certificate is about.
const ADDRESSES: &str = "1.3.6.1.5.5.7.1.7";

/// A server's certificate, the authority a client is given for it, and what Node said of it (its
/// advice on running Node.js left out): to a client that trusts that authority, and to one that
/// trusts another.
struct Row {
    name: &'static str,
    server: Certificate,
    authority: Certificate,
    trusted: &'static str,
    unknown: &'static str,
}

fn row(
    name: &'static str,
    server: Certificate,
    authority: &Certificate,
    trusted: &'static str,
    unknown: &'static str,
) -> Row {
    Row {
        name,
        server,
        authority: authority.clone(),
        trusted,
        unknown,
    }
}

/// What Node was measured with.
fn rows() -> Result<Vec<Row>, TestError> {
    let good = Wanted::default();
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let small_root = Certificate::self_signed(Wanted {
        key: Key::Rsa1024,
        ..Wanted::authority("Small Root")
    })?;
    let old_root = Certificate::self_signed(Wanted {
        version_1: true,
        ..Wanted::authority("Old Root")
    })?;
    let no_authority = Certificate::self_signed(Wanted {
        authority: Some(false),
        ..Wanted::authority("Not an authority")
    })?;
    let expired_root = Certificate::self_signed(Wanted {
        valid: Valid::Expired,
        ..Wanted::authority("Expired Root")
    })?;
    let between = root.sign(Wanted::authority("Lab Intermediate"))?;
    let chained = between.sign(good)?;

    let of_root = |name, wanted, trusted, unknown| -> Result<Row, TestError> {
        Ok(row(name, root.sign(wanted)?, &root, trusted, unknown))
    };
    let of_itself = |name, wanted, trusted, unknown| -> Result<Row, TestError> {
        let server = Certificate::self_signed(wanted)?;
        Ok(row(name, server.clone(), &server, trusted, unknown))
    };
    Ok(vec![
        of_root("a good one", good, TAKEN, FIRST_UNVERIFIED)?,
        of_root(
            "a key on P-256",
            Wanted {
                key: Key::Ec,
                ..good
            },
            TAKEN,
            FIRST_UNVERIFIED,
        )?,
        // The four of #17370.
        of_itself(
            "signed by itself, as openssl req -x509 makes it",
            Wanted::plain_self_signed(),
            TAKEN,
            SELF_SIGNED,
        )?,
        of_root("version 1", Wanted::version_1(), TAKEN, FIRST_UNVERIFIED)?,
        of_root(
            "its name in the Common Name alone",
            Wanted::common_name_only(),
            TAKEN,
            FIRST_UNVERIFIED,
        )?,
        of_itself(
            "signed by itself, with subjectAltName",
            Wanted {
                authority: Some(true),
                ..good
            },
            TAKEN,
            SELF_SIGNED,
        )?,
        of_itself(
            "signed by itself and no authority",
            good,
            TAKEN,
            SELF_SIGNED,
        )?,
        of_itself(
            "signed by itself, version 1",
            Wanted::version_1(),
            TAKEN,
            SELF_SIGNED,
        )?,
        row(
            "under an authority of version 1",
            old_root.sign(good)?,
            &old_root,
            TAKEN,
            FIRST_UNVERIFIED,
        ),
        of_root(
            "an authority itself",
            Wanted {
                authority: Some(true),
                ..good
            },
            TAKEN,
            FIRST_UNVERIFIED,
        )?,
        row(
            "sent with the one between",
            chained.clone().sent_with(&between),
            &root,
            TAKEN,
            ISSUER_UNKNOWN,
        ),
        row(
            "sent with its authority",
            root.sign(good)?.sent_with(&root),
            &root,
            TAKEN,
            SELF_SIGNED_IN_CHAIN,
        ),
        // What stays refused.
        row(
            "sent without the one between",
            chained,
            &root,
            FIRST_UNVERIFIED,
            FIRST_UNVERIFIED,
        ),
        of_root(
            "another name",
            Wanted {
                names: &["other.example.com"],
                ..good
            },
            "ERR_TLS_CERT_ALTNAME_INVALID: Hostname/IP does not match certificate's altnames: \
             Host: tls.example.com. is not in the cert's altnames: DNS:other.example.com",
            FIRST_UNVERIFIED,
        )?,
        of_root(
            "another Common Name",
            Wanted {
                common_name: "other.example.com",
                ..Wanted::common_name_only()
            },
            "ERR_TLS_CERT_ALTNAME_INVALID: Hostname/IP does not match certificate's altnames: \
             Host: tls.example.com. is not cert's CN: other.example.com",
            FIRST_UNVERIFIED,
        )?,
        of_root(
            "expired",
            Wanted {
                valid: Valid::Expired,
                ..good
            },
            EXPIRED,
            EXPIRED,
        )?,
        of_root(
            "not yet valid",
            Wanted {
                valid: Valid::NotYet,
                ..good
            },
            NOT_YET,
            NOT_YET,
        )?,
        of_itself(
            "signed by itself and expired",
            Wanted {
                valid: Valid::Expired,
                ..Wanted::plain_self_signed()
            },
            EXPIRED,
            EXPIRED,
        )?,
        row(
            "under an expired authority",
            expired_root.sign(good)?,
            &expired_root,
            EXPIRED,
            FIRST_UNVERIFIED,
        ),
        of_root(
            "for clients",
            Wanted {
                used_by: UsedBy::Clients,
                ..good
            },
            PURPOSE,
            FIRST_UNVERIFIED,
        )?,
        row(
            "under one that is no authority",
            no_authority.sign(good)?,
            &no_authority,
            PURPOSE,
            FIRST_UNVERIFIED,
        ),
        of_root(
            "a key of 1024 bits",
            Wanted {
                key: Key::Rsa1024,
                ..good
            },
            WEAK_KEY,
            // Node named the unknown issuer. OpenSSL 4 holds on to what it found first.
            WEAK_KEY,
        )?,
        row(
            "under an authority with a key of 1024 bits",
            small_root.sign(good)?,
            &small_root,
            "UNSPECIFIED: CA certificate key too weak",
            FIRST_UNVERIFIED,
        ),
        of_root(
            "signed with SHA-1",
            Wanted {
                signed_with: Digest::Sha1,
                ..good
            },
            "UNSPECIFIED: CA signature digest algorithm too weak",
            FIRST_UNVERIFIED,
        )?,
        of_root(
            "signed with MD5",
            Wanted {
                signed_with: Digest::Md5,
                ..good
            },
            "UNSPECIFIED: CA signature digest algorithm too weak",
            FIRST_UNVERIFIED,
        )?,
    ])
}

#[tokio::test]
async fn certificates_are_taken_and_refused_as_node_did() -> TestResult {
    let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
    let mut wrong = Vec::new();
    for row in rows()? {
        let server = serving(Speaks::Anything, &row.server).await?;
        for (trusts, authority, expected) in [
            ("its authority", &row.authority, row.trusted),
            ("another", &other, row.unknown),
        ] {
            let came = reach(&server, &trusting(authority)?, HOST).await?;
            if came != expected {
                wrong.push(format!(
                    "{}, trusting {trusts}: {came}, not {expected}",
                    row.name
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// The tests of the clients are made with these, so they are to be right.
#[tokio::test]
async fn the_cases_for_the_tests_of_clients_are_as_they_say() -> TestResult {
    for case in cases()? {
        let server = serving(Speaks::Tls13, &case.certificate).await?;
        let came = reach(&server, &trusting(&case.ca)?, "localhost").await?;
        match case.refused {
            None => assert_eq!(came, TAKEN, "{}", case.kind),
            Some(reason) => assert!(came.contains(reason), "{}: {came}", case.kind),
        }
    }
    Ok(())
}

/// A log needs the code as well, and whose certificate it is where the words do not say.
#[tokio::test]
async fn a_problem_in_full_says_whose_certificate_it_is() -> TestResult {
    let expired = "certificate has expired";
    let purpose = "unsuitable certificate purpose";
    for case in cases()? {
        let Some(refused) = case.refused else {
            continue;
        };
        let server = serving(Speaks::Tls13, &case.certificate).await?;
        let stream = TcpStream::connect(server.address).await?;
        let refusal = trusting(&case.ca)?.connect("localhost", stream).await;
        let error = refusal.err().ok_or("it was taken")?;
        let full = TlsError::of(&error)
            .map(TlsError::in_full)
            .unwrap_or_default();
        let expected = match case.kind {
            "expired" => format!("{expired} (CERT_HAS_EXPIRED)"),
            "under an expired CA" => format!("{expired}, the CA's (CERT_HAS_EXPIRED)"),
            "for clients" => format!("{purpose} (INVALID_PURPOSE)"),
            "under a CA that is not marked as one" => {
                format!("{purpose}, the CA's (INVALID_PURPOSE)")
            }
            "of another CA" => format!("{refused} (UNABLE_TO_VERIFY_LEAF_SIGNATURE)"),
            _ => "Hostname/IP does not match certificate's altnames: Host: localhost. is not in \
                  the cert's altnames: DNS:other.example.com (ERR_TLS_CERT_ALTNAME_INVALID)"
                .to_string(),
        };
        assert_eq!(full, expected, "{}", case.kind);
        // Everyone else is told what Node said.
        assert!(!error.to_string().contains("the CA's"), "{error}");
    }
    // Node had no name for some.
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let weak = root.sign(Wanted {
        key: Key::Rsa1024,
        ..Wanted::default()
    })?;
    let server = serving(Speaks::Anything, &weak).await?;
    let stream = TcpStream::connect(server.address).await?;
    let refusal = trusting(&root)?.connect(HOST, stream).await;
    let error = refusal.err().ok_or("it was taken")?;
    let full = TlsError::of(&error).map(TlsError::in_full);
    assert_eq!(full.as_deref(), Some("EE certificate key too weak"));
    Ok(())
}

/// Where no certificate is checked, none is refused for its form (point 2 of #17370), and the
/// connection says what a check would have found.
#[tokio::test]
async fn without_a_check_every_certificate_is_taken() -> TestResult {
    let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
    let client = taking_any(&other)?;
    let mut wrong = Vec::new();
    for row in rows()? {
        let server = serving(Speaks::Anything, &row.server).await?;
        let stream = TcpStream::connect(server.address).await?;
        let came = match client.connect(HOST, stream).await {
            Ok(stream) => stream.problem().map(told_reason).unwrap_or_default(),
            Err(error) => format!("refused: {error}"),
        };
        if came != row.unknown {
            wrong.push(format!("{}: {came}, not {}", row.name, row.unknown));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// `root` and a server's certificate 98 authorities below it, sent with all of theirs, which
/// OpenSSL compares for a long time (CVE-2026-120664). The server's own lists the addresses of
/// IPv4 2,000 times, where once is allowed, and each time counts against each authority.
fn long_to_compare(root: &Certificate) -> Result<Certificate, TestError> {
    // 0.0.0.0/1 and 128.0.0.0/1.
    let (lower, upper) = (tagged(0x03, &[7, 0x00])?, tagged(0x03, &[7, 0x80])?);
    let listing = |addresses: &[u8], times: usize| -> Result<Extensions, TestError> {
        let ipv4 = [tagged(0x04, &[0, 1])?, tagged(0x30, addresses)?].concat();
        let all = tagged(0x30, &tagged(0x30, &ipv4)?.repeat(times))?;
        Ok(vec![(ADDRESSES, &*all.leak())].leak())
    };
    // The lowest authority has all addresses, those above it have half, and that shows at the end
    // of its list of 7,000.
    let all = listing(&[lower.repeat(7_000), upper].concat(), 1)?;
    let half = listing(&lower, 1)?;
    let mut issuers = vec![root.clone()];
    for above in (0..98).rev() {
        let authority = Wanted {
            key: Key::Ec,
            extensions: if above == 0 { all } else { half },
            ..Wanted::authority(["Lab Even", "Lab Odd"][above % 2])
        };
        let issuer = issuers.last().ok_or("no root")?.sign(authority)?;
        issuers.push(issuer);
    }
    let own = issuers.last().ok_or("no root")?.sign(Wanted {
        key: Key::Ec,
        extensions: listing(&lower, 2_000)?,
        ..Wanted::default()
    })?;
    Ok((issuers.iter().skip(1).rev()).fold(own, Certificate::sent_with))
}

/// A connection that skips the check reads a certificate that OpenSSL would compare with those
/// above it for a minute, and does not wait for that: its check ends where any other does.
#[tokio::test]
async fn a_check_nobody_wants_does_not_last() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
    let certificate = long_to_compare(&root)?;
    let server = serving(Speaks::Tls13, &certificate).await?;
    for (authority, problem) in [(&root, INVALID_EXTENSION), (&other, ISSUER_UNKNOWN)] {
        let came = reach(&server, &trusting(authority)?, HOST).await?;
        assert_eq!(came, problem);

        let stream = TcpStream::connect(server.address).await?;
        let began = Instant::now();
        let stream = taking_any(authority)?.connect(HOST, stream).await?;
        let took = began.elapsed();
        let shown = stream.session().certificates();
        assert_eq!(shown.first(), Some(&certificate.der()?));
        assert_eq!(shown.len(), 99);
        let found = stream.problem().map(told_reason).unwrap_or_default();
        assert_eq!(found, problem, "after {took:?}");
        // It takes milliseconds.
        assert!(took < Duration::from_secs(10), "{took:?}");
    }
    Ok(())
}

/// The check of a connection that skips it says nothing of a certificate it would have taken.
#[tokio::test]
async fn a_good_certificate_has_no_problem() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let server = serving(Speaks::Tls13, &root.sign(Wanted::default())?).await?;
    let client = taking_any(&root)?;
    let stream = TcpStream::connect(server.address).await?;
    assert_eq!(client.connect(HOST, stream).await?.problem(), None);
    let stream = TcpStream::connect(server.address).await?;
    let elsewhere = client.connect("other.example.com", stream).await?;
    assert_eq!(
        elsewhere.problem().map(told_reason).unwrap_or_default(),
        "ERR_TLS_CERT_ALTNAME_INVALID: Hostname/IP does not match certificate's altnames: Host: \
         other.example.com. is not in the cert's altnames: DNS:tls.example.com, IP \
         Address:127.0.0.1",
    );
    let stream = TcpStream::connect(server.address).await?;
    let nowhere = client.connect("a b", stream).await?;
    let problem = nowhere.problem().map(told_reason).unwrap_or_default();
    assert!(problem.contains("no certificate can name"), "{problem}");
    Ok(())
}

/// Someone who lists the ciphers of a client may allow one that goes without a certificate. That
/// does not make a server without one good.
#[tokio::test]
async fn a_server_without_a_certificate_is_refused() -> TestResult {
    const ANONYMOUS: &str = "ADH-AES256-GCM-SHA384";
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let server = serving(Speaks::Tls12(ANONYMOUS), &root.sign(Wanted::default())?).await?;
    let asking = |check| {
        let options = Options {
            check,
            ciphers: Some(format!("{ANONYMOUS}:@SECLEVEL=0")),
            ..Options::default()
        };
        client(&root, options)
    };
    for check in [Check::Required, Check::ChainOnly] {
        let came = reach(&server, &asking(check)?, HOST).await?;
        assert_eq!(came, NO_CERTIFICATE, "{check:?}");
    }
    let stream = TcpStream::connect(server.address).await?;
    let stream = asking(Check::Skipped)?.connect(HOST, stream).await?;
    assert_eq!(stream.session().cipher(), Some(ANONYMOUS));
    assert_eq!(
        stream.problem().map(told_reason).unwrap_or_default(),
        NO_CERTIFICATE
    );
    assert!(stream.session().certificates().is_empty());
    assert!(stream.session().subject().is_empty());
    Ok(())
}

/// More than Node took: any certificate in the list is trusted for itself, whoever signed it,
/// as long as its dates are right.
#[tokio::test]
async fn a_certificate_in_the_list_is_trusted_for_itself() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let between = root.sign(Wanted::authority("Lab Intermediate"))?;
    let own = between.sign(Wanted::default())?;
    let server = serving(Speaks::Tls13, &own).await?;
    assert_eq!(reach(&server, &trusting(&between)?, HOST).await?, TAKEN);
    assert_eq!(reach(&server, &trusting(&own)?, HOST).await?, TAKEN);

    // The way out of an authority that has expired, or that is none, until it is made anew.
    for wanted in [
        Wanted {
            valid: Valid::Expired,
            ..Wanted::authority("Lab Root")
        },
        Wanted {
            authority: Some(false),
            ..Wanted::authority("Lab Root")
        },
    ] {
        let own = Certificate::self_signed(wanted)?.sign(Wanted::default())?;
        let server = serving(Speaks::Tls13, &own).await?;
        assert_eq!(reach(&server, &trusting(&own)?, HOST).await?, TAKEN);
    }

    let expired = between.sign(Wanted {
        valid: Valid::Expired,
        ..Wanted::default()
    })?;
    let server = serving(Speaks::Tls13, &expired).await?;
    assert_eq!(reach(&server, &trusting(&expired)?, HOST).await?, EXPIRED);
    Ok(())
}

/// OpenSSL compares the names an authority may sign for after it has said yes to the chain. That
/// late a no still counts. Of a certificate without a DNS name it compares the Common Name.
/// Whatever way its certificate names the host. Node did not hold an authority to it where the
/// certificate has a `*`.
#[tokio::test]
async fn an_authority_signs_only_for_the_names_it_may() -> TestResult {
    const ANY: &str = "*.example.com";
    // One DNS name, which is permitted or excluded.
    const THIS_ZONE: Extensions = &[(MAY_SIGN_FOR, b"\x30\x11\xa0\x0f\x30\x0d\x82\x0bexample.com")];
    const ANOTHER: Extensions = &[(MAY_SIGN_FOR, b"\x30\x11\xa0\x0f\x30\x0d\x82\x0bexample.org")];
    const NOT_THIS: Extensions = &[(
        MAY_SIGN_FOR,
        b"\x30\x15\xa1\x13\x30\x11\x82\x0ftls.example.com",
    )];
    const WITH_A_STAR: Extensions = &[(
        MAY_SIGN_FOR,
        b"\x30\x13\xa0\x11\x30\x0f\x82\x0d*.example.com",
    )];
    // The first in pieces, which OpenSSL puts together.
    const IN_PIECES: Extensions = &[(
        MAY_SIGN_FOR,
        b"\x30\x13\xa0\x11\x30\x0f\xa2\x0d\x16\x0bexample.com",
    )];
    let named = |names| Wanted {
        names,
        ..Wanted::default()
    };
    let in_the_common_name = |common_name| Wanted {
        common_name,
        names: &[],
        extensions: PRINCIPAL,
        ..Wanted::default()
    };
    let certificates = [
        named(&[HOST]),
        in_the_common_name(HOST),
        named(&[ANY]),
        in_the_common_name(ANY),
    ];
    for (extensions, expected) in [
        (THIS_ZONE, [TAKEN; 4]),
        (ANOTHER, [NOT_PERMITTED; 4]),
        (NOT_THIS, [EXCLUDED; 4]),
        (WITH_A_STAR, [NOT_PERMITTED, NOT_PERMITTED, TAKEN, TAKEN]),
        (IN_PIECES, [NOT_PERMITTED; 4]),
    ] {
        let root = Certificate::self_signed(Wanted {
            extensions,
            ..Wanted::authority("Lab Root")
        })?;
        for (wanted, expected) in certificates.into_iter().zip(expected) {
            let certificate = root.sign(wanted)?;
            let server = serving(Speaks::Tls13, &certificate).await?;
            let came = reach(&server, &trusting(&root)?, HOST).await?;
            assert_eq!(came, expected, "{extensions:?} {wanted:?}");
            // It is trusted for itself, whoever signed it.
            let came = reach(&server, &trusting(&certificate)?, HOST).await?;
            assert_eq!(came, TAKEN, "{extensions:?} {wanted:?}");
        }
    }

    // One the root signed is held to its own, and a host may have a name of one label.
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let below = root.sign(Wanted {
        extensions: THIS_ZONE,
        ..Wanted::authority("Lab CA")
    })?;
    for (host, expected) in [(HOST, TAKEN), ("db", NOT_PERMITTED)] {
        let certificate = below.sign(in_the_common_name(host))?.sent_with(&below);
        let server = serving(Speaks::Tls13, &certificate).await?;
        let came = reach(&server, &trusting(&root)?, host).await?;
        assert_eq!(came, expected, "{host}");
    }
    Ok(())
}

/// OpenSSL quotes a name it cannot make out in its errors, and the openssl crate takes no quote
/// that is no text.
#[tokio::test]
async fn a_name_that_is_no_text_is_refused_like_any_other() -> TestResult {
    let root = Certificate::self_signed(Wanted {
        // It may sign for URIs of one host.
        extensions: &[(MAY_SIGN_FOR, b"\x30\x11\xa0\x0f\x30\x0d\x86\x0bexample.com")],
        ..Wanted::authority("Lab Root")
    })?;
    let certificate = root.sign(Wanted {
        names: &[],
        // The DNS name of the host, and a URI of two bytes.
        extensions: &[(ALTNAMES, b"\x30\x15\x82\x0ftls.example.com\x86\x02\xff\xfe")],
        ..Wanted::default()
    })?;
    for speaks in [Speaks::Tls13, Speaks::Tls12("AES256-GCM-SHA384")] {
        let server = serving(speaks, &certificate).await?;
        let came = reach(&server, &trusting(&root)?, HOST).await?;
        assert_eq!(came, "UNSPECIFIED: unsupported or invalid name syntax");
        let came = reach(&server, &taking_any(&root)?, HOST).await?;
        assert!(!came.contains(' '), "a cipher, not {came}");
    }
    Ok(())
}

/// `sslmode=verify-ca`: the chain is checked, the name is not.
#[tokio::test]
async fn the_name_alone_can_be_left_unchecked() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
    let server = serving(Speaks::Tls13, &root.sign(Wanted::default())?).await?;
    let options = || Options {
        check: Check::ChainOnly,
        ..Options::default()
    };
    for host in ["db.internal", "10.0.0.1", ""] {
        let came = reach(&server, &client(&root, options())?, host).await?;
        assert_eq!(came, TAKEN, "{host}");
    }
    let came = reach(&server, &client(&other, options())?, HOST).await?;
    assert_eq!(came, FIRST_UNVERIFIED);
    Ok(())
}
