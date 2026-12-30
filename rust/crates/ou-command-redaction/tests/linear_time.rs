//! The redactors read long, hostile output in time in line with its length, as Node's
//! KubectlOutputKeyLinesLinearTime, JsonWebTokenRedactionLinearTime and DatabaseOutputLinearTime
//! tests hold the TypeScript to: each worst case is timed at a quarter of its length and at its
//! whole length, and the whole may take no more than about four times as long (a quadratic
//! reading would take sixteen).

use ou_command_redaction::database::redact_database_output;
use ou_command_redaction::{redact_kubectl_output, redact_resource_command_output};
use ou_resource_policy::AiResourceType;
use std::time::{Duration, Instant};

const LENGTH: usize = 200_000;

fn repeat(unit: &str, length: usize) -> String {
    unit.repeat(length.div_ceil(unit.len()))
        .chars()
        .take(length)
        .collect()
}

fn worst_cases(length: usize) -> Vec<(&'static str, String)> {
    vec![
        (
            "a word, spaces, and no colon",
            format!("a{}b", repeat(" ", length)),
        ),
        (
            "a word, tabs, and no colon",
            format!("a{}b", repeat("\t", length)),
        ),
        (
            "tabs before a colon that ends nothing",
            format!("\u{0}{}\t\u{0}:\t\":\t':", repeat("\t", length)),
        ),
        (
            "words and spaces, ending in a quote",
            format!("{}\"", repeat("ab ", length)),
        ),
        (
            "a key, spaces, and its colon",
            format!("password{}: x", repeat(" ", length)),
        ),
        (
            "many such lines",
            repeat(&format!("a{}b\n", " ".repeat(5000)), length),
        ),
        ("token starts run together", repeat("eyJ", length)),
        ("token starts between hyphens", repeat("-eyJ-", length)),
        ("short token starts after hyphens", repeat("eyJab-", length)),
        (
            "a first segment over and over",
            repeat("eyJeeeeeeeeee", length),
        ),
        (
            "long runs of token starts before a dot",
            repeat(
                &format!("{}.{}!", "eyJ".repeat(170), "a".repeat(16384)),
                length,
            ),
        ),
        (
            "segments that never make a token",
            repeat("-eyJaaaaaaaaaa.eyJaaaaaaaaaa.", length),
        ),
        (
            "one long run before a dot",
            format!("{}.", repeat("eyJ_aaaaaaaaaa_", length)),
        ),
        ("schemes run together", repeat("a://", length)),
        ("dotted runs", repeat("a.b.c.", length)),
        ("pairs run together", repeat("a=b,", length)),
        ("escaped quotes", repeat("password=\\\"", length)),
        ("flags run together", repeat("--password ", length)),
        ("base64 runs and padding", repeat("abcd==", length)),
        ("tool names", repeat("mysql -p ", length)),
        ("pairs inside pairs", repeat("a=", length)),
        ("pairs inside brackets inside pairs", repeat("a=(", length)),
        ("pairs of addresses inside pairs", repeat("?a=", length)),
        ("an address with many pairs", repeat("?a=1&b=2", length)),
        ("ends of addresses", repeat("?a=1;b", length)),
        ("escaped ampersands", repeat("\\u0026a=", length)),
        ("connection strings", repeat(";a={", length)),
        ("connection strings and blanks", repeat(";   a=1", length)),
        ("quotes inside quotes", repeat("a=\"", length)),
        (
            "escaped quotes, each deeper",
            repeat("a=\\\"b=\\\\\\\"", length),
        ),
        ("backslashes", repeat("?a=\\\\", length)),
        ("users of addresses", repeat("a://b%4", length)),
        ("a long user", format!("a://{}@b", repeat("a1", length))),
        (
            "a tool's flags run together",
            format!("curl -{}", repeat("s", length)),
        ),
        ("a tool's escaped quotes", repeat("curl -u \\\"a:", length)),
        ("lists that never close", repeat("'token':[", length)),
        ("objects in lists", repeat("'token':[{", length)),
        (
            "strings of an object in a list",
            format!("'token':[{}", repeat("{'a':\"b\\\"c'\",", length)),
        ),
        (
            "escaped quotes in a list",
            format!("'token':[{}", repeat("\\\"", length)),
        ),
        ("lists behind bare names", repeat("token=[", length)),
        (
            "quotes in a list behind a bare name",
            format!("token=[{}", repeat(" 'a \\\"", length)),
        ),
        (
            "items behind commas",
            format!("token=a{}", repeat(",a", length)),
        ),
        ("commas and quotes", repeat("token=a,b='", length)),
        (
            "a header's cookies",
            format!("curl -H cookie:a{}", repeat("; a=b", length)),
        ),
        (
            "a flag's items",
            format!("--token a{}", repeat(",a", length)),
        ),
        (
            "the lines of a list",
            format!("token2:\n{}", repeat("- a\n", length)),
        ),
        ("names of lists", repeat("token2:\n#\n\n", length)),
        (
            "lists opened line by line",
            repeat("\"token\": [\n", length),
        ),
        (
            "comments in a list",
            format!("token2:\n{}", repeat("# - a\n", length)),
        ),
    ]
}

/// The fastest of three runs (Node's `fastestRun`): a run the machine's load slowed down is not
/// the one judged.
fn fastest(run: impl Fn()) -> Duration {
    (0..3)
        .map(|_| {
            let started = Instant::now();
            run();
            started.elapsed()
        })
        .min()
        .unwrap_or_default()
}

