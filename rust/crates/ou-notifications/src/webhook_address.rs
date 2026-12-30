//! A WEBHOOK'S ADDRESS, AS A LOG KEEPS IT (Node's `WebhookAddressMask`).
//!
//! A webhook's address is its credential: a Slack, Microsoft Teams or Discord incoming webhook
//! carries its secret in its path, others a token in the query, or a user and password before
//! the host. The webhook itself keeps it encrypted at rest, and only its owner reads it back
//! (#9013), but a log of what was sent is read by everyone who reads the project's notification
//! logs, and kept for months. So a log keeps the address's scheme, host and port - what tells a
//! person's webhooks apart - and none of the rest:
//!
//! - `https://hooks.slack.com/services/T0/B0/XXXX` is kept as `https://hooks.slack.com/•••`
//! - `https://user:pass@alerts.example.com:8443/in` as `https://alerts.example.com:8443/•••`
//! - `https://alerts.example.com` as it is.
//!
//! "/•••" says something was left out, and is there only when something was. An address that
//! cannot be read is nothing but the mask: no part of it can be told apart from its secret.
//! Masking a masked address changes nothing.

use url::Url;

/// What stands for the part of an address a log does not keep (`WebhookAddressMask.MASK`).
pub const WEBHOOK_ADDRESS_MASK: &str = "\u{2022}\u{2022}\u{2022}";

/// `address` as a log keeps it (`WebhookAddressMask.mask`): nothing for nothing, and the mask
/// alone for one that cannot be read or is not posted to over HTTP.
pub fn mask_webhook_address(address: &str) -> String {
    let text = address.trim();
    if text.is_empty() {
        return String::new();
    }
    let Some(url) = Url::parse(text)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
    else {
        return WEBHOOK_ADDRESS_MASK.to_string();
    };
    let Some(host) = url.host_str().filter(|host| !host.is_empty()) else {
        return WEBHOOK_ADDRESS_MASK.to_string();
    };
    let mut origin = format!("{}://{host}", url.scheme());
    if let Some(port) = url.port() {
        origin.push_str(&format!(":{port}"));
    }
    let is_set = |part: Option<&str>| part.is_some_and(|part| !part.is_empty());
    let has_more = !url.username().is_empty()
        || is_set(url.password())
        || !matches!(url.path(), "" | "/")
        || is_set(url.query())
        || is_set(url.fragment());
    if has_more {
        format!("{origin}/{WEBHOOK_ADDRESS_MASK}")
    } else {
        origin
    }
}

/// `text` with every place it quotes `address` masked (`WebhookAddressMask.maskIn`): an error a
/// send failed with can quote the address it was sent to, and a log keeps the error's words. The
/// HTTP client quotes an address as it dialled it - normalized, and without the user and the
/// password it sends in a header - so those ways of writing it are masked too.
pub fn mask_webhook_address_in(text: &str, address: &str) -> String {
    let raw = address.trim();
    if text.is_empty() || raw.is_empty() {
        return text.to_string();
    }
    let masked = mask_webhook_address(raw);
    let mut said = text.replace(raw, &masked);
    if !masked.ends_with(WEBHOOK_ADDRESS_MASK) {
        // Nothing of it is a secret.
        return said;
    }
    if let Ok(mut dialled) = Url::parse(raw) {
        said = said.replace(dialled.as_str(), &masked);
        let is_anonymous = dialled.set_username("").is_ok() && dialled.set_password(None).is_ok();
        // Without them, an address with nothing else to hide is only its host.
        if is_anonymous && mask_webhook_address(dialled.as_str()).ends_with(WEBHOOK_ADDRESS_MASK) {
            said = said.replace(dialled.as_str(), &masked);
        }
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    // Node's own cases (`Common/Tests/Utils/WebhookAddressMask.test.ts`), and a few more hosts.
    #[test]
    fn an_address_is_kept_by_its_scheme_host_and_port() {
        for (address, kept) in [
            (
                "https://hooks.slack.com/services/T00000000/B00000000/XXXXXXXXXXXXXXXXXXXXXXXX",
                "https://hooks.slack.com/•••",
            ),
            (
                "https://example.webhook.office.com/webhookb2/abc@def/IncomingWebhook/123/456",
                "https://example.webhook.office.com/•••",
            ),
            (
                "https://discord.com/api/webhooks/123/abcdefSECRET",
                "https://discord.com/•••",
            ),
            (
                "https://alerts.example.com/in?token=s3cr3t",
                "https://alerts.example.com/•••",
            ),
            (
                "https://alerts.example.com?token=s3cr3t",
                "https://alerts.example.com/•••",
            ),
            (
                "https://alerts.example.com/#s3cr3t",
                "https://alerts.example.com/•••",
            ),
            (
                "https://user:pass@alerts.example.com:8443/in",
                "https://alerts.example.com:8443/•••",
            ),
            (
                "https://user:pass@alerts.example.com",
                "https://alerts.example.com/•••",
            ),
            ("http://10.0.0.5:8080/hook", "http://10.0.0.5:8080/•••"),
            ("https://alerts.example.com", "https://alerts.example.com"),
            ("https://alerts.example.com/", "https://alerts.example.com"),
            ("not an address s3cr3t", "•••"),
            ("javascript:alert(1)", "•••"),
            ("mailto:someone@example.com", "•••"),
            ("", ""),
            ("   ", ""),
            (
                " HTTPS://Alerts.Example.com:443/in ",
                "https://alerts.example.com/•••",
            ),
            (
                "http://[2001:db8::1]:8080/in",
                "http://[2001:db8::1]:8080/•••",
            ),
        ] {
            assert_eq!(mask_webhook_address(address), kept, "{address}");
            // A log written by either release, or masked twice, reads the same.
            assert_eq!(mask_webhook_address(kept), kept, "{address}");
        }
    }

    #[test]
    fn a_text_quotes_no_more_of_an_address_than_a_log_keeps() {
        let address = "https://hooks.example.com/services/T0/secret";
        assert_eq!(
            mask_webhook_address_in(
                &format!("Could not reach {address}: refused ({address})"),
                address
            ),
            "Could not reach https://hooks.example.com/•••: refused (https://hooks.example.com/•••)"
        );
        // As the HTTP client writes it: normalized, and without its user and password.
        assert_eq!(
            mask_webhook_address_in(
                "error sending request for url (https://hooks.example.com/in?token=a%20b)",
                "https://HOOKS.example.com:443/in?token=a b"
            ),
            "error sending request for url (https://hooks.example.com/•••)"
        );
        assert_eq!(
            mask_webhook_address_in(
                "error sending request for url (https://hooks.example.com/in)",
                "https://user:pass@hooks.example.com/in"
            ),
            "error sending request for url (https://hooks.example.com/•••)"
        );
        // A host alone is no secret, and neither is a text that quotes no address.
        assert_eq!(
            mask_webhook_address_in(
                "error sending request for url (https://hooks.example.com/)",
                "https://user:pass@hooks.example.com"
            ),
            "error sending request for url (https://hooks.example.com/)"
        );
        assert_eq!(
            mask_webhook_address_in("Answered 500.", address),
            "Answered 500."
        );
        assert_eq!(mask_webhook_address_in("", address), "");
        assert_eq!(mask_webhook_address_in("as it is", " "), "as it is");
    }
}
