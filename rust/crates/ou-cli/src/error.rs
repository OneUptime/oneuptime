//! Exit codes, error classification, contextual hints, and JSON/text stderr formatting
//! matching `packages/CLI/Core/ErrorHandler.ts` (`#13728`).

use serde_json::Value;

/// Process exit codes used across `oneuptime-cli`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CliExitCode {
    /// Successful execution.
    Success = 0,
    /// General, validation, permission (422), or doctor failure.
    GeneralError = 1,
    /// Missing credentials, unauthorized (401), API key error, or doctor unable to run.
    AuthError = 2,
    /// Resource not found (404).
    NotFound = 3,
}

impl CliExitCode {
    /// Converts to `std::process::ExitCode`.
    pub fn to_process_code(self) -> std::process::ExitCode {
        std::process::ExitCode::from(self as u8)
    }
}

/// Optional contextual metadata used to tailor error hints.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ErrorContext {
    /// Resource command name (e.g. `"incident"`).
    pub resource: Option<String>,
    /// Operation name (e.g. `"create"`, `"update"`, `"delete"`).
    pub operation: Option<String>,
    /// Custom hint provided by a command (used only for `GeneralError`).
    pub custom_hint: Option<String>,
}

/// Structured CLI error returned by command handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    /// Error message.
    pub message: String,
    /// Optional HTTP status code.
    pub status_code: Option<u16>,
    /// Optional explicit exit code override (e.g. `doctor` exit 2).
    pub exit_code_override: Option<CliExitCode>,
    /// Optional contextual hint metadata.
    pub context: ErrorContext,
    /// The `Retry-After` header of the refusal this error reports, as the server sent it:
    /// how long it asked to wait before the request is sent again. Never printed.
    pub retry_after: Option<Box<str>>,
}

