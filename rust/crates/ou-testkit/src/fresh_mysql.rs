//! A MySQL that has just started and so remembers nobody's login: it asks for all of it, as the
//! real one does of whoever comes first.

use crate::tls_database::write_mysql_packet;
use aws_lc_rs::digest::{digest, SHA1_FOR_LEGACY_USE_ONLY};
use aws_lc_rs::encoding::{AsDer, PublicKeyX509Der};
use aws_lc_rs::rsa::{KeySize, OaepPrivateDecryptingKey, PrivateDecryptingKey, OAEP_SHA1_MGF1SHA1};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use std::io::{Error, Result};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;

/// How an account signs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MySqlLogin {
    /// MySQL 8's own default.
    CachingSha2,
    /// The older one that needs the server's key each time.
    Sha256,
    /// MySQL 5.7's and MariaDB's own default.
    Native,
    /// The password as it is, for PAM and LDAP.
    ClearText,
    /// MariaDB's, which sqlx does not know.
    Ed25519,
}

impl MySqlLogin {
    fn name(self) -> &'static str {
        match self {
            Self::CachingSha2 => "caching_sha2_password",
            Self::Sha256 => "sha256_password",
            Self::Native => "mysql_native_password",
            Self::ClearText => "mysql_clear_password",
            Self::Ed25519 => "client_ed25519",
        }
    }
}

/// What the greeting gives a login to mix in, and what a later question gives.
const GREETING_NONCE: &[u8; 20] = b"Ab3dE6gH9jK2mN5pQ8sT";
const QUESTION_NONCE: &[u8; 20] = b"tS8qP5nM2kJ9hG6eD3bA";

/// The flag of a server that has TLS.
const HAS_TLS: u16 = 0x0800;

/// A MySQL with one account ([`FreshMySql::USER`]), which runs until it is dropped. To a `SELECT`
/// it answers one row with a `1`, to everything else that it is done, and it prepares nothing.
#[derive(Debug)]
pub struct FreshMySql {
    address: SocketAddr,
    signed_in: Arc<AtomicUsize>,
    accepting: JoinHandle<()>,
}

struct Server {
    default: MySqlLogin,
    account: MySqlLogin,
    tls: Option<TlsAcceptor>,
    key: OaepPrivateDecryptingKey,
    public_key: String,
    signed_in: Arc<AtomicUsize>,
}

impl FreshMySql {
    /// Its account's name.
    pub const USER: &'static str = "reader";

    /// The account's password: longer than what a login mixes in, and not all in ASCII.
    pub const PASSWORD: &'static str = "a made-up pässword of more than twenty bytes";

    /// Starts one whose greeting names `default`, and whose account signs in with `account`.
    /// Without `tls` it speaks none.
    pub async fn start(
        default: MySqlLogin,
        account: MySqlLogin,
        tls: Option<ServerConfig>,
    ) -> Result<Self> {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048).map_err(Error::other)?;
        let public_key = AsDer::<PublicKeyX509Der<'_>>::as_der(&key.public_key())
            .map(|der| pem(der.as_ref()))
            .map_err(Error::other)?;
        let signed_in = Arc::new(AtomicUsize::new(0));
        let server = Arc::new(Server {
            default,
            account,
            tls: tls.map(|tls| TlsAcceptor::from(Arc::new(tls))),
            key: OaepPrivateDecryptingKey::new(key).map_err(Error::other)?,
            public_key,
            signed_in: signed_in.clone(),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let accepting = tokio::spawn(async move {
            // Ended with this task, and the connections with them.
            let mut clients = JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                let server = server.clone();
                clients.spawn(async move { server.serve(stream).await });
            }
        });
        Ok(Self {
            address,
            signed_in,
            accepting,
        })
    }

    /// Its port on 127.0.0.1.
    pub fn port(&self) -> u16 {
        self.address.port()
    }

    /// The connection string of its account.
    pub fn url(&self) -> String {
        let password: String = Self::PASSWORD
            .bytes()
            .map(|byte| format!("%{byte:02X}"))
            .collect();
        format!(
            "mysql://{}:{password}@127.0.0.1:{}/shop",
            Self::USER,
            self.port()
        )
    }

    /// How many logins it has let in.
    pub fn signed_in(&self) -> usize {
        self.signed_in.load(Ordering::SeqCst)
    }
}

