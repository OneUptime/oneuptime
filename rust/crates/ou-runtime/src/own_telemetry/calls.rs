//! The spans of what a piece of work waits for: its queries, its commands to Valkey and its
//! requests to OneUptime's own services.
//!
//! Each is a span of kind client in the trace that is open where it is asked. Where none is open,
//! and in a trace that is not sent, nobody asks what the call is, and there is no span.

use super::spans::{innermost, said};
use super::statements::{table_of_statement, text_of_statement};
use super::*;
use crate::app_metrics::database::{DbPoolRole, DbSystem};

/// OTLP's number of a span of kind client.
const CLIENT: u8 = 3;
/// The most characters of an error's message: a span's status is a summary.
const LONGEST_MESSAGE: usize = 500;

/// The database that is asked.
#[derive(Debug, Clone, Default)]
pub struct DatabaseServer {
    /// Its host's name or address.
    pub address: String,
    /// Its port.
    pub port: u16,
    /// Its name there: a number for Valkey.
    pub namespace: String,
}

/// A query, or a command to Valkey.
#[derive(Debug, Clone, Copy)]
pub struct DatabaseCall<'a> {
    /// What kind of database is asked.
    pub system: DbSystem,
    /// Which one.
    pub server: &'a DatabaseServer,
    /// Over which of the server's pools, where there are several.
    pub pool: Option<DbPoolRole>,
    /// What is asked, such as `SELECT` or `GET`.
    pub operation: &'a str,
    /// The statement: its table is said, and its text without the values. Of a command to Valkey
    /// there is none, since its keys may name people.
    pub statement: Option<&'a str>,
}

/// Whether a call that is asked here is a span: in the trace that is open here, if that is sent.
pub fn calls_are_traced() -> bool {
    innermost().is_some_and(|open| open.is_kept)
}

/// A call that goes on. One that is dropped was given up.
#[derive(Debug, Default)]
pub struct CallSpan(Option<Box<OtlpSpanRecord>>);

impl CallSpan {
    /// `call`, which was asked `ago`.
    pub fn of_database(call: &DatabaseCall<'_>, ago: Duration) -> Self {
        Self::begin(ago, || {
            let table = call.statement.and_then(table_of_statement);
            let name = match &table {
                Some(table) => format!("{} {table}", call.operation),
                None => call.operation.to_string(),
            };
            let mut attributes = vec![
                ("db.system.name", call.system.as_str().into()),
                ("db.operation.name", call.operation.into()),
                ("db.query.summary", name.as_str().into()),
                ("db.namespace", call.server.namespace.as_str().into()),
                ("server.address", call.server.address.as_str().into()),
                ("server.port", i64::from(call.server.port).into()),
            ];
            let table = table.map(OtlpAttributeValue::String);
            attributes.extend(table.map(|table| ("db.collection.name", table)));
            let text = call.statement.map(text_of_statement);
            attributes.extend(text.map(|text| ("db.query.text", OtlpAttributeValue::String(text))));
            let pool = call.pool.map(DbPoolRole::as_str);
            attributes.extend(pool.map(|pool| ("db.pool.role", pool.into())));
            (name, attributes)
        })
    }

    /// The request of `method` that is sent now to `address`, one of OneUptime's own services.
    pub fn of_request(method: &str, scheme: &str, address: &str, port: u16) -> Self {
        Self::begin(Duration::ZERO, || {
            let attributes = vec![
                ("http.request.method", method.into()),
                ("url.scheme", scheme.into()),
                ("server.address", address.into()),
                ("server.port", i64::from(port).into()),
            ];
            (method.to_string(), attributes)
        })
    }

