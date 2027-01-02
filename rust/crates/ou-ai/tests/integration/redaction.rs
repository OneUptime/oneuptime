//! Node's `ToolResultSerializer.redact` (packages/Common/Server/Utils/AI/Toolbox/Serializer.ts),
//! pinned case by case: each input is redacted here as Node 26 redacts it, with and without
//! `keepSecurityObservables`. Inputs shaped like a credential are built at run time.

use ou_ai::{untrusted_line, RedactionOptions, ToolResultSerializer};
use serde_json::json;
use std::time::{Duration, Instant};

fn r(text: &str, count: usize) -> String {
    text.repeat(count)
}

fn jwt() -> String {
    format!("eyJ{}.eyJ{}.{}", r("a", 12), r("b", 12), r("c", 8))
}

fn begin(words: &str) -> String {
    format!("-----BEGIN {words}PRIVATE KEY-----")
}

fn end(words: &str) -> String {
    format!("-----END {words}PRIVATE KEY-----")
}

/// What Node gives for an input: its text and how many values it hid; none when it hid none
/// and the text is as it was.
type Redacted = Option<(String, usize)>;

/// Each input, then as Node redacts it, then as it redacts it keeping security observables.
fn cases() -> Vec<(String, Redacted, Redacted)> {
    vec![
        (
            format!("token {} end", jwt()),
            Some(("token [redacted-jwt] end".to_string(), 1)),
            Some(("token [redacted-jwt] end".to_string(), 1)),
        ),
        (
            format!("x-y_{} end", jwt()),
            Some(("x-y_[redacted-jwt] end".to_string(), 1)),
            Some(("x-y_[redacted-jwt] end".to_string(), 1)),
        ),
        (
            format!("eyJshort.{}", jwt()),
            Some(("eyJshort.[redacted-jwt]".to_string(), 1)),
            Some(("eyJshort.[redacted-jwt]".to_string(), 1)),
        ),
        (
            format!("eyJx{}", jwt()),
            Some(("[redacted-jwt]".to_string(), 1)),
            Some(("[redacted-jwt]".to_string(), 1)),
        ),
        (format!("eyJ{}.eyJb.{}", r("a", 12), r("c", 8)), None, None),
        (
            format!("eyJ{}.eyJ{}.cccc", r("a", 12), r("b", 12)),
            None,
            None,
        ),
        (
            format!("eyJ{}%2EeyJ{}%2E{}", r("a", 12), r("b", 12), r("c", 8)),
            Some(("[redacted-jwt]".to_string(), 1)),
            Some(("[redacted-jwt]".to_string(), 1)),
        ),
        (
            format!("Bearer {}", jwt()),
            Some(("Bearer [redacted-jwt]".to_string(), 1)),
            Some(("Bearer [redacted-jwt]".to_string(), 1)),
        ),
        (
            format!("Authorization: Bearer {}", r("t", 16)),
            Some(("Authorization: [redacted] [redacted-token]".to_string(), 2)),
            Some(("Authorization: [redacted] [redacted-token]".to_string(), 2)),
        ),
        (
            format!("bearer\t\t{}== next", r("t", 21)),
            Some(("Bearer [redacted-token] next".to_string(), 1)),
            Some(("Bearer [redacted-token] next".to_string(), 1)),
        ),
        (format!("Bearer {}", r("t", 15)), None, None),
        (
            format!("xBearer {}", r("t", 20)),
            Some(("xBearer [redacted-token]".to_string(), 1)),
            Some(("xBearer [redacted-token]".to_string(), 1)),
        ),
        (
            "BEARER abc.def~ghi+jkl/mno-pqr".to_string(),
            Some(("Bearer [redacted-token]".to_string(), 1)),
            Some(("Bearer [redacted-token]".to_string(), 1)),
        ),
        (
            format!("Bearer\u{a0}{}", r("t", 16)),
            Some(("Bearer [redacted-token]".to_string(), 1)),
            Some(("Bearer [redacted-token]".to_string(), 1)),
        ),
        (
            format!("auth=Bearer%20{}", r("t", 20)),
            Some(("auth=Bearer%20[redacted-token]".to_string(), 1)),
            Some(("auth=Bearer%20[redacted-token]".to_string(), 1)),
        ),
        (format!("Bearer:{}", r("t", 20)), None, None),
        (
            format!("a {}\nMIIE\n{} b", begin("RSA "), end("RSA ")),
            Some(("a [redacted-private-key] b".to_string(), 1)),
            Some(("a [redacted-private-key] b".to_string(), 1)),
        ),
        (format!("key: {}\nMIIE", begin("")), None, None),
        ("-----BEGIN CERTIFICATE-----".to_string(), None, None),
        (
            format!("{}x{}", begin("ENCRYPTED "), end("")),
            Some(("[redacted-private-key]".to_string(), 1)),
            Some(("[redacted-private-key]".to_string(), 1)),
        ),
        (
            format!(
                "{}1{} and {}2{} and {}3",
                begin(""),
                end(""),
                begin("EC "),
                end("EC "),
                begin("")
            ),
            Some((
                format!(
                    "[redacted-private-key] and [redacted-private-key] and {}3",
                    begin("")
                ),
                2,
            )),
            Some((
                format!(
                    "[redacted-private-key] and [redacted-private-key] and {}3",
                    begin("")
                ),
                2,
            )),
        ),
        (
            format!("-{}x{}", begin(""), end("")),
            Some(("-[redacted-private-key]".to_string(), 1)),
            Some(("-[redacted-private-key]".to_string(), 1)),
        ),
        (format!("{}x{}", begin("rsa "), end("")), None, None),
        (format!("{}x{}", begin("RSA  "), end("")), None, None),
        (
            format!("-----BEGIN x {}y{}", begin("OPENSSH "), end("OPENSSH ")),
            Some(("-----BEGIN x [redacted-private-key]".to_string(), 1)),
            Some(("-----BEGIN x [redacted-private-key]".to_string(), 1)),
        ),
        (
            format!("id AKIA{} end", r("Z", 16)),
            Some(("id [redacted-aws-key] end".to_string(), 1)),
            Some(("id [redacted-aws-key] end".to_string(), 1)),
        ),
        (
            format!("ASIA{}", r("7", 16)),
            Some(("[redacted-aws-key]".to_string(), 1)),
            Some(("[redacted-aws-key]".to_string(), 1)),
        ),
        (format!("AKIA{}", r("Z", 15)), None, None),
        (format!("AKIA{}", r("Z", 17)), None, None),
        (format!("xAKIA{}", r("Z", 16)), None, None),
        (format!("AKIA{}_", r("Z", 16)), None, None),
        (
            format!("ghp_{} end", r("a", 36)),
            Some(("[redacted-github-token] end".to_string(), 1)),
            Some(("[redacted-github-token] end".to_string(), 1)),
        ),
        (
            format!("(gho_{})", r("B", 40)),
            Some(("([redacted-github-token])".to_string(), 1)),
            Some(("([redacted-github-token])".to_string(), 1)),
        ),
        (format!("ghs_{}", r("a", 35)), None, None),
        (format!("ghp_{}_x", r("a", 36)), None, None),
        (
            format!("github_pat_{}_{}", r("a", 11), r("b", 10)),
            Some(("[redacted-github-token]".to_string(), 1)),
            Some(("[redacted-github-token]".to_string(), 1)),
        ),
        (format!("github_pat_{}", r("a", 21)), None, None),
        (
            format!("xoxb-{}", r("1", 10)),
            Some(("[redacted-slack-token]".to_string(), 1)),
            Some(("[redacted-slack-token]".to_string(), 1)),
        ),
        (format!("xoxp-{}", r("1", 9)), None, None),
        (
            format!("xoxb-{}-abc_def", r("1", 10)),
            Some(("[redacted-slack-token]abc_def".to_string(), 1)),
            Some(("[redacted-slack-token]abc_def".to_string(), 1)),
        ),
        (format!("xoxc-{}", r("1", 12)), None, None),
        (
            format!("key=AIza{}", r("A", 35)),
            Some(("key=[redacted-google-api-key]".to_string(), 1)),
            Some(("key=[redacted-google-api-key]".to_string(), 1)),
        ),
        (format!("AIza{}", r("A", 34)), None, None),
        (
            format!("AIza{}-x", r("A", 34)),
            Some(("[redacted-google-api-key]x".to_string(), 1)),
            Some(("[redacted-google-api-key]x".to_string(), 1)),
        ),
        (format!("AIza{}", r("A", 36)), None, None),
        (
            format!("sha {} ok", r("a", 33)),
            Some(("sha [redacted-hex] ok".to_string(), 1)),
            None,
        ),
        (format!("trace {} ok", r("a", 32)), None, None),
        (format!("{}g", r("f", 40)), None, None),
        (format!("x{}", r("f", 40)), None, None),
        (
            format!("-{}-", r("F", 33)),
            Some(("-[redacted-hex]-".to_string(), 1)),
            None,
        ),
        (
            "password=hunter2".to_string(),
            Some(("password=[redacted]".to_string(), 1)),
            Some(("password=[redacted]".to_string(), 1)),
        ),
        (
            "passwd: 'abcd'".to_string(),
            Some(("passwd: [redacted]".to_string(), 1)),
            Some(("passwd: [redacted]".to_string(), 1)),
        ),
        (
            "secret = \"ab cd\" next".to_string(),
            Some(("secret = [redacted] next".to_string(), 1)),
            Some(("secret = [redacted] next".to_string(), 1)),
        ),
        (
            "api_key=\"abc\"".to_string(),
            Some(("api_key=[redacted]".to_string(), 1)),
            Some(("api_key=[redacted]".to_string(), 1)),
        ),
        (
            "API-KEY:xyz1".to_string(),
            Some(("API-KEY:[redacted]".to_string(), 1)),
            Some(("API-KEY:[redacted]".to_string(), 1)),
        ),
        ("apikey=abc".to_string(), None, None),
        (
            "access_token=abcd&x=1".to_string(),
            Some(("access_token=[redacted]&x=1".to_string(), 1)),
            Some(("access_token=[redacted]&x=1".to_string(), 1)),
        ),
        (
            "accessToken=abcd".to_string(),
            Some(("accessToken=[redacted]".to_string(), 1)),
            Some(("accessToken=[redacted]".to_string(), 1)),
        ),
        // Hidden since #18592, by the last word of its name.
        (
            "client_secret=abcd".to_string(),
            Some(("client_secret=[redacted]".to_string(), 1)),
            Some(("client_secret=[redacted]".to_string(), 1)),
        ),
        ("password_hash=abcd".to_string(), None, None),
        ("mypassword=abcd".to_string(), None, None),
        (
            "Password = \u{1f600}\u{1f600}".to_string(),
            Some(("Password = [redacted]".to_string(), 1)),
            Some(("Password = [redacted]".to_string(), 1)),
        ),
        (
            "password=[redacted-x]".to_string(),
            Some(("password=[redacted]".to_string(), 1)),
            Some(("password=[redacted]".to_string(), 1)),
        ),
        (
            "password= next".to_string(),
            Some(("password= [redacted]".to_string(), 1)),
            Some(("password= [redacted]".to_string(), 1)),
        ),
        (
            "authorization:basic".to_string(),
            Some(("authorization:[redacted]".to_string(), 1)),
            Some(("authorization:[redacted]".to_string(), 1)),
        ),
        ("secret:abc;def".to_string(), None, None),
        (
            "password=\"abcdef".to_string(),
            Some(("password=[redacted]".to_string(), 1)),
            Some(("password=[redacted]".to_string(), 1)),
        ),
        (
            "u=a%3Fpassword%3Dhunter22%26x%3D1".to_string(),
            Some(("u=a%3Fpassword%3D[redacted]%26x%3D1".to_string(), 1)),
            Some(("u=a%3Fpassword%3D[redacted]%26x%3D1".to_string(), 1)),
        ),
        (
            "secret%3A%20abcd1234".to_string(),
            Some(("secret%3A%20[redacted]".to_string(), 1)),
            Some(("secret%3A%20[redacted]".to_string(), 1)),
        ),
        (
            "password%253Dhunter22".to_string(),
            Some(("password%253D[redacted]".to_string(), 1)),
            Some(("password%253D[redacted]".to_string(), 1)),
        ),
        ("password%3D%E2%82%AC%E2%82%AC".to_string(), None, None),
        (
            "password%3D%E2%82%ACabc".to_string(),
            Some(("password%3D[redacted]".to_string(), 1)),
            Some(("password%3D[redacted]".to_string(), 1)),
        ),
        (
            "password%3Dhun%ZZter22".to_string(),
            Some(("password%3D[redacted]".to_string(), 1)),
            Some(("password%3D[redacted]".to_string(), 1)),
        ),
        (
            "password=abcd%20x password%3Dhunter22".to_string(),
            Some(("password=[redacted] password%3D[redacted]".to_string(), 2)),
            Some(("password=[redacted] password%3D[redacted]".to_string(), 2)),
        ),
        (
            "password%3D%C0%AFabcd".to_string(),
            Some(("password%3D[redacted]".to_string(), 1)),
            Some(("password%3D[redacted]".to_string(), 1)),
        ),
        (
            "password%3D%ED%A0%80abcd".to_string(),
            Some(("password%3D[redacted]".to_string(), 1)),
            Some(("password%3D[redacted]".to_string(), 1)),
        ),
        (
            "password%3D%F0%9F%98%80%F0%9F%98%80".to_string(),
            Some(("password%3D[redacted]".to_string(), 1)),
            Some(("password%3D[redacted]".to_string(), 1)),
        ),
        (
            "password%3D%E2%82abcd".to_string(),
            Some(("password%3D[redacted]".to_string(), 1)),
            Some(("password%3D[redacted]".to_string(), 1)),
        ),
        (
            "password=abcd%".to_string(),
            Some(("password=[redacted]".to_string(), 1)),
            Some(("password=[redacted]".to_string(), 1)),
        ),
        ("the password is hunter22".to_string(), None, None),
        ("password=abc 50%".to_string(), None, None),
        (
            "password%3D100%25".to_string(),
            Some(("password%3D[redacted]".to_string(), 1)),
            Some(("password%3D[redacted]".to_string(), 1)),
        ),
        (
            "password%3D%C3%A9abc".to_string(),
            Some(("password%3D[redacted]".to_string(), 1)),
            Some(("password%3D[redacted]".to_string(), 1)),
        ),
        (
            "password%3D%E0%A4%85abc".to_string(),
            Some(("password%3D[redacted]".to_string(), 1)),
            Some(("password%3D[redacted]".to_string(), 1)),
        ),
        (
            "password%3D%F4%8F%BF%BFab".to_string(),
            Some(("password%3D[redacted]".to_string(), 1)),
            Some(("password%3D[redacted]".to_string(), 1)),
        ),
        (
            "password%3D%E2%41bcd".to_string(),
            Some(("password%3D[redacted]".to_string(), 1)),
            Some(("password%3D[redacted]".to_string(), 1)),
        ),
        (
            "password%3D%E2%82%41bc".to_string(),
            Some(("password%3D[redacted]".to_string(), 1)),
            Some(("password%3D[redacted]".to_string(), 1)),
        ),
        (
            "password%3Dabcd%E2%8".to_string(),
            Some(("password%3D[redacted]".to_string(), 1)),
            Some(("password%3D[redacted]".to_string(), 1)),
        ),
        (
            "password%25253Dhunter22".to_string(),
            Some(("password%25253D[redacted]".to_string(), 1)),
            Some(("password%25253D[redacted]".to_string(), 1)),
        ),
        ("password%2525253Dhunter22".to_string(), None, None),
        (
            format!("{}@example.com", r("a", 70)),
            Some(("aaaaaa[redacted-email]".to_string(), 1)),
            None,
        ),
        (
            format!("a@b.{}", r("c", 70)),
            Some(("[redacted-email]ccccccc".to_string(), 1)),
            None,
        ),
        ("id 12345678901234567890123".to_string(), None, None),
        (
            "mail bob@example.com. now".to_string(),
            Some(("mail [redacted-email]. now".to_string(), 1)),
            None,
        ),
        (
            "a@b.co-x".to_string(),
            Some(("[redacted-email]-x".to_string(), 1)),
            None,
        ),
        ("bob@localhost".to_string(), None, None),
        (
            "from 8.8.8.8 to 10.0.0.12 and 127.0.0.1".to_string(),
            Some((
                "from [redacted-ip] to 10.0.0.12 and 127.0.0.1".to_string(),
                1,
            )),
            None,
        ),
        (
            "card 4111 1111 1111 1111 ok".to_string(),
            Some(("card [redacted-card] ok".to_string(), 1)),
            Some(("card [redacted-card] ok".to_string(), 1)),
        ),
        (
            "card 1234-5678-9012-3456 ok".to_string(),
            Some(("card [redacted-card] ok".to_string(), 1)),
            Some(("card [redacted-card] ok".to_string(), 1)),
        ),
        (
            "ssn 536-22-8731 ok".to_string(),
            Some(("ssn [redacted-ssn] ok".to_string(), 1)),
            Some(("ssn [redacted-ssn] ok".to_string(), 1)),
        ),
    ]
}

