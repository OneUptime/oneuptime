//! Certificates and servers for the tests of what connects to others: every kind people run,
//! and those that have to be refused. Nothing is committed: keys are made as a test runs.

use openssl::asn1::{Asn1Object, Asn1OctetString, Asn1Time};
use openssl::bn::{BigNum, MsbOption};
use openssl::dh::Dh;
use openssl::ec::{EcGroup, EcKey};
use openssl::error::ErrorStack;
use openssl::hash::MessageDigest;
use openssl::nid::Nid;
use openssl::pkcs12::Pkcs12;
use openssl::pkey::{PKey, Private};
use openssl::rsa::Rsa;
use openssl::ssl::{
    select_next_proto, AlpnError, ClientHelloResponse, Ssl, SslAlert, SslMethod, SslOptions,
    SslVerifyMode, SslVersion,
};
use openssl::stack::Stack;
use openssl::symm::Cipher;
use openssl::x509::extension::{
    BasicConstraints, ExtendedKeyUsage, KeyUsage, SubjectAlternativeName,
};
use openssl::x509::store::X509StoreBuilder;
use openssl::x509::{X509Builder, X509Extension, X509Name, X509};
use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_openssl::SslStream;

pub use openssl::ssl::SslContext;

/// Why a test's setup failed.
pub type TestError = Box<dyn std::error::Error + Send + Sync>;

/// The name the certificates of [`Wanted::default`] are for. The servers listen on 127.0.0.1.
pub const HOST: &str = "tls.example.com";

/// How a certificate is to be. The default is a good one for a server named [`HOST`].
#[derive(Debug, Clone, Copy)]
pub struct Wanted {
    /// The Common Name.
    pub common_name: &'static str,
    /// The DNS names and addresses of `subjectAltName`. Without any it has none.
    pub names: &'static [&'static str],
    pub key: Key,
    pub signed_with: Digest,
    pub valid: Valid,
    /// What `basicConstraints` says: an authority or not, or nothing.
    pub authority: Option<bool>,
    pub used_by: UsedBy,
    /// Extensions as they are written: the name (OID) of each and its content in DER.
    pub extensions: &'static [(&'static str, &'static [u8])],
    /// X.509 version 1, which holds none of the above but the Common Name, as `openssl x509
    /// -req` makes it without `-extfile`.
    pub version_1: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Rsa2048,
    Rsa1024,
    /// On the curve P-256.
    Ec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Digest {
    Sha256,
    Sha1,
    Md5,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Valid {
    Now,
    Expired,
    NotYet,
}

/// Whom `extendedKeyUsage` says a certificate is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsedBy {
    /// It does not say.
    Anyone,
    Servers,
    Clients,
}

impl Default for Wanted {
    fn default() -> Self {
        Self {
            common_name: HOST,
            names: &[HOST, "127.0.0.1"],
            key: Key::Rsa2048,
            signed_with: Digest::Sha256,
            valid: Valid::Now,
            authority: Some(false),
            used_by: UsedBy::Anyone,
            extensions: &[],
            version_1: false,
        }
    }
}

impl Wanted {
    /// A certificate authority named `common_name`.
    pub fn authority(common_name: &'static str) -> Self {
        Self {
            common_name,
            names: &[],
            authority: Some(true),
            ..Self::default()
        }
    }

    /// A certificate as `openssl req -x509` makes it for [`HOST`]: signed by itself, an
    /// authority, its name in the Common Name alone.
    pub fn plain_self_signed() -> Self {
        Self {
            names: &[],
            authority: Some(true),
            ..Self::default()
        }
    }

    /// A certificate that names [`HOST`] in its Common Name alone.
    pub fn common_name_only() -> Self {
        Self {
            names: &[],
            used_by: UsedBy::Servers,
            ..Self::default()
        }
    }

    /// A certificate of X.509 version 1.
    pub fn version_1() -> Self {
        Self {
            version_1: true,
            ..Self::default()
        }
    }
}

/// A certificate with its key, and what a server sends along with it.
#[derive(Clone)]
pub struct Certificate {
    certificate: X509,
    key: PKey<Private>,
    chain: Vec<X509>,
    ocsp_response: Vec<u8>,
}

impl fmt::Debug for Certificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.certificate.subject_name().fmt(f)
    }
}

impl Certificate {
    /// A certificate that signs itself.
    pub fn self_signed(wanted: Wanted) -> Result<Self, TestError> {
        Self::make(wanted, None)
    }