impl Drop for FreshMySql {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

impl Server {
    async fn serve(&self, stream: TcpStream) -> Result<()> {
        let mut client = Client::of(stream);
        client.write(&self.greeting()).await?;
        let mut login = client.read().await?;
        let mut is_private = false;
        // The driver asks for TLS: the first 32 bytes of its login, before the whole of it.
        if let (Some(tls), 32) = (&self.tls, login.len()) {
            client = Client {
                stream: Box::new(tls.accept(client.stream).await?),
                number: client.number,
            };
            login = client.read().await?;
            is_private = true;
        }
        let Some((user, answer)) = user_and_answer(&login) else {
            return client.refuse(1043, "08S01", "Bad handshake").await;
        };
        let knows = self.ask(&mut client, answer, is_private).await?;
        if user != FreshMySql::USER.as_bytes() || !knows {
            let refusal = "Access denied for user 'reader'@'localhost' (using password: YES)";
            return client.refuse(1045, "28000", refusal).await;
        }
        self.signed_in.fetch_add(1, Ordering::SeqCst);
        client.done().await?;
        client.answer_statements().await
    }

    fn greeting(&self) -> Vec<u8> {
        let (first, second) = GREETING_NONCE.split_at(8);
        // Long passwords, a database, protocol 41, transactions and a mixed-in password.
        let flags: u16 = if self.tls.is_some() {
            0xa20f | HAS_TLS
        } else {
            0xa20f
        };
        let mut greeting = b"\n8.4.13\0\x01\0\0\0".to_vec();
        greeting.extend_from_slice(first);
        greeting.push(0);
        greeting.extend_from_slice(&flags.to_le_bytes());
        greeting.extend_from_slice(&[45, 2, 0]);
        // Several results, a named way to sign in, and no packet after the last column.
        greeting.extend_from_slice(&0x010e_u16.to_le_bytes());
        greeting.push(21);
        greeting.extend_from_slice(&[0; 10]);
        greeting.extend_from_slice(second);
        greeting.push(0);
        greeting.extend_from_slice(self.default.name().as_bytes());
        greeting.push(0);
        greeting
    }

    /// Whether the client knows the password, asked the way of the account.
    async fn ask(&self, client: &mut Client, first: Vec<u8>, is_private: bool) -> Result<bool> {
        let (nonce, answer) = if self.account == self.default {
            (GREETING_NONCE, first)
        } else {
            let mut question = vec![0xfe];
            question.extend_from_slice(self.account.name().as_bytes());
            question.push(0);
            question.extend_from_slice(QUESTION_NONCE);
            question.push(0);
            client.write(&question).await?;
            (QUESTION_NONCE, client.read().await?)
        };
        let given = match self.account {
            MySqlLogin::Native => return Ok(answer == native_answer(nonce)),
            MySqlLogin::ClearText => answer,
            MySqlLogin::Sha256 if is_private => answer,
            MySqlLogin::Sha256 => self.encrypted(client, answer, 1, nonce).await?,
            MySqlLogin::CachingSha2 => {
                // "I do not remember you": the whole login, please.
                client.write(&[1, 4]).await?;
                let answer = client.read().await?;
                if is_private {
                    answer
                } else {
                    self.encrypted(client, answer, 2, nonce).await?
                }
            }
            MySqlLogin::Ed25519 => return Ok(false),
        };
        Ok(given == zero_ended(FreshMySql::PASSWORD))
    }

    /// The password that comes encrypted, once `question` has asked for the key.
    async fn encrypted(
        &self,
        client: &mut Client,
        question: Vec<u8>,
        asks_for_key: u8,
        nonce: &[u8],
    ) -> Result<Vec<u8>> {
        if question != [asks_for_key] {
            return Ok(Vec::new());
        }
        let mut key = vec![1];
        key.extend_from_slice(self.public_key.as_bytes());
        client.write(&key).await?;
        let sealed = client.read().await?;
        let mut opened = vec![0; self.key.min_output_size()];
        let opened = self
            .key
            .decrypt(&OAEP_SHA1_MGF1SHA1, &sealed, &mut opened, None)
            .map_err(Error::other)?;
        Ok(mixed(opened, nonce))
    }
}

/// Bytes both ways, with TLS or without.
trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}

