//! Which certificates are taken: those people make themselves (#17370, #18645), and all that
//! OpenSSL took. OpenSSL itself is asked beside rustls.

use crate::{by_openssl, reach, serving, trusting, TestResult, TAKEN};
use ou_rustls::{Check, Options, Roots, TlsError};
use ou_tls::testing::{
    cases, Certificate, Digest, Key, Speaks, TestError, UsedBy, Valid, Wanted, HOST,
};
use tokio::net::TcpStream;

/// The extension `nameConstraints`, for one DNS name that is permitted.
const MAY_SIGN_FOR_THIS_ZONE: &[(&str, &[u8])] =
    &[("2.5.29.30", b"\x30\x11\xa0\x0f\x30\x0d\x82\x0bexample.com")];
/// The same for another name.
const MAY_SIGN_FOR_ANOTHER: &[(&str, &[u8])] =
    &[("2.5.29.30", b"\x30\x11\xa0\x0f\x30\x0d\x82\x0bexample.org")];
/// An extension nobody knows.
const OF_NOBODY: &[(&str, &[u8])] = &[("1.2.3.4.5.6", b"\x05\x00")];

/// A server's certificate, and what a client is given to trust for it.
struct Row {
    name: &'static str,
    server: Certificate,
    trusted: Certificate,
}

/// The certificates of servers named [`HOST`] that are taken.
fn good() -> Result<Vec<Row>, TestError> {
    let good = Wanted::default();
    let an_authority = Wanted {
        authority: Some(true),
        ..good
    };
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let old_root = Certificate::self_signed(Wanted {
        version_1: true,
        ..Wanted::authority("Old Root")
    })?;
    let limited = Certificate::self_signed(Wanted {
        extensions: MAY_SIGN_FOR_THIS_ZONE,
        ..Wanted::authority("Limited Root")
    })?;
    let between = root.sign(Wanted::authority("Lab Intermediate"))?;
    let of = |name, server: Certificate, trusted: &Certificate| Row {
        name,
        server,
        trusted: trusted.clone(),
    };
    let itself = |name, wanted| {
        let server = Certificate::self_signed(wanted)?;
        Ok::<_, TestError>(of(name, server.clone(), &server))
    };
    let on_a_curve = Wanted {
        key: Key::Ec,
        ..good
    };
    Ok(vec![
        of("a good one", root.sign(good)?, &root),
        of("a key on P-256", root.sign(on_a_curve)?, &root),
        // As PostgreSQL's manual makes them.
        itself("openssl req -x509", Wanted::plain_self_signed())?,
        of(
            "openssl x509 -req, under the one between",
            between.sign(Wanted::version_1())?.sent_with(&between),
            &root,
        ),
        of("version 1", root.sign(Wanted::version_1())?, &root),
        of(
            "version 1, a key on P-256",
            root.sign(Wanted {
                key: Key::Ec,
                ..Wanted::version_1()
            })?,
            &root,
        ),
        of(
            "its name in the Common Name alone",
            root.sign(Wanted::common_name_only())?,
            &root,
        ),
        itself("signed by itself, with subjectAltName", an_authority)?,
        itself("signed by itself and no authority", good)?,
        itself("signed by itself, version 1", Wanted::version_1())?,
        itself(
            "signed by itself, a key on P-256",
            Wanted {
                key: Key::Ec,
                ..Wanted::plain_self_signed()
            },
        )?,
        of(
            "under an authority of version 1",
            old_root.sign(good)?,
            &old_root,
        ),
        of(
            "version 1 under an authority of version 1",
            old_root.sign(Wanted::version_1())?,
            &old_root,
        ),
        of("an authority itself", root.sign(an_authority)?, &root),
        of(
            "an authority itself, sent with the one between",
            between.sign(an_authority)?.sent_with(&between),
            &root,
        ),
        of(
            "sent with the one between",
            between.sign(good)?.sent_with(&between),
            &root,
        ),
        of(
            "sent with its authority",
            root.sign(good)?.sent_with(&root),
            &root,
        ),
        of(
            "an authority may sign for this name",
            limited.sign(good)?,
            &limited,
        ),
    ])
}