#[test]
fn a_text_is_redacted_as_nodes_serializer_redacts_it() {
    let observables = RedactionOptions {
        keep_security_observables: true,
    };
    for (input, plain, keeping) in cases() {
        for (options, expected) in [(RedactionOptions::default(), plain), (observables, keeping)] {
            let redacted = ToolResultSerializer::redact_with_options(&input, options);
            let (text, count) = expected.unwrap_or_else(|| (input.clone(), 0));
            assert_eq!(
                (redacted.text.as_str(), redacted.redaction_count),
                (text.as_str(), count),
                "{input:?} keeping observables: {}",
                options.keep_security_observables
            );
        }
    }
}

/// A longer name, a token's, a signature's in an address, and an authorization header's
/// credential behind its scheme (#18592). What only looks like one of them stays.
#[test]
fn a_secret_is_hidden_by_the_last_word_of_its_name() {
    for (input, expected, count) in [
        (
            "GET /reset?token=abcd&page=2",
            "GET /reset?token=[redacted]&page=2",
            1,
        ),
        (
            "DB_PASSWORD=abcd refresh_token: abcd auth.token = 'ab cd'",
            "DB_PASSWORD=[redacted] refresh_token: [redacted] auth.token = [redacted]",
            3,
        ),
        (
            "/blob?sv=1&sig=ab%2Fcd&se=2",
            "/blob?sv=1&sig=[redacted]&se=2",
            1,
        ),
        (
            r"/blob?sv=1\u0026signature=abcd",
            r"/blob?sv=1\u0026signature=[redacted]",
            1,
        ),
        (
            "next=%2Freset%3Ftoken%3Dabcd%26page%3D2",
            "next=%2Freset%3Ftoken%3D[redacted]%26page%3D2",
            1,
        ),
    ] {
        for text in [input, expected] {
            let redacted = ToolResultSerializer::redact(text);
            assert_eq!(redacted.text, expected);
            // What is hidden already is not counted a second time.
            let hidden = if text == input { count } else { 0 };
            assert_eq!(redacted.redaction_count, hidden, "{text}");
        }
    }
    let header = ToolResultSerializer::redact("Authorization: Basic YTpi, status=200");
    assert_eq!(header.text, "Authorization: [redacted], status=200");
    assert_eq!(header.redaction_count, 1);
    for text in [
        "Unexpected token: abcd",
        "let token = lexer.next()",
        "prompt_tokens=5700",
        "mytoken=abcd",
        "sig=TERM signature=valid",
        "DB_PASSWORD_FILE=/run/shop",
    ] {
        let redacted = ToolResultSerializer::redact(text);
        assert_eq!(
            (redacted.text.as_str(), redacted.redaction_count),
            (text, 0)
        );
    }
}

