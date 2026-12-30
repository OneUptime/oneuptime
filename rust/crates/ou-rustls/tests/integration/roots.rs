//! What a client trusts, read as the twin on OpenSSL reads it.

use crate::{reach, serving, TestResult, TAKEN};
use ou_rustls::{Connector, Options, Roots};
use ou_tls::testing::{Certificate, Speaks, TestError, Wanted, HOST};
use std::path::PathBuf;

async fn is_taken(authority: &Certificate, roots: &Roots) -> Result<bool, TestError> {
    let server = serving(Speaks::Tls13, &authority.sign(Wanted::default())?).await?;
    let client = Connector::new(roots, Options::default())?;
    Ok(reach(&server, &client, HOST).await? == TAKEN)
}

/// The PEM a person gives is read as OpenSSL reads it: a key and words in between are passed
/// over, and it ends at the first certificate that cannot be read.
#[tokio::test]
async fn a_bundle_is_read_up_to_what_cannot_be() -> TestResult {
    let authority = |name| Certificate::self_signed(Wanted::authority(name));
    let (first, second, last) = (authority("One")?, authority("Two")?, authority("Three")?);
    let broken = "-----BEGIN CERTIFICATE-----\nMIIB!!!!\n-----END CERTIFICATE-----\n";
    let bundle = [
        "# Our authorities\r\n",
        &first.pem()?,
        &first.key_pem()?,
        "\nThe second:\n",
        &second.pem()?.replace('\n', "\r\n"),
        broken,
        &last.pem()?,
    ]
    .concat();
    let roots = Roots::of_pem(bundle.as_bytes());
    assert!(is_taken(&first, &roots).await?);
    assert!(is_taken(&second, &roots).await?);
    assert!(!is_taken(&last, &roots).await?);
    // Nothing is trusted where nothing could be read.
    assert!(!is_taken(&first, &Roots::of_pem(broken.as_bytes())).await?);
    // A list of certificates in DER leaves out what cannot be read.
    let der = [first.der()?, b"no certificate".to_vec(), last.der()?];
    let roots = roots.with_der(der.iter().map(Vec::as_slice));
    assert_eq!(roots.len(), 3, "the first is there already");
    assert!(is_taken(&second, &roots).await?);
    assert!(is_taken(&last, &roots).await?);
    Ok(())
}

/// How many certificates each file gives, and what is said of it, as Node printed it. OpenSSL is
/// asked beside.
#[test]
fn a_file_of_extra_certificates_is_read_as_node_read_it() -> TestResult {
    let good = Certificate::self_signed(Wanted::authority("House Root"))?.pem()?;
    let block = |inside: &str| {
        format!("{good}-----BEGIN CERTIFICATE-----\n{inside}\n-----END CERTIFICATE-----\n")
    };
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("extra.pem");
    let bad_base64 = "error:04800064:PEM routines::bad base64 decode";
    for (pem, taken, said) in [
        (good.clone(), 1, ""),
        (String::new(), 0, ""),
        ("no certificate".to_string(), 0, ""),
        (block("MIIB!!!!"), 1, bad_base64),
        (
            block("bm8gY2VydGlmaWNhdGU="),
            1,
            "error:0488000D:PEM routines::ASN1 lib",
        ),
        // As Notepad saves it, and two such files joined.
        (format!("\u{feff}{good}"), 1, ""),
        (format!("\u{feff}{good}\u{feff}{good}"), 1, ""),
    ] {
        std::fs::write(&path, &pem)?;
        let (read, warning) = Roots::default().with_file(&path);
        let expected = (!said.is_empty()).then(|| {
            let path = path.display();
            format!("Warning: Ignoring extra certs from `{path}`, load failed: {said}")
        });
        assert_eq!((read.len(), &warning), (taken, &expected), "{pem}");
        let (_, by_openssl) = ou_tls::Roots::of_pem(b"").with_file(&path);
        assert_eq!(warning, by_openssl, "{pem}");
    }
    let (_, warning) = Roots::default().with_file(&folder.path().join("missing.pem"));
    let words = "error:80000002:system library::No such file or directory";
    assert!(warning.unwrap_or_default().ends_with(words));
    let (read, warning) = Roots::default().with_file(folder.path());
    assert_eq!((read.len(), warning), (0, None), "a directory");
    Ok(())
}

/// The variable that tells the child of the test below where its certificates are.
const CHILD: &str = "OU_RUSTLS_TEST_AUTHORITIES";

/// A program that says so trusts what its machine trusts, beside the public authorities and
/// those of `NODE_EXTRA_CA_CERTS`. A process reads both once, so the test runs itself again with
/// both set.
#[tokio::test]
async fn a_program_can_trust_what_its_machine_trusts() -> TestResult {
    const VARIABLES: [&str; 2] = ["SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS"];
    if let Some(folder) = std::env::var_os(CHILD).map(PathBuf::from) {
        assert_eq!(Roots::trust_the_systems(), None);
        for variable in VARIABLES {
            let read = Certificate::from_pem(&std::fs::read(folder.join(variable))?)?;
            assert!(is_taken(&read, &Roots::of_process()).await?, "{variable}");
            assert!(!is_taken(&read, &Roots::public()).await?, "{variable}");
        }
        assert!(Roots::of_process().len() >= Roots::public().len() + 2);
        return Ok(());
    }
    let folder = tempfile::tempdir()?;
    let mut child = std::process::Command::new(std::env::current_exe()?);
    child.args([
        "roots::a_program_can_trust_what_its_machine_trusts",
        "--exact",
    ]);
    child.env(CHILD, folder.path()).env_remove("SSL_CERT_DIR");
    for variable in VARIABLES {
        let own = Certificate::self_signed(Wanted::authority(variable))?;
        let file = folder.path().join(variable);
        std::fs::write(&file, format!("{}{}", own.pem()?, own.key_pem()?))?;
        child.env(variable, file);
    }
    let child = child.output()?;
    let said = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && said.contains("1 passed"),
        "{said}"
    );
    Ok(())
}
