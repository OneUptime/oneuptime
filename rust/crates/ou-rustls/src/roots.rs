//! The certificates a client trusts.

use rustls::pki_types::pem::{self, PemObject};
use rustls::pki_types::{CertificateDer, TrustAnchor};
use std::fmt;
use std::io;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use webpki::anchor_from_trusted_cert;

/// What this process trusts, set by the first that asks.
static PROCESS: OnceLock<Roots> = OnceLock::new();

/// The certificates a client trusts: authorities, or servers' own. They are read once; clones
/// share what was read.
#[derive(Clone, Default)]
pub struct Roots {
    /// What webpki holds a server's certificate against: the public authorities where they are
    /// trusted, then those of `given`.
    anchors: Arc<[TrustAnchor<'static>]>,
    given: Arc<[Given]>,
}

/// A certificate that was given to trust. Of the public authorities only names and keys are
/// known.
#[derive(Clone, PartialEq, Eq)]
struct Given {
    certificate: CertificateDer<'static>,
    anchor: TrustAnchor<'static>,
}

impl Given {
    fn read(certificate: CertificateDer<'_>) -> Option<Self> {
        let anchor = anchor_from_trusted_cert(&certificate).ok()?.to_owned();
        Some(Self {
            certificate: certificate.into_owned(),
            anchor,
        })
    }
}

impl fmt::Debug for Roots {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Roots({})", self.len())
    }
}

impl Roots {
    /// The authorities browsers trust (Mozilla's list), which Node has built in, each for the
    /// names Mozilla trusts it for.
    pub fn public() -> Self {
        static PUBLIC: OnceLock<Roots> = OnceLock::new();
        PUBLIC
            .get_or_init(|| Self {
                anchors: webpki_roots::TLS_SERVER_ROOTS.into(),
                given: Arc::default(),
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
            let found = found.iter().map(AsRef::as_ref);
            let (roots, wrong) = Self::public().with_der(found).with_nodes_extra();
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

    /// The certificates of `pem` alone, up to the first that cannot be read, as Node reads its
    /// `ca` option. Without any, nothing is trusted.
    pub fn of_pem(pem: &[u8]) -> Self {
        Self::default().and(read_pem(pem).0)
    }

    /// The certificates of `der` alone. Those that cannot be read are left out.
    pub fn of_der<'a>(der: impl IntoIterator<Item = &'a [u8]>) -> Self {
        Self::default().with_der(der)
    }

    /// These and the certificates of `der`. Those that cannot be read are left out.
    pub fn with_der<'a>(&self, der: impl IntoIterator<Item = &'a [u8]>) -> Self {
        let read = |der: &'a [u8]| Given::read(CertificateDer::from(der));
        self.and(der.into_iter().filter_map(read).collect())
    }

    /// These and the certificates of the PEM file `path`, read as Node reads the file
    /// `NODE_EXTRA_CA_CERTS` names, and the warning Node prints when it could not read them all.
    pub fn with_file(&self, path: &Path) -> (Self, Option<String>) {
        let (extra, warning) = read_file(path);
        (self.and(extra), warning)
    }

    /// How many certificates are trusted.
    pub fn len(&self) -> usize {
        self.anchors.len()
    }

    /// Whether nothing is trusted.
    pub fn is_empty(&self) -> bool {
        self.anchors.is_empty()
    }

    /// The certificates that were given, each as DER: not those of [`Roots::public`].
    pub fn der(&self) -> Vec<Vec<u8>> {
        let given = self.given.iter();
        given.map(|given| given.certificate.to_vec()).collect()
    }

    /// These and the new ones of `more`.
    fn and(&self, more: Vec<Given>) -> Self {
        let mut given = self.given.to_vec();
        let mut anchors = self.anchors.to_vec();
        for new in more {
            if !given.contains(&new) {
                anchors.push(new.anchor.clone());
                given.push(new);
            }
        }
        if given.len() == self.given.len() {
            return self.clone();
        }
        Self {
            anchors: anchors.into(),
            given: given.into(),
        }
    }

    pub(crate) fn anchors(&self) -> &[TrustAnchor<'static>] {
        &self.anchors
    }

    /// The certificates that were given.
    pub(crate) fn given(&self) -> impl Iterator<Item = &CertificateDer<'static>> {
        self.given.iter().map(|given| &given.certificate)
    }

    /// Those of them that `anchor` is of: more than one where an authority was renewed, none
    /// where it is a public one.
    pub(crate) fn given_as(&self, anchor: &TrustAnchor<'_>) -> Vec<&CertificateDer<'static>> {
        let (public, _) = self.anchors.split_at(self.anchors.len() - self.given.len());
        if public.contains(anchor) {
            return Vec::new();
        }
        let given = self.given.iter().filter(|given| given.anchor == *anchor);
        given.map(|given| &given.certificate).collect()
    }
}

/// The certificates of the PEM file `path`, read as Node reads `NODE_EXTRA_CA_CERTS`'s, and the
/// warning Node prints when it could not read them all. A directory reads as a file with none.
fn read_file(path: &Path) -> (Vec<Given>, Option<String>) {
    let (certificates, reason) = match std::fs::read(path) {
        Ok(pem) => {
            let (certificates, reason) = read_pem(&pem);
            (certificates, reason.map(str::to_string))
        }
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

/// The certificates of `pem`, read as OpenSSL reads PEM, up to the first that cannot be, and
/// OpenSSL's words for why that one could not.
fn read_pem(pem: &[u8]) -> (Vec<Given>, Option<&'static str>) {
    // What editors on Windows begin a file with, which may stand inside one that was joined.
    let pem = String::from_utf8_lossy(pem).replace('\u{feff}', "");
    let mut certificates = Vec::new();
    for item in CertificateDer::pem_slice_iter(pem.as_bytes()) {
        let reason = match item.map(Given::read) {
            Ok(Some(certificate)) => {
                certificates.push(certificate);
                continue;
            }
            Ok(None) => "error:0488000D:PEM routines::ASN1 lib",
            Err(pem::Error::Base64Decode(_)) => "error:04800064:PEM routines::bad base64 decode",
            Err(pem::Error::MissingSectionEnd { .. }) => {
                "error:04800066:PEM routines::bad end line"
            }
            // A line OpenSSL does not take for a certificate's start: what follows is not read,
            // and nothing is said.
            Err(_) => return (certificates, None),
        };
        return (certificates, Some(reason));
    }
    (certificates, None)
}

/// OpenSSL's words for a file it could not open: its system error, with the operating system's
/// own.
fn system_error(error: &io::Error) -> String {
    let code = error.raw_os_error().unwrap_or_default().unsigned_abs();
    let words = error.to_string();
    let words = words.split(" (os error").next().unwrap_or_default();
    format!("error:{:08X}:system library::{words}", 0x8000_0000 | code)
}