#[test]
fn an_image_is_left_out_first_and_is_no_value_hidden() {
    // Node's redactAndOmitEmbeddedData: the image is named by its media type, its bytes being
    // none it knows.
    let shot = format!(
        "shot data:image/png;base64,{} and password=hunter22",
        r("A", 4_096)
    );
    let redacted =
        ToolResultSerializer::redact_and_omit_embedded_data(&shot, RedactionOptions::default());
    assert_eq!(
        (redacted.text.as_str(), redacted.redaction_count),
        (
            "shot [image omitted: image/png, 3 KB] and password=[redacted]",
            1
        )
    );
    // Node's redact runs the rules alone: the data is text to them, here hex digits to hide.
    let alone = ToolResultSerializer::redact(&shot);
    assert_eq!(
        (alone.text.as_str(), alone.redaction_count),
        (
            "shot data:image/png;base64,[redacted-hex] and password=[redacted]",
            2
        )
    );
    // Nested values are redacted wherever they are; keys are kept.
    let (value, count) = ToolResultSerializer::redact_json_value(
        &json!({"password=hunter22": ["password=hunter22", 7, null], "who": "alice@example.com"}),
        RedactionOptions::default(),
    );
    assert_eq!(
        value,
        json!({"password=hunter22": ["password=[redacted]", 7, null], "who": "[redacted-email]"})
    );
    assert_eq!(count, 2);
    // An untrusted line is redacted by the same rules.
    assert_eq!(untrusted_line("secret: abcd1234", 80), "secret: [redacted]");
    // An image URL without base64 is left as it is.
    let svg = ToolResultSerializer::redact("data:image/svg+xml,<svg/>");
    assert_eq!(
        (svg.text.as_str(), svg.redaction_count),
        ("data:image/svg+xml,<svg/>", 0)
    );
}

