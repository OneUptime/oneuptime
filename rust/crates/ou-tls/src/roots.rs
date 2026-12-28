//! The certificates a client trusts.

use crate::error::{line, TlsError};
use crate::level;
use crate::limits::{self, Limits};
use openssl::ssl::SslContext;
use openssl::x509::X509;
use std::cmp::Ordering;
use std::fmt;
use std::io;
use std::path::Path;
use std::sync::{Arc, OnceLock};

/// What [`Roots::of_process`] gives, once it was asked for.
static PROCESS: OnceLock<Roots> = OnceLock::new();

/// The certificates a client trusts: authorities, or servers' own. They are read once; clones,
/// and all connections made with them, share what was read.
#[derive(Clone)]
pub struct Roots {
    certificates: Arc<[X509]>,
    /// Those of them that are trusted for some names alone, which they do not say themselves.
    limited: Arc<[(X509, Limits)]>,
    context: Arc<OnceLock<SslContext>>,
}

impl fmt::Debug for Roots {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Roots({})", self.certificates.len())
    }
}

impl Roots {
    fn of(certificates: Vec<X509>) -> Self {
        Self {
            certificates: certificates.into(),
            limited: Arc::default(),
            context: Arc::default(),
        }
    }

    /// The authorities browsers trust (Mozilla's list), which Node has built in, each for the
    /// names Mozilla trusts it for.
    pub fn public() -> Self {
        static PUBLIC: OnceLock<Roots> = OnceLock::new();
        PUBLIC
            .get_or_init(|| {
                let public = webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter();
                let roots = Self::of(read_der(public.map(AsRef::as_ref)));
                Self {
                    limited: limits::of_public(&roots.certificates).into(),
                    ..roots
                }
            })
            .clone()
    }

    /// What this process trusts unless told otherwise: [`Roots::public`] and the certificates of
    /// the file `NODE_EXTRA_CA_CERTS` names. The file is read once, when the first client asks,
    /// as Node read it once when it started. Node's warning about it is logged then.
    pub fn of_process() -> Self {
        PROCESS
            .get_or_init(|| {
                let (roots, warning) = Self::public().with_nodes_extra();
                if let Some(warning) = warning {
                    tracing::warn!("{warning}");
                }
                roots
            })
            .clone()
    }

    /// Has [`Roots::of_process`] hold what this machine trusts as well, as Node did with
    /// `--use-openssl-ca`: the certificates of the file `SSL_CERT_FILE` and of the folders
    /// `SSL_CERT_DIR` name, or else the system's own. For the start of a program: once a client
    /// has asked for the process's roots, they stay as they are. What is wrong with the file
    /// `NODE_EXTRA_CA_CERTS` names is returned, for the program to say.
    pub fn trust_the_systems() -> Option<String> {
        let mut warning = None;
        PROCESS.get_or_init(|| {
            let found = rustls_native_certs::load_native_certs().certs;
            let found = read_der(found.iter().map(AsRef::as_ref));
            let (roots, wrong) = Self::public().and_new(found).with_nodes_extra();
            warning = wrong;
            roots
        });
        warning
    }

    /// These and the certificates of the file `NODE_EXTRA_CA_CERTS` names, if it is set, and
    /// what was wrong with the file.
    fn with_nodes_extra(&self) -> (Self, Option<String>) {
        match std::env::var_os("NODE_EXTRA_CA_CERTS").filter(|file| !file.is_empty()) {
            Some(file) => self.with_file(Path::new(&file)),
            None => (self.clone(), None),
        }
    }

    /// The certificates of `pem` alone, up to the first OpenSSL cannot read, as Node reads its
    /// `ca` option. Without any, nothing is trusted.
    pub fn of_pem(pem: &[u8]) -> Self {
        Self::of(read_pem(pem).0)
    }

