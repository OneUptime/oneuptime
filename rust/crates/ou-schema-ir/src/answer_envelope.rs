//! The envelope the API answers a value in: `{ "_type": "DateTime", "value": "..." }`.
//!
//! Text, numbers, switches and JSON are answered as they are, and a record's own `_id` is plain
//! text. The server's answers (`ou_base_api::wire_response`) and the OpenAPI description
//! (`ou-codegen`) both read it here, so the one says what the other does.

use crate::PgColumnDescriptor;

/// What the `value` of an envelope holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvelopeValue {
    /// Text.
    Text,
    /// A moment, in UTC to the millisecond: `2026-01-01T00:00:00.000Z`.
    DateTime,
    /// A number.
    Number,
    /// A decimal number, written as text.
    Decimal,
    /// The bytes of a file: `{ "type": "Buffer", "data": [104, 105] }`.
    Bytes,
}

/// The envelope a column's value is answered in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnswerEnvelope {
    /// The `_type` it names.
    pub type_name: &'static str,
    /// What its `value` holds.
    pub value: EnvelopeValue,
}

impl AnswerEnvelope {
    const fn new(type_name: &'static str, value: EnvelopeValue) -> Self {
        Self { type_name, value }
    }

    const fn text(type_name: &'static str) -> Self {
        Self::new(type_name, EnvelopeValue::Text)
    }
}

/// The envelope the API answers the values of `col` in, or `None` where it sends them as they are.
pub fn answer_envelope(table_name: &str, col: &PgColumnDescriptor) -> Option<AnswerEnvelope> {
    if col.name == "_id" || is_answered_as_plain_text(table_name, col.name) {
        return None;
    }
    if let Some(envelope) = envelope_of_a_plain_column_type(table_name, col.name) {
        return Some(envelope);
    }
    Some(match col.column_type? {
        "Object ID" => AnswerEnvelope::text("ObjectID"),
        "Color" => AnswerEnvelope::text("Color"),
        "Date" => AnswerEnvelope::new("DateTime", EnvelopeValue::DateTime),
        "Domain" => AnswerEnvelope::text("Domain"),
        "Email" => AnswerEnvelope::text("Email"),
        "Hashed String" => AnswerEnvelope::text("HashedString"),
        "Name" => AnswerEnvelope::text("Name"),
        "Phone" => AnswerEnvelope::text("Phone"),
        "Short URL" | "URL" => AnswerEnvelope::text("URL"),
        "Version" => AnswerEnvelope::text("Version"),
        "IP" => AnswerEnvelope::text("IP"),
        "Port" => AnswerEnvelope::new("Port", EnvelopeValue::Number),
        "File" | "Buffer" => AnswerEnvelope::new("Buffer", EnvelopeValue::Bytes),
        _ => return None,
    })
}

/// Columns whose type names an email address, a phone number or a URL, and whose value is plain
/// text all the same.
fn is_answered_as_plain_text(table_name: &str, column_name: &str) -> bool {
    matches!(
        (table_name, column_name),
        (
            "DeletedProject",
            "projectDeletedByUserName" | "projectCreatedByUserName"
        ) | ("ExternalMcpServer", "url" | "oauthTokenUrl")
            | ("GlobalConfig", "smtpTokenUrl")
            | ("LlmProvider", "baseUrl")
            | (
                "MarketplaceSubscription",
                "purchaserEmail" | "claimTokenHash"
            )
            | ("OpenSourceDeployment", "email" | "companyPhoneNumber")
            | ("ProjectSCIMLog", "affectedUserEmail")
            | ("ProjectSMTPConfig", "tokenUrl")
            | ("StatusPageSCIMLog", "affectedUserEmail")
            | ("User", "newUnverifiedTemporaryEmail")
            | ("VercelMarketplaceInstallation", "contactEmail")
            | ("WorkflowVariable", "oauthTokenUrl")
    )
}

/// Columns whose type is text or a number, and whose value comes in an envelope all the same.
fn envelope_of_a_plain_column_type(table_name: &str, column_name: &str) -> Option<AnswerEnvelope> {
    Some(match (table_name, column_name) {
        ("GlobalConfig", "smtpHost") | ("ProjectSMTPConfig", "hostname") => {
            AnswerEnvelope::text("Hostname")
        }
        ("PromoCode", "userEmail") => AnswerEnvelope::text("Email"),
        ("GlobalConfig", "smtpPort") | ("ProjectSMTPConfig", "port") => {
            AnswerEnvelope::new("Port", EnvelopeValue::Number)
        }
        ("Project", "unpaidSubscriptionNotificationCount") => {
            AnswerEnvelope::new("PositiveNumber", EnvelopeValue::Number)
        }
        ("MarketplaceCharge", "amountInUSD")
        | ("MarketplaceSubscription", "unreportedUsageInUSD")
        | (
            "TelemetryUsageBilling",
            "dataIngestedInGB" | "exceptionDataIngestedInGB" | "totalCostInUSD",
        ) => AnswerEnvelope::new("Decimal", EnvelopeValue::Decimal),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::find_pg_table;

    #[test]
    fn a_value_is_answered_in_the_envelope_of_its_type() {
        for (table, column, type_name) in [
            ("Monitor", "_id", None),
            ("Monitor", "name", None),
            ("Monitor", "monitorSteps", None),
            ("Monitor", "projectId", Some("ObjectID")),
            ("Monitor", "createdAt", Some("DateTime")),
            ("Label", "color", Some("Color")),
            ("Domain", "domain", Some("Domain")),
            ("Probe", "probeVersion", Some("Version")),
            ("ApiKey", "apiKey", Some("HashedString")),
            ("User", "name", Some("Name")),
            ("User", "companyPhoneNumber", Some("Phone")),
            ("User", "newUnverifiedTemporaryEmail", None),
            ("ExternalMcpServer", "url", None),
            ("ProjectSMTPConfig", "hostname", Some("Hostname")),
            ("ProjectSMTPConfig", "port", Some("Port")),
            ("PromoCode", "userEmail", Some("Email")),
            ("TelemetryUsageBilling", "totalCostInUSD", Some("Decimal")),
            ("File", "file", Some("Buffer")),
        ] {
            let found = find_pg_table(table)
                .and_then(|table| table.find_column(column))
                .map(|col| answer_envelope(table, col).map(|envelope| envelope.type_name));
            assert_eq!(found, Some(type_name), "{table}.{column}");
        }
    }
}
