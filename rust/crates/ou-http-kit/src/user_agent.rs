//! What OneUptime says it is to somebody else's server, and its programs to OneUptime.

/// The `User-Agent` of a program that calls OneUptime from outside of the server, such as
/// `OneUptime-Probe/19.0.0`: `program`, and the version kept to the characters a product token
/// may hold; no version for none, or `unknown`. A firewall in front of OneUptime may turn away
/// requests that do not say what sends them, and people write rules for these names, so the docs
/// list them ("Let probes, agents and the CLI through a firewall" in Docker Compose).
pub fn program_user_agent(program: &str, version: &str) -> String {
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
        true => program.to_string(),
        false => format!("{program}/{sanitized}"),
    }
}

/// The `User-Agent` OneUptime sends to the servers it calls (`OutboundUserAgent.build`):
/// `OneUptime/<version> (+https://oneuptime.com)`.
pub fn outbound_user_agent(version: &str) -> String {
    let server = program_user_agent("OneUptime", version);
    format!("{server} (+https://oneuptime.com)")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{CalledServer, TestError};
    use reqwest::header::USER_AGENT;

    #[test]
    fn a_program_says_its_name_and_its_version_if_it_has_one() {
        for (version, said) in [
            ("19.0.0", "OneUptime-Probe/19.0.0"),
            (" 19.0.0 (build 5)\r\n", "OneUptime-Probe/19.0.0build5"),
            ("unknown", "OneUptime-Probe"),
            ("", "OneUptime-Probe"),
        ] {
            let user_agent = program_user_agent("OneUptime-Probe", version);
            assert_eq!(user_agent, said, "{version:?}");
        }
    }

    /// What a probe passes on for others, and the AI agents' requests, name their own sender.
    #[tokio::test]
    async fn a_request_with_a_name_of_its_own_keeps_it() -> Result<(), TestError> {
        let oneuptime = CalledServer::answering("{}").await?;
        let client = crate::trusting_process_roots(reqwest::Client::builder())
            .user_agent(program_user_agent("OneUptime-Probe", "19.0.0"))
            .no_proxy()
            .build()?;
        let url = format!("{}/heartbeat", oneuptime.url());
        client.post(&url).send().await?;
        let named = client.post(&url).header(USER_AGENT, "nightly-backup/2.1");
        named.send().await?;
        assert_eq!(
            oneuptime.callers(),
            [
                "POST /heartbeat OneUptime-Probe/19.0.0",
                "POST /heartbeat nightly-backup/2.1",
            ]
        );
        Ok(())
    }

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