    /// The certificates of `der` alone. Those OpenSSL cannot read are left out.
    pub fn of_der<'a>(der: impl IntoIterator<Item = &'a [u8]>) -> Self {
        Self::of(read_der(der))
    }

    /// These and the certificates of `der`. Those OpenSSL cannot read are left out.
    pub fn with_der<'a>(&self, der: impl IntoIterator<Item = &'a [u8]>) -> Self {
        self.and(read_der(der))
    }

    /// These and the certificates of the PEM file `path`, read as Node reads the file
    /// `NODE_EXTRA_CA_CERTS` names, and the warning Node prints when it could not read them all.
    pub fn with_file(&self, path: &Path) -> (Self, Option<String>) {
        let (extra, warning) = read_file(path);
        (self.and(extra), warning)
    }

    /// How many certificates are trusted.
    pub fn len(&self) -> usize {
        self.certificates.len()
    }

    /// Whether nothing is trusted.
    pub fn is_empty(&self) -> bool {
        self.certificates.is_empty()
    }

    /// The certificates, each as DER.
    pub fn der(&self) -> Vec<Vec<u8>> {
        self.certificates
            .iter()
            .filter_map(|certificate| certificate.to_der().ok())
            .collect()
    }

    /// Those trusted for some names alone, and for which.
    pub(crate) fn limited(&self) -> Arc<[(X509, Limits)]> {
        Arc::clone(&self.limited)
    }

    /// Those with the name that the certificate `der` gives as its issuer's, each as DER.
    pub fn issuers_of(&self, der: &[u8]) -> Vec<Vec<u8>> {
        let Ok(certificate) = X509::from_der(der) else {
            return Vec::new();
        };
        let issuer = certificate.issuer_name();
        self.certificates
            .iter()
            .filter(|known| (known.subject_name().try_cmp(issuer)).is_ok_and(Ordering::is_eq))
            .filter_map(|known| known.to_der().ok())
            .collect()
    }

    /// These and `more`, which are trusted for every name, whatever these are trusted for.
    /// Without a new one among them, what the connections share stays theirs too.
    fn and(&self, more: Vec<X509>) -> Self {
        let limited = (self.limited.iter())
            .filter(|(root, _)| !more.contains(root))
            .cloned()
            .collect();
        let mut all = self.certificates.to_vec();
        for certificate in more {
            if !all.contains(&certificate) {
                all.push(certificate);
            }
        }
        let roots = match all.len() == self.certificates.len() {
            true => self.clone(),
            false => Self::of(all),
        };
        Self { limited, ..roots }
    }

    /// These and the new ones of `more`: a system's list has public authorities too, and does
    /// not tell that one is trusted for some names alone.
    fn and_new(&self, mut more: Vec<X509>) -> Self {
        more.retain(|certificate| !self.certificates.contains(certificate));
        self.and(more)
    }

    /// What all connections that trust these share. It is made for the first of them. Those
    /// that offer `groups` of their own have one of their own.
    pub(crate) fn context(&self, groups: Option<&str>) -> Result<SslContext, TlsError> {
        const ALL_NODE_HAD: &str = "auto";
        if let Some(groups) = groups.filter(|groups| *groups != ALL_NODE_HAD) {
            let unknown = || TlsError::Setup(format!("there is no such key exchange: {groups:?}"));
            // OpenSSL quotes a part of the list, and the openssl crate panics on a quote that is
            // no text and on a NUL character.
            if !groups.is_ascii() || groups.contains('\0') {
                return Err(unknown());
            }
            return level::context(&self.certificates, groups).map_err(|_| unknown());
        }
        if let Some(context) = self.context.get() {
            return Ok(context.clone());
        }
        let context = level::context(&self.certificates, level::GROUPS)
            .map_err(|errors| TlsError::of_setup(&errors))?;
        Ok(self.context.get_or_init(|| context).clone())
    }
}

fn read_der<'a>(der: impl IntoIterator<Item = &'a [u8]>) -> Vec<X509> {
    der.into_iter()
        .filter_map(|der| X509::from_der(der).ok())
        .collect()
}

