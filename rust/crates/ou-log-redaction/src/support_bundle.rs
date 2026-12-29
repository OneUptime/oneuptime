//! What every support bundle hides (`packages/Common/Utils/SecretPatterns.json`): the settings
//! whose names say that they hold a credential, and the credentials that a text holds at a place
//! of their own, such as the password of `IDENTIFIED BY '…'` or the key of `s3('url', 'id', 'key')`.
//!
//! The server's bundle, the pages on its health and `oneuptime doctor --bundle` hide through this
//! module, `diagnose.sh --bundle` through its copy of that file.
//! `Tests/Ops/Fixtures/SecretPatternsCorpus.json` holds lines that each of them has to hide the
//! credentials of.

use std::sync::LazyLock;

use crate::text::{before, group, replace_all, whole, Pattern};
use crate::{redact_log_string, REDACTED};

/// What a setting's name holds when its value is a credential, `$` standing for the name's end
/// (`secretSettingNames.pattern`). Read without regard to case.
const SECRET_NAME_PARTS: &[&str] = &[
    "PASSWORD",
    "PASSPHRASE",
    "SECRET",
    "TOKEN",
    "PRIVATE",
    "CREDENTIAL",
    "APIKEY",
    "_KEY",
    "HEADERS",
    "CERT",
    "_CA$",
    "_SSL",
    "AUTH",
    "WEBHOOK",
    "HEARTBEAT_URL",
    "CONNECTION_STRING",
];

/// The names that hold one of them though their value is a number or a switch
/// (`secretSettingNames.exceptions`).
const NAMES_OF_NO_SECRET: &[&str] = &[
    "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW",
    "DISABLE_MCP_OAUTH",
    "DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS",
];

/// Whether a setting's name says that it holds a credential, so its value is never told.
pub fn is_secret_setting_name(name: &str) -> bool {
    if NAMES_OF_NO_SECRET.contains(&name) {
        return false;
    }
    let name = name.to_ascii_uppercase();
    SECRET_NAME_PARTS
        .iter()
        .any(|part| match part.strip_suffix('$') {
            Some(ending) => name.ends_with(ending),
            None => name.contains(part),
        })
}

/// The words that a credential follows.
const KEYWORDS: &str = "password|secret_access_key|aws_secret_access_key|secret_key|access_key_id|aws_access_key_id|private_key|account_key|auth_token|api_key|apikey|secret|token|credential";

/// A credential at a place that a pattern finds. The pattern's first group is what stands before
/// it, the second what separates the two, and the third what stands after it. A pattern may have
/// fewer.
struct Place {
    pattern: Pattern,
    mask: &'static str,
}

impl Place {
    /// A value: a mask in quotes stands for it.
    fn of_value(pattern: &str) -> Self {
        Self {
            pattern: Pattern::new(pattern),
            mask: "'***REDACTED***'",
        }
    }

    /// Part of a value or of a word.
    fn within(pattern: &str) -> Self {
        Self {
            pattern: Pattern::new(pattern),
            mask: "***REDACTED***",
        }
    }

    fn hide(&self, text: &str) -> String {
        replace_all(text, &self.pattern, |text, found| {
            let joiner = match found.get_group(2) {
                None => "",
                Some(_) if group(text, found, 2).contains('=') => " = ",
                Some(_) => " ",
            };
            let (kept, after) = (group(text, found, 1), group(text, found, 3));
            Some(format!("{kept}{joiner}{}{after}", self.mask))
        })
    }
}

/// The rules of `secretsInText`, in its order.
struct Places {
    /// The passwords and keys that a statement gives by their place in it.
    statements: Vec<Place>,
    /// What follows a keyword.
    credentials: Vec<Place>,
    /// Keys known by their look, and those of a connection string, a URL or a header.
    keys: Vec<Place>,
    /// A keyword, what separates it from what follows, and what follows, as a message has them.
    in_message: Pattern,
    /// A word of a sentence, or a mark such as a dash.
    word: Pattern,
    bearer: Pattern,
    /// A word as a sentence writes it after "Bearer". A token of letters alone has capitals among
    /// them.
    plain_word: Pattern,
    /// A word, a colon and what follows it, as in "invalid credentials: no such user".
    cause: Pattern,
    /// A setting of [`NAMES_OF_NO_SECRET`], and what separates it from its value.
    harmless_setting: Pattern,
    /// A text in quotes, as PostgreSQL writes one in a column's default.
    literal: Place,
}

