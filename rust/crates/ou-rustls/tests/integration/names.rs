//! Whether a certificate names the host, and the words where it does not: as the twin on OpenSSL
//! has it, which was measured with Node.

use crate::{by_openssl, reach, serving, trusting, TestResult, TAKEN};
use ou_rustls::Check;
use ou_tls::testing::{Certificate, Speaks, Wanted, HOST};

const ALTNAMES: &str = "2.5.29.17";

#[tokio::test]
async fn a_certificate_names_its_host_as_openssl_has_it() -> TestResult {
    // The Common Name, the names beside it, and `subjectAltName` as it is where those are not all.
    let certificates: [(&'static str, &'static [&'static str], &'static [u8]); 20] = [
        (HOST, &[HOST], b""),
        (HOST, &[], b""),
        ("x", &[], b""),
        ("*.example.com", &[], b""),
        ("127.0.0.1", &[], b""),
        ("x", &["*.example.com"], b""),
        ("x", &["t*.example.com"], b""),
        ("x", &["*.com", "db"], b""),
        ("x", &["127.0.0.1", "::1"], b""),
        // The Common Name counts only where no DNS name is given.
        (HOST, &["10.0.0.2"], b""),
        (HOST, &["other.example.com", "10.0.0.2"], b""),
        // What only looks like the name, or like more names, does not count.
        ("x", &["tls.example.com\0.other.example.com"], b""),
        ("tls.example.com\0.other.example.com", &[], b""),
        ("x", &["other.example.com, DNS:tls.example.com"], b""),
        // Names of other kinds: a Kerberos principal, a registered number, a URI, an address of
        // mail, and a name in a directory.
        (
            HOST,
            &[],
            b"\x30\x22\xa0\x20\x06\x0a\x2b\x06\x01\x04\x01\x82\x37\x14\x02\x03\xa0\x12\x0c\x10\
              http@EXAMPLE.COM",
        ),
        (HOST, &[], b"\x30\x05\x88\x03\x2a\x03\x04"),
        (HOST, &[], b"\x30\x0e\x86\x0cspiffe://a,b"),
        (HOST, &[], b"\x30\x12\x81\x10root@example.com"),
        // A DNS name that is no text, alone and beside another kind.
        (HOST, &[], b"\x30\x0f\x82\x0d\xff.example.com"),
        (
            HOST,
            &[],
            b"\x30\x14\x88\x03\x2a\x03\x04\x82\x0d\xff.example.com",
        ),
    ];
    let hosts = [
        HOST,
        "TLS.Example.Com",
        "tls.example.com.",
        "a.tls.example.com",
        "example.com",
        "my_app.example.com",
        "db",
        "127.0.0.1",
        "[::1]",
        "10.0.0.1",
    ];
    let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
    let client = trusting(&[&root], Check::Required)?;
    let mut wrong = Vec::new();
    let mut taken = 0;
    for (common_name, names, others) in certificates {
        let extensions: &'static [(&'static str, &'static [u8])] = match others {
            b"" => &[],
            _ => Vec::leak(vec![(ALTNAMES, others)]),
        };
        let certificate = root.sign(Wanted {
            common_name,
            names,
            extensions,
            ..Wanted::default()
        })?;
        let server = serving(Speaks::Tls13, &certificate).await?;
        for host in hosts {
            let expected = by_openssl(&server, &[&root], host).await?;
            let came = reach(&server, &client, host).await?;
            taken += usize::from(came == TAKEN);
            if came != expected {
                wrong.push(format!(
                    "{common_name} {names:?} {others:x?}: {came}, not {expected}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(taken > certificates.len(), "only {taken} were taken");
    Ok(())
}