#[test]
fn a_social_security_number_is_one_with_no_digit_beside_it() {
    let redact = |text: &str| ToolResultSerializer::redact(text).text;
    assert_eq!(redact("1536-22-8731"), "1536-22-8731");
    assert_eq!(redact("536-22-87312"), "536-22-87312");
}

// ============================================================================
// What Data Security's detectors find (`SerializerPhoneAndSsn.test.ts`,
// `SerializerIpAddresses.test.ts`, `SerializerCardNumbers.test.ts`)
// ============================================================================

#[test]
fn a_phone_number_data_security_finds_is_hidden() {
    for (text, expected) in [
        ("call +44 20 7946 0958 now", "call [redacted-phone] now"),
        ("dial (+44) 20 7946 0958", "dial ([redacted-phone]"),
        ("tel +44 (0)20 7946 0958", "tel [redacted-phone]"),
        ("mobile +49\u{a0}30\u{a0}123456", "mobile [redacted-phone]"),
        ("ring (415) 555-2671 today", "ring [redacted-phone] today"),
        ("office 415.555.2671", "office [redacted-phone]"),
        ("sms 07700 900123 sent", "sms [redacted-phone] sent"),
        ("tel 02012345678 ok", "tel [redacted-phone] ok"),
        (
            r#"{"phone": "0612345678"}"#,
            r#"{"phone": "[redacted-phone]"}"#,
        ),
        (
            "GET /notify?phone=%2B44%2020%207946%200958",
            "GET /notify?phone=[redacted-phone]",
        ),
        (
            "GET /c?tel=%2B44+20+7946+0958&x=1",
            "GET /c?tel=[redacted-phone]&x=1",
        ),
        (
            "電話 ＋８１ ３－１２３４－５６７８",
            "電話 [redacted-phone]",
        ),
        ("هاتف +٤٤ ٢٠ ٧٩٤٦ ٠٩٥٨", "هاتف [redacted-phone]"),
    ] {
        assert_eq!(ToolResultSerializer::redact(text).text, expected, "{text}");
    }
}