static PLACES: LazyLock<Places> = LazyLock::new(|| {
    const ARGUMENT: &str = r"(?:'(?:[^'\\]|\\.|'')*'|`[^`]*`|[^\s,()'`]+)";
    // The second form is what a text that was cut off has left of one.
    const QUOTED: &str = r"(?:'(?:[^'\\]|\\.|'')*'|'[^\s,)]*)";
    // A key or a session token. The name of a format ('CSV') is letters and digits alone.
    const QUOTED_KEY: &str = r"(?:'[A-Za-z0-9]*(?:[^A-Za-z0-9'\\]|\\.|'')(?:[^'\\]|\\.|'')*'|'(?:[^'\\\n]|\\.|'')*(?m:$))";
    const VALUE: &str = r#"(?:'(?:[^'\\]|\\.|'')*'|"[^"]*"|`[^`]*`|[^\s,)]+)"#;
    // The value of a keyword that ends a longer word: "sha256_password BY 'x'" has none.
    const VALUE_BUT_BY: &str = r#"(?:'(?:[^'\\]|\\.|'')*'|"[^"]*"|`[^`]*`|[^b=\s,)][^\s,)]*|b[^y\s,)][^\s,)]*|by[^\s,)]+)"#;
    const S3: &str = "s3|s3queue|gcs|cosn|oss|icebergs3|iceberg|deltalake|hudi";
    const S3_CLUSTER: &str = "s3cluster|icebergs3cluster|deltalakecluster|hudicluster";
    const STRING: &str = r"'(?:[^'\\]|\\.|'')*'\s*";
    const CLUSTER: &str = r"(?:'(?:[^'\\]|\\.|'')*'|[^\s,()']+)\s*";
    let arguments = |count: usize| format!(r"(?:{ARGUMENT}\s*,\s*){{{count}}}{ARGUMENT}\s*,");
    let more = format!(r"(?:(?:{KEYWORDS})(?:\s*=\s*|\s+))*");
    Places {
        statements: vec![
            // userPassword
            Place::of_value(&format!(
                r"(?i)((?-u:\b)(?:identified(?:\s+with\s+[a-z0-9_]+)?|[a-z0-9_]+_(?:password|hash))\s+by)(\s*){QUOTED}"
            )),
            // userPasswordInList
            Place::of_value(&format!(r"(?i)(,\s*by)(\s*){QUOTED}")),
            // s3SecretKey
            Place::of_value(&format!(
                r"(?i)((?-u:\b)(?:(?:{S3})\s*\(\s*{STRING},\s*{STRING},|(?:{S3_CLUSTER})\s*\(\s*{CLUSTER},\s*{STRING},\s*{STRING},))(\s*){QUOTED}"
            )),
            // s3SessionToken
            Place::of_value(&format!(
                r"(?i)((?-u:\b)(?:(?:{S3})\s*\(\s*{STRING},\s*{STRING},\s*{STRING},|(?:{S3_CLUSTER})\s*\(\s*{CLUSTER},\s*{STRING},\s*{STRING},\s*{STRING},))(\s*){QUOTED_KEY}"
            )),
            // azureAccountKey
            Place::of_value(&format!(
                r"(?i)((?-u:\b)(?:(?:azureblobstorage|azurequeue|icebergazure|deltalakeazure)\s*\(\s*{}|(?:azureblobstoragecluster|icebergazurecluster|deltalakeazurecluster)\s*\(\s*{}))(\s*){QUOTED_KEY}",
                arguments(3),
                arguments(4),
            )),
            // tableFunctionPassword
            Place::of_value(&format!(
                r"(?i)((?-u:\b)(?:database\s+(?:if\s+not\s+exists\s+)?{ARGUMENT}(?:\s+on\s+cluster\s+{ARGUMENT})?\s+engine\s*=\s*(?:mysql|materializedmysql|postgresql|materializedpostgresql)\s*\(\s*{}|engine\s*=\s*redis\s*\(\s*{}|externaldistributed\s*\(\s*{}|(?:mysql|postgresql|materializedpostgresql|mongodb|redis)\s*\(\s*{}))(\s*){QUOTED}",
                arguments(2),
                arguments(1),
                arguments(4),
                arguments(3),
            )),
            // databaseEnginePassword
            Place::of_value(&format!(
                r"(?i)((?-u:\b)(?:mysql|materializedmysql|postgresql|materializedpostgresql)\s*\(\s*{})(\s*)'(?:[^'\\]|\\.|'')*'(\s*\))",
                arguments(2),
            )),
            // remotePassword
            Place::of_value(&format!(
                r"(?i)((?-u:\b)remote(?:secure)?\s*\(\s*{ARGUMENT}\s*,\s*(?:'(?:[^'.\\]|\\.|'')*\.(?:[^'\\]|\\.|'')*'|[^\s,()'.]*\.[^\s,()']*|[^\s,()']+\s*\([^()]*\)|(?:'(?:[^'.\\]|\\.|'')*'|`[^`.]*`|[^\s,()'`.]+)\s*,\s*{ARGUMENT})\s*,\s*{ARGUMENT}\s*,)(\s*){QUOTED}"
            )),
        ],
        credentials: vec![
            // credentialSetting
            Place::of_value(&format!(
                r"(?i)((?-u:\b)(?:{KEYWORDS}))((?:\s*=\s*|\s+){more}){VALUE}"
            )),
            // credentialNameSetting
            Place::of_value(&format!(
                r"(?i)([A-Za-z0-9_](?:{KEYWORDS}))(\s*=\s*{more}){VALUE}"
            )),
            // credentialNameValue
            Place::of_value(&format!(
                r"(?i)([A-Za-z0-9_](?:{KEYWORDS}))(\s+{more}){VALUE_BUT_BY}"
            )),
        ],
        keys: vec![
            // awsAccessKey
            Place::within(r"(?-u:\b)AKIA[0-9A-Z]{16}(?-u:\b)"),
            // azureConnectionStringKey
            Place::within(
                r#"(?i)((?:accountkey|sharedaccesssignature|sharedaccesskey)\s*=\s*)[^\s;'",)]+"#,
            ),
            // connectionString
            Place {
                pattern: Pattern::new(r"(?i)([a-z][a-z0-9+.-]{0,63}://[^:@\s/]*:)[^\s/]+@"),
                mask: "***REDACTED***@",
            },
            // authHeader
            Place::within(
                r#"(?i)((?-u:\b)(?:authorization|proxy-authorization|x-api-key|x-auth-token|x-functions-key|api[-_]?key|access[-_]?token)\s*[:=]\s*(?:(?:bearer|basic|token|apikey|api-key|geniekey|negotiate|ntlm|sharedkey|splunk|ssws)\s+)?)[^\s,;"']+"#,
            ),
        ],
        in_message: Pattern::new(&format!(
            r#"(?i)({KEYWORDS})(["'`]?\s*[=:]\s*|\s+)({VALUE})"#
        )),
        word: Pattern::new(
            r#"\A(?:[(\[{]?[\p{L}\p{M}]+(?:['._-]+[\p{L}\p{M}]+)*[.;:!?'"\]}-]*|[^\p{L}\p{M}\p{N}\s]+)\z"#,
        ),
        bearer: Pattern::new(r"((?-u:\b)(?i-u:bearer)\s+)([A-Za-z0-9._~+/=-]+)"),
        plain_word: Pattern::new(r"\A(?:[A-Z]?[a-z]+|[A-Z]+)(?:-[a-z]+)*[.-]*\z"),
        cause: Pattern::new(r"((?:\A|[\s(\[{])\p{L}+): ([^\s,)]+)"),
        harmless_setting: Pattern::new(&format!(
            r"((?-u:\b)(?:{}))(\s*[=:])",
            NAMES_OF_NO_SECRET.join("|")
        )),
        literal: Place {
            pattern: Pattern::new(r"'(?:[^'\\]|\\.|'')*'"),
            mask: "'***'",
        },
    }
});

