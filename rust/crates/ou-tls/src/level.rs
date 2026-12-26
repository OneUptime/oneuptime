//! What a connection offers and accepts at least: Node 26's own settings, measured against
//! servers of every kind.

use openssl::error::ErrorStack;
use openssl::ssl::{SslContext, SslMethod, SslMode, SslOptions, SslVersion};
use openssl::x509::store::X509StoreBuilder;
use openssl::x509::verify::X509VerifyFlags;
use openssl::x509::X509;

/// Node's `tls.DEFAULT_CIPHERS`, those of TLS 1.2.
pub(crate) const CIPHERS: &str = "ECDHE-RSA-AES128-GCM-SHA256:ECDHE-ECDSA-AES128-GCM-SHA256:\
    ECDHE-RSA-AES256-GCM-SHA384:ECDHE-ECDSA-AES256-GCM-SHA384:DHE-RSA-AES128-GCM-SHA256:\
    ECDHE-RSA-AES128-SHA256:DHE-RSA-AES128-SHA256:ECDHE-RSA-AES256-SHA384:\
    DHE-RSA-AES256-SHA384:ECDHE-RSA-AES256-SHA256:DHE-RSA-AES256-SHA256:HIGH:!aNULL:!eNULL:\
    !EXPORT:!DES:!RC4:!MD5:!PSK:!SRP:!CAMELLIA";

/// Node's `tls.DEFAULT_CIPHERS`, those of TLS 1.3.
pub(crate) const CIPHERS_TLS13: &str =
    "TLS_AES_256_GCM_SHA384:TLS_CHACHA20_POLY1305_SHA256:TLS_AES_128_GCM_SHA256";

/// OpenSSL's scale of 0 to 5. At 2, RSA and Diffie-Hellman keys have at least 2048 bits, and a
/// trusted certificate is not signed with SHA-1 or MD5.
const SECURITY_LEVEL: u32 = 2;

/// The key exchanges, and which two a client sends a key for (`*`).
pub(crate) const GROUPS: &str =
    "?*X25519MLKEM768 / ?*X25519:?secp256r1 / ?X448:?secp384r1:?secp521r1 / \
    ?ffdhe2048:?ffdhe3072";

/// `SSL_OP_LEGACY_SERVER_CONNECT`, which the openssl crate has no name for: a server that knows
/// nothing of RFC 5746 (secure renegotiation) is reached. Node refused it; the server before
/// this one, on rustls, never looked.
const LEGACY_SERVER_CONNECT: SslOptions = SslOptions::from_bits_retain(1 << 2);

/// What all connections that trust `roots` and offer `groups` share.
pub(crate) fn context(roots: &[X509], groups: &str) -> Result<SslContext, ErrorStack> {
    let mut store = X509StoreBuilder::new()?;
    for root in roots {
        store.add_cert(root.clone())?;
    }
    // A certificate in the list is trusted for itself, whoever signed it.
    store.set_flags(X509VerifyFlags::PARTIAL_CHAIN)?;

    let mut context = SslContext::builder(SslMethod::tls_client())?;
    // Each of these is set here, so that no OpenSSL configuration file changes it.
    context.set_security_level(SECURITY_LEVEL);
    context.set_min_proto_version(Some(SslVersion::TLS1_2))?;
    context.set_max_proto_version(Some(SslVersion::TLS1_3))?;
    context.set_cipher_list(CIPHERS)?;
    context.set_ciphersuites(CIPHERS_TLS13)?;
    context.set_groups_list(groups)?;
    context.set_options(
        // A server that closes without saying so ends the answer, as it did for Node.
        SslOptions::IGNORE_UNEXPECTED_EOF | SslOptions::NO_COMPRESSION | LEGACY_SERVER_CONNECT,
    );
    context.set_mode(
        SslMode::AUTO_RETRY
            | SslMode::ACCEPT_MOVING_WRITE_BUFFER
            | SslMode::ENABLE_PARTIAL_WRITE
            | SslMode::RELEASE_BUFFERS,
    );
    context.set_cert_store(store.build());
    Ok(context.build())
}

#[cfg(test)]
mod tests {
    /// OpenSSL's security releases of 1 December 2026 are 4.0.4 and 4.1.1. The crate that
    /// carries 4.1.0 has a higher number than the one with 4.0.4, so an update of the lock file
    /// could lose the fixes.
    #[test]
    fn openssl_has_the_fixes_of_december_2026() {
        let number = openssl::version::number();
        let version = (number >> 28, (number >> 20) & 0xff, (number >> 4) & 0xff);
        let is_fixed = version >= (4, 1, 1) || ((4, 0, 4)..(4, 1, 0)).contains(&version);
        assert!(is_fixed, "{}", openssl::version::version());
    }
}
