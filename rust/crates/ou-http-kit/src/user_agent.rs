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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_sanitizes_outbound_user_agent() {
        assert_eq!(
            outbound_user_agent("10.2.3-rc+1_a"),
            "OneUptime/10.2.3-rc+1_a (+https://oneuptime.com)"
        );
        assert_eq!(
            outbound_user_agent(" unknown "),
            "OneUptime (+https://oneuptime.com)"
        );
        assert_eq!(
            outbound_user_agent("UNKNOWN"),
            "OneUptime (+https://oneuptime.com)"
        );
        assert_eq!(
            outbound_user_agent("   "),
            "OneUptime (+https://oneuptime.com)"
        );
        assert_eq!(
            outbound_user_agent("1.0 (bad; chars!)"),
            "OneUptime/1.0badchars (+https://oneuptime.com)"
        );
        let long = "a".repeat(80);
        assert_eq!(
            outbound_user_agent(&long),
            format!("OneUptime/{} (+https://oneuptime.com)", "a".repeat(64))
        );
    }
}