/// The certificates of the PEM file `path`, read as Node reads `NODE_EXTRA_CA_CERTS`'s, and the
/// warning Node prints when it could not read them all. A directory reads as a file with none.
fn read_file(path: &Path) -> (Vec<X509>, Option<String>) {
    let (certificates, reason) = match std::fs::read(path) {
        Ok(pem) => read_pem(&pem),
        Err(error) if error.kind() == io::ErrorKind::IsADirectory => (Vec::new(), None),
        Err(error) => (Vec::new(), Some(system_error(&error))),
    };
    let warning = reason.map(|reason| {
        format!(
            "Warning: Ignoring extra certs from `{}`, load failed: {reason}",
            path.display()
        )
    });
    (certificates, warning)
}

/// The certificates of `pem`, up to the first OpenSSL cannot read, and its words for that one.
pub(crate) fn read_pem(pem: &[u8]) -> (Vec<X509>, Option<String>) {
    // The header of what is encrypted. OpenSSL would ask for the passphrase at the terminal.
    const ENCRYPTED: &[u8] = b"Proc-Type:";
    let mut certificates = Vec::new();
    for block in blocks(pem) {
        // OpenSSL joins what is around a NUL character, which could be that header.
        if block.contains(&0) || block.windows(ENCRYPTED.len()).any(|part| part == ENCRYPTED) {
            let reason = "the certificate is encrypted or no text".to_string();
            return (certificates, Some(reason));
        }
        match X509::from_pem(block) {
            Ok(certificate) => certificates.push(certificate),
            Err(errors) => return (certificates, Some(line(&errors))),
        }
    }
    (certificates, None)
}

/// The parts of `pem` that begin a certificate, each up to where the next part begins. What is
/// not a certificate (a key, words between them) is passed over, as OpenSSL passes over it.
fn blocks(pem: &[u8]) -> Vec<&[u8]> {
    const BEGIN: &[u8] = b"-----BEGIN ";
    const CERTIFICATE: [&[u8]; 2] = [b"CERTIFICATE-----", b"X509 CERTIFICATE-----"];
    /// What editors on Windows begin a file with, which may stand inside one that was joined.
    const BYTE_ORDER_MARK: &[u8] = b"\xef\xbb\xbf";
    let starts_line = |at: usize| {
        let before = pem.get(..at).unwrap_or_default();
        let before = before.strip_suffix(BYTE_ORDER_MARK).unwrap_or(before);
        before.is_empty() || before.ends_with(b"\n")
    };
    let mut begins: Vec<usize> = pem
        .windows(BEGIN.len())
        .enumerate()
        .filter(|(at, part)| *part == BEGIN && starts_line(*at))
        .map(|(at, _)| at)
        .collect();
    begins.push(pem.len());
    begins
        .windows(2)
        .filter_map(|part| pem.get(part[0]..part[1]))
        .filter(|block| {
            let label = block.get(BEGIN.len()..).unwrap_or_default();
            CERTIFICATE.iter().any(|kind| label.starts_with(kind))
        })
        .collect()
}

/// OpenSSL's words for a file it could not open: its number for the system's error and the
/// system's own words.
fn system_error(error: &io::Error) -> String {
    let code = error.raw_os_error().unwrap_or_default().unsigned_abs();
    let words = error.to_string();
    let words = words.split(" (os error").next().unwrap_or_default();
    format!("error:{:08X}:system library::{words}", 0x8000_0000 | code)
}

#[cfg(test)]
mod tests {
    use super::{read_file, read_pem, Roots};
    use crate::limits::Limits;
    use crate::testing::{Certificate, Server, Speaks, TestError, Wanted, HOST};
    use crate::{Connector, Options};
    use openssl::x509::X509;
    use std::sync::Arc;
    use tokio::net::TcpStream;

    /// Whoever adds what is trusted already shares the connections' settings, which take time
    /// and memory to make.
    #[test]
    fn what_is_trusted_already_is_not_added_again() -> Result<(), TestError> {
        let own = Certificate::self_signed(Wanted::authority("House Root"))?.der()?;
        let roots = Roots::public().with_der([own.as_slice()]);
        let known = roots.der();
        let same = roots.with_der([own.as_slice()]);
        assert!(Arc::ptr_eq(&roots.context, &same.context));
        let same = roots.with_der(known.iter().map(Vec::as_slice));
        assert!(Arc::ptr_eq(&roots.context, &same.context));
        assert_eq!(
            roots.certificates.len(),
            Roots::public().certificates.len() + 1
        );
        Ok(())
    }

