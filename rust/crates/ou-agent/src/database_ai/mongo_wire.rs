//! One connection to one MongoDB server, as Node's agent opened it with the mongodb driver
//! (`connectMongo` in `DatabaseDrivers.ts`: `directConnection`, a pool of one, no retries): its
//! wire protocol's `OP_MSG`, which every server since 3.6 speaks.
//!
//! - The handshake (`hello`, or `isMaster` on a server older than 4.4.2) names the agent
//!   (`client.application.name`), which is how the diagnostics leave the agent's own operations
//!   out of `$currentOp`, and asks which SCRAM mechanisms the user has.
//! - A user logs in with SCRAM-SHA-256 when the server offers it, else SCRAM-SHA-1, on the
//!   authentication database (`ONEUPTIME_AI_DATABASE_NAME`, `admin` by default). The password
//!   is never sent; the server's signature is checked.
//! - Every command carries its database (`$db`), and, on a replica set member, the
//!   `primaryPreferred` read preference the driver sends on a direct connection, so a
//!   secondary answers too.
//!
//! A reply is read as relaxed Extended JSON ([`super::bson`]); one with `ok: 0` is the server's
//! error, its code and words kept.

use super::bson::{bson_of, decode_document, doc, encode_document, Bson};
use super::drivers::{DatabaseConnectOptions, MongoConnection, CLOSE_TIMEOUT};
use super::net::{connect_stream, io_failure, DatabaseStream};
use super::scram::{ScramClient, ScramMechanism};
use super::types::DbError;
use super::value::{to_number, Obj, Val};
use async_trait::async_trait;
use base64::Engine as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// `OP_MSG`'s opcode.
pub const OP_MSG: i32 = 2013;
/// The largest message the agent reads (MongoDB's own limit is 48 MB).
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// One connection.
pub struct MongoWireConnection {
    stream: Box<dyn DatabaseStream>,
    request_id: i32,
    /// A replica set member: commands carry `$readPreference: primaryPreferred`.
    is_replica_set_member: bool,
    endpoint: String,
}

impl std::fmt::Debug for MongoWireConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MongoWireConnection")
            .field("endpoint", &self.endpoint)
            .field("is_replica_set_member", &self.is_replica_set_member)
            .finish_non_exhaustive()
    }
}

/// An `OP_MSG` with one body section.
pub fn encode_op_msg(request_id: i32, body: &Bson) -> Vec<u8> {
    let document = encode_document(body);
    let length = i32::try_from(16 + 4 + 1 + document.len()).unwrap_or(i32::MAX);
    let mut out = Vec::with_capacity(document.len() + 21);
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&request_id.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&OP_MSG.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.push(0);
    out.extend(document);
    out
}

/// The body of an `OP_MSG` (its header already read): the kind-0 section's document.
pub fn decode_op_msg_body(body: &[u8]) -> Result<Obj, String> {
    let flags = u32::from_le_bytes(
        body.get(..4)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or("a short OP_MSG")?,
    );
    // A checksum, when the server added one, closes the message.
    let end = if flags & 1 == 1 {
        body.len().saturating_sub(4)
    } else {
        body.len()
    };
    let mut at = 4usize;
    let mut found: Option<Obj> = None;
    while at < end {
        let kind = *body.get(at).ok_or("a short OP_MSG section")?;
        at += 1;
        let rest = body.get(at..end).ok_or("a short OP_MSG section")?;
        match kind {
            0 => {
                let (document, used) = decode_document(rest)?;
                found = Some(document);
                at += used;
            }
            1 => {
                let size = rest
                    .get(..4)
                    .and_then(|bytes| bytes.try_into().ok())
                    .map(i32::from_le_bytes)
                    .and_then(|size| usize::try_from(size).ok())
                    .filter(|&size| size >= 4 && size <= rest.len())
                    .ok_or("a short document sequence")?;
                at += size;
            }
            other => return Err(format!("an OP_MSG section of kind {other}")),
        }
    }
    found.ok_or_else(|| "an OP_MSG without a body".to_string())
}

/// The server's error in a reply with `ok: 0`, as the driver's `MongoServerError` held it.
pub fn reply_error(reply: &Obj) -> Option<DbError> {
    let ok = reply.get("ok").and_then(to_number).unwrap_or(0.0);
    if ok == 1.0 {
        return None;
    }
    let message = reply
        .get("errmsg")
        .and_then(Val::as_str)
        .unwrap_or("the server answered with ok: 0")
        .to_string();
    Some(DbError {
        mongo_code: reply
            .get("code")
            .and_then(to_number)
            .map(|code| code as i64),
        message,
        ..DbError::default()
    })
}

fn binary_payload(reply: &Obj) -> Result<String, DbError> {
    let payload = reply
        .get("payload")
        .and_then(Val::as_object)
        .and_then(|binary| binary.get("$binary"))
        .and_then(Val::as_object)
        .and_then(|binary| binary.get("base64"))
        .and_then(Val::as_str)
        .ok_or_else(|| DbError::message("the server's SCRAM reply has no payload"))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload)
        .map_err(|err| DbError::message(format!("the server's SCRAM payload: {err}")))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// What the agent tells the server about itself (the driver's `client` metadata).