/// Text that may be a statement, a command or data, such as a query, a table's definition, a
/// server's log or a job's data, with the credentials it holds hidden. The word after a keyword
/// is taken for one, as in `PASSWORD x`.
pub fn scrub_secrets_from_text(text: &str) -> String {
    let places = &*PLACES;
    let rules = places.statements.iter().chain(&places.credentials);
    let text = rules
        .chain(&places.keys)
        .fold(text.to_string(), |text, place| place.hide(&text));
    by_the_log_rules(&bearer_tokens(&text, |_| true))
}

/// Stands before a separator that no credential follows while the log rules read a text: they
/// hide what follows "token:", or a name with "TOKEN" in it, whatever it is.
const NO_CREDENTIAL_FOLLOWS: char = '\u{E001}';

/// Hides what the rules of the logs hide as well. A setting that holds no credential keeps its
/// value.
fn by_the_log_rules(text: &str) -> String {
    let text = replace_all(text, &PLACES.harmless_setting, |text, found| {
        let [name, separator] = [1, 2].map(|index| group(text, found, index));
        Some(format!("{name}{NO_CREDENTIAL_FOLLOWS}{separator}"))
    });
    redact_log_string(&text).replace(NO_CREDENTIAL_FOLLOWS, "")
}

/// A message that a person reads, such as why a job failed, with the credentials it holds hidden
/// and the words of its sentences kept: "the token is invalid" stays, "the token x1y2" does not.
pub fn scrub_secrets_from_message(text: &str) -> String {
    let places = &*PLACES;
    let hide = |text: String, place: &Place| place.hide(&text);
    let text = places.statements.iter().fold(text.to_string(), hide);
    let text = places.keys.iter().fold(values_in_message(&text), hide);
    let text = bearer_tokens(&text, |token| {
        token.len() >= 8 && !places.plain_word.is_match(token)
    });
    let text = replace_all(&text, &places.cause, |text, found| {
        let [before, after] = [1, 2].map(|index| group(text, found, index));
        let is_sentence = places.word.is_match(after);
        is_sentence.then(|| format!("{before}{NO_CREDENTIAL_FOLLOWS}: {after}"))
    });
    by_the_log_rules(&text)
}

