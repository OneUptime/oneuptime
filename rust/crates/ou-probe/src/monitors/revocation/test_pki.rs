//! A small certificate authority for the revocation tests (`RevocationTestPki.ts`), made with
//! the `openssl` CLI at test time, so nothing checked in expires and every OCSP response and
//! CRL is a real one, from a real authority's database.
//!
//! ```text
//! root (RSA)  ->  intermediate (EC P-256), the issuer every check asks
//!                   -> good        (names the services' OCSP responder and CRL; never revoked)
//!                   -> revoked     (revoked: keyCompromise)
//!                   -> bare        (names no OCSP responder, no CRL)
//!                   -> unrecorded  (signed outside the database: OCSP status "unknown")
//!                   -> responder   (RSA, id-kp-OCSPSigning: may sign OCSP responses)
//!                   -> impostor    (RSA, no OCSPSigning: may not)
//! stranger (RSA): an unrelated authority of the intermediate's name.
//! ```
//!
//! The issuer signs with ECDSA and the responder with RSA, so both signature families the
//! probe verifies are exercised. A test calls [`TestPki::issue`] for the certificates it uses.

use crate::test_support::{openssl, BoxError};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::path::PathBuf;

type TestResult<T = ()> = Result<T, BoxError>;

/// Who signs an OCSP response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signer {
    /// The issuer, alone.
    Issuer,
    /// A certificate the issuer gave the right to, sent with the response.
    Responder,
    /// A certificate the issuer signed, without that right.
    Impostor,
    /// Another authority.
    Stranger,
}

impl Signer {
    fn name(self) -> &'static str {
        match self {
            Self::Issuer => "int",
            Self::Responder => "responder",
            Self::Impostor => "impostor",
            Self::Stranger => "stranger",
        }
    }
}

/// The authority, and the certificates it has issued.
pub(crate) struct TestPki {
    dir: tempfile::TempDir,
}

impl TestPki {
    /// An authority whose certificates name the OCSP responder and the CRL of `services`
    /// (`http://<services>/ocsp` and `http://<services>/int.crl`). It has issued `good` and
    /// `revoked`, and revoked the latter.
    pub(crate) fn new(services: &str) -> TestResult<Self> {
        let pki = Self {
            dir: tempfile::tempdir()?,
        };
        std::fs::create_dir_all(pki.path("certs"))?;
        for (name, content) in [
            ("index.txt", ""),
            ("serial", "1000\n"),
            ("crlnumber", "01\n"),
            ("openssl.cnf", &pki.config(services)),
        ] {
            std::fs::write(pki.path(name), content)?;
        }
        pki.make_self_signed("root", "/CN=Revocation Test Root")?;
        pki.make_request("int", "/CN=Revocation Test Intermediate", false)?;
        pki.sign_request("int", "root", "1", "int_ext")?;
        pki.issue("good")?;
        pki.issue("revoked")?;
        pki.run(&[
            "ca",
            "-config",
            &pki.file("openssl.cnf"),
            "-revoke",
            &pki.file("revoked.crt"),
            "-crl_reason",
            "keyCompromise",
        ])?;
        Ok(pki)
    }

    /// Has the intermediate issue `name`, one of the certificates the module lists, or has the
    /// stranger made.
    pub(crate) fn issue(&self, name: &str) -> TestResult {
        let (extensions, is_rsa) = match name {
            "stranger" => {
                return self.make_self_signed(name, "/CN=Revocation Test Intermediate");
            }
            "bare" => ("bare_leaf_ext", false),
            "responder" => ("responder_ext", true),
            "impostor" => ("impostor_ext", true),
            _ => ("leaf_ext", false),
        };
        self.make_request(name, &format!("/CN={name}.revocation-test.example"), is_rsa)?;
        if name == "unrecorded" {
            return self.sign_request(name, "int", "77777", extensions);
        }
        self.run(&[
            "ca",
            "-batch",
            "-config",
            &self.file("openssl.cnf"),
            "-extensions",
            extensions,
            "-notext",
            "-in",
            &self.file(&format!("{name}.csr")),
            "-out",
            &self.file(&format!("{name}.crt")),
        ])
    }

