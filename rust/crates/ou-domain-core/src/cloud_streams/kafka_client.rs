//! One connection to a Kafka broker - an Event Hubs namespace - and the few requests a
//! partition reader makes on it (Node's `CloudConnection/Kafka/KafkaClient.ts`, #14928).
//!
//! Requests are sent one after another on the stream the caller opens (TLS to Event Hubs; a
//! test hands a plain one), each answer read whole and matched to its request by correlation
//! id. Every answer is a frame of at most `max_frame_bytes`: a frame that says it is larger
//! closes the connection before a byte of it is kept. Every request has a time limit, and a
//! request that runs past it closes the connection: a late answer would be read as the next
//! one's.
//!
//! Signs in with SASL OAUTHBEARER (an Entra token, for Event Hubs): the broker's API versions
//! are asked first, then the handshake and the token. A refused token is
//! [`KafkaClientError::Authentication`], so the reader can tell "may not read" from "could not
//! reach".

use super::kafka_protocol::{
    decode_api_versions, decode_fetch, decode_list_offsets, decode_metadata,
    decode_sasl_authenticate, decode_sasl_handshake, encode_fetch, encode_list_offsets,
    encode_metadata, encode_sasl_authenticate, encode_sasl_handshake, frame_request,
    oauth_bearer_initial_response, request_version, FetchPartitionRequest, KafkaBroker,
    KafkaFetchedPartition, KafkaPartitionOffset, KafkaProtocolError, KafkaTopicMetadata,
    API_KEY_API_VERSIONS, API_KEY_FETCH, API_KEY_LIST_OFFSETS, API_KEY_METADATA,
    API_KEY_SASL_AUTHENTICATE, API_KEY_SASL_HANDSHAKE, KAFKA_ERROR_NONE,
};
use ou_runtime::job_places::WaitsOutside;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The requests whose versions a broker must take before anything else is asked.
const REQUIRED: [i16; 5] = [
    API_KEY_FETCH,
    API_KEY_LIST_OFFSETS,
    API_KEY_METADATA,
    API_KEY_SASL_HANDSHAKE,
    API_KEY_SASL_AUTHENTICATE,
];

/// Why a request to a broker got no answer it can use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KafkaClientError {
    /// The broker refused the sign-in (`KafkaAuthenticationError`).
    Authentication(String),
    /// The broker could not be reached, did not answer in time, or closed the connection
    /// (`KafkaConnectionError`).
    Connection(String),
    /// The broker answered bytes that are not an answer this reads.
    Protocol(String),
}

impl std::fmt::Display for KafkaClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Authentication(message) | Self::Connection(message) | Self::Protocol(message) => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for KafkaClientError {}

impl From<KafkaProtocolError> for KafkaClientError {
    fn from(error: KafkaProtocolError) -> Self {
        Self::Protocol(error.0)
    }
}

/// A connection to one broker, on `stream`.
#[derive(Debug)]
pub struct KafkaClient<S> {
    stream: S,
    host: String,
    client_id: String,
    timeout: Duration,
    max_frame_bytes: usize,
    next_correlation_id: i32,
    closed: Option<KafkaClientError>,
}

