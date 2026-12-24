//! A MongoDB server that answers whatever it is asked with the same document.

use mongodb::bson::Document;
use std::io::{Error, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// `fields`, and in a field after them `levels` documents, each in the one before it, as a server
/// sends it.
pub fn nested_answer(fields: &Document, levels: usize) -> Result<Vec<u8>> {
    let mut answer = Vec::new();
    fields.to_writer(&mut answer).map_err(Error::other)?;
    // In place of the byte that ends it.
    answer.pop();
    if levels > 0 {
        answer.extend_from_slice(b"\x03nested\0");
        // Each but the innermost holds one more, in a field without a name: seven bytes.
        for inside in (0..levels).rev() {
            answer.extend_from_slice(&length(5 + 7 * inside));
            if inside > 0 {
                answer.extend_from_slice(&[3, 0]);
            }
        }
        answer.resize(answer.len() + levels, 0);
    }
    answer.push(0);
    let whole = length(answer.len());
    answer.splice(..whole.len(), whole);
    Ok(answer)
}

fn length(bytes: usize) -> [u8; 4] {
    i32::try_from(bytes).unwrap_or(i32::MAX).to_le_bytes()
}

/// The message that answers the one numbered `asked` with `document`.
pub fn message(asked: i32, document: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(21 + document.len());
    message.extend_from_slice(&length(21 + document.len()));
    // Its number, the one it answers, its kind (`OP_MSG`), its flags and its section's kind.
    for number in [1, asked, 2013, 0] {
        message.extend_from_slice(&number.to_le_bytes());
    }
    message.push(0);
    message.extend_from_slice(document);
    message
}

/// Listens on this machine and answers every command with `answer`, over TLS when `tls` is one:
/// the port.
pub async fn serve(answer: Vec<u8>, tls: Option<TlsAcceptor>) -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((connection, _)) = listener.accept().await {
            let (answer, tls) = (answer.clone(), tls.clone());
            tokio::spawn(async move {
                match tls {
                    Some(tls) => answer_all(tls.accept(connection).await?, &answer).await,
                    None => answer_all(connection, &answer).await,
                }
            });
        }
    });
    Ok(port)
}

async fn answer_all(
    mut connection: impl AsyncRead + AsyncWrite + Unpin,
    answer: &[u8],
) -> Result<()> {
    loop {
        // A command: its length, its number, and what a test does not look at.
        let length = connection.read_i32_le().await?;
        let number = connection.read_i32_le().await?;
        let rest = u64::try_from(length)
            .map_err(Error::other)?
            .saturating_sub(8);
        tokio::io::copy(&mut (&mut connection).take(rest), &mut tokio::io::sink()).await?;
        connection.write_all(&message(number, answer)).await?;
        connection.flush().await?;
    }
}