    /// The certificate and the key of a PEM text.
    pub fn from_pem(pem: &[u8]) -> Result<Self, TestError> {
        Ok(Self {
            certificate: X509::from_pem(pem)?,
            key: PKey::private_key_from_pem(pem)?,
            chain: Vec::new(),
            ocsp_response: Vec::new(),
        })
    }

    /// A certificate this one signs, whatever this one is.
    pub fn sign(&self, wanted: Wanted) -> Result<Self, TestError> {
        Self::make(wanted, Some(self))
    }

    /// This certificate, sent together with `issuer`'s.
    pub fn sent_with(mut self, issuer: &Self) -> Self {
        self.chain.push(issuer.certificate.clone());
        self
    }

    /// This certificate, sent together with `response` to a client that asks for its OCSP
    /// response.
    pub fn stapled_with(mut self, response: &[u8]) -> Self {
        self.ocsp_response = response.to_vec();
        self
    }

    /// The certificate alone.
    pub fn pem(&self) -> Result<String, TestError> {
        Ok(String::from_utf8(self.certificate.to_pem()?)?)
    }

    pub fn der(&self) -> Result<Vec<u8>, TestError> {
        Ok(self.certificate.to_der()?)
    }

    /// The certificate and those sent along with it.
    pub fn chain_pem(&self) -> Result<String, TestError> {
        let mut pem = self.pem()?;
        for certificate in &self.chain {
            pem.push_str(std::str::from_utf8(&certificate.to_pem()?)?);
        }
        Ok(pem)
    }

    /// The key in PKCS#8 (`BEGIN PRIVATE KEY`).
    pub fn key_pem(&self) -> Result<String, TestError> {
        Ok(String::from_utf8(self.key.private_key_to_pem_pkcs8()?)?)
    }

    /// The key as OpenSSL 1 wrote it (`BEGIN RSA PRIVATE KEY`, `BEGIN EC PRIVATE KEY`),
    /// encrypted if there is a `passphrase`.
    pub fn old_key_pem(&self, passphrase: Option<&str>) -> Result<String, TestError> {
        let cipher = Cipher::aes_128_cbc();
        let secret = passphrase.map(str::as_bytes);
        let pem = match (self.key.rsa(), secret) {
            (Ok(key), None) => key.private_key_to_pem()?,
            (Ok(key), Some(secret)) => key.private_key_to_pem_passphrase(cipher, secret)?,
            (Err(_), None) => self.key.ec_key()?.private_key_to_pem()?,
            (Err(_), Some(secret)) => {
                let key = self.key.ec_key()?;
                key.private_key_to_pem_passphrase(cipher, secret)?
            }
        };
        Ok(String::from_utf8(pem)?)
    }

    /// The key, encrypted with `passphrase` (`BEGIN ENCRYPTED PRIVATE KEY`).
    pub fn encrypted_key_pem(&self, passphrase: &str) -> Result<String, TestError> {
        let cipher = Cipher::aes_256_cbc();
        let pem = (self.key).private_key_to_pem_pkcs8_passphrase(cipher, passphrase.as_bytes())?;
        Ok(String::from_utf8(pem)?)
    }

    /// The certificate, its key and those sent along with it as PKCS#12.
    pub fn pkcs12(&self, passphrase: &str) -> Result<Vec<u8>, TestError> {
        let mut chain = Stack::new()?;
        for certificate in &self.chain {
            chain.push(certificate.clone())?;
        }
        let bundle = Pkcs12::builder()
            .name("client")
            .pkey(&self.key)
            .cert(&self.certificate)
            .ca(chain)
            .build2(passphrase)?;
        Ok(bundle.to_der()?)
    }

