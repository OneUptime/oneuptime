//! Masked evidence: enough of a value to recognise it, never enough to use it (Node's
//! `Masking.ts`).
//!
//! A finding keeps up to three samples so a person can tell a real customer email from a test
//! fixture, and a card number from an order ID. Every sample is masked here, in the scanner, before
//! it leaves the scan - so no screen, notification or database row of OneUptime ever holds a raw
//! value.
//!
//! What each kind keeps:
//!
//! - Email: the first character of the name and of the domain, and the top-level label -
//!   `j***@e******.com`.
//! - Card number: the last four digits only, as PCI DSS allows a card to be displayed.
//! - Secrets: the first four and last four characters of a long secret (the prefix says which kind;
//!   the suffix tells two apart), two of a short one, and nothing of a private key's body.
//! - A URL or connection string: everything except the password.
//! - Any other value: its last two to four characters, with separators kept so the shape still
//!   reads (`***-**-6789`).

use crate::data_type_catalog::{
    built_in_data_type, BUSINESS_CONFIDENTIAL, SECRETS_AND_CREDENTIALS,
};
use crate::detector::digits_only;
use crate::fullwidth_forms::fold_fullwidth_letters;
use crate::js::{JsStr, JsString};
use crate::regexp::{Regex, RegexMatch};
use std::sync::LazyLock;

const MASK: u16 = 0x2a;

/// The most of a value read to mask it.
const MAX_MASKED_VALUE_LENGTH: usize = 512;

/// The longest a masked sample may be, so one sample cannot carry a document.
pub const MAX_MASKED_SAMPLE_LENGTH: usize = 96;

fn push_mask(masked: &mut JsString, count: usize) {
    for _ in 0..count {
        masked.push_unit(MASK);
    }
}

/// A letter or a digit, and every character beyond ASCII.
fn is_alphanumeric(character: u32) -> bool {
    matches!(character, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x80..)
}

fn mask_all_but_last(value: JsStr<'_>, keep: usize) -> JsString {
    let total = value
        .code_points()
        .filter(|character| is_alphanumeric(*character))
        .count();
    let mut masked = JsString::with_capacity(value.len());
    let mut seen = 0;
    for character in value.code_points() {
        if !is_alphanumeric(character) {
            masked.push_code_point(character);
            continue;
        }
        seen += 1;
        if seen + keep > total {
            masked.push_code_point(character);
        } else {
            masked.push_unit(MASK);
        }
    }
    masked
}

/// A name or label: its first character, then a fixed-width mask.
fn mask_word(value: JsStr<'_>) -> JsString {
    let mut masked = JsString::from(value.slice_to(1));
    if !value.is_empty() {
        push_mask(&mut masked, 4);
    }
    masked
}

/// An address typed in fullwidth is read as ASCII first (#11385): ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ is
/// masked as jane@example.com is.
fn mask_email(written: JsStr<'_>) -> JsString {
    let email = JsString::from(fold_fullwidth_letters(written.units()));
    let email = email.as_js();
    let Some(at) = email.last_index_of("@").filter(|at| *at >= 1) else {
        return mask_all_but_last(email, 2);
    };
    let domain = email.slice_from(at + 1);
    let (host, top_level) = match domain.last_index_of(".").filter(|dot| *dot > 0) {
        Some(dot) => (domain.slice_to(dot), domain.slice_from(dot)),
        None => (domain, JsStr::default()),
    };
    let mut masked = JsString::from(email.slice_to(1));
    push_mask(&mut masked, 3);
    masked.push_str("@");
    masked.push(host.slice_to(1));
    push_mask(&mut masked, host.len().saturating_sub(1).clamp(2, 8));
    masked.push(top_level);
    masked
}

/// A card's last four digits, each read by its value whatever its script.
fn mask_card_number(value: JsStr<'_>) -> JsString {
    let mut masked = JsString::from("**** **** **** ");
    masked.push(digits_only(value).as_js().last_units(4));
    masked
}

static PEM_HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::built_in("-----BEGIN [A-Z0-9 ]{1,40}-----", ""));

fn mask_secret(value: JsStr<'_>) -> JsString {
    if value.includes("-----BEGIN") {
        let mut masked = PEM_HEADER.find(value).map_or_else(
            || JsString::from("-----BEGIN PRIVATE KEY-----"),
            |header| JsString::from(value.slice(header.start, header.end)),
        );
        masked.push_str(" (hidden)");
        return masked;
    }
    if value.len() >= 16 {
        let mut masked = JsString::from(value.slice_to(4));
        push_mask(&mut masked, (value.len() - 8).min(12));
        masked.push(value.last_units(4));
        return masked;
    }
    let mut masked = JsString::from(value.slice_to(2));
    push_mask(&mut masked, value.len().saturating_sub(2).max(3));
    masked
}

static PASSWORD_OF_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::built_in(r"(:\/\/[^\s:@/]{0,64}:)[^\s@/]{1,128}(@)", "g"));

static PASSWORD_OF_PAIR: LazyLock<Regex> =
    LazyLock::new(|| Regex::built_in(r"((?:password|pwd)\s{0,3}=\s{0,3})[^;\s]{1,128}", "gi"));