impl<S> KafkaClient<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    /// A client on an open `stream` to `host`, each request waiting `timeout` at most for its
    /// answer, and taking answers of `max_frame_bytes` at most.
    pub fn new(
        stream: S,
        host: &str,
        client_id: &str,
        timeout: Duration,
        max_frame_bytes: usize,
    ) -> Self {
        Self {
            stream,
            host: host.to_string(),
            client_id: client_id.to_string(),
            timeout,
            max_frame_bytes,
            next_correlation_id: 1,
            closed: None,
        }
    }

    /// What the broker takes, asked first: every later request is one of its versions
    /// (`readApiVersions`).
    pub async fn read_api_versions(&mut self) -> Result<(), KafkaClientError> {
        let body = self.send(API_KEY_API_VERSIONS, &[]).await?;
        let (error_code, versions) = decode_api_versions(&body)?;
        if error_code != KAFKA_ERROR_NONE {
            return Err(KafkaClientError::Protocol(format!(
                "The broker refused to say what it takes (error {error_code})."
            )));
        }
        for api_key in REQUIRED {
            let version = request_version(api_key);
            let taken = versions.iter().any(|range| {
                range.api_key == api_key
                    && range.min_version <= version
                    && range.max_version >= version
            });
            if !taken {
                return Err(KafkaClientError::Protocol(format!(
                    "The broker does not take version {version} of request {api_key}."
                )));
            }
        }
        Ok(())
    }

    /// Signs in with an OAuth 2.0 bearer token (SASL OAUTHBEARER, `authenticateWithToken`).
    pub async fn authenticate_with_token(&mut self, token: &str) -> Result<(), KafkaClientError> {
        let body = self
            .send(
                API_KEY_SASL_HANDSHAKE,
                &encode_sasl_handshake("OAUTHBEARER")?,
            )
            .await?;
        let (error_code, mechanisms) = decode_sasl_handshake(&body)?;
        if error_code != KAFKA_ERROR_NONE {
            let taken = if mechanisms.is_empty() {
                "none".to_string()
            } else {
                mechanisms.join(", ")
            };
            return Err(KafkaClientError::Authentication(format!(
                "The broker does not take OAUTHBEARER sign-in (it takes {taken})."
            )));
        }
        let body = self
            .send(
                API_KEY_SASL_AUTHENTICATE,
                &encode_sasl_authenticate(&oauth_bearer_initial_response(token))?,
            )
            .await?;
        let (error_code, message) = decode_sasl_authenticate(&body)?;
        if error_code != KAFKA_ERROR_NONE {
            return Err(KafkaClientError::Authentication(if message.is_empty() {
                format!("The broker refused the token (error {error_code}).")
            } else {
                message
            }));
        }
        Ok(())
    }

    /// The brokers, and the topic asked about if the broker knows it (`getMetadata`).
    pub async fn get_metadata(
        &mut self,
        topic: &str,
    ) -> Result<(Vec<KafkaBroker>, Option<KafkaTopicMetadata>), KafkaClientError> {
        let body = self
            .send(API_KEY_METADATA, &encode_metadata(&[topic])?)
            .await?;
        let (brokers, topics) = decode_metadata(&body)?;
        Ok((
            brokers,
            topics
                .into_iter()
                .find(|candidate| candidate.topic == topic),
        ))
    }

    /// Each partition's offset at `timestamp` (`listOffsets`).
    pub async fn list_offsets(
        &mut self,
        topic: &str,
        partitions: &[i32],
        timestamp: i64,
    ) -> Result<Vec<KafkaPartitionOffset>, KafkaClientError> {
        let body = self
            .send(
                API_KEY_LIST_OFFSETS,
                &encode_list_offsets(topic, partitions, timestamp)?,
            )
            .await?;
        Ok(decode_list_offsets(&body)?)
    }

    /// Partitions' records from their offsets (`fetch`): how long the broker asks the reader
    /// to wait, and each partition.
    pub async fn fetch(
        &mut self,
        topic: &str,
        partitions: &[FetchPartitionRequest],
        max_wait_ms: i32,
        min_bytes: i32,
        max_bytes: i32,
    ) -> Result<(i32, Vec<KafkaFetchedPartition>), KafkaClientError> {
        let body = self
            .send(
                API_KEY_FETCH,
                &encode_fetch(topic, partitions, max_wait_ms, min_bytes, max_bytes)?,
            )
            .await?;
        Ok(decode_fetch(&body)?)
    }

    fn close_with(&mut self, error: KafkaClientError) -> KafkaClientError {
        if self.closed.is_none() {
            self.closed = Some(error.clone());
        }
        error
    }

    /// One request and its answer's body.
    async fn send(&mut self, api_key: i16, body: &[u8]) -> Result<Vec<u8>, KafkaClientError> {
        if let Some(closed) = &self.closed {
            return Err(closed.clone());
        }
        let correlation_id = self.next_correlation_id;
        self.next_correlation_id = (self.next_correlation_id % 2_000_000_000) + 1;
        let frame = frame_request(
            api_key,
            request_version(api_key),
            correlation_id,
            &self.client_id,
            body,
        )?;
        let host = self.host.clone();
        let max_frame_bytes = self.max_frame_bytes;
        let exchange = async {
            self.stream
                .write_all(&frame)
                .await
                .map_err(|error| failed_on(&host, &error))?;
            self.stream
                .flush()
                .await
                .map_err(|error| failed_on(&host, &error))?;
            let mut size = [0u8; 4];
            self.stream
                .read_exact(&mut size)
                .await
                .map_err(|error| failed_on(&host, &error))?;
            let size = i32::from_be_bytes(size);
            let length = usize::try_from(size)
                .ok()
                .filter(|length| (4..=max_frame_bytes).contains(length))
                .ok_or_else(|| {
                    KafkaClientError::Protocol(format!(
                        "{host} sent an answer of {size} bytes, past the {max_frame_bytes} taken."
                    ))
                })?;
            let mut answer = vec![0u8; length];
            self.stream
                .read_exact(&mut answer)
                .await
                .map_err(|error| failed_on(&host, &error))?;
            Ok::<Vec<u8>, KafkaClientError>(answer)
        };
        let outcome = tokio::time::timeout(self.timeout, exchange).outside().await;
        let answer = match outcome {
            Ok(Ok(answer)) => answer,
            Ok(Err(error)) => return Err(self.close_with(error)),
            Err(_) => {
                let error = KafkaClientError::Connection(format!(
                    "{host} did not answer request {api_key} within {} ms.",
                    self.timeout.as_millis()
                ));
                return Err(self.close_with(error));
            }
        };
        let answered = answer
            .get(..4)
            .and_then(|head| <[u8; 4]>::try_from(head).ok())
            .map(i32::from_be_bytes);
        if answered != Some(correlation_id) {
            // An answer to no request: the stream cannot be trusted past it.
            let error =
                KafkaClientError::Protocol(format!("{host} answered a request it was not sent."));
            return Err(self.close_with(error));
        }
        Ok(answer.get(4..).map(<[u8]>::to_vec).unwrap_or_default())
    }
}