impl<S: AsyncRead + AsyncWrite + Send + Unpin> Stream for S {}

struct Client {
    stream: Box<dyn Stream>,
    /// The next packet's.
    number: u8,
}

impl Client {
    fn of(stream: TcpStream) -> Self {
        Self {
            stream: Box::new(stream),
            number: 0,
        }
    }

    async fn read(&mut self) -> Result<Vec<u8>> {
        let mut header = [0; 4];
        self.stream.read_exact(&mut header).await?;
        let [low, middle, high, number] = header;
        self.number = number.wrapping_add(1);
        let mut payload = vec![0; u32::from_le_bytes([low, middle, high, 0]) as usize];
        self.stream.read_exact(&mut payload).await?;
        Ok(payload)
    }

    async fn write(&mut self, payload: &[u8]) -> Result<()> {
        write_mysql_packet(&mut self.stream, self.number, payload).await?;
        self.number = self.number.wrapping_add(1);
        Ok(())
    }

    async fn done(&mut self) -> Result<()> {
        self.write(&[0, 0, 0, 2, 0, 0, 0]).await
    }

    async fn refuse(&mut self, number: u16, state: &str, message: &str) -> Result<()> {
        let mut refusal = vec![0xff];
        refusal.extend_from_slice(&number.to_le_bytes());
        refusal.push(b'#');
        refusal.extend_from_slice(state.as_bytes());
        refusal.extend_from_slice(message.as_bytes());
        self.write(&refusal).await
    }

    async fn answer_statements(&mut self) -> Result<()> {
        loop {
            let statement = self.read().await?;
            match statement.split_first() {
                // The client says goodbye.
                None | Some((1, _)) => return Ok(()),
                Some((3, text)) if text.to_ascii_uppercase().starts_with(b"SELECT") => {
                    self.write(&[1]).await?;
                    let mut column = Vec::new();
                    for name in ["def", "", "", "", "answer", "answer"] {
                        column.push(name.len() as u8);
                        column.extend_from_slice(name.as_bytes());
                    }
                    // utf8mb4, at most four bytes, a text.
                    column.extend_from_slice(&[12, 45, 0, 4, 0, 0, 0, 253, 0, 0, 0, 0, 0]);
                    self.write(&column).await?;
                    self.write(b"\x011").await?;
                    self.write(&[0xfe, 0, 0, 2, 0, 0, 0]).await?;
                }
                Some((22, _)) => {
                    let refusal = "This database prepares no statements";
                    self.refuse(1295, "HY000", refusal).await?;
                }
                Some(_) => self.done().await?,
            }
        }
    }
}

/// The name and the first answer in a login. `None`: this is none.
fn user_and_answer(login: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let rest = login.get(32..)?;
    let end = rest.iter().position(|byte| *byte == 0)?;
    let (user, rest) = rest.split_at(end);
    let (length, rest) = rest.get(1..)?.split_first()?;
    Some((user.to_vec(), rest.get(..usize::from(*length))?.to_vec()))
}

/// SHA1(password) mixed with SHA1(nonce, SHA1(SHA1(password))).
fn native_answer(nonce: &[u8]) -> Vec<u8> {
    let sha1 = |bytes: &[u8]| digest(&SHA1_FOR_LEGACY_USE_ONLY, bytes);
    let password = sha1(FreshMySql::PASSWORD.as_bytes());
    let stored = sha1(password.as_ref());
    mixed(
        password.as_ref(),
        sha1(&[nonce, stored.as_ref()].concat()).as_ref(),
    )
}

fn mixed(bytes: &[u8], with: &[u8]) -> Vec<u8> {
    let with = with.iter().cycle();
    bytes
        .iter()
        .zip(with)
        .map(|(byte, with)| byte ^ with)
        .collect()
}

fn zero_ended(text: &str) -> Vec<u8> {
    [text.as_bytes(), b"\0"].concat()
}

fn pem(der: &[u8]) -> String {
    let encoded = STANDARD.encode(der);
    let lines: Vec<&str> = (0..encoded.len())
        .step_by(64)
        .filter_map(|start| encoded.get(start..encoded.len().min(start + 64)))
        .collect();
    format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        lines.join("\n")
    )
}