/// `scheme://user:password@host` as `scheme://user:****@host` - the user may be empty - and
/// `Password=****`.
fn mask_credentials_in_text(value: JsStr<'_>) -> JsString {
    let keep_groups = |text: JsStr<'_>, found: &RegexMatch| {
        let group = |index: usize| {
            found
                .group(index)
                .map_or(JsStr::default(), |(start, end)| text.slice(start, end))
                .units()
                .to_vec()
        };
        let mut masked = JsString::from(group(1));
        push_mask(&mut masked, 4);
        masked.push(JsString::from(group(2)).as_js());
        masked
    };
    let masked = PASSWORD_OF_URL.replace_all(value, |found| keep_groups(value, found));
    let masked = masked.as_js();
    PASSWORD_OF_PAIR.replace_all(masked, |found| keep_groups(masked, found))
}

/// The first part of an address - the network, not the host - and a mask for each other.
fn mask_ip_address(value: JsStr<'_>) -> JsString {
    let separator = if value.includes(":") { ":" } else { "." };
    let parts = value.split(separator);
    let mut masked = JsString::from(parts.first().copied().unwrap_or_default());
    for _ in parts.iter().skip(1) {
        masked.push_str(separator);
        push_mask(&mut masked, 3);
    }
    masked
}

/// A value the names-and-addresses model found, of whichever type: masked as a name-found value is,
/// its first character and a fixed mask.
pub(crate) fn mask_model_found_value(value: JsStr<'_>) -> JsString {
    mask_word(value.trim().slice_to(MAX_MASKED_VALUE_LENGTH))
}

/// A value of a data type, masked.
pub(crate) fn mask(data_type_id: &str, value: JsStr<'_>) -> JsString {
    let info = built_in_data_type(data_type_id);
    let bounded = value.slice_to(MAX_MASKED_VALUE_LENGTH);
    let masked = match data_type_id {
        "email-address" => mask_email(bounded),
        "credit-card-number" => mask_card_number(bounded),
        "password-in-url" | "connection-string-password" => {
            let without_credentials = mask_credentials_in_text(bounded);
            // A value that is the password alone - a detector's value group - is a secret.
            if without_credentials.as_js() == bounded {
                mask_secret(bounded)
            } else {
                without_credentials
            }
        }
        _ if info.is_some_and(|info| info.category == SECRETS_AND_CREDENTIALS) => {
            mask_secret(bounded)
        }
        "ip-address" => mask_ip_address(bounded),
        // A marking is what the document says about itself, not a secret.
        _ if info.is_some_and(|info| info.category == BUSINESS_CONFIDENTIAL) => {
            JsString::from(bounded)
        }
        _ if info.is_some_and(|info| info.is_found_by_name) => mask_word(bounded),
        _ => mask_all_but_last(bounded, if bounded.len() > 8 { 4 } else { 2 }),
    };
    if masked.as_js().len() <= MAX_MASKED_SAMPLE_LENGTH {
        return masked;
    }
    let mut cut = JsString::from(masked.as_js().slice_to(MAX_MASKED_SAMPLE_LENGTH - 1));
    cut.push_str("…");
    cut
}

/// A value of a data type, masked (`maskValue`): what a sample shows of it.
pub fn mask_value(data_type_id: &str, value: &str) -> String {
    mask(data_type_id, JsString::from(value).as_js()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_keeps_what_tells_it_and_no_more() {
        for (data_type_id, value, masked) in [
            ("email-address", "jane@example.com", "j***@e******.com"),
            ("email-address", "a@b.c", "a***@b**.c"),
            (
                "email-address",
                "ｊａｎｅ＠ｅｘａｍｐｌｅ．ｃｏｍ",
                "j***@e******.com",
            ),
            (
                "credit-card-number",
                "4539 1488 0343 6467",
                "**** **** **** 6467",
            ),
            ("us-ssn", "536-22-8731", "***-**-8731"),
            ("postal-code", "94107", "***07"),
            ("generic-secret", "Tr0ub4dor&3", "Tr*********"),
            ("generic-secret", "abcd", "ab***"),
            ("github-token", "0123456789abcdef", "0123********cdef"),
            ("ip-address", "8.8.4.4", "8.***.***.***"),
            ("ip-address", "2a00:1450::1", "2a00:***:***:***"),
            (
                "password-in-url",
                "redis://:hunter@h:1",
                "redis://:****@h:1",
            ),
            (
                "connection-string-password",
                "Server=a;Pwd = x1;",
                "Server=a;Pwd = ****;",
            ),
            ("person-name", "Ada Lovelace", "A****"),
            (
                "internal-document",
                "Internal use only",
                "Internal use only",
            ),
            ("custom:1", "EMP-12345", "***-*2345"),
        ] {
            assert_eq!(mask_value(data_type_id, value), masked, "{data_type_id}");
        }
    }

    #[test]
    fn a_sample_is_never_longer_than_a_sample_is() {
        let long = mask_value("internal-document", &"a".repeat(600));
        assert_eq!(long.chars().count(), MAX_MASKED_SAMPLE_LENGTH);
        assert!(long.ends_with('…'));
        // Cut inside a character, and nothing at all.
        assert_eq!(mask_value("person-name", "\u{1f600}"), "\u{fffd}****");
        assert_eq!(mask_value("person-name", ""), "");
    }

    #[test]
    fn a_private_keys_body_is_never_shown() {
        let key = format!("-----BEGIN RSA {} KEY-----\nMIIE", "PRIVATE");
        let header = format!("-----BEGIN RSA {} KEY-----", "PRIVATE");
        assert_eq!(
            mask_value("private-key", &key),
            format!("{header} (hidden)")
        );
    }
}
