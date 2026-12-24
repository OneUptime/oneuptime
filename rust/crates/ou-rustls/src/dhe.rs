//! The key exchange DHE, for MySQL 5.7. Oracle builds it with OpenSSL 1.0.2, where a server has no
//! elliptic curve unless it asks for one, and MySQL does not. rustls knows the messages of DHE.
//! The suites and the group come from here.

use crypto_bigint::modular::{FixedMontyForm, FixedMontyParams};
use crypto_bigint::{Odd, U2048, U256};
use rustls::crypto::aws_lc_rs::{self, cipher_suite};
use rustls::crypto::{ActiveKeyExchange, KeyExchangeAlgorithm, SharedSecret, SupportedKxGroup};
use rustls::ffdhe_groups::FfdheGroup;
use rustls::{
    CipherSuite, CipherSuiteCommon, Error, NamedGroup, PeerMisbehaved, ProtocolVersion,
    SupportedCipherSuite, Tls12CipherSuite,
};
use std::sync::LazyLock;

/// The prime of the one group MySQL 5.7 has, which is built in. It is a safe one: half of it is
/// a prime as well.
const PRIME: Odd<U2048> = Odd::<U2048>::from_be_hex(
    "8a5dfac066764e61facac037575c6d3f830aa1f5f1e67f3cc6afda8b26e61a74\
     5e64cbe208f109e3afbb54292d97f459e626831f55cd1b5755426ce7b7da6ed8\
     6deeb14fa4d7f541e1b40be19816e2ed16cf187d3f25c38259bdf48f57ca3e19\
     e4f544e0cc80b31091180d64590a43f7fcca01e81404f2cda92a3cf3a52a83d8\
     669fc92cc94f44055e5e0047220ae6b087a5743be4a3fc2ddc49f2e1800d0671\
     7a773aa966703bba8d2e605a39f72dd3f553476e57130187f9de4d2092bed71e\
     e0200c60c8ca35587d3f59eefb677d647d8e776c61448a8c4df012d4a4ea1775\
     66496ccf1428c69a3c71fdb83a6ce3a3a6065aa6f07a0015a55a6466000585b7",
);
/// The number whose powers the group consists of.
const BASE: u8 = 5;
/// The group has no number of its own. This is one of those left for private use (RFC 7919).
const NAME: NamedGroup = NamedGroup::Unknown(0x01fc);

/// How many bytes a key has.
const BYTES: usize = U2048::BYTES;

static PRIMES_BYTES: LazyLock<Vec<u8>> = LazyLock::new(|| bytes(&PRIME));
static PARAMETERS: LazyLock<FixedMontyParams<{ U2048::LIMBS }>> =
    LazyLock::new(|| FixedMontyParams::new_vartime(PRIME));

/// The suites of rustls with curves that such a server has without, the stronger first.
static SUITES: LazyLock<Vec<Tls12CipherSuite>> = LazyLock::new(|| {
    [
        (
            &cipher_suite::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384,
            CipherSuite::TLS_DHE_RSA_WITH_AES_256_GCM_SHA384,
        ),
        (
            &cipher_suite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256,
            CipherSuite::TLS_DHE_RSA_WITH_AES_128_GCM_SHA256,
        ),
    ]
    .into_iter()
    .filter_map(|(with_curves, suite)| match with_curves {
        SupportedCipherSuite::Tls12(with_curves) => Some(Tls12CipherSuite {
            common: CipherSuiteCommon {
                suite,
                ..with_curves.common
            },
            kx: KeyExchangeAlgorithm::DHE,
            ..**with_curves
        }),
        SupportedCipherSuite::Tls13(_) => None,
    })
    .collect()
});

/// The suites with this key exchange.
pub(crate) fn suites() -> impl Iterator<Item = SupportedCipherSuite> {
    SUITES.iter().map(SupportedCipherSuite::Tls12)
}

/// The group of MySQL 5.7.
#[derive(Debug)]
pub(crate) struct OfMySql;

impl SupportedKxGroup for OfMySql {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        let mut secret = [0; U256::BYTES];
        let random = aws_lc_rs::default_provider().secure_random;
        random.fill(&mut secret)?;
        let secret = U256::from_be_slice(&secret);
        let public = power(&U2048::from_u8(BASE), &secret);
        Ok(Box::new(Exchange { secret, public }))
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        Some(group())
    }

    fn name(&self) -> NamedGroup {
        NAME
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_2
    }
}

/// An exchange that waits for the server's key.
struct Exchange {
    secret: U256,
    public: Vec<u8>,
}

impl ActiveKeyExchange for Exchange {
    fn complete(self: Box<Self>, key: &[u8]) -> Result<SharedSecret, Error> {
        let key = read(key).ok_or(PeerMisbehaved::InvalidKeyShare)?;
        Ok(power(&key, &self.secret).as_slice().into())
    }

    fn pub_key(&self) -> &[u8] {
        &self.public
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        Some(group())
    }

    fn group(&self) -> NamedGroup {
        NAME
    }
}

fn group() -> FfdheGroup<'static> {
    FfdheGroup {
        p: &PRIMES_BYTES,
        g: &[BASE],
    }
}

/// The key a server sent. `None` where it is none: as great as the prime, or one of those with
/// which every secret comes out the same.
fn read(key: &[u8]) -> Option<U2048> {
    let mut padded = [0; BYTES];
    let start = BYTES.checked_sub(key.len())?;
    padded.get_mut(start..)?.copy_from_slice(key);
    let key = U2048::from_be_slice(&padded);
    let last = PRIME.as_ref().wrapping_sub(&U2048::ONE);
    (key > U2048::ONE && key < last).then_some(key)
}

