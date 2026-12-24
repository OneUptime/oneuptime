//! The certificate a client shows a server that asks for one.

use crate::der::{self, elements, number};
use crate::error::TlsError;
use crate::options::without_nul;
use crate::roots::read_pem;
use openssl::ec::EcKey;
use openssl::error::ErrorStack;
use openssl::pkcs12::Pkcs12;
use openssl::pkey::{Id, PKey, Private};
use openssl::rsa::Rsa;
use openssl::ssl::SslRef;
use openssl::x509::X509;
use std::fmt;

// Customers give keys as well, and nothing ends what OpenSSL computes for one. So each of these
// ends it before it begins.

/// The most rounds of hashing a passphrase goes through. The key says how many.
const MOST_ROUNDS: u64 = 1_000_000;
/// The most bytes of a key OpenSSL reads without computing anything: RSA's with 8192 bits take
/// 4700.
const MOST_BYTES: usize = 5_250;
/// The most bytes of any other, and of an encrypted one, which may be any other: RSA's with 4096
/// bits take 2500. OpenSSL computes the public half of a DSA key while it reads it. That takes
/// half a second for one as long as this, and 25 for one four times as long.
const MOST_BYTES_OF_OTHERS: usize = 2_600;
/// The most bits RSA signs with.
const MOST_BITS: u32 = 8_192;

// The kinds of private keys in PEM, by their headings. The last two are from before PKCS#8.
const PKCS8: &str = "PRIVATE KEY";
const PKCS8_ENCRYPTED: &str = "ENCRYPTED PRIVATE KEY";
const RSA: &str = "RSA PRIVATE KEY";
const EC: &str = "EC PRIVATE KEY";
const KINDS: [&str; 4] = [PKCS8, PKCS8_ENCRYPTED, RSA, EC];

/// A client's certificate, those that lead from it to its authority, and its private key.
#[derive(Clone)]
pub struct Identity {
    certificate: X509,
    chain: Vec<X509>,
    key: PKey<Private>,
}

impl fmt::Debug for Identity {
    /// Says that there is one, never what it is.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Identity")
    }
}

impl Identity {
    /// The certificates of the PEM text `certificates`, the client's own first, and the first
    /// private key of the PEM text `key`, which `passphrase` opens if it is encrypted.
    pub fn from_pem(
        certificates: &[u8],
        key: &[u8],
        passphrase: Option<&str>,
    ) -> Result<Self, TlsError> {
        let (mut chain, unread) = read_pem(certificates);
        if let Some(reason) = unread {
            return Err(TlsError::Setup(reason));
        }
        if chain.is_empty() {
            return Err(TlsError::Setup(
                "the client's certificate is not in PEM".to_string(),
            ));
        }
        Ok(Self {
            certificate: chain.remove(0),
            chain,
            key: private_key(key, passphrase)?,
        })
    }

    /// The certificate, chain and key of a PKCS#12 bundle (`.p12`, `.pfx`). For a bundle of the
    /// operator's own: how many rounds of hashing one asks for can hide in what is encrypted.
    pub fn from_pkcs12(bundle: &[u8], passphrase: &str) -> Result<Self, TlsError> {
        without_nul(passphrase)?;
        let read = Pkcs12::from_der(bundle)
            .and_then(|bundle| bundle.parse2(passphrase))
            .map_err(|errors| setup(&errors))?;
        let (Some(certificate), Some(key)) = (read.cert, read.pkey) else {
            return Err(TlsError::Setup(
                "the PKCS#12 bundle holds no certificate with its key".to_string(),
            ));
        };
        let chain = read.ca.into_iter().flatten().collect();
        Ok(Self {
            certificate,
            chain,
            key,
        })
    }

    pub(crate) fn show(&self, ssl: &mut SslRef) -> Result<(), ErrorStack> {
        ssl.set_certificate(&self.certificate)?;
        for certificate in &self.chain {
            ssl.add_chain_cert(certificate.clone())?;
        }
        ssl.set_private_key(&self.key)
    }
}

fn setup(errors: &ErrorStack) -> TlsError {
    TlsError::of_setup(errors)
}

