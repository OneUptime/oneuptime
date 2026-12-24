//! What a client trusts.

use crate::{reach, serving, TestResult};
use ou_tls::testing::{Certificate, Speaks, TestError, Wanted, HOST};
use ou_tls::{Connector, Options, Roots};
use std::io::Write;

const TAKEN: &str = "TLS_AES_256_GCM_SHA384";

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
    assert!(!is_taken(&first, &Roots::of_pem(b"")).await?);
    // A list of certificates in DER leaves out what cannot be read.
    let der = [first.der()?, b"no certificate".to_vec(), last.der()?];
    let roots = roots.with_der(der.iter().map(Vec::as_slice));
    assert!(is_taken(&second, &roots).await?);
    assert!(is_taken(&last, &roots).await?);
    Ok(())
}

/// The variable that tells the child of the test below which certificate it is to check.
const CHILD: &str = "OU_TLS_TEST_AUTHORITY";

/// The certificates of the file `NODE_EXTRA_CA_CERTS` names are trusted beside the public ones.
/// A process reads it once, so the test runs itself again with the variable set.
#[tokio::test]
async fn a_process_trusts_its_extra_certificates() -> TestResult {
    if let Some(bundle) = std::env::var_os(CHILD) {
        let read = Certificate::from_pem(&std::fs::read(bundle)?)?;
        assert!(is_taken(&read, &Roots::of_process()).await?);
        assert!(!is_taken(&read, &Roots::public()).await?);
        return Ok(());
    }
    let own = Certificate::self_signed(Wanted::authority("House Root"))?;
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(own.pem()?.as_bytes())?;
    file.write_all(own.key_pem()?.as_bytes())?;
    file.flush()?;
    let child = std::process::Command::new(std::env::current_exe()?)
        .args(["roots::a_process_trusts_its_extra_certificates", "--exact"])
        .env(CHILD, file.path())
        .env("NODE_EXTRA_CA_CERTS", file.path())
        .output()?;
    let said = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && said.contains("1 passed"),
        "{said}"
    );
    Ok(())
}
