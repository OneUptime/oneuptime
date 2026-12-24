//! A mail server that takes every email, for a test of who is written to.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// Whom an email went to: what stands before the `@` of the address, one for each email.
type Mail = Arc<Mutex<Vec<String>>>;

/// A mail server on this machine that asks for no encryption and no password.
#[derive(Debug)]
pub struct TestMailServer {
    port: u16,
    mail: Mail,
}

impl TestMailServer {
    /// Starts one, which takes email until the test ends.
    pub async fn start() -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let mail = Mail::default();
        let taken = Arc::clone(&mail);
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                tokio::spawn(take_mail(client, Arc::clone(&taken)));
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
        self.mail
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

async fn take_mail(client: TcpStream, mail: Mail) -> io::Result<()> {
    let (commands, mut answers) = client.into_split();
    let mut commands = BufReader::new(commands).lines();
    let mut is_message = false;
    let mut person = String::new();
    answers.write_all(b"220 mail.example.com\r\n").await?;
    while let Some(line) = commands.next_line().await? {
        if is_message && line != "." {
            continue;
        }
        let answer = match line.split([' ', ':']).next().unwrap_or_default() {
            "." => {
                is_message = false;
                mail.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(std::mem::take(&mut person));
                "250 Taken"
            }
            "DATA" => {
                is_message = true;
                "354 Go on"
            }
            "RCPT" => {
                person = line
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
