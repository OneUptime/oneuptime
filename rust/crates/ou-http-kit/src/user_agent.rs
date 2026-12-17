//! What OneUptime says it is to somebody else's server.

/// The `User-Agent` OneUptime sends to the servers it calls (`OutboundUserAgent.build`):
/// `OneUptime/<version> (+https://oneuptime.com)`, the version kept to the characters a
/// product token may hold; no version for none, or `unknown`.
pub fn outbound_user_agent(version: &str) -> String {
    let trimmed = version.trim();
    let sanitized: String = match trimmed.eq_ignore_ascii_case("unknown") {
        true => String::new(),
        false => trimmed
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
            .take(64)
            .collect(),
    };
    match sanitized.is_empty() {
        true => "OneUptime (+https://oneuptime.com)".to_string(),
        false => format!("OneUptime/{sanitized} (+https://oneuptime.com)"),
    }
}