/// The first private key of the PEM text `pem`, which `passphrase` opens if it is encrypted.
fn private_key(pem: &[u8], passphrase: Option<&str>) -> Result<PKey<Private>, TlsError> {
    let pem = String::from_utf8_lossy(pem);
    let (kind, body) = pem
        .split("-----BEGIN ")
        .skip(1)
        .find_map(|block| {
            let (kind, rest) = block.split_once("-----")?;
            let kind = KINDS.into_iter().find(|known| *known == kind)?;
            Some((kind, rest.split("-----").next()?))
        })
        .ok_or_else(|| TlsError::Setup("there is no private key in PEM".to_string()))?;
    // An old kind says in lines of their own above the key that it is encrypted.
    let key = match kind == PKCS8_ENCRYPTED || body.contains(':') {
        true => opened(kind, body, passphrase)?,
        false => plain(kind, body)?,
    };
    if [Id::RSA, Id::RSA_PSS].contains(&key.id()) && key.bits() > MOST_BITS {
        return Err(too_long());
    }
    Ok(key)
}

/// The key of `body`, the lines of a PEM block of the kind `kind` that is not encrypted.
///
/// OpenSSL would try other kinds too than the one the heading names. So it is told the kind.
fn plain(kind: &str, body: &str) -> Result<PKey<Private>, TlsError> {
    /// Those it reads without computing anything (OIDs): RSA, RSA-PSS, and what ML-DSA's three
    /// begin with.
    const QUICK: [&[u8]; 3] = [
        &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1],
        &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 10],
        &[0x60, 0x86, 0x48, 1, 0x65, 3, 4, 3],
    ];
    let key = der::of_base64(body).ok_or_else(unreadable)?;
    let is_quick = match kind {
        RSA => true,
        EC => false,
        _ => {
            let elements = elements(&key).ok_or_else(unreadable)?;
            let algorithm = elements.iter().find(|(tag, _)| *tag == der::NAME);
            algorithm.is_some_and(|(_, name)| QUICK.iter().any(|quick| name.starts_with(quick)))
        }
    };
    let most = if is_quick {
        MOST_BYTES
    } else {
        MOST_BYTES_OF_OTHERS
    };
    if key.len() > most {
        return Err(too_long());
    }
    match kind {
        RSA => Rsa::private_key_from_der(&key).and_then(PKey::from_rsa),
        EC => EcKey::private_key_from_der(&key).and_then(PKey::from_ec_key),
        _ => PKey::private_key_from_pkcs8(&key),
    }
    .map_err(|errors| setup(&errors))
}

/// The key of `body`, the lines of a PEM block of the kind `kind` that `passphrase` opens.
fn opened(kind: &str, body: &str, passphrase: Option<&str>) -> Result<PKey<Private>, TlsError> {
    // Four characters hold three bytes.
    let characters: usize = body.split_whitespace().map(str::len).sum();
    if characters / 4 * 3 > MOST_BYTES_OF_OTHERS {
        return Err(too_long());
    }
    // Without an answer here OpenSSL would ask for the passphrase at the terminal.
    let answer = |buffer: &mut [u8]| {
        let passphrase = passphrase.unwrap_or_default().as_bytes();
        let Some(place) = buffer.get_mut(..passphrase.len()) else {
            return Err(ErrorStack::get());
        };
        place.copy_from_slice(passphrase);
        Ok(passphrase.len())
    };
    let key = match kind {
        PKCS8_ENCRYPTED => {
            let key = der::of_base64(body).ok_or_else(unreadable)?;
            bounded(&key)?;
            PKey::private_key_from_pkcs8_callback(&key, answer)
        }
        // In the old kinds a passphrase goes through one round.
        RSA | EC => {
            let pem = format!("-----BEGIN {kind}-----{body}-----END {kind}-----\n");
            PKey::private_key_from_pem_callback(pem.as_bytes(), answer)
        }
        _ => return Err(unreadable()),
    };
    key.map_err(|errors| match passphrase {
        None => {
            TlsError::Setup("the private key is encrypted and needs its passphrase".to_string())
        }
        Some(_) => setup(&errors),
    })
}

fn unreadable() -> TlsError {
    TlsError::Setup("the private key cannot be read".to_string())
}

fn too_long() -> TlsError {
    TlsError::Setup(
        "the private key is too long: one of RSA has up to 8192 bits, and up to 4096 if it is \
         encrypted"
            .to_string(),
    )
}

/// Refuses `key`, an encrypted one, if its passphrase goes through more than [`MOST_ROUNDS`].
fn bounded(key: &[u8]) -> Result<(), TlsError> {
    let rounds = rounds(key).ok_or_else(unreadable)?;
    if rounds > MOST_ROUNDS {
        return Err(TlsError::Setup(format!(
            "the private key's passphrase goes through {rounds} rounds of hashing, and \
             {MOST_ROUNDS} are the most there may be"
        )));
    }
    Ok(())
}