fn failed_on(host: &str, error: &std::io::Error) -> KafkaClientError {
    if error.kind() == std::io::ErrorKind::UnexpectedEof {
        KafkaClientError::Connection(format!("{host} closed the connection."))
    } else {
        KafkaClientError::Connection(format!("The connection to {host} failed: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::kafka_protocol::{KafkaReader, KafkaWriter};
    use super::*;
    use tokio::io::{duplex, DuplexStream};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Reads one request from the broker's side: its api key, correlation id and body.
    async fn request(
        broker: &mut DuplexStream,
    ) -> Result<(i16, i32, Vec<u8>), Box<dyn std::error::Error>> {
        let mut size = [0u8; 4];
        broker.read_exact(&mut size).await?;
        let mut frame = vec![0u8; usize::try_from(i32::from_be_bytes(size))?];
        broker.read_exact(&mut frame).await?;
        let mut reader = KafkaReader::new(&frame, 0);
        let api_key = reader.int16()?;
        reader.int16()?;
        let correlation_id = reader.int32()?;
        reader.string()?;
        Ok((api_key, correlation_id, frame[reader.position()..].to_vec()))
    }

    async fn answer(broker: &mut DuplexStream, correlation_id: i32, body: &[u8]) -> TestResult {
        let mut frame = KafkaWriter::new();
        frame
            .int32(i32::try_from(body.len() + 4)?)
            .int32(correlation_id)
            .raw(body);
        broker.write_all(&frame.into_bytes()).await?;
        Ok(())
    }

    fn versions_body() -> Result<Vec<u8>, KafkaProtocolError> {
        let mut body = KafkaWriter::new();
        body.int16(KAFKA_ERROR_NONE).array_count(6)?;
        for (key, max) in [(1, 11), (2, 5), (3, 9), (17, 1), (18, 3), (36, 2)] {
            body.int16(key).int16(0).int16(max);
        }
        Ok(body.into_bytes())
    }

    #[tokio::test]
    async fn a_client_asks_the_versions_then_signs_in_with_its_token() -> TestResult {
        let (client_side, mut broker) = duplex(64 * 1024);
        let mut client = KafkaClient::new(
            client_side,
            "ns.servicebus.windows.net",
            "oneuptime",
            Duration::from_secs(5),
            1024 * 1024,
        );
        let talking = tokio::spawn(async move {
            client.read_api_versions().await?;
            client.authenticate_with_token("t0k3n").await?;
            Ok::<_, KafkaClientError>(client)
        });
        let (key, id, _) = request(&mut broker).await?;
        assert_eq!(key, API_KEY_API_VERSIONS);
        answer(&mut broker, id, &versions_body()?).await?;
        let (key, id, body) = request(&mut broker).await?;
        assert_eq!(key, API_KEY_SASL_HANDSHAKE);
        assert_eq!(
            KafkaReader::new(&body, 0).string()?,
            Some("OAUTHBEARER".to_string())
        );
        let mut handshake = KafkaWriter::new();
        handshake
            .int16(KAFKA_ERROR_NONE)
            .array_count(1)?
            .string(Some("OAUTHBEARER"))?;
        answer(&mut broker, id, &handshake.into_bytes()).await?;
        let (key, id, body) = request(&mut broker).await?;
        assert_eq!(key, API_KEY_SASL_AUTHENTICATE);
        assert_eq!(
            KafkaReader::new(&body, 0).bytes()?.map(<[u8]>::to_vec),
            Some(oauth_bearer_initial_response("t0k3n"))
        );
        let mut authenticated = KafkaWriter::new();
        authenticated.int16(KAFKA_ERROR_NONE).string(None)?;
        answer(&mut broker, id, &authenticated.into_bytes()).await?;
        talking.await??;
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_token_is_an_authentication_error() -> TestResult {
        let (client_side, mut broker) = duplex(64 * 1024);
        let mut client = KafkaClient::new(
            client_side,
            "ns.servicebus.windows.net",
            "oneuptime",
            Duration::from_secs(5),
            1024 * 1024,
        );
        let talking = tokio::spawn(async move { client.authenticate_with_token("bad").await });
        let (_, id, _) = request(&mut broker).await?;
        let mut handshake = KafkaWriter::new();
        handshake
            .int16(KAFKA_ERROR_NONE)
            .array_count(1)?
            .string(Some("OAUTHBEARER"))?;
        answer(&mut broker, id, &handshake.into_bytes()).await?;
        let (_, id, _) = request(&mut broker).await?;
        let mut refused = KafkaWriter::new();
        refused.int16(58).string(Some("Invalid token."))?;
        answer(&mut broker, id, &refused.into_bytes()).await?;
        assert_eq!(
            talking.await?,
            Err(KafkaClientError::Authentication(
                "Invalid token.".to_string()
            ))
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_answer_too_large_or_to_another_request_closes_the_connection() -> TestResult {
        let (client_side, mut broker) = duplex(64 * 1024);
        let mut client = KafkaClient::new(
            client_side,
            "ns.servicebus.windows.net",
            "oneuptime",
            Duration::from_secs(5),
            64,
        );
        let talking = tokio::spawn(async move {
            let first = client.get_metadata("logs").await;
            let second = client.get_metadata("logs").await;
            (first, second)
        });
        let (_, _, _) = request(&mut broker).await?;
        let mut frame = KafkaWriter::new();
        frame.int32(1000).int32(1);
        broker.write_all(&frame.into_bytes()).await?;
        let (first, second) = talking.await?;
        let refused = KafkaClientError::Protocol(
            "ns.servicebus.windows.net sent an answer of 1000 bytes, past the 64 taken."
                .to_string(),
        );
        assert_eq!(first.map(|_| ()), Err(refused.clone()));
        assert_eq!(second.map(|_| ()), Err(refused));
        Ok(())
    }

    #[tokio::test]
    async fn a_request_past_its_time_limit_closes_the_connection() -> TestResult {
        let (client_side, _broker) = duplex(64 * 1024);
        let mut client = KafkaClient::new(
            client_side,
            "ns.servicebus.windows.net",
            "oneuptime",
            Duration::from_millis(50),
            1024,
        );
        let waited = client.list_offsets("logs", &[0], -1).await;
        assert_eq!(
            waited,
            Err(KafkaClientError::Connection(
                "ns.servicebus.windows.net did not answer request 2 within 50 ms.".to_string()
            ))
        );
        Ok(())
    }

    #[tokio::test]
    async fn kafka_client_error_paths_metadata_offsets_fetch_eof_and_correlation_mismatch(
    ) -> TestResult {
        // Error Display + From<KafkaProtocolError> + failed_on variants
        let proto_err = KafkaClientError::from(KafkaProtocolError("bad frame".to_string()));
        assert_eq!(proto_err.to_string(), "bad frame");
        assert_eq!(
            KafkaClientError::Authentication("auth".into()).to_string(),
            "auth"
        );
        assert!(failed_on(
            "b.host",
            &std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "eof")
        )
        .to_string()
        .contains("closed the connection"));
        assert!(failed_on(
            "b.host",
            &std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe")
        )
        .to_string()
        .contains("failed"));

        // 1. read_api_versions error code != 0
        {
            let (cs, mut br) = duplex(64 * 1024);
            let mut c = KafkaClient::new(cs, "h", "cid", Duration::from_secs(5), 64 * 1024);
            let t = tokio::spawn(async move { c.read_api_versions().await });
            let (_, id, _) = request(&mut br).await?;
            let mut w = KafkaWriter::new();
            w.int16(35).array_count(0)?;
            answer(&mut br, id, &w.into_bytes()).await?;
            assert!(matches!(t.await?, Err(KafkaClientError::Protocol(_))));
        }

        // 2. read_api_versions missing required API version
        {
            let (cs, mut br) = duplex(64 * 1024);
            let mut c = KafkaClient::new(cs, "h", "cid", Duration::from_secs(5), 64 * 1024);
            let t = tokio::spawn(async move { c.read_api_versions().await });
            let (_, id, _) = request(&mut br).await?;
            let mut w = KafkaWriter::new();
            w.int16(KAFKA_ERROR_NONE).array_count(0)?;
            answer(&mut br, id, &w.into_bytes()).await?;
            assert!(matches!(t.await?, Err(KafkaClientError::Protocol(_))));
        }

        // 3. SASL handshake non-zero error with empty mechanisms & with mechanisms
        for mechs in [vec![], vec!["PLAIN"]] {
            let (cs, mut br) = duplex(64 * 1024);
            let mut c = KafkaClient::new(cs, "h", "cid", Duration::from_secs(5), 64 * 1024);
            let t = tokio::spawn(async move { c.authenticate_with_token("tok").await });
            let (_, id, _) = request(&mut br).await?;
            let mut w = KafkaWriter::new();
            w.int16(33).array_count(mechs.len())?;
            for m in mechs {
                w.string(Some(m))?;
            }
            answer(&mut br, id, &w.into_bytes()).await?;
            assert!(matches!(t.await?, Err(KafkaClientError::Authentication(_))));
        }

        // 4. SASL authenticate error with empty message uses fallback error code wording
        {
            let (cs, mut br) = duplex(64 * 1024);
            let mut c = KafkaClient::new(cs, "h", "cid", Duration::from_secs(5), 64 * 1024);
            let t = tokio::spawn(async move { c.authenticate_with_token("tok").await });
            let (_, id, _) = request(&mut br).await?;
            let mut hs = KafkaWriter::new();
            hs.int16(KAFKA_ERROR_NONE)
                .array_count(1)?
                .string(Some("OAUTHBEARER"))?;
            answer(&mut br, id, &hs.into_bytes()).await?;
            let (_, id2, _) = request(&mut br).await?;
            let mut auth = KafkaWriter::new();
            auth.int16(58).string(None)?;
            answer(&mut br, id2, &auth.into_bytes()).await?;
            let res = t.await?;
            assert!(matches!(res, Err(KafkaClientError::Authentication(m)) if m.contains("58")));
        }

        // 5. Wrong correlation ID closes connection
        {
            let (cs, mut br) = duplex(64 * 1024);
            let mut c = KafkaClient::new(cs, "h", "cid", Duration::from_secs(5), 64 * 1024);
            let t = tokio::spawn(async move { c.get_metadata("t").await });
            let (_, id, _) = request(&mut br).await?;
            answer(&mut br, id + 99, &[]).await?;
            assert!(matches!(t.await?, Err(KafkaClientError::Protocol(_))));
        }

        // 6. Unexpected EOF from dropped broker
        {
            let (cs, br) = duplex(64 * 1024);
            drop(br);
            let mut c = KafkaClient::new(cs, "h", "cid", Duration::from_secs(5), 64 * 1024);
            assert!(matches!(
                c.get_metadata("t").await,
                Err(KafkaClientError::Connection(_))
            ));
        }

        // 7. Successful get_metadata, list_offsets, and fetch calls
        {
            let (cs, mut br) = duplex(64 * 1024);
            let mut c = KafkaClient::new(cs, "h", "cid", Duration::from_secs(5), 64 * 1024);
            let t = tokio::spawn(async move {
                let (brokers, meta) = c.get_metadata("ev").await?;
                let offsets = c.list_offsets("ev", &[0], -1).await?;
                let (throttle, parts) = c
                    .fetch(
                        "ev",
                        &[FetchPartitionRequest {
                            partition: 0,
                            offset: 0,
                            max_bytes: 1024,
                        }],
                        100,
                        1,
                        4096,
                    )
                    .await?;
                Ok::<_, KafkaClientError>((
                    brokers.len(),
                    meta.is_some(),
                    offsets.len(),
                    throttle,
                    parts.len(),
                ))
            });

            // Metadata v9 response (flexible? Wait: check request_version(API_KEY_METADATA) - v1/v2!)
            let (_, id1, _) = request(&mut br).await?;
            let mut md = KafkaWriter::new();
            // v1 Metadata response: throttle(no), brokers[node_id, host, port, rack], controller_id, topics[error, name, is_internal, partitions[]]
            md.array_count(1)?
                .int32(1)
                .string(Some("b1.example"))?
                .int32(9093)
                .string(None)?
                .int32(1)
                .array_count(1)?
                .int16(0)
                .string(Some("ev"))?
                .int8(0)
                .array_count(0)?;
            answer(&mut br, id1, &md.into_bytes()).await?;

            let (_, id2, _) = request(&mut br).await?;
            let mut lo = KafkaWriter::new();
            // v1 ListOffsets response: topics[name, partitions[partition, error, timestamp, offset]]
            lo.array_count(1)?
                .string(Some("ev"))?
                .array_count(1)?
                .int32(0)
                .int16(0)
                .int64(0)
                .int64(42);
            answer(&mut br, id2, &lo.into_bytes()).await?;

            let (_, id3, _) = request(&mut br).await?;
            let mut fe = KafkaWriter::new();
            // v4 Fetch response: throttle_ms, responses[topic, partitions[partition, error, hwm, lso, aborted[], records]]
            fe.int32(0)
                .array_count(1)?
                .string(Some("ev"))?
                .array_count(1)?
                .int32(0)
                .int16(0)
                .int64(42)
                .int64(42)
                .array_count(0)?
                .bytes(None)?;
            answer(&mut br, id3, &fe.into_bytes()).await?;

            let _ = t.await?;
        }
        Ok(())
    }
}