#[test]
fn a_social_security_number_data_security_finds_is_hidden() {
    for (text, expected) in [
        ("applicant 536-22-8731 ok", "applicant [redacted-ssn] ok"),
        ("ssn 536.22.8731", "ssn [redacted-ssn]"),
        ("SSN 536 22 8731", "SSN [redacted-ssn]"),
        ("SSN 536221234 verified", "SSN [redacted-ssn] verified"),
        (
            "social security number: 536221234",
            "social security number: [redacted-ssn]",
        ),
        (
            "GET /apply?social+security+number=536221234",
            "GET /apply?social+security+number=[redacted-ssn]",
        ),
        ("SSN：５３６－２２－８７３１", "SSN：[redacted-ssn]"),
        ("ssn 536–22–8731", "ssn [redacted-ssn]"),
        ("ssn ۵۳۶۲۲۱۲۳۴", "ssn [redacted-ssn]"),
    ] {
        assert_eq!(ToolResultSerializer::redact(text).text, expected, "{text}");
    }
    assert_eq!(
        ToolResultSerializer::redact("SSN 536221234, then 536-22-8731, then call +44 20 7946 0958")
            .redaction_count,
        3
    );
}

#[test]
fn timestamps_and_ids_survive() {
    for text in [
        "time=1732752000 level=info",
        "ts=1732752000123 level=info",
        "timeUnixNano=1732752000123456789",
        "durationNano=2012345678",
        "2026-11-28T10:15:02.123Z INFO started",
        "traceId=4bf92f3577b34da6a3ce929d0e0e4736",
        "spanId=1234567890123456",
        "order 2012345678 shipped",
        "invoice 536221234 paid",
        "ticket 020123456789 closed",
        "request_id=7716203944 status=200",
        "pid 2012345 listening on 5432",
        "build 20261128.4 deployed",
        "version 1.23.456",
        "total 1234567890 bytes in 12 files",
        "CVE-2026-12345 fixed",
        "id=550e8400-e29b-41d4-a716-446655440000",
        "サーバー3台 データ2ー3件",
    ] {
        assert_eq!(ToolResultSerializer::redact(text).text, text, "{text}");
    }
}

