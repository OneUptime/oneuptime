//! A request as a whole: read from what was sent, and let go of once its rows are stored. Neither
//! has parts for others to have their turn between, so both are done out of their way.

use super::key_resources::{as_kept, OfResources};
use super::*;
use ou_runtime::turns::out_of_the_way;
use std::ops::Deref;

/// What was sent to be stored.
pub(super) enum Sent<'a, Request: Clone> {
    /// The body of a request of OpenTelemetry's, decompressed.
    Body { bytes: &'a [u8], is_protobuf: bool },
    /// What a request of another protocol was read as.
    Read(Cow<'a, Request>),
}

/// A request of one signal.
pub(super) trait SignalRequest: OfResources {
    const SIGNAL: BudgetSignal;

    fn from_protobuf(body: &[u8]) -> Result<Self, CodecError>;

    fn from_json(body: &[u8]) -> Result<Self, CodecError>;

    /// `request`, with what its senders write in a way of their own put right.
    fn repaired(request: Cow<'_, Self>) -> Cow<'_, Self> {
        request
    }

    /// What its rows come to, for a log that holds `max_log_bytes`.
    fn bytes_of_rows(&self, max_log_bytes: usize) -> Result<RowsBytes, UnpackedTooLarge>;
}

macro_rules! signal_requests {
    ($(
        $request:ty: $signal:ident {
            $from_protobuf:path, $from_json:path, $bytes_of_rows:path $(, repaired by $repaired:path)?
        }
    )+) => {$(
        impl SignalRequest for $request {
            const SIGNAL: BudgetSignal = BudgetSignal::$signal;

            fn from_protobuf(body: &[u8]) -> Result<Self, CodecError> {
                $from_protobuf(body)
            }

            fn from_json(body: &[u8]) -> Result<Self, CodecError> {
                $from_json(body)
            }

            $(fn repaired(request: Cow<'_, Self>) -> Cow<'_, Self> {
                $repaired(request)
            })?

            fn bytes_of_rows(&self, max_log_bytes: usize) -> Result<RowsBytes, UnpackedTooLarge> {
                $bytes_of_rows(self, max_log_bytes)
            }
        }
    )+};
}

signal_requests! {
    OtlpLogsRequest: Logs { decode_logs_protobuf, decode_logs_json, logs_bytes }
    OtlpTracesRequest: Traces {
        decode_traces_protobuf, decode_traces_json, traces_bytes, repaired by repair_request
    }
    OtlpMetricsRequest: Metrics { decode_metrics_protobuf, decode_metrics_json, metrics_bytes }
    OtlpProfilesRequest: Profiles {
        decode_profiles_protobuf, decode_profiles_json, profiles_bytes
    }
}

/// A request that was read, as its rows are made of it.
pub(super) struct WholeRequest<'a, Request: Clone> {
    request: Cow<'a, Request>,
    /// About what its rows come to.
    pub(super) bytes_of_rows: Result<RowsBytes, UnpackedTooLarge>,
    /// How long it was, decompressed.
    bytes: usize,
}

impl<Request: Clone> Deref for WholeRequest<'_, Request> {
    type Target = Request;

    fn deref(&self) -> &Request {
        &self.request
    }
}

impl<'a, Request: SignalRequest> WholeRequest<'a, Request> {
    /// Reads what was `sent` by whom it is `authorized`, as it is stored in a log that holds
    /// `max_log_bytes`.
    pub(super) async fn read(
        sent: Sent<'a, Request>,
        authorized: &AuthorizedIngest,
        max_log_bytes: usize,
    ) -> Result<Self, CodecError> {
        let bytes = match &sent {
            Sent::Body { bytes, .. } => bytes.len(),
            Sent::Read(_) => usize::try_from(authorized.counted.bytes).unwrap_or(usize::MAX),
        };
        let read = || {
            let request = match sent {
                Sent::Body { bytes, is_protobuf } => {
                    let request = if is_protobuf {
                        Request::from_protobuf(bytes)
                    } else {
                        Request::from_json(bytes)
                    };
                    let request = request?;
                    count_decoded(Request::SIGNAL, bytes.len());
                    Cow::Owned(request)
                }
                Sent::Read(request) => request,
            };
            // What its key makes of a request comes after, so that a pinned service keeps its name.
            let request = as_kept(Request::repaired(request), &authorized.policy);
            Ok(Self {
                bytes_of_rows: request.bytes_of_rows(max_log_bytes),
                request,
                bytes,
            })
        };
        out_of_the_way(bytes, read).await
    }

    /// Lets go of the request. It is made of many small pieces: to give back the memory of each
    /// takes nearly as long as to read it did.
    pub(super) async fn let_go(self) {
        if let Cow::Owned(request) = self.request {
            out_of_the_way(self.bytes, || drop(request)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_http::key_resources::MaySay;
    use ou_runtime::testing::others_go_on;
    use ou_runtime::turns::BYTES_IN_PLACE;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    /// What was done of a request, and whether others went on meanwhile.
    static DONE: Mutex<Vec<(&str, bool)>> = Mutex::new(Vec::new());

    fn doing(what: &'static str) {
        DONE.lock().push((what, others_go_on()));
    }

    fn done() -> Vec<(&'static str, bool)> {
        std::mem::take(&mut *DONE.lock())
    }

    /// A request each step of whose reading waits for another task.
    #[derive(Clone)]
    struct Slow;

    impl Drop for Slow {
        fn drop(&mut self) {
            doing("let go");
        }
    }

    impl OfResources for Slow {
        fn resources(&self) -> impl Iterator<Item = &OtlpResource> {
            doing("read its resources");
            std::iter::empty()
        }

        fn resources_mut(&mut self) -> impl Iterator<Item = &mut Option<OtlpResource>> {
            std::iter::empty()
        }

        fn correct_records(&mut self, _: &MaySay) {}
    }

    impl SignalRequest for Slow {
        const SIGNAL: BudgetSignal = BudgetSignal::Logs;

        fn from_protobuf(_: &[u8]) -> Result<Self, CodecError> {
            doing("decode protobuf");
            Ok(Self)
        }

        fn from_json(_: &[u8]) -> Result<Self, CodecError> {
            doing("decode JSON");
            Err(CodecError::InvalidJson("no such letter".to_string()))
        }

        fn repaired(request: Cow<'_, Self>) -> Cow<'_, Self> {
            doing("repair");
            request
        }

        fn bytes_of_rows(&self, max_log_bytes: usize) -> Result<RowsBytes, UnpackedTooLarge> {
            doing("count its rows");
            Ok(RowsBytes {
                all: max_log_bytes,
                largest: 1,
            })
        }
    }

    fn sent_with(bytes: usize) -> AuthorizedIngest {
        AuthorizedIngest {
            policy: TelemetryIngestionKeyPolicy {
                project_id: "shop".to_string(),
                ingestion_key_id: "key".to_string(),
                key_type: TelemetryIngestionKeyType::Server,
                is_enabled: true,
                expires_at: None,
                allowed_origins: Vec::new(),
                pinned_service_name: None,
                requests_per_minute_limit: None,
            },
            resolved_client_origin: None,
            counted: BatchCount {
                bytes: bytes as u64,
                charge: None,
            },
        }
    }

    /// The runtime's only thread reads the request, and others go on with each step of that.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn others_go_on_while_a_large_request_is_read_and_let_go() -> TestResult {
        let reads = async {
            let body = vec![0; BYTES_IN_PLACE + 1];
            let read = |is_protobuf| Sent::Body {
                bytes: &body,
                is_protobuf,
            };
            let key = sent_with(0);
            let request: WholeRequest<'_, Slow> = WholeRequest::read(read(true), &key, 7).await?;
            let counted = RowsBytes { all: 7, largest: 1 };
            assert_eq!(request.bytes_of_rows, Ok(counted));
            assert_eq!(
                done(),
                [
                    ("decode protobuf", true),
                    ("repair", true),
                    ("read its resources", true),
                    ("count its rows", true),
                ]
            );
            request.let_go().await;
            assert_eq!(done(), [("let go", true)]);

            let refused: Result<WholeRequest<'_, Slow>, _> =
                WholeRequest::read(read(false), &key, 7).await;
            assert!(refused.is_err_and(|error| error.to_string().contains("no such letter")));
            assert_eq!(done(), [("decode JSON", true)]);

            // What another protocol was read as, by what it was sent as.
            let key = sent_with(BYTES_IN_PLACE + 1);
            let sent = Sent::Read(Cow::Owned(Slow));
            let request: WholeRequest<'_, Slow> = WholeRequest::read(sent, &key, 7).await?;
            request.let_go().await;
            assert_eq!(
                done(),
                [
                    ("repair", true),
                    ("read its resources", true),
                    ("count its rows", true),
                    ("let go", true),
                ]
            );
            TestResult::Ok(())
        };
        tokio::spawn(reads).await?
    }

    #[tokio::test]
    async fn a_lent_request_is_not_let_go() -> TestResult {
        let logs = OtlpLogsRequest::default();
        let lent = Sent::Read(Cow::Borrowed(&logs));
        let request = WholeRequest::read(lent, &sent_with(BYTES_IN_PLACE + 1), 1_000).await?;
        assert!(matches!(request.request, Cow::Borrowed(_)));
        assert_eq!(request.bytes_of_rows, Ok(RowsBytes::default()));
        request.let_go().await;
        assert_eq!(logs, OtlpLogsRequest::default());
        Ok(())
    }
}