    fn make(wanted: Wanted, issuer: Option<&Self>) -> Result<Self, TestError> {
        let key = match wanted.key {
            Key::Rsa2048 => PKey::from_rsa(Rsa::generate(2048)?)?,
            Key::Rsa1024 => PKey::from_rsa(Rsa::generate(1024)?)?,
            Key::Ec => {
                let curve = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1)?;
                PKey::from_ec_key(EcKey::generate(&curve)?)?
            }
        };
        let mut subject = X509Name::builder()?;
        subject.append_entry_by_nid(Nid::COMMONNAME, wanted.common_name)?;
        let subject = subject.build();
        let mut certificate = X509Builder::new()?;
        certificate.set_version(if wanted.version_1 { 0 } else { 2 })?;
        let mut serial = BigNum::new()?;
        serial.rand(120, MsbOption::MAYBE_ZERO, false)?;
        certificate.set_serial_number(&*serial.to_asn1_integer()?)?;
        certificate.set_subject_name(&subject)?;
        certificate
            .set_issuer_name(issuer.map_or(&subject, |issuer| issuer.certificate.subject_name()))?;
        certificate.set_pubkey(&key)?;
        // 2025-01-01 to 2025-02-01, or 2040-01-01 to 2041-01-01.
        let (from, to) = match wanted.valid {
            Valid::Now => (Asn1Time::days_from_now(0)?, Asn1Time::days_from_now(365)?),
            Valid::Expired => (
                Asn1Time::from_unix(1_735_689_600)?,
                Asn1Time::from_unix(1_738_368_000)?,
            ),
            Valid::NotYet => (
                Asn1Time::from_unix(2_208_988_800)?,
                Asn1Time::from_unix(2_240_611_200)?,
            ),
        };
        certificate.set_not_before(&from)?;
        certificate.set_not_after(&to)?;
        if !wanted.version_1 {
            extend(&mut certificate, wanted, issuer)?;
        }
        let digest = match wanted.signed_with {
            Digest::Sha256 => MessageDigest::sha256(),
            Digest::Sha1 => MessageDigest::sha1(),
            Digest::Md5 => MessageDigest::md5(),
        };
        certificate.sign(issuer.map_or(&key, |issuer| &issuer.key), digest)?;
        Ok(Self {
            certificate: certificate.build(),
            key,
            chain: Vec::new(),
            ocsp_response: Vec::new(),
        })
    }
}

fn extend(
    certificate: &mut X509Builder,
    wanted: Wanted,
    issuer: Option<&Certificate>,
) -> Result<(), TestError> {
    if let Some(authority) = wanted.authority {
        let mut constraints = BasicConstraints::new();
        if authority {
            constraints.critical().ca();
        }
        certificate.append_extension(constraints.build()?)?;
    }
    for (name, content) in wanted.extensions {
        let name = Asn1Object::from_str(name)?;
        let content = Asn1OctetString::new_from_bytes(content)?;
        certificate.append_extension(X509Extension::new_from_der(&name, true, &content)?)?;
    }
    if !wanted.names.is_empty() {
        let mut names = SubjectAlternativeName::new();
        for name in wanted.names {
            match name.parse::<std::net::IpAddr>() {
                Ok(_) => names.ip(name),
                Err(_) => names.dns(name),
            };
        }
        let context = certificate.x509v3_context(issuer.map(|issuer| &*issuer.certificate), None);
        let names = names.build(&context)?;
        certificate.append_extension(names)?;
    }
    if wanted.used_by != UsedBy::Anyone {
        let mut usage = ExtendedKeyUsage::new();
        match wanted.used_by {
            UsedBy::Clients => usage.client_auth(),
            UsedBy::Servers | UsedBy::Anyone => usage.server_auth(),
        };
        certificate.append_extension(usage.build()?)?;
        let mut usage = KeyUsage::new();
        usage.digital_signature().key_encipherment();
        certificate.append_extension(usage.build()?)?;
    }
    Ok(())
}

/// `content` in DER under `tag`.
pub fn tagged(tag: u8, content: &[u8]) -> Result<Vec<u8>, TestError> {
    let [high, low] = u16::try_from(content.len())?.to_be_bytes();
    let length: &[u8] = match (high, low) {
        (0, 0..=0x7f) => &[low],
        (0, _) => &[0x81, low],
        _ => &[0x82, high, low],
    };
    Ok([&[tag], length, content].concat())
}

/// A certificate of a server named `localhost`, the CA its clients are given, and what they say of
/// it if they have to refuse it.
#[derive(Debug)]
pub struct Case {
    pub kind: &'static str,
    pub certificate: Certificate,
    pub ca: Certificate,
    pub refused: Option<&'static str>,
}