/// `base` to the power of `secret` in the group, with its leading zeros. The time it takes does
/// not depend on the secret.
fn power(base: &U2048, secret: &U256) -> Vec<u8> {
    let base = FixedMontyForm::new(base, &PARAMETERS);
    bytes(&base.pow(secret).retrieve())
}

fn bytes(number: &U2048) -> Vec<u8> {
    number.to_be_bytes().as_ref().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Connector, Options, Roots};
    use openssl::bn::BigNum;
    use openssl::dh::Dh;
    use ou_tls::testing::{Certificate, TestError, Wanted, HOST};
    use rustls::crypto::CryptoProvider;
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use rustls::version::TLS12;
    use std::sync::Arc;
    use tokio::io::{duplex, AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::TlsAcceptor;

    /// The group as MySQL 5.7.44 sends it.
    const OF_MYSQL_5_7: &str = "\
-----BEGIN DH PARAMETERS-----
MIIBCAKCAQEAil36wGZ2TmH6ysA3V1xtP4MKofXx5n88xq/aiybmGnReZMviCPEJ
46+7VCktl/RZ5iaDH1XNG1dVQmznt9pu2G3usU+k1/VB4bQL4ZgW4u0Wzxh9PyXD
glm99I9Xyj4Z5PVE4MyAsxCRGA1kWQpD9/zKAegUBPLNqSo886Uqg9hmn8ksyU9E
BV5eAEciCuawh6V0O+Sj/C3cSfLhgA0GcXp3OqlmcDu6jS5gWjn3LdP1U0duVxMB
h/neTSCSvtce4CAMYMjKNVh9P1nu+2d9ZH2Od2xhRIqMTfAS1KTqF3VmSWzPFCjG
mjxx/bg6bOOjpgZapvB6ABWlWmRmAAWFtwIBBQ==
-----END DH PARAMETERS-----
";

    /// The group is MySQL's, and OpenSSL makes the same secret of the two keys.
    #[test]
    fn openssl_comes_to_the_same_secret() -> Result<(), TestError> {
        let group = Dh::params_from_pem(OF_MYSQL_5_7.as_bytes())?;
        assert_eq!(group.prime_p().to_vec(), bytes(&PRIME));
        assert_eq!(group.generator().to_vec(), [BASE]);
        let theirs = group.generate_key()?;
        let ours = OfMySql.start()?;
        let secret = theirs.compute_key(&*BigNum::from_slice(ours.pub_key())?)?;
        let key = theirs.public_key().to_vec();
        let came = ours.complete_for_tls_version(&key, &TLS12)?;
        assert_eq!(came.secret_bytes(), secret);
        Ok(())
    }

    /// A server that knows this key exchange alone is reached with each of the two suites.
    #[tokio::test]
    async fn a_server_without_curves_is_reached() -> Result<(), TestError> {
        let own = Certificate::self_signed(Wanted::default())?;
        let options = Options {
            mysql: true,
            ..Options::default()
        };
        let client = Connector::new(&Roots::of_pem(own.pem()?.as_bytes()), options)?;
        for suite in suites() {
            let provider = CryptoProvider {
                cipher_suites: vec![suite],
                kx_groups: vec![&OfMySql],
                ..aws_lc_rs::default_provider()
            };
            let chain = vec![CertificateDer::from(own.der()?)];
            let key = PrivateKeyDer::from_pem_slice(own.key_pem()?.as_bytes())?;
            let server = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
                .with_protocol_versions(&[&TLS12])?
                .with_no_client_auth()
                .with_single_cert(chain, key)?;
            let server = TlsAcceptor::from(Arc::new(server));
            let (here, there) = duplex(16 * 1024);
            let (client, server) = tokio::join!(client.connect(HOST, here), server.accept(there));
            let (mut client, mut server) = (client?, server?);
            server.write_all(b"ready").await?;
            server.flush().await?;
            let mut said = [0; 5];
            client.read_exact(&mut said).await?;
            assert_eq!(&said, b"ready");
        }
        Ok(())
    }

    /// TLS 1.2 leaves the leading zeros of a secret out (RFC 5246, 8.1.2). A key can come
    /// without its own.
    #[test]
    fn leading_zeros_do_not_change_a_secret() -> Result<(), Error> {
        let exchange = || {
            Box::new(Exchange {
                secret: U256::from_u8(2),
                public: Vec::new(),
            })
        };
        for key in [vec![5], [vec![0; BYTES - 1], vec![5]].concat()] {
            let padded = exchange().complete(&key)?;
            let expected = [vec![0; BYTES - 1], vec![25]].concat();
            assert_eq!(padded.secret_bytes(), expected);
            let stripped = exchange().complete_for_tls_version(&key, &TLS12)?;
            assert_eq!(stripped.secret_bytes(), [25]);
        }
        Ok(())
    }

    #[test]
    fn a_key_that_makes_no_secret_is_refused() {
        let less = |by: u8| bytes(&PRIME.as_ref().wrapping_sub(&U2048::from_u8(by)));
        assert!(read(&less(2)).is_some());
        for key in [
            vec![],
            vec![0],
            vec![1],
            less(1),
            less(0),
            vec![0xff; BYTES],
            vec![1; BYTES + 1],
        ] {
            assert!(read(&key).is_none(), "{key:?}");
        }
    }
}
