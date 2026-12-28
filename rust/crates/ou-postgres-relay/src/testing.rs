//! A PostgreSQL server whose every answer has a column of a type no driver knows, made of as many
//! others as a test says.

use std::io::{Error, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// The number of the innermost of its types. Those a driver knows have smaller ones.
const FIRST_TYPE: usize = 20_000;

/// What the innermost is made of: text.
const TEXT: usize = 25;

/// Listens on this machine, takes anybody in, and answers every statement with no row of a column
/// whose type is made of others, `levels` deep; over TLS when `tls` is one: the port.
pub async fn serve(levels: usize, tls: Option<TlsAcceptor>) -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((mut connection, _)) = listener.accept().await {
            let tls = tls.clone();
            tokio::spawn(async move {
                let asked = rest_of_message(&mut connection).await?;
                let asks_for_tls = asked == [0x04, 0xd2, 0x16, 0x2f];
                match tls {
                    Some(tls) if asks_for_tls => {
                        connection.write_all(b"S").await?;
                        let mut connection = tls.accept(connection).await?;
                        rest_of_message(&mut connection).await?;
                        answer_all(connection, levels).await
                    }
                    _ => {
                        if asks_for_tls {
                            connection.write_all(b"N").await?;
                            rest_of_message(&mut connection).await?;
                        }
                        answer_all(connection, levels).await
                    }
                }
            });
        }
    });
    Ok(port)
}

/// The rest of a message after its kind, which the first of a connection has none of.
async fn rest_of_message(connection: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>> {
    let length = connection.read_u32().await?.saturating_sub(4);
    let mut message = Vec::new();
    connection
        .take(length.into())
        .read_to_end(&mut message)
        .await?;
    Ok(message)
}

async fn answer_all(
    mut connection: impl AsyncRead + AsyncWrite + Unpin,
    levels: usize,
) -> Result<()> {
    let ready = message(b'Z', b"I")?;
    // Signed in.
    let mut answer = [message(b'R', &[0; 4])?, ready.clone()].concat();
    loop {
        connection.write_all(&answer).await?;
        connection.flush().await?;
        let kind = connection.read_u8().await?;
        let asked = rest_of_message(&mut connection).await?;
        answer = match kind {
            // The driver's own question about types is the only one that begins like this.
            b'Q' if asked.starts_with(b"SELECT pg_type.oid,") => {
                [types(levels)?, ready.clone()].concat()
            }
            b'Q' => [message(b'C', b"SET\0")?, ready.clone()].concat(),
            b'P' => message(b'1', &[])?,
            b'D' => {
                let outermost = FIRST_TYPE + levels.saturating_sub(1);
                let columns = columns(&[("value", outermost)])?;
                [message(b't', &[0; 2])?, columns].concat()
            }
            b'B' => message(b'2', &[])?,
            b'E' => message(b'C', b"SELECT 0\0")?,
            b'C' => message(b'3', &[])?,
            b'S' => ready.clone(),
            _ => return Ok(()),
        };
    }
}

/// What describes `levels` types, each made of the one before, by turns in every way a type is.
fn types(levels: usize) -> Result<Vec<u8>> {
    let mut answer = columns(&[
        ("oid", 26),
        ("pretty_name", TEXT),
        ("catalog_name", 19),
        ("original_name", TEXT),
        ("typtype", 18),
        ("typcategory", 18),
        ("typelem", 26),
        ("typbasetype", 26),
        ("rngsubtype", 26),
        ("enum_labels", 1009),
        ("record_attributes", 2287),
    ])?;
    let mut made_of = TEXT;
    for own in (FIRST_TYPE..).take(levels) {
        let part = Some(made_of.to_string());
        let (kind, [list, values, range, record]) = match own % 5 {
            0 => (["d", "N"], [None, part, None, None]),
            1 => (["b", "A"], [part, None, None, None]),
            2 => (["r", "R"], [None, None, part, None]),
            3 => {
                let record = format!(r#"{{"(price,{made_of})"}}"#);
                (["c", "C"], [None, None, None, Some(record)])
            }
            // The driver takes away the last sign of a record, whatever it is.
            _ => {
                let record = format!(r#"{{"(price,{made_of}0"}}"#);
                (["c", "C"], [None, None, None, Some(record)])
            }
        };
        let (number, name) = (own.to_string(), Some("price"));
        answer.extend(row(&[
            Some(&number),
            name,
            name,
            None,
            Some(kind[0]),
            Some(kind[1]),
            list.as_deref(),
            values.as_deref(),
            range.as_deref(),
            Some("{}"),
            Some(record.as_deref().unwrap_or("{}")),
        ])?);
        made_of = own;
    }
    answer.extend(message(b'C', format!("SELECT {levels}\0").as_bytes())?);
    Ok(answer)
}

/// The message that says which columns the rows after it have, each with the number of its type.
fn columns(columns: &[(&str, usize)]) -> Result<Vec<u8>> {
    let mut body = count(columns.len())?;
    for (name, kind) in columns {
        body.extend_from_slice(name.as_bytes());
        // The end of its name, and no table it is a column of.
        body.extend_from_slice(&[0; 7]);
        body.extend(length(*kind)?);
        // Its size and what modifies it, and that its values are text.
        body.extend_from_slice(&[0xff; 6]);
        body.extend_from_slice(&[0; 2]);
    }
    message(b'T', &body)
}

fn row(values: &[Option<&str>]) -> Result<Vec<u8>> {
    let mut body = count(values.len())?;
    for value in values {
        match value {
            Some(value) => {
                body.extend(length(value.len())?);
                body.extend_from_slice(value.as_bytes());
            }
            None => body.extend_from_slice(&[0xff; 4]),
        }
    }
    message(b'D', &body)
}

fn message(kind: u8, body: &[u8]) -> Result<Vec<u8>> {
    let mut message = vec![kind];
    message.extend(length(body.len() + 4)?);
    message.extend_from_slice(body);
    Ok(message)
}

fn count(of: usize) -> Result<Vec<u8>> {
    let count = u16::try_from(of).map_err(Error::other)?;
    Ok(count.to_be_bytes().to_vec())
}

fn length(of: usize) -> Result<[u8; 4]> {
    let length = u32::try_from(of).map_err(Error::other)?;
    Ok(length.to_be_bytes())
}
