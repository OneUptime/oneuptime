//! A mail server that takes every email, for a test of who is written to and of what they are
//! told.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// An email it took: whom it went to - what stands before the `@` of the address - and what
/// it says, as it was sent.
#[derive(Debug, Clone, Default)]
struct Email {
    person: String,
    message: String,
}

type Mail = Arc<Mutex<Vec<Email>>>;

/// A mail server on this machine that asks for no encryption, and for a password only when it is
/// started with one.
#[derive(Debug)]
pub struct TestMailServer {
    port: u16,
    mail: Mail,
}

impl TestMailServer {
    /// Starts one, which takes email until the test ends.
    pub async fn start() -> io::Result<Self> {
        Self::start_asking_for(None).await
    }

    /// Starts one that takes email only from whoever signs in as `username` with `password`.
    pub async fn start_with_password(username: &str, password: &str) -> io::Result<Self> {
        let sign_in = STANDARD.encode(format!("\0{username}\0{password}"));
        Self::start_asking_for(Some(format!("AUTH PLAIN {sign_in}"))).await
    }

    async fn start_asking_for(sign_in: Option<String>) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let mail = Mail::default();
        let taken = Arc::clone(&mail);
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                tokio::spawn(take_mail(client, Arc::clone(&taken), sign_in.clone()));
            }
        });
        Ok(Self { port, mail })
    }

    /// Its port on 127.0.0.1.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Whom it took an email for, in the order of the emails: `Ada` for `Ada@example.com`.
    pub fn people(&self) -> Vec<String> {
        self.emails()
            .into_iter()
            .map(|(person, _)| person)
            .collect()
    }

    /// The emails it took, in their order: whom each went to, and its lines as they were sent.
    pub fn emails(&self) -> Vec<(String, String)> {
        let mail = self.mail.lock().unwrap_or_else(PoisonError::into_inner);
        mail.iter()
            .map(|email| (email.person.clone(), email.message.clone()))
            .collect()
    }
}

async fn take_mail(client: TcpStream, mail: Mail, sign_in: Option<String>) -> io::Result<()> {
    let (commands, mut answers) = client.into_split();
    let mut commands = BufReader::new(commands).lines();
    let mut is_signed_in = sign_in.is_none();
    let mut is_message = false;
    let mut email = Email::default();
    answers.write_all(b"220 mail.example.com\r\n").await?;
    while let Some(line) = commands.next_line().await? {
        if is_message && line != "." {
            email.message.push_str(&line);
            email.message.push('\n');
            continue;
        }
        let answer = match line.split([' ', ':']).next().unwrap_or_default() {
            "." => {
                is_message = false;
                mail.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(std::mem::take(&mut email));
                "250 Taken"
            }
            "EHLO" if sign_in.is_some() => "250-mail.example.com\r\n250 AUTH PLAIN",
            "AUTH" if sign_in.is_some() => {
                is_signed_in = sign_in.as_deref() == Some(line.as_str());
                if is_signed_in {
                    "235 Signed in"
                } else {
                    "535 The user name or the password is wrong"
                }
            }
            "MAIL" if !is_signed_in => "530 Sign in first",
            "DATA" => {
                is_message = true;
                "354 Go on"
            }
            "RCPT" => {
                email.person = line
                    .split(['<', '@'])
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                "250 OK"
            }
            _ => "250 OK",
        };
        answers
            .write_all(format!("{answer}\r\n").as_bytes())
            .await?;
    }
    Ok(())
}