/// The certificates people make themselves (#17370), and those no client may take: for the tests
/// of all that connects.
pub fn cases() -> Result<Vec<Case>, TestError> {
    let of_localhost = |wanted| Wanted {
        common_name: "localhost",
        ..wanted
    };
    let good = Wanted {
        names: &["localhost"],
        ..of_localhost(Wanted::default())
    };
    let expired = Wanted {
        valid: Valid::Expired,
        ..good
    };
    let elsewhere = Wanted {
        names: &["other.example.com"],
        ..good
    };
    let for_clients = Wanted {
        used_by: UsedBy::Clients,
        ..good
    };
    let ca = Certificate::self_signed(Wanted::authority("Internal CA"))?;
    let expired_ca = Certificate::self_signed(Wanted {
        valid: Valid::Expired,
        ..Wanted::authority("Expired CA")
    })?;
    let no_ca = Certificate::self_signed(Wanted {
        authority: Some(false),
        ..Wanted::authority("No CA")
    })?;
    let other = Certificate::self_signed(Wanted::authority("Other CA"))?;
    let own = Certificate::self_signed(of_localhost(Wanted::plain_self_signed()))?;
    let version_1 = ca.sign(of_localhost(Wanted::version_1()))?;
    let common_name = ca.sign(of_localhost(Wanted::common_name_only()))?;
    let case = |kind, certificate, ca: &Certificate, refused| Case {
        kind,
        certificate,
        ca: ca.clone(),
        refused,
    };
    Ok(vec![
        case("self-signed, given as its own CA", own.clone(), &own, None),
        case("X.509 version 1", version_1, &ca, None),
        case("its name in the Common Name alone", common_name, &ca, None),
        case("its name in subjectAltName", ca.sign(good)?, &ca, None),
        case(
            "of another CA",
            ca.sign(good)?,
            &other,
            Some("unable to verify the first certificate"),
        ),
        case(
            "for another name",
            ca.sign(elsewhere)?,
            &ca,
            Some("Host: localhost. is not in the cert's altnames"),
        ),
        case(
            "expired",
            ca.sign(expired)?,
            &ca,
            Some("certificate has expired"),
        ),
        case(
            "under an expired CA",
            expired_ca.sign(good)?,
            &expired_ca,
            Some("certificate has expired"),
        ),
        case(
            "under a CA that is not marked as one",
            no_ca.sign(good)?,
            &no_ca,
            Some("unsuitable certificate purpose"),
        ),
        case(
            "for clients",
            ca.sign(for_clients)?,
            &ca,
            Some("unsuitable certificate purpose"),
        ),
    ])
}