impl CliError {
    /// Creates a general error with message only.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status_code: None,
            exit_code_override: None,
            context: ErrorContext::default(),
            retry_after: None,
        }
    }

    /// Creates an API error with an explicit HTTP status code.
    pub fn api(status_code: u16, message: impl Into<String>) -> Self {
        let msg = message.into();
        let detail = if msg.trim().is_empty() {
            "Unknown error".to_string()
        } else {
            msg
        };
        Self {
            message: format!("API error ({status_code}): {detail}"),
            status_code: Some(status_code),
            exit_code_override: None,
            context: ErrorContext::default(),
            retry_after: None,
        }
    }

    /// Attaches resource/operation context.
    pub fn with_context(mut self, context: ErrorContext) -> Self {
        self.context = context;
        self
    }

    /// Sets an explicit exit code override.
    pub fn with_exit_code(mut self, code: CliExitCode) -> Self {
        self.exit_code_override = Some(code);
        self
    }

    /// Resolves the HTTP status code from explicit status or `"API error (NNN)"` prefix.
    pub fn resolved_status(&self) -> Option<u16> {
        if let Some(code) = self.status_code {
            return Some(code);
        }
        parse_api_status_from_message(&self.message)
    }

    /// Classifies the exit code following `ErrorHandler.ts`:
    /// AuthError is checked BEFORE NotFound so `"API Key not found in the request header"` exits 2.
    /// A 401 or a 404 is the status OneUptime answered with, never those digits anywhere in the
    /// message: a request that could not reach `127.0.0.1:40123`, or a refusal naming a record
    /// whose ID holds `404`, is neither. Only "API key" is matched in any case, as Node matches
    /// it; "credentials", "Unauthorized" and "not found" are matched as written.
    pub fn exit_code(&self) -> CliExitCode {
        if let Some(code) = self.exit_code_override {
            return code;
        }
        let status = self.resolved_status();
        if status == Some(401)
            || self.message.to_ascii_lowercase().contains("api key")
            || self.message.contains("credentials")
            || self.message.contains("Unauthorized")
        {
            return CliExitCode::AuthError;
        }
        if status == Some(404) || self.message.contains("not found") {
            return CliExitCode::NotFound;
        }
        CliExitCode::GeneralError
    }

    /// Builds an actionable user hint matching `ErrorHandler.ts`.
    pub fn hint(&self) -> Option<String> {
        let code = self.exit_code();
        let status = self.resolved_status();
        let lower = self.message.to_ascii_lowercase();

        if status == Some(402) {
            return Some(
                "Your OneUptime plan does not include this API feature. Check Project Settings → Billing."
                    .to_string(),
            );
        }
        if lower.contains("api key") && lower.contains("header") {
            return Some(
                "Provide an API key via `oneuptime login`, `--api-key`, or `ONEUPTIME_API_KEY`."
                    .to_string(),
            );
        }
        if code == CliExitCode::AuthError {
            return Some(
                "Run `oneuptime login` or verify your API key with `oneuptime whoami --check`."
                    .to_string(),
            );
        }
        if code == CliExitCode::NotFound {
            if let Some(ref res) = self.context.resource {
                return Some(format!(
                    "Check the ID with `oneuptime {res} list` and verify you are using the right context."
                ));
            }
            return Some(
                "Verify the resource ID and active context with `oneuptime context current`."
                    .to_string(),
            );
        }
        if status == Some(422) {
            return Some(
                "Your API key lacks permission for this action. Grant the required role under Project Settings → API Keys."
                    .to_string(),
            );
        }
        if status == Some(400) {
            if let Some(ref res) = self.context.resource {
                if matches!(self.context.operation.as_deref(), Some("create" | "update")) {
                    return Some(format!(
                        "Run `oneuptime {res} fields` to inspect required fields and types."
                    ));
                }
            }
        }
        if self.message.contains("Invalid JSON") {
            return Some(
                "Check your JSON quoting and syntax (e.g. '{\"name\":\"API\"}').".to_string(),
            );
        }
        if self.message.contains("Request failed") {
            return Some(
                "Check that your OneUptime instance URL is reachable (`oneuptime doctor`)."
                    .to_string(),
            );
        }
        if self.message.starts_with("Context \"") {
            return Some("Run `oneuptime context list` to see available contexts.".to_string());
        }
        if code == CliExitCode::GeneralError {
            return self.context.custom_hint.clone();
        }
        None
    }

    /// Formats the error for stderr (either JSON envelope or human-readable text).
    pub fn format_stderr(&self, json_mode: bool, use_color: bool) -> String {
        let exit_code = self.exit_code();
        let hint = self.hint();
        if json_mode {
            // `{"error":{"message":…,"status":…,"exitCode":…,"hint":…}}` in the key order of
            // `ErrorHandler.ts`; each value is rendered by `Value`'s infallible `Display`.
            let message = Value::from(self.message.as_str());
            let status = self.resolved_status().map_or(Value::Null, Value::from);
            let hint = hint.map_or(Value::Null, Value::from);
            return format!(
                "{{\"error\":{{\"message\":{message},\"status\":{status},\"exitCode\":{},\"hint\":{hint}}}}}",
                exit_code as u8
            );
        }

        let line1 = match exit_code {
            CliExitCode::AuthError => format!("Authentication error: {}", self.message),
            CliExitCode::NotFound => format!("Not found: {}", self.message),
            CliExitCode::GeneralError | CliExitCode::Success => {
                if self.message.contains("API error") {
                    self.message.clone()
                } else {
                    format!("Error: {}", self.message)
                }
            }
        };

        let styled_line1 = if use_color {
            format!("\x1b[31m{line1}\x1b[0m")
        } else {
            line1
        };

        match hint {
            Some(h) => {
                let styled_hint = if use_color {
                    format!("\x1b[33mHint: {h}\x1b[0m")
                } else {
                    format!("Hint: {h}")
                };
                format!("{styled_line1}\n{styled_hint}")
            }
            None => styled_line1,
        }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

impl From<String> for CliError {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

/// Checks raw argv before `--` to determine whether JSON output was explicitly requested
/// (`--json`, `-o json`, `--output json`, `-ojson`, `--output=json`).
pub fn is_json_requested(args: &[String]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            break;
        }
        if arg == "--json" || arg == "-ojson" || arg == "--output=json" || arg == "-o=json" {
            return true;
        }
        if (arg == "-o" || arg == "--output") && args.get(i + 1).map(String::as_str) == Some("json")
        {
            return true;
        }
        i += 1;
    }
    false
}