fn client_metadata(application_name: &str) -> Bson {
    doc(vec![
        (
            "application",
            doc(vec![("name", Bson::Str(application_name.to_string()))]),
        ),
        (
            "driver",
            doc(vec![
                ("name", Bson::Str("oneuptime-agent".to_string())),
                ("version", Bson::Str(env!("CARGO_PKG_VERSION").to_string())),
            ]),
        ),
        (
            "os",
            doc(vec![
                ("type", Bson::Str(std::env::consts::OS.to_string())),
                (
                    "architecture",
                    Bson::Str(std::env::consts::ARCH.to_string()),
                ),
            ]),
        ),
        ("platform", Bson::Str("Rust".to_string())),
    ])
}

impl MongoWireConnection {
    /// Connects, shakes hands, and logs in when there is a user.
    pub async fn connect(options: &DatabaseConnectOptions) -> Result<Self, DbError> {
        let stream = connect_stream(&options.host, options.port, &options.tls).await?;
        let mut connection = Self {
            stream,
            request_id: 0,
            is_replica_set_member: false,
            endpoint: super::settings::format_database_endpoint(&options.host, options.port),
        };
        let handshake = |command: &str| {
            let mut pairs: Vec<(&str, Bson)> = vec![
                (command, Bson::Int32(1)),
                ("helloOk", Bson::Bool(true)),
                ("client", client_metadata(&options.application_name)),
                ("compression", Bson::Arr(Vec::new())),
            ];
            if !options.username.is_empty() {
                pairs.push((
                    "saslSupportedMechs",
                    Bson::Str(format!("{}.{}", options.database, options.username)),
                ));
            }
            pairs.push(("$db", Bson::Str("admin".to_string())));
            doc(pairs)
        };
        let hello = match connection.round_trip(&handshake("hello")).await? {
            reply if reply_error(&reply).is_some_and(|err| err.mongo_code == Some(59)) => {
                connection.round_trip(&handshake("isMaster")).await?
            }
            reply => reply,
        };
        if let Some(err) = reply_error(&hello) {
            return Err(err);
        }
        let is_mongos = hello.get("msg").and_then(Val::as_str) == Some("isdbgrid");
        connection.is_replica_set_member = !is_mongos
            && (hello.has("setName") || hello.get("isreplicaset").is_some_and(Val::is_true));
        if !options.username.is_empty() {
            let offered: Vec<String> = hello
                .get("saslSupportedMechs")
                .and_then(Val::as_array)
                .unwrap_or_default()
                .iter()
                .filter_map(|name| name.as_str().map(str::to_string))
                .collect();
            connection
                .authenticate(options, ScramMechanism::negotiate(&offered))
                .await?;
        }
        Ok(connection)
    }

    async fn authenticate(
        &mut self,
        options: &DatabaseConnectOptions,
        mechanism: ScramMechanism,
    ) -> Result<(), DbError> {
        let mut client = ScramClient::new(
            mechanism,
            &options.username,
            &options.password,
            &ScramClient::random_nonce(),
        );
        let database = Bson::Str(options.database.clone());
        let start = self
            .round_trip(&doc(vec![
                ("saslStart", Bson::Int32(1)),
                ("mechanism", Bson::Str(mechanism.name().to_string())),
                (
                    "payload",
                    Bson::Binary(0, client.first_message().into_bytes()),
                ),
                ("autoAuthorize", Bson::Int32(1)),
                (
                    "options",
                    doc(vec![("skipEmptyExchange", Bson::Bool(true))]),
                ),
                ("$db", database.clone()),
            ]))
            .await?;
        if let Some(err) = reply_error(&start) {
            return Err(err);
        }
        let conversation = start.get("conversationId").cloned().unwrap_or(Val::Null);
        let final_message = client
            .final_message(&binary_payload(&start)?)
            .map_err(DbError::message)?;
        let mut reply = self
            .round_trip(&doc(vec![
                ("saslContinue", Bson::Int32(1)),
                ("conversationId", bson_of(&conversation)),
                ("payload", Bson::Binary(0, final_message.into_bytes())),
                ("$db", database.clone()),
            ]))
            .await?;
        if let Some(err) = reply_error(&reply) {
            return Err(err);
        }
        client
            .verify_server_final(&binary_payload(&reply)?)
            .map_err(DbError::message)?;
        // A server that does not skip the empty exchange asks for one more round.
        for _ in 0..2 {
            if reply.get("done").is_some_and(Val::is_true) {
                return Ok(());
            }
            reply = self
                .round_trip(&doc(vec![
                    ("saslContinue", Bson::Int32(1)),
                    ("conversationId", bson_of(&conversation)),
                    ("payload", Bson::Binary(0, Vec::new())),
                    ("$db", database.clone()),
                ]))
                .await?;
            if let Some(err) = reply_error(&reply) {
                return Err(err);
            }
        }
        Err(DbError::message(
            "the server did not finish the SCRAM conversation",
        ))
    }

