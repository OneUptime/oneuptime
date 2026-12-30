//! SCRAM, as MongoDB's drivers authenticate a user (RFC 5802 and 7677, with MongoDB's own
//! password digest for SCRAM-SHA-1): the client proves it holds the password without sending
//! it, and checks the server's signature, so a server that does not hold the user's keys is
//! refused too.

use base64::Engine as _;
use hmac::{Hmac, Mac};
use sha2::Digest;

/// The mechanism a user authenticates with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScramMechanism {
    Sha1,
    Sha256,
}

impl ScramMechanism {
    /// How MongoDB names it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "SCRAM-SHA-1",
            Self::Sha256 => "SCRAM-SHA-256",
        }
    }

    /// The mechanism the server offers the user (`saslSupportedMechs`): SCRAM-SHA-256 when it
    /// is offered, else SCRAM-SHA-1.
    pub fn negotiate(offered: &[String]) -> Self {
        if offered.iter().any(|name| name == "SCRAM-SHA-256") {
            Self::Sha256
        } else {
            Self::Sha1
        }
    }

    /// HMAC with this mechanism's hash.
    pub fn hmac(self, key: &[u8], data: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha1 => Hmac::<sha1::Sha1>::new_from_slice(key)
                .map(|mut mac| {
                    mac.update(data);
                    mac.finalize().into_bytes().to_vec()
                })
                .unwrap_or_default(),
            Self::Sha256 => Hmac::<sha2::Sha256>::new_from_slice(key)
                .map(|mut mac| {
                    mac.update(data);
                    mac.finalize().into_bytes().to_vec()
                })
                .unwrap_or_default(),
        }
    }

    /// This mechanism's hash.
    pub fn hash(self, data: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha1 => sha1::Sha1::digest(data).to_vec(),
            Self::Sha256 => sha2::Sha256::digest(data).to_vec(),
        }
    }

    /// `Hi(password, salt, i)`: PBKDF2 with this mechanism's HMAC, one block.
    pub fn salted_password(self, password: &[u8], salt: &[u8], iterations: u32) -> Vec<u8> {
        let mut first = salt.to_vec();
        first.extend_from_slice(&1u32.to_be_bytes());
        let mut block = self.hmac(password, &first);
        let mut result = block.clone();
        for _ in 1..iterations {
            block = self.hmac(password, &block);
            for (out, byte) in result.iter_mut().zip(&block) {
                *out ^= byte;
            }
        }
        result
    }

    /// The password the keys are derived from: MongoDB's digest for SCRAM-SHA-1
    /// (`md5("<user>:mongo:<password>")` in hex), SASLprep'd for SCRAM-SHA-256.
    pub fn prepared_password(self, username: &str, password: &str) -> Result<String, String> {
        match self {
            Self::Sha1 => {
                use md5::Digest as _;
                let digest = md5::Md5::digest(format!("{username}:mongo:{password}").as_bytes());
                Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
            }
            Self::Sha256 => stringprep::saslprep(password)
                .map(|prepared| prepared.into_owned())
                .map_err(|err| format!("the password is not one SCRAM-SHA-256 can use ({err})")),
        }
    }
}

/// A user name as SCRAM writes it: `=` and `,` escaped.
pub fn sasl_name(username: &str) -> String {
    username.replace('=', "=3D").replace(',', "=2C")
}

fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// One conversation, from the client's side.
#[derive(Clone)]
pub struct ScramClient {
    mechanism: ScramMechanism,
    username: String,
    password: String,
    nonce: String,
    first_bare: String,
    server_signature: Option<Vec<u8>>,
}

impl std::fmt::Debug for ScramClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScramClient")
            .field("mechanism", &self.mechanism)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .field("has_server_signature", &self.server_signature.is_some())
            .finish()
    }
}

/// The server's first message, read.
fn attributes(message: &str) -> Vec<(char, String)> {
    message
        .split(',')
        .filter_map(|part| {
            let mut chars = part.chars();
            let key = chars.next()?;
            let rest = chars.as_str().strip_prefix('=')?;
            Some((key, rest.to_string()))
        })
        .collect()
}

impl ScramClient {
    /// A conversation for this user, with a nonce of the caller's.
    pub fn new(mechanism: ScramMechanism, username: &str, password: &str, nonce: &str) -> Self {
        let first_bare = format!("n={},r={nonce}", sasl_name(username));
        Self {
            mechanism,
            username: username.to_string(),
            password: password.to_string(),
            nonce: nonce.to_string(),
            first_bare,
            server_signature: None,
        }
    }

    /// A random nonce: 24 bytes, base64.
    pub fn random_nonce() -> String {
        let bytes: [u8; 24] = rand::random();
        encode(&bytes)
    }

    /// `client-first-message`.
    pub fn first_message(&self) -> String {
        format!("n,,{}", self.first_bare)
    }

