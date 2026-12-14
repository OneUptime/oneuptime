//! What a test of a client's trust needs: a certificate authority made as the
//! test runs (no key is committed), and a way to run the test again with an
//! environment of its own (a test may not change its own: that is `unsafe`,
//! which the workspace forbids). A process reads `NODE_EXTRA_CA_CERTS` once
//! (see [`crate::TrustRoots::of_process`]), so each setting is a child's.

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use std::ffi::OsString;
use std::fmt;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

/// Why a test's setup failed.
pub type TestError = Box<dyn std::error::Error + Send + Sync>;

/// A certificate authority of the test's own.
pub struct TestCa {
    issuer: CertifiedIssuer<'static, KeyPair>,
}

impl fmt::Debug for TestCa {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestCa").finish_non_exhaustive()
    }
}

impl TestCa {
    /// A new authority, `name` its common name.
    pub fn new(name: &str) -> Result<Self, TestError> {
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        Ok(Self {
            issuer: CertifiedIssuer::self_signed(params, KeyPair::generate()?)?,
        })
    }

    /// Its certificate, as PEM.
    pub fn pem(&self) -> String {
        self.issuer.pem()
    }

    /// A file holding its certificate as PEM, gone when it is dropped.
    pub fn pem_file(&self) -> Result<tempfile::NamedTempFile, TestError> {
        let mut file = tempfile::NamedTempFile::new()?;
        file.write_all(self.pem().as_bytes())?;
        Ok(file)
    }

    /// The TLS config of a server presenting a certificate this authority
    /// signed for `names`, each a DNS name or an IP address.
    pub fn server_config(&self, names: &[&str]) -> Result<rustls::ServerConfig, TestError> {
        let key = KeyPair::generate()?;
        let names: Vec<String> = names.iter().map(|name| (*name).to_string()).collect();
        let leaf = CertificateParams::new(names)?.signed_by(&key, &self.issuer)?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let leaf_key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
        Ok(rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![leaf.der().clone()], leaf_key)?)
    }
}

/// Runs the test named `test` (its full path: `module::tests::name` for a
/// unit test) of the running test binary again, in a child process whose
/// environment has `removed` unset and `set` set (a name in both is set), and
/// fails with what the child printed if it fails. What the child wrote to its
/// standard output comes back.
pub async fn run_again(
    test: &str,
    set: &[(&str, OsString)],
    removed: &[&str],
) -> Result<String, TestError> {
    let mut child = std::process::Command::new(std::env::current_exe()?);
    child.args([test, "--exact", "--nocapture", "--test-threads", "1"]);
    for name in removed {
        child.env_remove(name);
    }
    for (name, value) in set {
        child.env(name, value);
    }
    let output = tokio::time::timeout(
        Duration::from_secs(120),
        tokio::task::spawn_blocking(move || child.output()),
    )
    .await???;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() {
        return Err(format!(
            "the child failed:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    // A name no test has runs none, and succeeds.
    if !stdout.contains("1 passed") {
        return Err(format!("the child ran no test named {test}:\n{stdout}").into());
    }
    Ok(stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Set in the child: whether it passes.
    const CHILD_PASSES: &str = "OU_HTTP_KIT_RUN_AGAIN_CHILD_PASSES";

    #[tokio::test]
    async fn a_test_run_again_passes_or_fails_as_its_child_does() -> Result<(), TestError> {
        match std::env::var(CHILD_PASSES).as_deref() {
            Ok("yes") => {
                println!("the child passed");
                return Ok(());
            }
            Ok(_) => return Err("the child failed as asked".into()),
            Err(_) => {}
        }
        let test = "testing::tests::a_test_run_again_passes_or_fails_as_its_child_does";
        let passed = run_again(
            test,
            &[(CHILD_PASSES, "yes".into())],
            &["NODE_EXTRA_CA_CERTS"],
        )
        .await?;
        assert!(passed.contains("the child passed"), "{passed}");

        let failed = run_again(test, &[(CHILD_PASSES, "no".into())], &[])
            .await
            .err()
            .ok_or("the child passed")?
            .to_string();
        assert!(failed.starts_with("the child failed:\n"), "{failed}");
        assert!(failed.contains("the child failed as asked"), "{failed}");

        let unnamed = "testing::tests::no_test_has_this_name";
        let ran_none = run_again(unnamed, &[], &[])
            .await
            .err()
            .ok_or("a test ran")?
            .to_string();
        let expected = format!("the child ran no test named {unnamed}:\n");
        assert!(ran_none.starts_with(&expected), "{ran_none}");

        assert_eq!(format!("{:?}", TestCa::new("Shown")?), "TestCa { .. }");
        Ok(())
    }
}