/// How many rounds of hashing the passphrase of `key`, an encrypted one, goes through at most.
/// `None` where it does not say.
fn rounds(key: &[u8]) -> Option<u64> {
    /// The name (OID) of scrypt, whose rounds are the product of its first three numbers. The
    /// one after them is no part of it. All other kinds name their rounds, and have no other
    /// number that counts.
    const SCRYPT: &[u8] = &[0x2b, 6, 1, 4, 1, 0xda, 0x47, 4, 11];
    let elements = elements(key)?;
    let numbers = (elements.iter())
        .filter(|(tag, _)| *tag == der::INTEGER)
        .map(|(_, bytes)| number(bytes));
    match elements.contains(&(der::NAME, SCRYPT)) {
        true => numbers
            .take(3)
            .map(|number| number.max(1))
            .reduce(u64::saturating_mul),
        false => numbers.max(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Identity, MOST_BYTES_OF_OTHERS, MOST_ROUNDS};
    use crate::testing::{tagged, Certificate, TestError, Wanted};
    use openssl::base64::encode_block;

    const NUMBER: u8 = 2;
    const OCTETS: u8 = 4;
    const NOTHING: u8 = 5;
    const NAME: u8 = 6;
    const LIST: u8 = 0x30;
    const PBKDF2: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 5, 12];
    const SCRYPT: &[u8] = &[0x2b, 6, 1, 4, 1, 0xda, 0x47, 4, 11];

    fn list(parts: &[Vec<u8>]) -> Result<Vec<u8>, TestError> {
        tagged(LIST, &parts.concat())
    }

    /// A key encrypted with AES-256-CBC (PBES2) whose passphrase goes through `function`, which
    /// has `salt` and `numbers`.
    fn encrypted(function: &[u8], salt: Vec<u8>, numbers: &[u32]) -> Result<Vec<u8>, TestError> {
        const PBES2: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 5, 13];
        const AES_256_CBC: &[u8] = &[0x60, 0x86, 0x48, 1, 0x65, 3, 4, 1, 42];
        let mut settings = vec![salt];
        for number in numbers {
            let mut bytes = number.to_be_bytes().to_vec();
            // As short as it can be, but never one that would read as less than zero.
            while bytes.len() > 1 && bytes[0] == 0 && bytes[1] < 0x80 {
                bytes.remove(0);
            }
            if bytes[0] >= 0x80 {
                bytes.insert(0, 0);
            }
            settings.push(tagged(NUMBER, &bytes)?);
        }
        let function = list(&[tagged(NAME, function)?, list(&settings)?])?;
        let cipher = list(&[tagged(NAME, AES_256_CBC)?, tagged(OCTETS, &[7; 16])?])?;
        let scheme = list(&[tagged(NAME, PBES2)?, list(&[function, cipher])?])?;
        list(&[scheme, tagged(OCTETS, &[7; 16])?])
    }

    fn pem(heading: &str, key: &[u8]) -> String {
        let key = encode_block(key);
        format!("-----BEGIN {heading}-----\n{key}\n-----END {heading}-----\n")
    }

    /// Why a client's key `key` is not read. Nothing, if it is.
    fn refusal(key: &str) -> Result<String, TestError> {
        let certificate = Certificate::self_signed(Wanted::default())?.pem()?;
        let read = Identity::from_pem(certificate.as_bytes(), key.as_bytes(), Some("x"));
        Ok(read
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default())
    }

    /// A key that would hold a processor for minutes is refused before OpenSSL sees it.
    #[test]
    fn a_passphrase_goes_through_so_many_rounds_and_no_more() -> Result<(), TestError> {
        const HEADING: &str = "ENCRYPTED PRIVATE KEY";
        let salt = tagged(OCTETS, &[7; 8])?;
        let most = u32::try_from(MOST_ROUNDS)?;
        let many = encrypted(PBKDF2, salt.clone(), &[most + 1])?;
        for (key, rounds) in [
            (many.clone(), "1000001 rounds"),
            (encrypted(PBKDF2, salt.clone(), &[u32::MAX])?, "4294967295 "),
            (encrypted(SCRYPT, salt.clone(), &[2048, 8, 64])?, "1048576 "),
        ] {
            let key = pem(HEADING, &key);
            // Also behind another key's parameters, and with the lines of a Windows file.
            let behind = format!("{}{key}", pem("EC PARAMETERS", b"x")).replace('\n', "\r\n");
            for key in [key, behind] {
                let said = refusal(&key)?;
                assert!(said.contains(rounds), "{said}");
            }
        }
        // One that asks for less is opened, or here tried and found to be none. The length of the
        // key scrypt is to make is no round.
        for key in [
            encrypted(PBKDF2, salt.clone(), &[most])?,
            encrypted(SCRYPT, salt.clone(), &[2048, 8, 1])?,
            encrypted(SCRYPT, salt, &[16384, 8, 1, 32])?,
        ] {
            let said = refusal(&pem(HEADING, &key))?;
            assert!(said.contains("bad decrypt"), "{said}");
        }
        // OpenSSL would open it under these headings as well.
        for (heading, expected) in [
            ("PRIVATE KEY", "wrong tag"),
            ("RSA PRIVATE KEY", ""),
            ("ENCRYPTED PRIVATE KEY\0", "there is no private key in PEM"),
        ] {
            let said = refusal(&pem(heading, &many))?;
            assert!(!said.is_empty(), "{heading:?}: it was taken");
            assert!(said.contains(expected), "{heading:?}: {said}");
            assert!(!said.contains("decrypt"), "{heading:?}: {said}");
        }
        // OpenSSL reads a salt in pieces, of which one may look like a number.
        let pieces = tagged(OCTETS | 0x20, &tagged(NUMBER, &[0])?)?;
        let pieces = encrypted(SCRYPT, pieces, &[2048, 8, 1])?;
        for broken in [&[0x30, 0x82, 1][..], b"no key", &pieces] {
            let said = refusal(&pem(HEADING, broken))?;
            assert!(said.contains("cannot be read"), "{said}");
        }
        Ok(())
    }

    /// `parameters` and `key`, of the algorithm `name`, in PKCS#8.
    fn pkcs8(name: &[u8], parameters: Vec<u8>, key: &[u8]) -> Result<Vec<u8>, TestError> {
        let algorithm = list(&[tagged(NAME, name)?, parameters])?;
        list(&[tagged(NUMBER, &[0])?, algorithm, tagged(OCTETS, key)?])
    }

    /// OpenSSL computes for as long as a key's numbers ask for. The keys here ask for little more
    /// than what is let through.
    #[test]
    fn a_key_is_only_so_long() -> Result<(), TestError> {
        const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1];
        const DSA: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x38, 4, 1];
        const TOO_LONG: &str = "the private key is too long";
        // An odd number of so many bits. OpenSSL does not ask whether a key was made well.
        let number = |bits: usize| tagged(NUMBER, &[&[1][..], &vec![1; (bits - 1) / 8]].concat());
        let rsa = |bits: usize| -> Result<Vec<u8>, TestError> {
            let half = || number(1025);
            let numbers = [half()?, half()?, half()?, half()?, half()?, half()?];
            list(&[
                tagged(NUMBER, &[0])?,
                number(bits)?,
                tagged(NUMBER, &[3])?,
                numbers.concat(),
            ])
        };
        let dsa = |bits: usize| -> Result<Vec<u8>, TestError> {
            let numbers = list(&[number(bits)?, number(257)?, number(bits)?])?;
            pkcs8(DSA, numbers, &number(257)?)
        };
        let nothing = tagged(NOTHING, &[])?;
        let zeros = vec![0; MOST_BYTES_OF_OTHERS + 3];
        for (heading, key, expected) in [
            ("RSA PRIVATE KEY", rsa(8185)?, ""),
            ("RSA PRIVATE KEY", rsa(8201)?, TOO_LONG),
            ("PRIVATE KEY", pkcs8(RSA, nothing.clone(), &rsa(8185)?)?, ""),
            ("PRIVATE KEY", pkcs8(RSA, nothing, &rsa(8201)?)?, TOO_LONG),
            ("PRIVATE KEY", dsa(2049)?, ""),
            ("PRIVATE KEY", dsa(10_001)?, TOO_LONG),
            ("RSA PRIVATE KEY", rsa(41_001)?, TOO_LONG),
            ("EC PRIVATE KEY", zeros.clone(), TOO_LONG),
            ("ENCRYPTED PRIVATE KEY", zeros, TOO_LONG),
        ] {
            let bytes = key.len();
            let said = refusal(&pem(heading, &key))?;
            assert_eq!(
                said.contains(TOO_LONG),
                !expected.is_empty(),
                "{heading}, {bytes} bytes: {said}"
            );
            assert_eq!(
                said.is_empty(),
                expected.is_empty(),
                "{heading}, {bytes} bytes: {said}"
            );
        }
        // An old kind says above the key that it is encrypted.
        let lines = "Proc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\n";
        let key = encode_block(&[0; MOST_BYTES_OF_OTHERS + 3]);
        let said = refusal(&format!(
            "-----BEGIN RSA PRIVATE KEY-----\n{lines}{key}\n-----END RSA PRIVATE KEY-----\n"
        ))?;
        assert!(said.contains(TOO_LONG), "{said}");
        Ok(())
    }
}