/// What a server speaks. Its own security level is 0, so that a refusal is the client's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaks {
    Tls13,
    /// TLS 1.2 with the ciphers of an OpenSSL cipher list.
    Tls12(&'static str),
    /// TLS 1.2 with DHE, over the group of RFC 2409 or 3526 with so many bits. A client that
    /// offers a group of RFC 7919 (`ffdhe2048`), as all do by default, gets that one.
    Dhe(i32),
    /// TLS 1.2 for a client that offers DHE. MySQL 5.7 has no elliptic curve where Oracle builds
    /// it, and turns the others away. (OpenSSL 1.0.2 then takes MySQL's group for DHE. OpenSSL 4
    /// takes none that the client does not name, so here ECDHE is used.)
    MySql57,
    /// TLS 1.2 with one group for the key exchange, as OpenSSL names it.
    Group12(&'static str),
    /// TLS 1.3 with one group.
    Group13(&'static str),
    /// TLS 1.2 with one kind of signature, as OpenSSL names it (`RSA+SHA1`).
    Signature(&'static str),
    Tls11,
    Tls10,
    /// Everything OpenSSL can do.
    Anything,
    /// TLS 1.3 for HTTP/2 alone (ALPN `h2`). The others prefer HTTP/1.1.
    Http2,
}

/// A TLS 1.2 server with ECDHE and a cipher in CBC mode alone, as a Windows Server of 2012 is.
pub const ECDHE_CBC: Speaks = Speaks::Tls12("ECDHE-RSA-AES256-SHA384");
/// A TLS 1.2 server that knows the RSA key exchange alone.
pub const RSA_KEY_EXCHANGE: Speaks = Speaks::Tls12("AES256-GCM-SHA384");

impl Speaks {
    /// The five kinds a site can be of (#17371), and the cipher each ends up with.
    pub const SITES: [(Self, &'static str); 5] = [
        (Self::Tls13, "TLS_AES_256_GCM_SHA384"),
        (
            Self::Tls12("ECDHE-RSA-AES128-GCM-SHA256"),
            "ECDHE-RSA-AES128-GCM-SHA256",
        ),
        (ECDHE_CBC, "ECDHE-RSA-AES256-SHA384"),
        (RSA_KEY_EXCHANGE, "AES256-GCM-SHA384"),
        (Self::Dhe(2048), "DHE-RSA-AES256-GCM-SHA384"),
    ];

    /// OpenSSL's side of a server that speaks so and shows `certificate`. With `clients`, it
    /// takes only a client whose certificate that authority signed.
    pub fn server(
        self,
        certificate: &Certificate,
        clients: Option<&Certificate>,
    ) -> Result<SslContext, TestError> {
        let mut server = SslContext::builder(SslMethod::tls_server())?;
        server.set_security_level(0);
        let (from, to) = match self {
            Self::Tls13 | Self::Group13(_) | Self::Http2 => {
                (SslVersion::TLS1_3, SslVersion::TLS1_3)
            }
            Self::Tls12(_)
            | Self::Dhe(_)
            | Self::MySql57
            | Self::Group12(_)
            | Self::Signature(_) => (SslVersion::TLS1_2, SslVersion::TLS1_2),
            Self::Tls11 => (SslVersion::TLS1_1, SslVersion::TLS1_1),
            Self::Tls10 => (SslVersion::TLS1, SslVersion::TLS1),
            Self::Anything => (SslVersion::TLS1, SslVersion::TLS1_3),
        };
        server.set_min_proto_version(Some(from))?;
        server.set_max_proto_version(Some(to))?;
        server.set_cipher_list(match self {
            Self::Tls12(ciphers) => ciphers,
            Self::Dhe(_) => "DHE-RSA-AES256-GCM-SHA384",
            Self::MySql57 | Self::Group12(_) | Self::Signature(_) => "ECDHE-RSA-AES128-GCM-SHA256",
            _ => "ALL:@SECLEVEL=0",
        })?;
        if let Self::Group12(group) | Self::Group13(group) = self {
            server.set_groups_list(group)?;
        }
        if let Self::Signature(signature) = self {
            server.set_sigalgs_list(signature)?;
        }
        if self == Self::MySql57 {
            server.set_client_hello_callback(|client, alert| {
                // Two bytes a cipher: DHE with RSA, AES-128 in GCM mode and SHA-256.
                let offered = client.client_hello_ciphers().unwrap_or_default();
                if offered.chunks(2).any(|cipher| cipher == [0x00, 0x9e]) {
                    return Ok(ClientHelloResponse::SUCCESS);
                }
                *alert = SslAlert::HANDSHAKE_FAILURE;
                Err(ErrorStack::get())
            });
        }
        let prime = match self {
            Self::Dhe(1024) => BigNum::get_rfc2409_prime_1024()?,
            Self::Dhe(1536) => BigNum::get_rfc3526_prime_1536()?,
            _ => BigNum::get_rfc3526_prime_2048()?,
        };
        server.set_tmp_dh(&*Dh::from_pqg(prime, None, BigNum::from_u32(2)?)?)?;
        server.set_certificate(&certificate.certificate)?;
        for issuer in &certificate.chain {
            server.add_extra_chain_cert(issuer.clone())?;
        }
        server.set_private_key(&certificate.key)?;
        let protocols: &[u8] = match self {
            Self::Http2 => b"\x02h2",
            _ => b"\x08http/1.1\x02h2",
        };
        server.set_alpn_select_callback(move |_, offered| {
            select_next_proto(protocols, offered).ok_or(AlpnError::NOACK)
        });
        server.set_options(SslOptions::NO_TICKET);
        let response = certificate.ocsp_response.clone();
        if !response.is_empty() {
            server.set_status_callback(move |ssl| {
                ssl.set_ocsp_status(&response)?;
                Ok(true)
            })?;
        }
        if let Some(authority) = clients {
            let mut store = X509StoreBuilder::new()?;
            store.add_cert(authority.certificate.clone())?;
            server.set_verify_cert_store(store.build())?;
            server.set_verify(SslVerifyMode::PEER | SslVerifyMode::FAIL_IF_NO_PEER_CERT);
        }
        Ok(server.build())
    }
}

/// The server's handshake on `stream`, by the rules of `server` (see [`Speaks::server`]).
pub async fn accept<S>(server: &SslContext, stream: S) -> Result<SslStream<S>, TestError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut stream = SslStream::new(Ssl::new(server)?, stream)?;
    Pin::new(&mut stream).accept().await?;
    Ok(stream)
}

/// A server on 127.0.0.1. It ends when it is dropped.
#[derive(Debug)]
pub struct Server {
    pub address: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    /// Hands every connection to `serve`, each in a task of its own.
    pub async fn start<F, D>(serve: F) -> Result<Self, TestError>
    where
        F: Fn(TcpStream) -> D + Send + 'static,
        D: Future<Output = ()> + Send + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream));
            }
        });
        Ok(Self { address, task })
    }

    /// A TLS server that reads one request and answers every one with `answer`.
    pub async fn answering(
        server: SslContext,
        answer: impl Into<Vec<u8>>,
    ) -> Result<Self, TestError> {
        let answer: Vec<u8> = answer.into();
        Self::start(move |stream| {
            let (server, answer) = (server.clone(), answer.clone());
            async move {
                if let Ok(mut stream) = accept(&server, stream).await {
                    let mut request = [0; 4096];
                    let _ = stream.read(&mut request).await;
                    let _ = stream.write_all(&answer).await;
                    let _ = stream.shutdown().await;
                }
            }
        })
        .await
    }

    /// The port it listens on.
    pub fn port(&self) -> u16 {
        self.address.port()
    }
}

