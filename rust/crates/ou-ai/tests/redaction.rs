//! Node's `ToolResultSerializer.redact` (packages/Common/Server/Utils/AI/Toolbox/Serializer.ts),
//! pinned case by case: each input is redacted here as Node 26 redacts it, with and without
//! `keepSecurityObservables`. Inputs shaped like a credential are built at run time.

use ou_ai::{untrusted_line, RedactionOptions, ToolResultSerializer};
use serde_json::json;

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
        ("client_secret=abcd".to_string(), None, None),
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
    // Standing in for Data Security's detectors, which Node reads it with.
    let redact = |text: &str| ToolResultSerializer::redact(text).text;
    assert_eq!(redact("x536-22-8731"), "x[redacted-ssn]");
    assert_eq!(redact("1536-22-8731"), "1536-22-8731");
    assert_eq!(redact("536-22-87312"), "536-22-87312");
}