/// A column's default as PostgreSQL writes it, without the texts it holds.
pub fn redact_default_expression(expression: &str) -> String {
    PLACES.literal.hide(expression)
}

/// `text` without what `is_token` holds for a token among what follows "Bearer".
fn bearer_tokens(text: &str, is_token: impl Fn(&str) -> bool) -> String {
    replace_all(text, &PLACES.bearer, |text, found| {
        let scheme = group(text, found, 1);
        is_token(group(text, found, 2)).then(|| format!("{scheme}***REDACTED***"))
    })
}

/// Hides what follows a keyword in a message: any value after "=", one in quotes, and otherwise
/// one that is no word of the sentence. What was hidden before stays as it is.
fn values_in_message(text: &str) -> String {
    let places = &*PLACES;
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut from) = (0, 0);
    while let Some(found) = places.in_message.captures_from(text, from) {
        let (start, end) = whole(&found);
        let [keyword, separator, value] = [1, 2, 3].map(|index| group(text, &found, index));
        // "at validateToken (/app/x.js:1:2)" says where in the code, and no value.
        let is_place_in_code =
            value.starts_with('(') && before(text, start).is_some_and(char::is_alphanumeric);
        let unquoted = value.trim_start_matches(['\'', '"', '`']);
        let was_hidden = [REDACTED, "***REDACTED***"]
            .iter()
            .any(|mask| unquoted.starts_with(mask));
        let is_value = separator.contains('=')
            || unquoted.len() < value.len()
            || !(is_place_in_code || places.word.is_match(value));
        if is_value && !was_hidden {
            let joiner = if separator.contains('=') { " = " } else { " " };
            out.push_str(&text[copied..start + keyword.len()]);
            if separator.contains(':') {
                out.push_str(separator.trim_end());
            }
            out.push_str(joiner);
            out.push_str("'***REDACTED***'");
            copied = end;
            from = end;
        } else {
            // The value of this keyword may be one itself: "the token secret x1y2".
            from = start + keyword.len();
        }
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A file of the repository that the other bundles read too.
    fn shared(path: &str) -> Result<Value, Box<dyn std::error::Error>> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        Ok(serde_json::from_str(&std::fs::read_to_string(
            root.join(path),
        )?)?)
    }

    #[test]
    fn the_names_and_the_keywords_are_those_of_every_support_bundle() -> TestResult {
        let patterns = shared("packages/Common/Utils/SecretPatterns.json")?;
        let names = &patterns["secretSettingNames"];
        assert_eq!(names["pattern"], SECRET_NAME_PARTS.join("|"));
        assert_eq!(names["flags"], "i");
        assert_eq!(names["exceptions"], json!(NAMES_OF_NO_SECRET));
        let rules = patterns["secretsInText"].as_array().ok_or("no rules")?;
        let after_keywords = rules.iter().filter(|rule| {
            let name = rule["name"].as_str().unwrap_or_default();
            name.starts_with("credential")
        });
        let mut read = 0;
        for rule in after_keywords {
            let pattern = rule["pattern"].as_str().unwrap_or_default();
            assert!(pattern.contains(&format!("({KEYWORDS})")), "{pattern}");
            read += 1;
        }
        assert_eq!(read, 3);
        // A rule that comes to the file belongs here too.
        let rules: Vec<&str> = rules
            .iter()
            .filter_map(|rule| rule["name"].as_str())
            .collect();
        let known = [
            "userPassword",
            "userPasswordInList",
            "s3SecretKey",
            "s3SessionToken",
            "azureAccountKey",
            "tableFunctionPassword",
            "databaseEnginePassword",
            "remotePassword",
            "credentialSetting",
            "credentialNameSetting",
            "credentialNameValue",
            "awsAccessKey",
            "azureConnectionStringKey",
            "connectionString",
            "authHeader",
            "bearerToken",
            "jwt",
        ];
        assert_eq!(rules, known);
        Ok(())
    }

    #[test]
    fn a_setting_whose_name_says_so_holds_a_secret() {
        for name in [
            "DATABASE_PASSWORD",
            "oneuptime_secret",
            "SLACK_WEBHOOK_URL",
            "VALKEY_TLS_CA",
            "CLICKHOUSE_TLS_CERT",
            "OTEL_EXPORTER_OTLP_HEADERS",
            "SELF_HEARTBEAT_URL",
            "SELF_HEARTBEAT_SECRET",
            "AZURE_CONNECTION_STRING",
            "GOOGLE_PRIVATE_KEY",
        ] {
            assert!(is_secret_setting_name(name), "{name}");
        }
        for name in [
            "DATABASE_HOST",
            "VALKEY_CACHE_TTL",
            "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW",
            "DISABLE_MCP_OAUTH",
            "DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS",
        ] {
            assert!(!is_secret_setting_name(name), "{name}");
        }
    }

    /// The lines that every bundle's scrubber has to hide the credentials of. Two of them name
    /// nothing: only a value known beforehand is hidden in those (`hidden`). A line without a
    /// credential that the others leave as it was written stays so here too.
    #[test]
    fn no_credential_is_left_of_a_line() -> TestResult {
        let corpus = shared("Tests/Ops/Fixtures/SecretPatternsCorpus.json")?;
        let hidden = corpus["hidden"].as_array().ok_or("no hidden values")?;
        let mut left = Vec::new();
        for line in corpus["lines"].as_array().ok_or("no lines")? {
            let text = line["text"].as_str().ok_or("no text")?;
            let scrubbed = [
                scrub_secrets_from_text(text),
                scrub_secrets_from_message(text),
            ];
            let secrets = line["secrets"].as_array().ok_or("no secrets")?;
            assert_eq!(scrub_secrets_from_text(&scrubbed[0]), scrubbed[0]);
            assert_eq!(scrub_secrets_from_message(&scrubbed[1]), scrubbed[1]);
            for secret in secrets.iter().filter(|secret| !hidden.contains(secret)) {
                let secret = secret.as_str().ok_or("no secret")?;
                left.extend(
                    scrubbed
                        .iter()
                        .filter(|text| text.contains(secret))
                        .cloned(),
                );
            }
            if secrets.is_empty() {
                for (form, scrubbed) in ["scrubbed", "message"].iter().zip(&scrubbed) {
                    assert!(line[form] != text || scrubbed == text, "{form}: {scrubbed}");
                }
            }
        }
        assert_eq!(left, Vec::<String>::new());
        Ok(())
    }

    /// A message that names no credential reads as it was written.
    #[test]
    fn a_message_keeps_the_words_of_its_sentences() {
        for message in [
            "",
            "ENCRYPTION_SECRET is not set, so OneUptime cannot start.",
            "The order failed: the token is invalid or expired.",
            "password authentication failed for user \"oneuptime\"",
            "default: Authentication failed: password is incorrect, or there is no such user.",
            "WRONGPASS invalid username-password pair or user is disabled.",
            "Invalid login: 535-5.7.8 Username and Password not accepted.",
            "invalid_grant: Token has been expired or revoked.",
            "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY is not set: Amazon SES needs one.",
            "The bot token was not accepted: HTTP 401 (Unauthorized).",
            "Telegram did not accept the bot token: HTTP 401 (Unauthorized).",
            "Could not refresh the token: socket hang up",
            "Slack did not accept the token: invalid_auth",
            "Invalid credentials: no such user",
            "the token isn't valid: it was self-signed",
            "the token - which expired - was refused",
            "the password & token are wrong",
            "the token f\u{fc}r Grafana ist ung\u{fc}ltig",
            "\u{30c8}\u{30fc}\u{30af}\u{30f3} token \u{304c}\u{7121}\u{52b9}\u{3067}\u{3059}",
            "Bad or missing Server API token.",
            "the token, which expired, was refused",
            "    at validateToken (/app/x.js:1:2)",
            "connect to https://example.com:8443/a@b failed",
            "column \"accessToken\" of relation \"Probe\" does not exist",
        ] {
            assert_eq!(scrub_secrets_from_message(message), message);
        }
    }

    /// What a page shows was often hidden before, when it was recorded: a second pass changes
    /// nothing.
    #[test]
    fn a_message_holds_no_credential() {
        let messages = [
            // After "=" whatever stands there.
            ("password=hunter2", "password = [REDACTED]"),
            ("password = hunter", "password = [REDACTED]"),
            (
                "DATABASE_PASSWORD=plainword",
                "DATABASE_PASSWORD = [REDACTED]",
            ),
            (
                "the url was ?token=abc123",
                "the url was ?token = [REDACTED]",
            ),
            // After ":" and after a space, what is in quotes or is no word.
            ("token: abc123", "token: [REDACTED]"),
            ("password: 'two words'", "password: [REDACTED]"),
            ("account_key: Ab1+/c==", "account_key: '***REDACTED***'"),
            (
                "{\"password\":\"hunter\"}",
                "{\"password\": '***REDACTED***'}",
            ),
            ("{'token': 'abc'}", "{'token': '***REDACTED***'}"),
            ("password 'hunter'", "password '***REDACTED***'"),
            ("password 'hunt", "password '***REDACTED***'"),
            (
                "the secret \"two words\" leaked",
                "the secret '***REDACTED***' leaked",
            ),
            (
                "login with password hunter2 failed",
                "login with password '***REDACTED***' failed",
            ),
            ("token P@ss!word sent", "token '***REDACTED***' sent"),
            (
                "the API token secret abc123",
                "the API token secret '***REDACTED***'",
            ),
            // Known by its look or its place.
            (
                "connect postgres://oneuptime:hunter@db:5432/x failed",
                "connect postgres://oneuptime:[REDACTED]@db:5432/x failed",
            ),
            (
                "connect redis://:hunter@valkey:6379 failed",
                "connect redis://:***REDACTED***@valkey:6379 failed",
            ),
            (
                "key AKIAIOSFODNN7EXAMPLE refused",
                "key ***REDACTED*** refused",
            ),
            (
                "sent Authorization: Bearer abc.def.ghi",
                "sent Authorization: Bearer ***REDACTED***",
            ),
            (
                "sent Authorization: GenieKey 1f-2e",
                "sent Authorization: GenieKey ***REDACTED***",
            ),
            ("x-functions-key: abc", "x-functions-key: ***REDACTED***"),
            (
                "jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl rejected",
                "jwt [REDACTED] rejected",
            ),
        ];
        let read = messages.map(|(_, read)| read);
        assert_eq!(
            messages.map(|(message, _)| scrub_secrets_from_message(message)),
            read
        );
        assert_eq!(read.map(scrub_secrets_from_message), read);
    }

    #[test]
    fn a_message_hides_what_follows_each_keyword_unless_it_is_a_word() {
        for keyword in KEYWORDS.split('|') {
            for hidden in ["=abc123", ": abc123", " 'abc'", " abc123"] {
                let read = scrub_secrets_from_message(&format!("{keyword}{hidden}"));
                assert!(!read.contains("abc"), "{read}");
                assert!(read.starts_with(keyword), "{read}");
            }
            for sentence in [
                format!("{keyword} is not set"),
                format!("{} is not set", keyword.to_uppercase()),
            ] {
                assert_eq!(scrub_secrets_from_message(&sentence), sentence);
            }
        }
    }

    #[test]
    fn a_columns_default_is_told_without_its_texts() {
        for (default, told) in [
            (
                "nextval('user_id_seq'::regclass)",
                "nextval('***'::regclass)",
            ),
            (
                "'it''s-a-secret'::character varying",
                "'***'::character varying",
            ),
            ("''::text", "'***'::text"),
            ("now()", "now()"),
        ] {
            assert_eq!(redact_default_expression(default), told);
        }
    }
}