    /// One message out, its reply back.
    async fn round_trip(&mut self, body: &Bson) -> Result<Obj, DbError> {
        self.request_id = self.request_id.wrapping_add(1);
        let message = encode_op_msg(self.request_id, body);
        self.stream
            .write_all(&message)
            .await
            .map_err(|err| io_failure(&err, &self.endpoint))?;
        self.stream
            .flush()
            .await
            .map_err(|err| io_failure(&err, &self.endpoint))?;
        loop {
            let mut header = [0u8; 16];
            self.stream
                .read_exact(&mut header)
                .await
                .map_err(|err| io_failure(&err, &self.endpoint))?;
            let length = i32::from_le_bytes([header[0], header[1], header[2], header[3]]);
            let response_to = i32::from_le_bytes([header[8], header[9], header[10], header[11]]);
            let opcode = i32::from_le_bytes([header[12], header[13], header[14], header[15]]);
            let length = usize::try_from(length)
                .ok()
                .filter(|length| (16..=MAX_MESSAGE_BYTES).contains(length))
                .ok_or_else(|| DbError::message("the server sent a message of no usable length"))?;
            let mut body = vec![0u8; length - 16];
            self.stream
                .read_exact(&mut body)
                .await
                .map_err(|err| io_failure(&err, &self.endpoint))?;
            if response_to != self.request_id {
                // Not the answer to this request: never expected on a connection of one.
                continue;
            }
            if opcode != OP_MSG {
                return Err(DbError::message(format!(
                    "the server answered with opcode {opcode}, not OP_MSG"
                )));
            }
            return decode_op_msg_body(&body).map_err(DbError::message);
        }
    }

    /// One command on one database.
    pub async fn run_command(&mut self, database: &str, command: &Obj) -> Result<Obj, DbError> {
        let mut pairs: Vec<(String, Bson)> = command
            .entries()
            .iter()
            .map(|(key, value)| (key.clone(), bson_of(value)))
            .collect();
        pairs.push(("$db".to_string(), Bson::Str(database.to_string())));
        if self.is_replica_set_member {
            pairs.push((
                "$readPreference".to_string(),
                doc(vec![("mode", Bson::Str("primaryPreferred".to_string()))]),
            ));
        }
        let reply = self.round_trip(&Bson::Doc(pairs)).await?;
        match reply_error(&reply) {
            Some(err) => Err(err),
            None => Ok(reply),
        }
    }
}

#[async_trait]
impl MongoConnection for MongoWireConnection {
    async fn command(&mut self, database: &str, command: Obj) -> Result<Obj, DbError> {
        self.run_command(database, &command).await
    }

    async fn close(mut self: Box<Self>) {
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, self.stream.shutdown()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_op_msg_body_skips_valid_kind1_and_rejects_malformed_sections() -> Result<(), String> {
        let payload = encode_document(&doc(vec![("ok", Bson::Double(1.0))]));
        // Valid kind-1 section (size = 4 + identifier "docs\0" = 9) followed by kind-0 body + CRC32 checksum flag.
        let mut msg = Vec::new();
        msg.extend_from_slice(&1u32.to_le_bytes()); // flags = checksumPresent
        msg.push(1); // kind 1
        let seq_id = b"docs\0";
        let seq_size = i32::try_from(4 + seq_id.len()).map_err(|e| e.to_string())?;
        msg.extend_from_slice(&seq_size.to_le_bytes());
        msg.extend_from_slice(seq_id);
        msg.push(0); // kind 0
        msg.extend_from_slice(&payload);
        msg.extend_from_slice(&[0u8; 4]); // trailing checksum
        let decoded = decode_op_msg_body(&msg)?;
        assert_eq!(decoded.at("ok"), Val::Num(1.0));

        // Kind-1 with size < 4 (0 or 3) must fail rather than looping inside the size header.
        for bad_size in [0i32, 3i32, -1i32] {
            let mut bad = Vec::new();
            bad.extend_from_slice(&0u32.to_le_bytes());
            bad.push(1);
            bad.extend_from_slice(&bad_size.to_le_bytes());
            bad.push(0);
            bad.extend_from_slice(&payload);
            assert!(
                decode_op_msg_body(&bad).is_err(),
                "size {bad_size} must be rejected"
            );
        }

        // Kind-1 with size exceeding remaining bytes must fail even after a valid kind-0 section.
        let mut oversized = Vec::new();
        oversized.extend_from_slice(&0u32.to_le_bytes());
        oversized.push(0);
        oversized.extend_from_slice(&payload);
        oversized.push(1);
        oversized.extend_from_slice(&100i32.to_le_bytes());
        oversized.extend_from_slice(b"short");
        assert!(decode_op_msg_body(&oversized).is_err());

        // Unknown section kind must fail.
        let mut unknown = Vec::new();
        unknown.extend_from_slice(&0u32.to_le_bytes());
        unknown.push(2);
        assert!(decode_op_msg_body(&unknown).is_err());
        Ok(())
    }
}