/// Those that are refused, whatever a client that trusts `trusted` does.
fn bad() -> Result<Vec<Row>, TestError> {
    let good = Wanted::default();
    let expired = Wanted {
        valid: Valid::Expired,
        ..good
    };
    let not_yet = Wanted {
        valid: Valid::NotYet,
        ..good
    };
    let elsewhere = Wanted {
        names: &["other.example.com"],
        ..good
    };
    let elsewhere_by_its_common_name = Wanted {
        common_name: "other.example.com",
        ..Wanted::common_name_only()
    };
    let for_clients = Wanted {
        used_by: UsedBy::Clients,
        ..good
    };
    // The kinds webpki does not read, each made bad in one way.
    let old = |wanted| Wanted {
        version_1: true,
        ..wanted
    };
    let an_authority = |wanted| Wanted {
        authority: Some(true),
        ..wanted
    };
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let of_the_same_name = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let between = root.sign(Wanted::authority("Lab Intermediate"))?;
    let no_authority = Certificate::self_signed(Wanted {
        authority: Some(false),
        ..Wanted::authority("Not an authority")
    })?;
    let no_authority_between = root.sign(Wanted {
        authority: Some(false),
        ..Wanted::authority("Not one either")
    })?;
    let expired_root = Certificate::self_signed(Wanted {
        valid: Valid::Expired,
        ..Wanted::authority("Expired Root")
    })?;
    let limited = Certificate::self_signed(Wanted {
        extensions: MAY_SIGN_FOR_ANOTHER,
        ..Wanted::authority("Limited Root")
    })?;
    let of = |name, server: Certificate, trusted: &Certificate| Row {
        name,
        server,
        trusted: trusted.clone(),
    };
    let itself = |name, wanted| {
        let server = Certificate::self_signed(wanted)?;
        Ok::<_, TestError>(of(name, server.clone(), &server))
    };
    let mut rows = vec![
        of("sent without the one between", between.sign(good)?, &root),
        of(
            "another Common Name",
            root.sign(elsewhere_by_its_common_name)?,
            &root,
        ),
        itself(
            "trusted itself, for another Common Name",
            elsewhere_by_its_common_name,
        )?,
        itself("trusted itself and expired", an_authority(expired))?,
        itself("trusted itself, version 1 and expired", old(expired))?,
        itself("trusted itself and not yet valid", not_yet)?,
        itself("trusted itself and for clients", for_clients)?,
        of(
            "signed by itself, and not the one that is trusted",
            Certificate::self_signed(Wanted::plain_self_signed())?,
            &Certificate::self_signed(Wanted::plain_self_signed())?,
        ),
        of(
            "version 1, and not the one that is trusted",
            Certificate::self_signed(Wanted::version_1())?,
            &Certificate::self_signed(Wanted::version_1())?,
        ),
    ];
    for (name, wanted) in [
        ("good but for that", good),
        ("version 1", Wanted::version_1()),
        ("an authority itself", an_authority(good)),
    ] {
        rows.extend([
            of(name, of_the_same_name.sign(wanted)?, &root),
            of(name, no_authority.sign(wanted)?, &no_authority),
            of(
                name,
                no_authority_between
                    .sign(wanted)?
                    .sent_with(&no_authority_between),
                &root,
            ),
            of(name, expired_root.sign(wanted)?, &expired_root),
            of(name, limited.sign(wanted)?, &limited),
        ]);
    }
    for (name, wanted) in [
        ("another name", elsewhere),
        ("another name, an authority itself", an_authority(elsewhere)),
        ("expired", expired),
        ("expired, version 1", old(expired)),
        ("expired, an authority itself", an_authority(expired)),
        ("not yet valid", not_yet),
        ("not yet valid, version 1", old(not_yet)),
        ("for clients", for_clients),
        (
            "for clients, an authority itself",
            an_authority(for_clients),
        ),
        (
            "with something nobody knows",
            Wanted {
                extensions: OF_NOBODY,
                ..good
            },
        ),
        (
            "with something nobody knows, an authority itself",
            Wanted {
                extensions: OF_NOBODY,
                ..an_authority(good)
            },
        ),
    ] {
        rows.push(of(name, root.sign(wanted)?, &root));
    }
    Ok(rows)
}