    /// `client-final-message`, from the server's first message.
    pub fn final_message(&mut self, server_first: &str) -> Result<String, String> {
        let attributes = attributes(server_first);
        let value = |key: char| {
            attributes
                .iter()
                .find(|(known, _)| *known == key)
                .map(|(_, value)| value.clone())
        };
        let server_nonce = value('r').ok_or("the server's first SCRAM message has no nonce")?;
        if !server_nonce.starts_with(&self.nonce) || server_nonce.len() <= self.nonce.len() {
            return Err("the server returned an invalid nonce".to_string());
        }
        let salt = value('s')
            .and_then(|salt| base64::engine::general_purpose::STANDARD.decode(salt).ok())
            .ok_or("the server's first SCRAM message has no salt")?;
        let iterations: u32 = value('i')
            .and_then(|count| count.parse().ok())
            .ok_or("the server's first SCRAM message has no iteration count")?;
        if iterations < 4096 {
            return Err(format!(
                "the server returned an invalid iteration count ({iterations})"
            ));
        }
        let password = self
            .mechanism
            .prepared_password(&self.username, &self.password)?;
        let salted = self
            .mechanism
            .salted_password(password.as_bytes(), &salt, iterations);
        let client_key = self.mechanism.hmac(&salted, b"Client Key");
        let stored_key = self.mechanism.hash(&client_key);
        let without_proof = format!("c=biws,r={server_nonce}");
        let auth_message = format!("{},{server_first},{without_proof}", self.first_bare);
        let signature = self.mechanism.hmac(&stored_key, auth_message.as_bytes());
        let proof: Vec<u8> = client_key
            .iter()
            .zip(&signature)
            .map(|(key, sign)| key ^ sign)
            .collect();
        let server_key = self.mechanism.hmac(&salted, b"Server Key");
        self.server_signature = Some(self.mechanism.hmac(&server_key, auth_message.as_bytes()));
        Ok(format!("{without_proof},p={}", encode(&proof)))
    }

    /// Whether the server's final message proves it holds the user's keys.
    pub fn verify_server_final(&self, server_final: &str) -> Result<(), String> {
        let attributes = attributes(server_final);
        if let Some((_, error)) = attributes.iter().find(|(key, _)| *key == 'e') {
            return Err(format!("the server refused the login ({error})"));
        }
        let signature = attributes
            .iter()
            .find(|(key, _)| *key == 'v')
            .and_then(|(_, value)| base64::engine::general_purpose::STANDARD.decode(value).ok())
            .ok_or("the server's final SCRAM message has no signature")?;
        match &self.server_signature {
            Some(expected) if *expected == signature => Ok(()),
            _ => Err("the server returned an invalid signature".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scram_sha_256_computes_rfc_7677s_example() -> Result<(), String> {
        // RFC 7677 section 3, user "user", password "pencil".
        let mut client = ScramClient::new(
            ScramMechanism::Sha256,
            "user",
            "pencil",
            "rOprNGfwEbeRWgbNEkqO",
        );
        assert_eq!(client.first_message(), "n,,n=user,r=rOprNGfwEbeRWgbNEkqO");
        let last = client.final_message(
            "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096",
        )?;
        assert_eq!(
            last,
            "c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ="
        );
        client.verify_server_final("v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=")?;
        assert!(client.verify_server_final("v=AAAA").is_err());
        Ok(())
    }

    #[test]
    fn scram_sha_1_uses_mongodbs_password_digest() -> Result<(), String> {
        // MongoDB's authentication specification: user "user", password "pencil".
        let mut client = ScramClient::new(
            ScramMechanism::Sha1,
            "user",
            "pencil",
            "fyko+d2lbbFgONRv9qkxdawL",
        );
        let last = client.final_message(
            "r=fyko+d2lbbFgONRv9qkxdawLHo+Vgk7qvUOKUwuWLIWg4l/9SraGMHEE,s=rQ9ZY3MntBeuP3E1TDVC4w==,i=10000",
        )?;
        assert_eq!(
            last,
            "c=biws,r=fyko+d2lbbFgONRv9qkxdawLHo+Vgk7qvUOKUwuWLIWg4l/9SraGMHEE,p=MC2T8BvbmWRckDw8oWl5IVghwCY="
        );
        client.verify_server_final("v=UMWeI25JD1yNYZRMpZ4VHvhZ9e0=")?;
        assert_eq!(sasl_name("a=b,c"), "a=3Db=2Cc");
        assert!(client
            .clone()
            .final_message("r=other,s=rQ9ZY3MntBeuP3E1TDVC4w==,i=10000")
            .is_err());
        Ok(())
    }

    #[test]
    fn scram_client_debug_redacts_password() {
        let client = ScramClient::new(
            ScramMechanism::Sha256,
            "dbuser",
            "super-secret-scram-pw",
            "nonce123",
        );
        let dbg = format!("{client:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("super-secret-scram-pw"));
    }
}