/// What the servers of [`postgres_over_tls`] and [`mysql_over_tls`] say to a client that got
/// through TLS.
pub const NO_USER_IS_LET_IN: &str = "no user is let in";

/// A PostgreSQL on 127.0.0.1 that speaks TLS as `speaks` says, shows `certificate`, and lets no
/// user in. With `clients`, it takes only a client whose certificate that authority signed.
pub async fn postgres_over_tls(
    speaks: Speaks,
    certificate: &Certificate,
    clients: Option<&Certificate>,
) -> Result<Server, TestError> {
    let fields = format!("SFATAL\0VFATAL\0C28000\0M{NO_USER_IS_LET_IN}\0\0");
    let length = u32::try_from(fields.len() + 4)?.to_be_bytes();
    let refusal = [&b"E"[..], &length, fields.as_bytes()].concat();
    // The client's request for TLS, and the yes to it.
    let database = Refusing {
        greeting: Vec::new(),
        request: 8,
        yes: b"S",
        refusal,
    };
    database.start(speaks.server(certificate, clients)?).await
}

/// The same of a MySQL.
pub async fn mysql_over_tls(
    speaks: Speaks,
    certificate: &Certificate,
    clients: Option<&Certificate>,
) -> Result<Server, TestError> {
    /// The packet with this number of a conversation.
    fn packet(number: u8, content: &[u8]) -> Result<Vec<u8>, TestError> {
        let [low, middle, high, _] = u32::try_from(content.len())?.to_le_bytes();
        Ok([&[low, middle, high, number], content].concat())
    }
    // Its version, the connection's number and the first half of what a password is mixed with,
    // then what the server can do (0x0800 is TLS), and the other half.
    let greeting = [
        &b"\n8.4.0\0\x01\0\0\0abcdefgh\0"[..],
        &(0xa20f_u16 | 0x0800).to_le_bytes(),
        &[45, 2, 0],
        &0x010e_u16.to_le_bytes(),
        &[21],
        &[0; 10],
        b"ijklmnopqrst\0caching_sha2_password\0",
    ];
    let refusal = [
        &[0xff][..],
        &1045_u16.to_le_bytes(),
        b"#28000",
        NO_USER_IS_LET_IN.as_bytes(),
    ];
    let database = Refusing {
        greeting: packet(0, &greeting.concat())?,
        request: 36,
        yes: b"",
        refusal: packet(3, &refusal.concat())?,
    };
    database.start(speaks.server(certificate, clients)?).await
}

/// A database that takes TLS and refuses every login.
struct Refusing {
    greeting: Vec<u8>,
    /// How long a client's request for TLS is.
    request: usize,
    yes: &'static [u8],
    refusal: Vec<u8>,
}

impl Refusing {
    async fn start(self, context: SslContext) -> Result<Server, TestError> {
        let database = Arc::new(self);
        Server::start(move |mut stream| {
            let (database, context) = (Arc::clone(&database), context.clone());
            async move {
                let mut request = vec![0; database.request];
                if stream.write_all(&database.greeting).await.is_err()
                    || stream.read_exact(&mut request).await.is_err()
                    || stream.write_all(database.yes).await.is_err()
                {
                    return;
                }
                let Ok(mut stream) = accept(&context, stream).await else {
                    return;
                };
                let _ = stream.read(&mut [0; 1024]).await;
                let _ = stream.write_all(&database.refusal).await;
                let _ = stream.shutdown().await;
            }
        })
        .await
    }
}