    /// The call that was asked `ago`, as `describe` says: its name and what is known of it.
    fn begin(
        ago: Duration,
        describe: impl FnOnce() -> (String, Vec<(&'static str, OtlpAttributeValue)>),
    ) -> Self {
        let Some(open) = innermost().filter(|open| open.is_kept) else {
            return Self::default();
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let asked_at = now.unwrap_or_default().saturating_sub(ago);
        let (name, attributes) = describe();
        let owned = |(key, value): (&str, _)| (key.to_string(), value);
        Self(Some(Box::new(OtlpSpanRecord {
            trace_id: open.trace_id.clone(),
            span_id: next_span_id_hex(&own_telemetry_collector().id_counter),
            parent_span_id: Some(open.span_id.clone()),
            name,
            kind: CLIENT,
            start_time_unix_nano: asked_at.as_nanos().to_string(),
            end_time_unix_nano: String::new(),
            attributes: attributes.into_iter().map(owned).collect(),
            links: Vec::new(),
            events: Vec::new(),
            status: OtlpSpanStatus::Unset,
        })))
    }

    /// The `traceparent` header that has the service which is asked go on from this span: `None`
    /// where there is none.
    pub fn traceparent(&self) -> Option<String> {
        let record = self.0.as_ref()?;
        Some(format_traceparent(&record.trace_id, &record.span_id, true))
    }

    /// Says `value` under `key`.
    pub fn say(&mut self, key: &str, value: impl Into<OtlpAttributeValue>) {
        if let Some(record) = &mut self.0 {
            record.set(key.to_string(), value.into());
        }
    }

    /// It was answered.
    pub fn answered(mut self) {
        self.end();
    }

    /// It failed with an error of the type `error_type`, which says `message`.
    pub fn failed(mut self, error_type: &str, message: &str) {
        self.fail(error_type, message);
        self.end();
    }

    fn fail(&mut self, error_type: &str, message: &str) {
        self.say("error.type", error_type);
        if let Some(record) = &mut self.0 {
            let message = said(message).chars().take(LONGEST_MESSAGE).collect();
            record.status = OtlpSpanStatus::Error(message);
        }
    }

    fn end(&mut self) {
        if let Some(mut record) = self.0.take() {
            record.end_time_unix_nano = now_unix_nanos_string();
            own_telemetry_collector().push_span(*record);
        }
    }
}

impl Drop for CallSpan {
    fn drop(&mut self) {
        self.fail("Cancelled", "");
        self.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing::{info_span, Dispatch};

    /// The calls of `work` that are sent, which is done in the span of a request, while the share
    /// `ratio` of the traces is.
    fn calls_of(ratio: f64, work: impl FnOnce()) -> Vec<OtlpSpanRecord> {
        let collector = own_telemetry_collector();
        collector.configure(false, true, false, ratio);
        let tee = collector.tee_subscriber(Dispatch::none());
        tracing::subscriber::with_default(tee, || info_span!("request").in_scope(work));
        let mut spans = collector.drain_spans(100);
        let request = spans.pop_if(|last| last.name == "request");
        for call in &spans {
            assert_eq!(call.kind, CLIENT);
            let request = request.as_ref();
            assert_eq!(request.map(|span| &span.trace_id), Some(&call.trace_id));
            assert_eq!(
                request.map(|span| &span.span_id),
                call.parent_span_id.as_ref()
            );
        }
        spans
    }

    fn says(span: &OtlpSpanRecord) -> Vec<(&str, Value)> {
        let said = span.attributes.iter();
        said.map(|(key, value)| (key.as_str(), value.to_otlp_json()))
            .collect()
    }

    fn query<'a>(server: &'a DatabaseServer, sql: &'a str) -> DatabaseCall<'a> {
        DatabaseCall {
            system: DbSystem::Postgres,
            server,
            pool: Some(DbPoolRole::Replica),
            operation: "SELECT",
            statement: Some(sql),
        }
    }

    #[test]
    fn a_query_is_a_span_with_its_table_and_without_its_values() {
        let server = DatabaseServer {
            address: "db.example.com".to_string(),
            port: 5432,
            namespace: "oneuptimedb".to_string(),
        };
        let sql = r#"SELECT 1 FROM "User" WHERE "email" = 'someone@example.com'"#;
        let sent = calls_of(1.0, || {
            CallSpan::of_database(&query(&server, sql), Duration::from_secs(2)).answered();
        });
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].name, "SELECT User");
        assert_eq!(sent[0].status, OtlpSpanStatus::Unset);
        let at = |text: &str| text.parse::<u128>().unwrap_or_default();
        let took = at(&sent[0].end_time_unix_nano) - at(&sent[0].start_time_unix_nano);
        assert!(took >= 2_000_000_000, "{took}");
        let text = |text: &str| json!({ "stringValue": text });
        assert_eq!(
            says(&sent[0]),
            [
                ("db.system.name", text("postgresql")),
                ("db.operation.name", text("SELECT")),
                ("db.query.summary", text("SELECT User")),
                ("db.namespace", text("oneuptimedb")),
                ("server.address", text("db.example.com")),
                ("server.port", json!({ "intValue": "5432" })),
                ("db.collection.name", text("User")),
                (
                    "db.query.text",
                    text(r#"SELECT ? FROM "User" WHERE "email" = ?"#)
                ),
                ("db.pool.role", text("replica")),
            ]
        );
    }

    #[test]
    fn a_call_that_fails_or_is_given_up_says_so_and_is_no_exception() {
        let sent = calls_of(1.0, || {
            let mut call = CallSpan::of_request("POST", "http", "app", 3002);
            assert!(call.traceparent().is_some_and(|name| name.ends_with("-01")));
            call.say("http.response.status_code", 503);
            call.failed("503", &"x".repeat(LONGEST_MESSAGE + 1));
            drop(CallSpan::of_request("GET", "http", "app", 3002));
        });
        let failed: Vec<_> = sent
            .iter()
            .map(|call| (call.name.as_str(), &call.status, call.events.len()))
            .collect();
        let long = OtlpSpanStatus::Error("x".repeat(LONGEST_MESSAGE));
        let given_up = OtlpSpanStatus::Error(String::new());
        assert_eq!(failed, [("POST", &long, 0), ("GET", &given_up, 0)]);
        let kinds = sent.iter().flat_map(|call| says(call).pop());
        let of_type = |name: &str| ("error.type", json!({ "stringValue": name }));
        let kinds: Vec<_> = kinds.collect();
        assert_eq!(kinds, [of_type("503"), of_type("Cancelled")]);
    }

    #[test]
    fn a_call_outside_of_a_trace_that_is_sent_is_none() {
        let server = DatabaseServer::default();
        let ask = || CallSpan::of_database(&query(&server, "SELECT 1"), Duration::ZERO);
        assert_eq!(calls_of(0.0, || ask().answered()), []);
        assert!(ask().0.is_none());
    }
}
