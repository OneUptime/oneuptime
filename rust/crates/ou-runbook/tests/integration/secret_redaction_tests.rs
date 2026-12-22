//! The code-fix secret redactor against Node's
//! (`packages/Runner/Utils/SecretRedactor.ts`): what it hides of the
//! Runner's environment, and the patterns it hides whatever their source.
//!
//! A test may not change its own process environment (that needs `unsafe`
//! here), so the environment test runs itself again in a child process whose
//! environment carries the variables, and the child redacts.

use ou_runbook::{redact_secrets, redact_secrets_with_env, SecretRedactor};
use std::collections::BTreeMap;
use std::process::Command;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Set in the child: redact instead of starting a child.
const CHILD_MARKER: &str = "OU_RUNBOOK_TEST_REDACTOR_CHILD";

const ENVIRONMENT_TEXT: &str = "token=npm_registry_token_value_1234 prefix=/opt/tools short=abc7";

#[test]
fn the_redactor_hides_what_the_runner_environment_holds() -> TestResult {
    if std::env::var_os(CHILD_MARKER).is_some() {
        println!(
            "redacted:{}",
            SecretRedactor::new().redact(ENVIRONMENT_TEXT, &[])
        );
        return Ok(());
    }
    let output = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "secret_redaction_tests::the_redactor_hides_what_the_runner_environment_holds",
            "--nocapture",
        ])
        .env(CHILD_MARKER, "1")
        .env("OU_TEST_REGISTRY_TOKEN", "npm_registry_token_value_1234")
        .env("OU_TEST_TOOLS_PREFIX", "/opt/tools")
        .env("OU_TEST_SHORT_VALUE", "abc7")
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    // A command's output that echoes the environment shows no credential
    // the Runner was started with; paths and short values stay readable.
    assert!(
        stdout.contains(
            "redacted:token=[redacted:OU_TEST_REGISTRY_TOKEN] prefix=/opt/tools short=abc7"
        ),
        "{stdout}"
    );
    Ok(())
}

#[test]
fn environment_values_are_judged_by_their_shape_as_node_judges_them() -> TestResult {
    let env: BTreeMap<String, String> = [
        ("WINDOWS_TOOLS", r"C:\tools\bin"),
        ("WINDOWS_CACHE", "d:/cache/dir"),
        ("DIGIT_SCHEME", "1abc://not-a-url"),
        ("REAL_URL", "https://status.example.com"),
        ("URL_WITH_USER", "https://user@host.example"),
        ("RETRIES", "123456789"),
        ("ENABLED", "TrueTrue"),
        ("PATH", "notapath-but-named-path"),
        // Eight characters in UTF-16, the minimum.
        ("EIGHT", "abcdefgh"),
        // Four characters, eight bytes: too short, as JavaScript counts.
        ("ACCENTS", "éééé"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect();
    let text = r"C:\tools\bin d:/cache/dir 1abc://not-a-url https://status.example.com https://user@host.example 123456789 TrueTrue notapath-but-named-path abcdefgh éééé";
    assert_eq!(
        redact_secrets_with_env(text, &[], None, Some(&env)),
        r"C:\tools\bin d:/cache/dir [redacted:DIGIT_SCHEME] https://status.example.com [redacted:URL_WITH_USER] 123456789 [redacted:ENABLED] notapath-but-named-path [redacted:EIGHT] éééé"
    );
    Ok(())
}

#[test]
fn credential_patterns_are_hidden_as_node_hides_them() -> TestResult {
    let redact = |text: &str| redact_secrets(text, &[], None);
    // A URL's password, up to the first '@'; a user holding '@' or ':' is
    // no userinfo Node reads.
    assert_eq!(
        redact("git https://x-access-token:ghs_abc@github.com/a.git"),
        "git https://x-access-token:[redacted]@github.com/a.git"
    );
    assert_eq!(redact("https://u@x:p@host/"), "https://u@x:p@host/");
    assert_eq!(
        redact("https://u:p@ss@host/"),
        "https://u:[redacted]@ss@host/"
    );
    // A labelled marker is not overwritten with the anonymous one.
    assert_eq!(
        redact("https://u:[redacted:repository-token]@host"),
        "https://u:[redacted:repository-token]@host"
    );
    // Slack tokens end at a word boundary, as JavaScript's \b reads one.
    assert_eq!(redact("sl=xoxb-1234567890- end"), "sl=[redacted]- end");
    assert_eq!(redact("sl=xoxb-1234567890-abc_def"), "sl=[redacted]abc_def");
    assert_eq!(redact("xoxb-123456789"), "xoxb-123456789");
    // GitHub tokens: no boundary inside a word, any non-ASCII letter is one.
    assert_eq!(redact("aghp_1234567890abcdef12"), "aghp_1234567890abcdef12");
    assert_eq!(redact("éghp_1234567890abcdef12é"), "é[redacted]é");
    assert_eq!(redact("github_pat_1234567890abcdefghij_x"), "[redacted]");
    assert_eq!(redact("AKIAIOSFODNN7EXAMPLE1"), "AKIAIOSFODNN7EXAMPLE1");
    assert_eq!(redact("(ASIAIOSFODNN7EXAMPLE)"), "([redacted])");
    assert_eq!(
        redact("-----BEGIN OPENSSH PRIVATE KEY-----\n-----BEGIN ENCRYPTED PRIVATE KEY-----"),
        "[redacted]\n-----BEGIN ENCRYPTED PRIVATE KEY-----"
    );
    Ok(())
}

#[test]
fn every_known_secret_is_replaced_longest_first() -> TestResult {
    let redactor = SecretRedactor::new();
    redactor.set_runner_key(Some("runner-key-12345678".to_string()));
    // A registered value inside the runner key must not leave a fragment
    // of the key behind: all values are replaced longest first, together.
    redactor.register("key-12345678", "repository-token");
    // Registered again: the latest label is kept.
    redactor.register("ghs_registered_token_value", "first-label");
    redactor.register("ghs_registered_token_value", "repository-token");
    // Shorter than eight UTF-16 units: ignored.
    redactor.register("éééé", "ignored");
    assert_eq!(
        redactor.redact(
            "a runner-key-12345678 b key-12345678 c ghs_registered_token_value d éééé",
            &["extra-secret".to_string(), String::new()],
        ),
        "a [redacted:runner-key] b [redacted:repository-token] c [redacted:repository-token] d éééé"
    );
    assert_eq!(
        redactor.redact("x extra-secret y", &["extra-secret".to_string()]),
        "x [redacted:secret] y"
    );
    redactor.clear_registered();
    assert_eq!(redactor.redact("key-12345678", &[]), "key-12345678");
    assert_eq!(redactor.redact("", &[]), "");
    Ok(())
}