#[test]
fn a_fields_name_is_the_words_its_value_needs() {
    let in_field = |field: &str, value: &str| {
        ToolResultSerializer::redact_in_field(value, RedactionOptions::default(), Some(field)).text
    };
    for (field, value) in [
        ("phone", "02012345678"),
        ("mobile", "612345678"),
        ("customer_phone", "447700900123"),
        ("phoneNumber", "020 1234 5678"),
        ("msisdn", "447700900123"),
    ] {
        assert_eq!(
            in_field(field, value),
            "[redacted-phone]",
            "{field}={value}"
        );
    }
    for (field, value) in [
        ("ssn", "536221234"),
        ("social_security_number", "536221234"),
        ("applicant_ssn", "５３６２２１２３４"),
    ] {
        assert_eq!(in_field(field, value), "[redacted-ssn]", "{field}={value}");
    }
    for (field, value) in [
        ("orderId", "02012345678"),
        ("requestNumber", "612345678"),
        ("invoice", "536221234"),
        ("phone_count", "12"),
        ("phone", "0000000000"),
        ("ssn", "666221234"),
    ] {
        assert_eq!(in_field(field, value), value, "{field}={value}");
    }
    // Free text, which no field holds, reads its numbers by the words beside them alone.
    assert_eq!(
        ToolResultSerializer::redact("02012345678 and 536221234").text,
        "02012345678 and 536221234"
    );
}

