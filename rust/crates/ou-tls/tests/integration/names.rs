//! Whether a certificate names the host, as Node's `tls.checkServerIdentity` has it.

use crate::{client, reach, serving, trusting, TestResult};
use ou_tls::testing::{Certificate, Speaks, Wanted, HOST};
use ou_tls::Options;

const TAKEN: &str = "TLS_AES_256_GCM_SHA384";

#[tokio::test]
async fn a_certificate_names_its_host_as_it_did_for_node() -> TestResult {
    let rows: [(&'static str, &'static [&'static str], &str, &str); 20] = [
        // Common Name, subjectAltName, host, and why not.
        (HOST, &[HOST], "TLS.Example.Com", ""),
        (HOST, &[HOST], "tls.example.com.", ""),
        ("x", &["*.example.com"], HOST, ""),
        (
            "x",
            &["*.example.com"],
            "a.tls.example.com",
            "Host: a.tls.example.com. is not in the cert's altnames: DNS:*.example.com",
        ),
        (
            "x",
            &["*.example.com"],
            "example.com",
            "Host: example.com. is not in the cert's altnames: DNS:*.example.com",
        ),
        ("x", &["t*.example.com"], HOST, ""),
        ("x", &["*.example.com"], "my_app.example.com", ""),
        (
            "x",
            &["*.com"],
            "example.com",
            "Host: example.com. is not in the cert's altnames: DNS:*.com",
        ),
        // The Common Name counts only where no DNS name is given.
        (
            HOST,
            &["other.example.com", "10.0.0.1"],
            HOST,
            "Host: tls.example.com. is not in the cert's altnames: DNS:other.example.com, IP \
             Address:10.0.0.1",
        ),
        (HOST, &["10.0.0.1"], HOST, ""),
        ("*.example.com", &[], HOST, ""),
        // An address is looked for among the addresses alone.
        ("x", &["127.0.0.1"], "127.0.0.1", ""),
        ("x", &["::1"], "[::1]", ""),
        ("x", &["::1"], "::1", ""),
        (
            "127.0.0.1",
            &[],
            "127.0.0.1",
            "IP: 127.0.0.1 is not in the cert's list: ",
        ),
        (
            "x",
            &["127.0.0.1", "10.0.0.2"],
            "10.0.0.1",
            "IP: 10.0.0.1 is not in the cert's list: 127.0.0.1, 10.0.0.2",
        ),
        ("x", &[], HOST, "Host: tls.example.com. is not cert's CN: x"),
        // What only looks like the name, or like more names, does not count.
        (
            "x",
            &["tls.example.com\0.other.example.com"],
            HOST,
            "Host: tls.example.com. is not in the cert's altnames: \
             DNS:\"tls.example.com\\0.other.example.com\"",
        ),
        (
            "tls.example.com\0.other.example.com",
            &[],
            HOST,
            "Host: tls.example.com. is not cert's CN: \"tls.example.com\\0.other.example.com\"",
        ),
        (
            "x",
            &["other.example.com, DNS:tls.example.com"],
            HOST,
            "Host: tls.example.com. is not in the cert's altnames: \
             DNS:\"other.example.com, DNS:tls.example.com\"",
        ),
    ];
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let client = trusting(&root)?;
    let mut wrong = Vec::new();
    for (common_name, names, host, reason) in rows {
        let certificate = root.sign(Wanted {
            common_name,
            names,
            ..Wanted::default()
        })?;
        let server = serving(Speaks::Tls13, &certificate).await?;
        let came = reach(&server, &client, host).await?;
        let expected = match reason {
            "" => TAKEN.to_string(),
            _ => format!(
                "ERR_TLS_CERT_ALTNAME_INVALID: Hostname/IP does not match certificate's \
                 altnames: {reason}"
            ),
        };
        if came != expected {
            wrong.push(format!(
                "{common_name} {names:?} for {host}: {came}, not {expected}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// A DNS name that is no text is one all the same. The Common Name beside it does not count, and
/// was not held against the names its authority may sign for.
#[tokio::test]
async fn a_dns_name_that_is_no_text_counts() -> TestResult {
    const ALTNAMES: &str = "2.5.29.17";
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let certificate = root.sign(Wanted {
        names: &[],
        extensions: &[(ALTNAMES, b"\x30\x0f\x82\x0d\xff.example.com")],
        ..Wanted::default()
    })?;
    let server = serving(Speaks::Tls13, &certificate).await?;
    let came = reach(&server, &trusting(&root)?, HOST).await?;
    let expected = "Host: tls.example.com. is not in the cert's altnames: othername:<unsupported>";
    assert!(came.contains(expected), "{came}");
    Ok(())
}

/// Node's `servername`: the name asked for and checked in place of the host. An address is
/// checked but never asked for, and an empty one leaves the host to be checked.
#[tokio::test]
async fn another_name_can_be_asked_for_and_checked() -> TestResult {
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let server = serving(Speaks::Tls13, &root.sign(Wanted::default())?).await?;
    let named = |name: &str| {
        let options = Options {
            server_name: Some(name.to_string()),
            ..Options::default()
        };
        client(&root, options)
    };
    for (name, host) in [(HOST, "10.0.0.1"), ("127.0.0.1", "10.0.0.1"), ("", HOST)] {
        assert_eq!(reach(&server, &named(name)?, host).await?, TAKEN, "{name}");
    }
    let came = reach(&server, &named("other.example.com")?, HOST).await?;
    assert!(
        came.contains("Host: other.example.com. is not in"),
        "{came}"
    );
    let came = reach(&server, &named("")?, "10.0.0.1").await?;
    assert!(came.contains("IP: 10.0.0.1 is not in"), "{came}");
    for name in ["a\0b", ".example.com", "."] {
        let came = reach(&server, &named(name)?, HOST).await?;
        assert!(came.contains("no certificate can name"), "{name:?}: {came}");
    }
    Ok(())
}