fn assert_linear(name: &str, redact: impl Fn(&str)) {
    let quarter = worst_cases(LENGTH / 4);
    let whole = worst_cases(LENGTH);
    for ((label, small), (_, large)) in quarter.iter().zip(whole.iter()) {
        let small_time = fastest(|| redact(small));
        let large_time = fastest(|| redact(large));
        // A floor, so a case that takes no time at all is not judged on noise.
        let allowed = small_time.max(Duration::from_millis(20)) * 8;
        assert!(
            large_time <= allowed,
            "{name}, {label}: {small_time:?} at a quarter of the length, {large_time:?} at all of it"
        );
    }
}

#[test]
fn kubectl_output_is_read_in_time_in_line_with_its_length() {
    assert_linear("kubectl", |text| {
        redact_kubectl_output(text);
    });
}

/// Each program's own shapes, run together.
fn hook_worst_cases(length: usize) -> Vec<(&'static str, &'static str, String)> {
    vec![
        (
            "docker",
            "env lists that never close",
            repeat("\"Env\": [\"A=", length),
        ),
        (
            "docker",
            "escaped env lists",
            repeat("\\\"Env\\\": [\\\"A=\\\\", length),
        ),
        (
            "docker",
            "pretty env lines",
            format!("ContainerSpec:\n Env: {}", repeat("A=1 b ", length)),
        ),
        ("ceph", "key lines", repeat("key = AQ\n", length)),
        (
            "ceph",
            "values that never close",
            repeat("{\"val\":\"\\", length),
        ),
        (
            "govc",
            "option keys",
            repeat("{\"key\":\"guestinfo.", length),
        ),
        ("govc", "dumped keys", repeat("Key: \"", length)),
        (
            "pvesh",
            "objects that never close",
            repeat("{\"key\":\"cipassword\",", length),
        ),
        ("pvesh", "table rows", repeat("│ cipassword │", length)),
        ("ps", "flags run together", repeat("--password ", length)),
        (
            "journalctl",
            "records",
            repeat("{\"MESSAGE\":\"--token x\"}\n", length),
        ),
        ("openstack", "fields", repeat("user_data: ", length)),
        ("openstack", "token starts", repeat("gAAAA", length)),
        ("xo-cli", "url users", repeat("a://b", length)),
        (
            "xo-cli",
            "secret blocks",
            repeat("\"user-data\": {\n", length),
        ),
    ]
}

#[test]
fn resource_output_is_read_in_time_in_line_with_its_length() {
    let quarter = hook_worst_cases(LENGTH / 4);
    let whole = hook_worst_cases(LENGTH);
    for ((program, label, small), (_, _, large)) in quarter.iter().zip(whole.iter()) {
        let small_time = fastest(|| {
            redact_resource_command_output(AiResourceType::Host, program, small);
        });
        let large_time = fastest(|| {
            redact_resource_command_output(AiResourceType::Host, program, large);
        });
        let allowed = small_time.max(Duration::from_millis(20)) * 8;
        assert!(
            large_time <= allowed,
            "{program}, {label}: {small_time:?} at a quarter of the length, {large_time:?} at all of it"
        );
    }
}

#[test]
fn tokens_are_still_found_exactly() {
    let signature = "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
    let ordinary =
        format!("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.{signature}");
    let long_header = format!(
        "eyJ{}.eyJzdWIiOiIxMjM0NTY3ODkwIn0.{signature}",
        "x5cMIIC".repeat(700)
    );
    let long_payload = format!(
        "eyJhbGciOiJIUzI1NiJ9.eyJ{}.{signature}",
        "Z3JvdXBz".repeat(2600)
    );
    for token in [ordinary, long_header, long_payload] {
        let text = format!("Authorization header {token} sent");
        assert_eq!(
            redact_kubectl_output(&text).text,
            "Authorization header [redacted-jwt] sent"
        );
    }
}

/// What a database prints that the credential rules read the same white space of again and again
/// (Node's DatabaseOutputLinearTime): a password phrase's separator, the spaces and tabs before
/// an AUTH, and the white space after AUTH's arguments.
fn database_worst_cases(length: usize) -> Vec<(&'static str, String)> {
    vec![
        (
            "a password phrase, then line breaks",
            format!("PASSWORD={}N", repeat("\n", length)),
        ),
        (
            "a password phrase, then spaces",
            format!("PASSWORD ={}N", repeat(" ", length)),
        ),
        ("a run of tabs", format!("{}'", repeat("\t", length))),
        ("tabs and spaces", format!("{}'", repeat("\t ", length))),
        (
            "AUTH, then a word and white space",
            format!("auth x{}y", repeat(" ", length)),
        ),
        (
            "AUTH after tabs, then white space",
            format!("\tAUTH x{}", repeat(" \t", length)),
        ),
    ]
}

#[test]
fn database_output_is_read_in_time_in_line_with_its_length() {
    let quarter = database_worst_cases(LENGTH / 4);
    let whole = database_worst_cases(LENGTH);
    for ((label, small), (_, large)) in quarter.iter().zip(whole.iter()) {
        // The db program's hook alone, and the whole of a resource command's redaction: the hook,
        // then the generic rules.
        for through_resource in [false, true] {
            let redact = |text: &str| {
                if through_resource {
                    redact_resource_command_output(AiResourceType::DatabaseServer, "db", text);
                } else {
                    redact_database_output(AiResourceType::DatabaseServer, "db", text);
                }
            };
            let small_time = fastest(|| redact(small));
            let large_time = fastest(|| redact(large));
            let allowed = small_time.max(Duration::from_millis(20)) * 8;
            assert!(
                large_time <= allowed,
                "db ({}), {label}: {small_time:?} at a quarter of the length, {large_time:?} at all of it",
                if through_resource { "resource" } else { "hook" }
            );
        }
    }
}