    /// A certificate, DER.
    pub(crate) fn certificate(&self, name: &str) -> TestResult<Vec<u8>> {
        let certificate = CertificateDer::from_pem_file(self.path(&format!("{name}.crt")))?;
        Ok(certificate.to_vec())
    }

    /// A certificate's private key.
    pub(crate) fn key(&self, name: &str) -> TestResult<PrivateKeyDer<'static>> {
        Ok(PrivateKeyDer::from_pem_file(
            self.path(&format!("{name}.key")),
        )?)
    }

    /// The root's certificate, PEM.
    pub(crate) fn root_pem(&self) -> TestResult<String> {
        Ok(std::fs::read_to_string(self.path("root.crt"))?)
    }

    /// The intermediate's CRL as it publishes it now, listing the revoked leaf, PEM.
    pub(crate) fn crl_pem(&self) -> TestResult<String> {
        self.generate_crl(&[])
    }

    /// [`TestPki::crl_pem`], DER.
    pub(crate) fn crl(&self) -> TestResult<Vec<u8>> {
        Ok(super::crl::to_der(self.crl_pem()?.as_bytes()).into_owned())
    }

    /// The same list in the intermediate's name, signed by the stranger, DER.
    pub(crate) fn forged_crl(&self) -> TestResult<Vec<u8>> {
        self.issue("stranger")?;
        let forged = self.generate_crl(&[
            "-cert",
            &self.file("stranger.crt"),
            "-keyfile",
            &self.file("stranger.key"),
        ])?;
        Ok(super::crl::to_der(forged.as_bytes()).into_owned())
    }

    /// What the intermediate's database answers to an OCSP `request`, signed by `signer`.
    /// The answer is good for a week.
    pub(crate) fn answer(&self, request: &[u8], signer: Signer) -> TestResult<Vec<u8>> {
        // A name of its own: a test's server can answer two requests at once.
        let unique = uuid::Uuid::new_v4();
        let (asked, answered) = (format!("{unique}.req"), format!("{unique}.resp"));
        std::fs::write(self.path(&asked), request)?;
        let name = signer.name();
        let (certificate, key) = (format!("{name}.crt"), format!("{name}.key"));
        let (index, ca) = (self.file("index.txt"), self.file("int.crt"));
        let (certificate, key) = (self.file(&certificate), self.file(&key));
        let (request, response) = (self.file(&asked), self.file(&answered));
        let mut args = vec![
            "ocsp",
            "-index",
            &index,
            "-CA",
            &ca,
            "-rsigner",
            &certificate,
            "-rkey",
            &key,
            "-reqin",
            &request,
            "-respout",
            &response,
            "-ndays",
            "7",
        ];
        if signer == Signer::Issuer {
            args.push("-resp_no_certs");
        }
        self.run(&args)?;
        Ok(std::fs::read(self.path(&answered))?)
    }

    /// The database's answer about the certificate `name`, asked by OpenSSL, signed by
    /// `signer`.
    pub(crate) fn ocsp_response(&self, name: &str, signer: Signer) -> TestResult<Vec<u8>> {
        let request = format!("{name}.ocsp-request");
        self.run(&[
            "ocsp",
            "-issuer",
            &self.file("int.crt"),
            "-cert",
            &self.file(&format!("{name}.crt")),
            "-no_nonce",
            "-reqout",
            &self.file(&request),
        ])?;
        self.answer(&std::fs::read(self.path(&request))?, signer)
    }

    /// `signed` signed by the intermediate, with ecdsa-with-SHA256.
    pub(crate) fn sign(&self, signed: &[u8]) -> TestResult<Vec<u8>> {
        std::fs::write(self.path("signed"), signed)?;
        self.run(&[
            "dgst",
            "-sha256",
            "-sign",
            &self.file("int.key"),
            "-out",
            &self.file("signature"),
            &self.file("signed"),
        ])?;
        Ok(std::fs::read(self.path("signature"))?)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn file(&self, name: &str) -> String {
        self.path(name).display().to_string()
    }

    fn run(&self, args: &[&str]) -> TestResult {
        openssl(args)
    }

    fn make_key(&self, name: &str, is_rsa: bool) -> TestResult {
        let (algorithm, option) = if is_rsa {
            ("RSA", "rsa_keygen_bits:2048")
        } else {
            ("EC", "ec_paramgen_curve:P-256")
        };
        self.run(&[
            "genpkey",
            "-algorithm",
            algorithm,
            "-pkeyopt",
            option,
            "-out",
            &self.file(&format!("{name}.key")),
        ])
    }

    fn make_self_signed(&self, name: &str, subject: &str) -> TestResult {
        self.make_key(name, true)?;
        self.run(&[
            "req",
            "-x509",
            "-new",
            "-key",
            &self.file(&format!("{name}.key")),
            "-subj",
            subject,
            "-days",
            "3650",
            "-config",
            &self.file("openssl.cnf"),
            "-extensions",
            "root_ext",
            "-out",
            &self.file(&format!("{name}.crt")),
        ])
    }

    fn make_request(&self, name: &str, subject: &str, is_rsa: bool) -> TestResult {
        self.make_key(name, is_rsa)?;
        self.run(&[
            "req",
            "-new",
            "-key",
            &self.file(&format!("{name}.key")),
            "-subj",
            subject,
            "-config",
            &self.file("openssl.cnf"),
            "-out",
            &self.file(&format!("{name}.csr")),
        ])
    }

    /// Signs `name`'s request with `issuer`'s key, outside any database.
    fn sign_request(&self, name: &str, issuer: &str, serial: &str, extensions: &str) -> TestResult {
        self.run(&[
            "x509",
            "-req",
            "-in",
            &self.file(&format!("{name}.csr")),
            "-CA",
            &self.file(&format!("{issuer}.crt")),
            "-CAkey",
            &self.file(&format!("{issuer}.key")),
            "-set_serial",
            serial,
            "-days",
            "3650",
            "-extfile",
            &self.file("openssl.cnf"),
            "-extensions",
            extensions,
            "-out",
            &self.file(&format!("{name}.crt")),
        ])
    }

    fn generate_crl(&self, signed_by: &[&str]) -> TestResult<String> {
        let (config, out) = (self.file("openssl.cnf"), self.file("crl.pem"));
        let mut args = vec!["ca", "-config", &config, "-gencrl"];
        args.extend_from_slice(signed_by);
        args.extend(["-out", &out]);
        self.run(&args)?;
        Ok(std::fs::read_to_string(self.path("crl.pem"))?)
    }

    fn config(&self, services: &str) -> String {
        let dir = self.dir.path().display();
        format!(
            "[ca]
default_ca = int_ca
[int_ca]
dir = {dir}
database = $dir/index.txt
new_certs_dir = $dir/certs
serial = $dir/serial
crlnumber = $dir/crlnumber
certificate = $dir/int.crt
private_key = $dir/int.key
default_md = sha256
default_days = 3650
default_crl_days = 7
policy = policy_any
unique_subject = no
copy_extensions = none
[policy_any]
commonName = supplied
[req]
distinguished_name = dn
prompt = no
[dn]
CN = placeholder
[root_ext]
basicConstraints = critical, CA:true
keyUsage = critical, keyCertSign, cRLSign
subjectKeyIdentifier = hash
[int_ext]
basicConstraints = critical, CA:true, pathlen:0
keyUsage = critical, keyCertSign, cRLSign, digitalSignature
subjectKeyIdentifier = hash
authorityKeyIdentifier = keyid
[leaf_ext]
basicConstraints = CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = DNS:localhost, IP:127.0.0.1
authorityInfoAccess = OCSP;URI:http://{services}/ocsp, caIssuers;URI:http://{services}/int.crt
crlDistributionPoints = URI:http://{services}/int.crl
subjectKeyIdentifier = hash
authorityKeyIdentifier = keyid
[bare_leaf_ext]
basicConstraints = CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = DNS:localhost, IP:127.0.0.1
[responder_ext]
basicConstraints = CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = OCSPSigning
[impostor_ext]
basicConstraints = CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = serverAuth
"
        )
    }
}