    #[test]
    fn every_public_authority_is_read() {
        let published = webpki_root_certs::TLS_SERVER_ROOT_CERTS.len();
        assert_eq!(Roots::public().certificates.len(), published);
    }

    /// As Mozilla trusts some, whose certificates do not say so.
    #[tokio::test]
    async fn an_authority_trusted_for_some_names_signs_for_no_other() -> Result<(), TestError> {
        let read = |authority: &Certificate| -> Result<Vec<X509>, TestError> {
            Ok(read_pem(authority.pem()?.as_bytes()).0)
        };
        let root = Certificate::self_signed(Wanted::authority("Lab Root"))?;
        let another = Certificate::self_signed(Wanted::authority("Other Root"))?;
        let shown = Speaks::Tls13.server(&root.sign(Wanted::default())?, None)?;
        let server = Server::answering(shown, "ok").await?;
        let under_tr = Limits::read(b"\xa0\x07\x30\x05\x82\x03.tr").ok_or("no limits")?;
        let root = read(&root)?;
        let limited = Roots {
            limited: root
                .iter()
                .map(|root| (root.clone(), under_tr.clone()))
                .collect(),
            ..Roots::of(root.clone())
        };
        for (roots, expected) in [
            (limited.clone(), "permitted subtree violation"),
            (limited.and(read(&another)?), "permitted subtree violation"),
            // The system's list has it too.
            (limited.and_new(root.clone()), "permitted subtree violation"),
            // Somebody names it as an authority to trust.
            (limited.and(root), ""),
        ] {
            let stream = TcpStream::connect(server.address).await?;
            let client = Connector::new(&roots, Options::default())?;
            let refusal = client.connect(HOST, stream).await.err();
            let refusal = refusal.map(|error| error.to_string());
            assert_eq!(refusal.unwrap_or_default(), expected);
        }
        Ok(())
    }

    /// What Node printed of each file, and how many certificates it took from it.
    #[test]
    fn a_file_of_extra_certificates_is_read_as_node_read_it() -> Result<(), TestError> {
        let good = Certificate::self_signed(Wanted::authority("House Root"))?.pem()?;
        let block = |inside: &str| {
            format!("{good}-----BEGIN CERTIFICATE-----\n{inside}\n-----END CERTIFICATE-----\n")
        };
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("extra.pem");
        for (pem, taken, said) in [
            (good.clone(), 1, ""),
            (String::new(), 0, ""),
            ("no certificate".to_string(), 0, ""),
            (
                block("MIIB!!!!"),
                1,
                "error:04800064:PEM routines::bad base64 decode",
            ),
            (
                block("bm8gY2VydGlmaWNhdGU="),
                1,
                "error:0488000D:PEM routines::ASN1 lib",
            ),
            (
                block("Proc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nbm8="),
                1,
                "the certificate is encrypted or no text",
            ),
            (
                block("Proc-\0\nType: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nbm8="),
                1,
                "the certificate is encrypted or no text",
            ),
            // As Notepad saves it, and two such files joined.
            (format!("\u{feff}{good}"), 1, ""),
            (format!("\u{feff}{good}\u{feff}{good}"), 2, ""),
        ] {
            std::fs::write(&path, &pem)?;
            let (read, warning) = read_file(&path);
            let expected = (!said.is_empty()).then(|| {
                let path = path.display();
                format!("Warning: Ignoring extra certs from `{path}`, load failed: {said}")
            });
            assert_eq!((read.len(), warning), (taken, expected), "{pem}");
        }
        let (_, warning) = read_file(&folder.path().join("missing.pem"));
        let words = "error:80000002:system library::No such file or directory";
        assert!(warning.unwrap_or_default().ends_with(words));
        let (read, warning) = read_file(folder.path());
        assert_eq!((read.len(), warning), (0, None), "a directory");
        Ok(())
    }
}