fn parse_api_status_from_message(msg: &str) -> Option<u16> {
    let rest = msg.strip_prefix("API error (")?;
    let digits = rest.get(..3)?;
    if rest.as_bytes().get(3) != Some(&b')') {
        return None;
    }
    digits.parse::<u16>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_stderr_keeps_the_error_handler_key_order_and_escapes_text() {
        let err = CliError::api(422, "Bad \"name\"\nline");
        assert_eq!(
            err.format_stderr(true, true),
            "{\"error\":{\"message\":\"API error (422): Bad \\\"name\\\"\\nline\",\"status\":422,\"exitCode\":1,\"hint\":\"Your API key lacks permission for this action. Grant the required role under Project Settings → API Keys.\"}}"
        );
    }

    #[test]
    fn json_stderr_renders_a_missing_status_and_hint_as_null() {
        assert_eq!(
            CliError::new("Boom").format_stderr(true, false),
            "{\"error\":{\"message\":\"Boom\",\"status\":null,\"exitCode\":1,\"hint\":null}}"
        );
    }

    #[test]
    fn bad_request_outside_create_or_update_has_no_fields_hint() {
        let err = CliError::api(400, "Bad input").with_context(ErrorContext {
            resource: Some("monitor".into()),
            operation: Some("delete".into()),
            custom_hint: None,
        });
        assert_eq!(err.exit_code(), CliExitCode::GeneralError);
        assert_eq!(err.hint(), None);
    }

    #[test]
    fn bad_request_without_a_resource_has_no_fields_hint() {
        let err = CliError::api(400, "Bad input").with_context(ErrorContext {
            operation: Some("create".into()),
            ..Default::default()
        });
        assert_eq!(err.hint(), None);
    }

    #[test]
    fn error_marked_as_success_carries_no_hint() {
        let err = CliError::new("Nothing to do")
            .with_context(ErrorContext {
                custom_hint: Some("only for general errors".into()),
                ..Default::default()
            })
            .with_exit_code(CliExitCode::Success);
        assert_eq!(err.exit_code(), CliExitCode::Success);
        assert_eq!(err.hint(), None);
        assert_eq!(err.format_stderr(false, false), "Error: Nothing to do");
    }

    #[test]
    fn string_errors_convert_into_general_errors() {
        let err = CliError::from("disk full".to_string());
        assert_eq!(err, CliError::new("disk full"));
        assert_eq!(err.exit_code(), CliExitCode::GeneralError);
    }

    /// REGRESSION: a message holding 401 or 404 anywhere was an auth or a not-found error, so
    /// a request refused by a port such as 40123 or 34040 exited 2 or 3 with the key's or the
    /// record's hint, and so did a refusal naming a record whose ID holds those digits.
    #[test]
    fn a_401_or_a_404_is_the_status_not_digits_in_the_message() {
        for port in ["40123", "34040"] {
            let err = CliError::new(format!(
                "Request failed: error sending request for url (http://127.0.0.1:{port}/api/incident/get-list)"
            ));
            assert_eq!(err.exit_code(), CliExitCode::GeneralError, "{port}");
            assert_eq!(err.resolved_status(), None);
            assert!(
                err.hint().unwrap_or_default().contains("oneuptime doctor"),
                "{port}"
            );
        }
        let refusal = CliError::api(
            500,
            "Monitor 5f3c4041-0404-4c1e-9a40-1d2e3f4a5b6c could not be checked.",
        );
        assert_eq!(refusal.exit_code(), CliExitCode::GeneralError);

        // The status still decides, given or read from the message.
        assert_eq!(
            CliError::api(401, "Session expired").exit_code(),
            CliExitCode::AuthError
        );
        assert_eq!(
            CliError::new("API error (401): Session expired").exit_code(),
            CliExitCode::AuthError
        );
        assert_eq!(
            CliError::api(404, "Gone").exit_code(),
            CliExitCode::NotFound
        );
    }

    /// REGRESSION: "credentials" and "not found" were matched in any case, so a refusal such
    /// as "Monitor Not Found in this project" exited 3 and "Credentials expired" 2, where Node,
    /// which matches them as written, exits 1 for both.
    #[test]
    fn credentials_and_not_found_are_matched_as_written_and_api_key_in_any_case() {
        for (message, code) in [
            (
                "API error (400): Monitor Not Found in this project",
                CliExitCode::GeneralError,
            ),
            (
                "API error (403): Credentials expired",
                CliExitCode::GeneralError,
            ),
            ("Request failed: Host Not Found", CliExitCode::GeneralError),
            (
                "API error (403): Your credentials expired",
                CliExitCode::AuthError,
            ),
            ("API error (400): Invalid api key", CliExitCode::AuthError),
            ("API error (400): Monitor not found", CliExitCode::NotFound),
        ] {
            assert_eq!(CliError::new(message).exit_code(), code, "{message}");
        }
    }

    #[test]
    fn status_is_read_from_an_api_error_message_prefix() {
        let err = CliError::new("API error (404): Monitor not found");
        assert_eq!(err.resolved_status(), Some(404));
        assert_eq!(err.exit_code(), CliExitCode::NotFound);
        assert_eq!(CliError::new("API error (4)").resolved_status(), None);
        assert_eq!(CliError::new("API error (5000)").resolved_status(), None);
        assert_eq!(CliError::new("API error (abc): x").resolved_status(), None);
    }

    #[test]
    fn exit_code_classification_and_hints() {
        // AuthError beats NotFound when message mentions both API Key and not found
        let e1 = CliError::api(401, "API Key not found in the request header");
        assert_eq!(e1.exit_code(), CliExitCode::AuthError);
        assert_eq!(e1.resolved_status(), Some(401));
        assert!(e1.hint().unwrap_or_default().contains("oneuptime login"));

        let e2 = CliError::new("No credentials found");
        assert_eq!(e2.exit_code(), CliExitCode::AuthError);
        assert!(e2.hint().unwrap_or_default().contains("whoami --check"));

        let e3 = CliError::api(404, "Incident not found").with_context(ErrorContext {
            resource: Some("incident".into()),
            ..Default::default()
        });
        assert_eq!(e3.exit_code(), CliExitCode::NotFound);
        assert!(e3
            .hint()
            .unwrap_or_default()
            .contains("oneuptime incident list"));

        let e3b = CliError::api(404, "Missing");
        assert!(e3b.hint().unwrap_or_default().contains("context current"));

        let e4 = CliError::api(422, "Insufficient permissions");
        assert_eq!(e4.exit_code(), CliExitCode::GeneralError);
        assert!(e4.hint().unwrap_or_default().contains("lacks permission"));

        let e5 = CliError::api(402, "Plan limit reached");
        assert!(e5.hint().unwrap_or_default().contains("Billing"));

        let e6 = CliError::api(400, "Bad input").with_context(ErrorContext {
            resource: Some("monitor".into()),
            operation: Some("create".into()),
            custom_hint: None,
        });
        assert!(e6
            .hint()
            .unwrap_or_default()
            .contains("oneuptime monitor fields"));

        let e7 = CliError::new("Invalid JSON in --query");
        assert!(e7.hint().unwrap_or_default().contains("JSON quoting"));

        let e8 = CliError::new("Request failed: connection refused");
        assert!(e8.hint().unwrap_or_default().contains("oneuptime doctor"));

        let e9 = CliError::new("Context \"staging\" does not exist.");
        assert!(e9.hint().unwrap_or_default().contains("context list"));

        let e10 = CliError::new("Upload refused").with_context(ErrorContext {
            custom_hint: Some("Re-run failed batch".into()),
            ..Default::default()
        });
        assert_eq!(e10.hint().as_deref(), Some("Re-run failed batch"));

        // JSON and text stderr rendering
        let json_out = e4.format_stderr(true, false);
        let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap_or_default();
        assert_eq!(parsed["error"]["status"], 422);
        assert_eq!(parsed["error"]["exitCode"], 1);

        let text_plain = e1.format_stderr(false, false);
        assert!(text_plain.starts_with("Authentication error:"));
        let text_color = e3.format_stderr(false, true);
        assert!(text_color.contains("\x1b[31mNot found:"));
        assert!(text_color.contains("\x1b[33mHint:"));

        let plain_gen = CliError::new("Boom").format_stderr(false, false);
        assert_eq!(plain_gen, "Error: Boom");
        let api_gen = CliError::api(500, "").format_stderr(false, false);
        assert_eq!(api_gen, "API error (500): Unknown error");

        // Exit code override
        let ov = CliError::new("doctor failed").with_exit_code(CliExitCode::AuthError);
        assert_eq!(ov.exit_code(), CliExitCode::AuthError);
        let _ = ov.to_string();
        let _ = ov.exit_code().to_process_code();
    }

    #[test]
    fn json_requested_argv_scanner_respects_double_dash() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        assert!(is_json_requested(&s(&["oneuptime", "version", "--json"])));
        assert!(is_json_requested(&s(&[
            "oneuptime",
            "-o",
            "json",
            "version"
        ])));
        assert!(is_json_requested(&s(&["oneuptime", "--output", "json"])));
        assert!(is_json_requested(&s(&["oneuptime", "-ojson"])));
        assert!(is_json_requested(&s(&["oneuptime", "--output=json"])));
        assert!(!is_json_requested(&s(&[
            "oneuptime",
            "version",
            "--",
            "--json"
        ])));
        assert!(!is_json_requested(&s(&["oneuptime", "-o", "table"])));
    }
}