#[test]
fn a_security_result_keeps_a_phone_number_and_hides_a_social_security_number() {
    let text = "user +44 20 7946 0958 from 8.8.8.8, SSN 536221234";
    assert_eq!(
        ToolResultSerializer::redact_with_options(
            text,
            RedactionOptions {
                keep_security_observables: true
            }
        )
        .text,
        "user +44 20 7946 0958 from 8.8.8.8, SSN [redacted-ssn]"
    );
    assert_eq!(
        ToolResultSerializer::redact(text).text,
        "user [redacted-phone] from [redacted-ip], SSN [redacted-ssn]"
    );
}

#[test]
fn an_ip_address_is_hidden_as_an_ip_address_scrub_rule_hides_it() {
    for address in [
        "8.8.8.8",
        "203.0.113.7",
        "2001:4860:4860::8888",
        "2001:db8::1",
        "2001:0db8:0000:0000:0000:0000:0000:0001",
        "2001:DB8:85A3::8A2E:370:7334",
        "::ffff:8.8.8.8",
        "64:ff9b::192.0.2.33",
        "2001%3Adb8%3A%3A1",
        "8%2E8%2E8%2E8",
    ] {
        let text = format!("from {address} at noon");
        assert_eq!(
            ToolResultSerializer::redact(&text).text,
            "from [redacted-ip] at noon",
            "{address}"
        );
    }
    for kept in [
        "10.0.0.12",
        "192.168.1.20",
        "127.0.0.1",
        "169.254.10.3",
        "::1",
        "fe80::1",
        "fd00::12",
        "::ffff:10.0.0.1",
        "std::vector<int>::iterator broke",
        "tokio::runtime::Builder failed",
    ] {
        let text = format!("from {kept} at noon");
        assert_eq!(ToolResultSerializer::redact(&text).text, text, "{kept}");
    }
}