#[tokio::test]
async fn what_openssl_took_is_taken() -> TestResult {
    let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
    let mut wrong = Vec::new();
    for row in good()? {
        let trusted = [&row.trusted];
        for speaks in [Speaks::Tls13, Speaks::Tls12("ECDHE+AESGCM")] {
            let server = serving(speaks, &row.server).await?;
            assert_eq!(
                by_openssl(&server, &trusted, HOST).await?,
                TAKEN,
                "{}",
                row.name
            );
            let came = reach(&server, &trusting(&trusted, Check::Required)?, HOST).await?;
            if came != TAKEN {
                wrong.push(format!("{}, {speaks:?}: {came}", row.name));
            }
        }
        // And refused in the same words where it is not trusted.
        let server = serving(Speaks::Tls13, &row.server).await?;
        let expected = by_openssl(&server, &[&other], HOST).await?;
        let came = reach(&server, &trusting(&[&other], Check::Required)?, HOST).await?;
        if came != expected || came == TAKEN {
            wrong.push(format!("{}, not trusted: {came}, not {expected}", row.name));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[tokio::test]
async fn what_openssl_refused_is_refused_in_its_words() -> TestResult {
    let mut wrong = Vec::new();
    for row in bad()? {
        let trusted = [&row.trusted];
        let server = serving(Speaks::Tls13, &row.server).await?;
        let expected = by_openssl(&server, &trusted, HOST).await?;
        assert_ne!(expected, TAKEN, "{}", row.name);
        let came = reach(&server, &trusting(&trusted, Check::Required)?, HOST).await?;
        if came != expected {
            let by = &row.trusted;
            wrong.push(format!(
                "{}, trusting {by:?}: {came}, not {expected}",
                row.name
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// An authority keeps its name when it gets a new key, and both are trusted for a while. OpenSSL
/// tries one of them alone where the certificate does not say which key signed it.
#[tokio::test]
async fn an_authority_with_a_new_key_is_told_by_its_signature() -> TestResult {
    let old = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let new = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let client = trusting(&[&new, &old], Check::Required)?;
    for wanted in [Wanted::default(), Wanted::version_1()] {
        for authority in [&old, &new] {
            let server = serving(Speaks::Tls13, &authority.sign(wanted)?).await?;
            assert_eq!(reach(&server, &client, HOST).await?, TAKEN, "{wanted:?}");
        }
    }
    Ok(())
}

/// Keys and signatures OpenSSL calls too weak, which rustls does not know. It says so in other
/// words.
#[tokio::test]
async fn what_is_too_weak_is_refused() -> TestResult {
    let good = Wanted::default();
    let weak_key = Wanted {
        key: Key::Rsa1024,
        ..good
    };
    let small_root = Certificate::self_signed(Wanted {
        key: Key::Rsa1024,
        ..Wanted::authority("Small Root")
    })?;
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    for (wanted, authority) in [
        (weak_key, &root),
        (
            Wanted {
                version_1: true,
                ..weak_key
            },
            &root,
        ),
        (good, &small_root),
        (Wanted::version_1(), &small_root),
        (
            Wanted {
                signed_with: Digest::Sha1,
                ..good
            },
            &root,
        ),
        (
            Wanted {
                signed_with: Digest::Md5,
                ..Wanted::version_1()
            },
            &root,
        ),
    ] {
        let server = serving(Speaks::Anything, &authority.sign(wanted)?).await?;
        assert_ne!(by_openssl(&server, &[authority], HOST).await?, TAKEN);
        let came = reach(&server, &trusting(&[authority], Check::Required)?, HOST).await?;
        assert_ne!(came, TAKEN, "{wanted:?}");
    }
    Ok(())
}

/// The tests of the clients are made with these.
#[tokio::test]
async fn the_cases_for_the_tests_of_clients_come_out_as_they_say() -> TestResult {
    for case in cases()? {
        let server = serving(Speaks::Tls13, &case.certificate).await?;
        let client = trusting(&[&case.ca], Check::Required)?;
        let came = reach(&server, &client, "localhost").await?;
        match case.refused {
            None => assert_eq!(came, TAKEN, "{}", case.kind),
            Some(reason) => assert!(came.contains(reason), "{}: {came}", case.kind),
        }
    }
    Ok(())
}

/// Nobody holds a Common Name against the names an authority may sign for, so it does not count
/// where there are such.
#[tokio::test]
async fn a_common_name_does_not_count_under_an_authority_for_some_names() -> TestResult {
    let limited = Certificate::self_signed(Wanted {
        extensions: MAY_SIGN_FOR_THIS_ZONE,
        ..Wanted::authority("Limited Root")
    })?;
    for (wanted, expected) in [
        (Wanted::default(), TAKEN),
        (
            Wanted::common_name_only(),
            "UNSPECIFIED: permitted subtree violation",
        ),
        (
            Wanted::version_1(),
            "UNSPECIFIED: permitted subtree violation",
        ),
    ] {
        let server = serving(Speaks::Tls13, &limited.sign(wanted)?).await?;
        let client = trusting(&[&limited], Check::Required)?;
        assert_eq!(reach(&server, &client, HOST).await?, expected, "{wanted:?}");
    }
    Ok(())
}

/// As MySQL makes its own when it starts for the first time: it names no host, and
/// `verify-ca` asks for none.
#[tokio::test]
async fn the_name_alone_can_be_left_unchecked() -> TestResult {
    let ca = Certificate::self_signed(Wanted::authority(
        "MySQL_Server_8.4.7_Auto_Generated_CA_Certificate",
    ))?;
    let another = Certificate::self_signed(Wanted::authority(
        "MySQL_Server_8.4.7_Auto_Generated_CA_Certificate",
    ))?;
    let of_mysql = ca.sign(Wanted {
        common_name: "MySQL_Server_8.4.7_Auto_Generated_Server_Certificate",
        names: &[],
        ..Wanted::default()
    })?;
    let server = serving(Speaks::Tls13, &of_mysql).await?;
    let came = reach(&server, &trusting(&[&ca], Check::Required)?, HOST).await?;
    assert_eq!(
        came,
        "ERR_TLS_CERT_ALTNAME_INVALID: Hostname/IP does not match certificate's altnames: Host: \
         tls.example.com. is not cert's CN: MySQL_Server_8.4.7_Auto_Generated_Server_Certificate"
    );
    for host in [HOST, "127.0.0.1", "a name with spaces"] {
        let came = reach(&server, &trusting(&[&ca], Check::ChainOnly)?, host).await?;
        assert_eq!(came, TAKEN, "{host}");
    }
    let came = reach(&server, &trusting(&[&another], Check::ChainOnly)?, HOST).await?;
    assert_ne!(came, TAKEN);
    Ok(())
}

/// What the check would have found is said all the same.
#[tokio::test]
async fn without_a_check_every_certificate_is_taken() -> TestResult {
    let other = Certificate::self_signed(Wanted::authority("Other Root"))?;
    let options = Options {
        check: Check::Skipped,
        ..Options::default()
    };
    let client = ou_rustls::Connector::new(&Roots::of_pem(other.pem()?.as_bytes()), options)?;
    for row in good()?.into_iter().chain(bad()?) {
        for speaks in [Speaks::Tls13, Speaks::Tls12("ECDHE+AESGCM")] {
            let server = serving(speaks, &row.server).await?;
            let stream = TcpStream::connect(server.address).await?;
            let stream = client.connect(HOST, stream).await;
            let stream = stream.map_err(|error| format!("{}: {error}", row.name))?;
            let problem = stream.problem().ok_or("no problem was found")?;
            assert!(problem.is_of_certificate(), "{}: {problem}", row.name);
            assert_eq!(
                stream.session().certificates().first(),
                Some(&row.server.der()?),
                "{}",
                row.name
            );
        }
    }
    Ok(())
}

/// A log needs the code as well, and whose certificate it is where the words do not say.
#[tokio::test]
async fn a_problem_in_full_says_whose_certificate_it_is() -> TestResult {
    for case in cases()? {
        if case.refused.is_none() {
            continue;
        }
        let server = serving(Speaks::Tls13, &case.certificate).await?;
        let in_full = |error: &std::io::Error| TlsError::of(error).map(TlsError::in_full);
        let stream = TcpStream::connect(server.address).await?;
        let client = trusting(&[&case.ca], Check::Required)?;
        let came = client.connect("localhost", stream).await.err();
        let stream = TcpStream::connect(server.address).await?;
        let roots = ou_tls::Roots::of_pem(case.ca.pem()?.as_bytes());
        let twin = ou_tls::Connector::new(&roots, ou_tls::Options::default())?;
        let expected = twin.connect("localhost", stream).await.err();
        let expected = expected
            .as_ref()
            .and_then(ou_tls::TlsError::of)
            .map(ou_tls::TlsError::in_full);
        assert_eq!(came.as_ref().and_then(in_full), expected, "{}", case.kind);
    }
    Ok(())
}