#[test]
fn an_email_address_in_any_script_or_reading_is_hidden() {
    for (text, expected) in [
        (
            "GET /signup?email=jane.doe%40acmecorp.io HTTP/1.1",
            "GET /signup?email=[redacted-email] HTTP/1.1",
        ),
        (
            "next=%2Fsignup%3Femail%3Djane%2540acmecorp.io&tab=2",
            "next=%2Fsignup%3Femail%3D[redacted-email]&tab=2",
        ),
        (
            "invite sent to 张伟@acmecorp.io",
            "invite sent to [redacted-email]",
        ),
        (
            "invite sent to josé@acmecorp.io",
            "invite sent to [redacted-email]",
        ),
        ("почта@пример.рф wrote", "[redacted-email] wrote"),
        ("user@例え.jp wrote", "[redacted-email] wrote"),
        ("邮箱jane@acmecorp.io已发送", "邮箱[redacted-email]已发送"),
    ] {
        assert_eq!(ToolResultSerializer::redact(text).text, expected, "{text}");
    }
}

#[test]
fn a_card_number_in_any_script_or_reading_is_hidden() {
    for (text, expected) in [
        ("charged 4111111111111111 ok", "charged [redacted-card] ok"),
        (
            "amex 3782 822463 10005 settled",
            "amex [redacted-card] settled",
        ),
        (
            "GET /login?next=%2Fpay%3Fcard%3D4111111111111111%26x%3D1",
            "GET /login?next=%2Fpay%3Fcard%3D[redacted-card]%26x%3D1",
        ),
        (
            "GET /pay?card=4539%201488%200343%206467&step=2",
            "GET /pay?card=[redacted-card]&step=2",
        ),
        (
            "GET /pay?card=4539+1488+0343+6467&step=2",
            "GET /pay?card=[redacted-card]&step=2",
        ),
        (
            "q=a+b&return=%2Fpay%3Fcard%3D4539%2B1488%2B0343%2B6467",
            "q=a+b&return=%2Fpay%3Fcard%3D[redacted-card]",
        ),
        (
            "カード ４１１１１１１１１１１１１１１１ 決済",
            "カード [redacted-card] 決済",
        ),
        ("بطاقة ٤١١١١١١١١١١١١١١١", "بطاقة [redacted-card]"),
        ("کارت ۴۱۱۱۱۱۱۱۱۱۱۱۱۱۱۱", "کارت [redacted-card]"),
        (
            "カード ４１１１－１１１１－１１１１－１１１１ で決済",
            "カード [redacted-card] で決済",
        ),
        ("card 4111–1111–1111–1111 ok", "card [redacted-card] ok"),
    ] {
        assert_eq!(ToolResultSerializer::redact(text).text, expected, "{text}");
    }
    let both = ToolResultSerializer::redact("card 4111 1111 1111 1111 and 4111111111111111");
    assert_eq!(
        (both.text.as_str(), both.redaction_count),
        ("card [redacted-card] and [redacted-card]", 2)
    );
}

/// What begins like a value the rules hide, over and over, and is none: one look at each
/// character has to do.
#[test]
fn a_long_text_is_redacted_in_time_in_line_with_its_length() {
    for text in [
        format!("_{}", r("a", 300_000)),
        r("Bearer", 50_000),
        r("AIza--", 50_000),
    ] {
        let started = Instant::now();
        let redacted = ToolResultSerializer::redact(&text);
        let took = started.elapsed();
        assert!(redacted.text == text && redacted.redaction_count == 0);
        assert!(took < Duration::from_secs(20), "{}: {took:?}", &text[..12]);
    }
}
