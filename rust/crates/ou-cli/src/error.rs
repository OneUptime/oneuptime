//! Exit codes, error classification, contextual hints, and JSON/text stderr formatting
//! matching `packages/CLI/Core/ErrorHandler.ts` (`#13728`).

use crate::printable::{printable, printable_json};
use serde_json::Value;

/// What a failed request says of a server whose certificate is not trusted, is for another name
/// or is not valid today.
pub(crate) const CERTIFICATE_REFUSED: &str = "The server's certificate was not accepted";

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

/// Where a project's API keys are made, reset and their expiry read (`KEYS_PAGE`).
const KEYS_PAGE: &str = "Project Settings → Advanced → API Keys";

/// How the message ends of an address that answered, but not as OneUptime does.
const NOT_AS_ONEUPTIME: &str = ", not as OneUptime does.";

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

    /// An address that took a request for a success, but did not answer it as OneUptime does:
    /// another web site, or a proxy that asks for a sign-in first. `answered` says how, such as
    /// `with a web page`. It exits as for a server that cannot be reached, whatever words the
    /// address holds.
    pub fn not_from_oneuptime(address: &str, answered: &str) -> Self {
        Self::new(format!("{address} answered {answered}{NOT_AS_ONEUPTIME}"))
            .with_exit_code(CliExitCode::GeneralError)
    }

    /// A failure that came with a web page, where OneUptime answers in JSON: another web site
    /// sent it, or a proxy that OneUptime did not answer. The page is left out, and the exit code
    /// is the one of [`CliError::not_from_oneuptime`].
    pub fn web_page(status_code: u16, address: &str) -> Self {
        let said = Self::not_from_oneuptime(address, "with a web page");
        Self {
            exit_code_override: said.exit_code_override,
            ..Self::api(status_code, said.message)
        }
    }

    /// Whether this is what [`CliError::not_from_oneuptime`] or [`CliError::web_page`] says.
    pub fn is_not_from_oneuptime(&self) -> bool {
        self.message.ends_with(NOT_AS_ONEUPTIME)
    }

    /// Attaches resource/operation context.
    pub fn with_context(mut self, context: ErrorContext) -> Self {
        self.context = context;
        self
    }

    /// The resource and operation of the command that failed, for whichever this error does not
    /// name yet: Node's operation and action handlers report every error they catch with
    /// `handleError(error, { resource, operation })`, so a record that is not found is hinted
    /// at through the resource's own `list`, whatever step failed.
    pub fn in_command(mut self, resource: &str, operation: &str) -> Self {
        self.context
            .resource
            .get_or_insert_with(|| resource.to_string());
        self.context
            .operation
            .get_or_insert_with(|| operation.to_string());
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
    /// whose ID holds `404`, is neither. Only "API key" is matched in any case, as Node's
    /// `toLowerCase` matches it, in every script: an "API KEY" whose K is the Kelvin sign (U+212A)
    /// is about the key too. "credentials", "Unauthorized" and "not found" are matched as written.
    pub fn exit_code(&self) -> CliExitCode {
        if let Some(code) = self.exit_code_override {
            return code;
        }
        let status = self.resolved_status();
        if status == Some(401)
            || self.message.to_lowercase().contains("api key")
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

    /// What to do about the error, as `ErrorHandler.ts`'s `describeError` says it: an
    /// authentication error gets `authHint`, a not-found error `notFoundHint`, and any other
    /// the command's own hint, else `generalHint`.
    pub fn hint(&self) -> Option<String> {
        let status = self.resolved_status();
        match self.exit_code() {
            CliExitCode::AuthError => self.auth_hint(status),
            CliExitCode::NotFound => Some(self.not_found_hint()),
            // An error a command marks as a success (Rust's own) says nothing more.
            CliExitCode::Success => None,
            CliExitCode::GeneralError => self
                .context
                .custom_hint
                .clone()
                // `context.hint || generalHint(...)`: an empty hint is none.
                .filter(|hint| !hint.is_empty())
                .or_else(|| self.general_hint(status)),
        }
    }

    /// `authHint`: none for a CLI that has no key at all (its message says what to do), the
    /// plan for a 402, how to send a key for a request that had none, else where the key is.
    fn auth_hint(&self, status: Option<u16>) -> Option<String> {
        if self.message.contains("No credentials found") {
            return None;
        }
        if status == Some(402) {
            return Some(
                "Upgrade the project to the plan the message names: the same key works again once it is on it."
                    .to_string(),
            );
        }
        if self.message.contains("not found in the request header") {
            return Some(
                "Pass --api-key, set ONEUPTIME_API_KEY, or run `oneuptime login <api-key> <instance-url>`."
                    .to_string(),
            );
        }
        // A key is stored as its hash and shown only once, when it is made or reset: the page
        // says how it ends, never what it is.
        Some(format!(
            "Find the key in {KEYS_PAGE} by how it ends, and check its Expires date there. A key is shown only once: if you no longer have it, reset it there. Then run `oneuptime login` again, or set ONEUPTIME_API_KEY."
        ))
    }

    /// `notFoundHint`: the command that lists what the key may read, when the command names
    /// its resource.
    fn not_found_hint(&self) -> String {
        match self
            .context
            .resource
            .as_deref()
            .filter(|name| !name.is_empty())
        {
            Some(resource) => {
                format!("`oneuptime {resource} list` shows the ones this key may read.")
            }
            None => "Check the ID, and that the key may read it.".to_string(),
        }
    }

    /// `generalHint`: an address that does not answer as OneUptime does, a permission the key
    /// lacks, the fields of a record that could not be created or updated, JSON the shell broke,
    /// an address that could not be reached, or a context that does not exist.
    fn general_hint(&self, status: Option<u16>) -> Option<String> {
        if self.is_not_from_oneuptime() {
            let hint = match status {
                Some(502..=504) => "The proxy in front of OneUptime got no answer from it: OneUptime may be starting or stopped. Try again in a minute.",
                _ => "Check the address: it is the one you open OneUptime at, such as https://oneuptime.com. If a proxy in front of it asks for a sign-in, let the CLI's requests through without one.",
            };
            return Some(hint.to_string());
        }
        if status == Some(422) && self.message.to_lowercase().contains("permission") {
            return Some(format!(
                "Give the API key one of the permissions the message names, in {KEYS_PAGE}."
            ));
        }
        if status == Some(400)
            && matches!(self.context.operation.as_deref(), Some("create" | "update"))
        {
            if let Some(resource) = self
                .context
                .resource
                .as_deref()
                .filter(|name| !name.is_empty())
            {
                return Some(format!(
                    "`oneuptime {resource} fields` lists every field, and the flag that sets it."
                ));
            }
        }
        if self.message.starts_with("Invalid JSON") {
            return Some(
                "In Bash and zsh, wrap JSON in single quotes. Or put it in a file and use --file."
                    .to_string(),
            );
        }
        if self.message.starts_with("Request failed") && self.message.contains(CERTIFICATE_REFUSED)
        {
            let holds = |codes: &[&str]| codes.iter().any(|code| self.message.contains(code));
            let hint = if holds(&["(ERR_TLS_CERT_ALTNAME_INVALID)"]) {
                "Use an address of the server that its certificate names, or make a certificate that names this one too. With openssl, that is `-addext \"subjectAltName=DNS:oneuptime.example.com\"`."
            } else if holds(&["(CERT_HAS_EXPIRED)", "(CERT_NOT_YET_VALID)"]) {
                "Renew the server's certificate or, if it is valid today, set the clock of this machine."
            } else if holds(&["SELF_SIGNED_CERT", "(UNABLE_TO_"]) {
                "If the server's certificate comes from your own certificate authority, put the authority's certificate in a PEM file and set NODE_EXTRA_CA_CERTS to its path. If the server signed its certificate itself, put that one in the file."
            } else {
                "Give the server another certificate."
            };
            return Some(hint.to_string());
        }
        if self.message.starts_with("Request failed") {
            return Some(
                "Check the address with `oneuptime whoami`: it is the one you open OneUptime at, such as https://oneuptime.com."
                    .to_string(),
            );
        }
        if self.message.starts_with("Context \"") && self.message.ends_with("does not exist.") {
            return Some("`oneuptime context list` shows the saved contexts.".to_string());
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
            return printable_json(format!(
                "{{\"error\":{{\"message\":{message},\"status\":{status},\"exitCode\":{},\"hint\":{hint}}}}}",
                exit_code as u8
            ));
        }

        // The message is the server's as often as the CLI's own.
        let message = printable(&self.message);
        let line1 = match exit_code {
            CliExitCode::AuthError => format!("Authentication error: {message}"),
            CliExitCode::NotFound => format!("Not found: {message}"),
            CliExitCode::GeneralError | CliExitCode::Success => {
                if message.contains("API error") {
                    message.into_owned()
                } else {
                    format!("Error: {message}")
                }
            }
        };

        // `printError` and `printHint`: the line in chalk's red, then the hint as it is, on a
        // line of its own, in chalk's yellow.
        let styled_line1 = if use_color {
            chalk_foreground(RED, &line1)
        } else {
            line1
        };

        match hint {
            Some(h) => {
                let styled_hint = if use_color {
                    chalk_foreground(YELLOW, &h)
                } else {
                    h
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
/// (`--json`, `-o json`, `--output json`, `-ojson`, `--output=json`), as `isJsonRequested` in
/// `OutputFormatter.ts` reads it. `-o=json` is not among them: commander reads its value as
/// `=json`, which `-o` refuses.
pub fn is_json_requested(args: &[String]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            break;
        }
        if arg == "--json" || arg == "-ojson" || arg == "--output=json" {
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

/// The status `ApiClient` puts first, as `ErrorHandler.ts` reads it with
/// `/^API error \((\d{3})\)/`: three ASCII digits, no sign.
fn parse_api_status_from_message(msg: &str) -> Option<u16> {
    let rest = msg.strip_prefix("API error (")?;
    let digits = rest.get(..3)?;
    if rest.as_bytes().get(3) != Some(&b')') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u16>().ok()
}

/// chalk's red, which `printError` paints the error's line in.
pub(crate) const RED: &str = "\x1b[31m";
/// chalk's yellow, which `printHint` and `printWarning` paint in.
pub(crate) const YELLOW: &str = "\x1b[33m";
/// chalk's green, which `printSuccess` paints in.
pub(crate) const GREEN: &str = "\x1b[32m";
/// chalk's blue, which `printInfo` paints in.
pub(crate) const BLUE: &str = "\x1b[34m";
/// The code that ends a foreground colour, whichever it is.
const FOREGROUND_CLOSE: &str = "\x1b[39m";

/// `text` in a foreground colour, as chalk 4's `applyStyle` paints it at the 16-colour level a
/// terminal has: an empty text stays empty; a colour already closed inside the text is opened
/// again after its close; and the colour is closed before each line break, `\r\n` or `\n`, and
/// opened again after it, so no terminal paints past the line's end.
pub(crate) fn chalk_foreground(open: &str, text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let reopened;
    let text = if text.contains('\x1b') {
        reopened = text.replace(FOREGROUND_CLOSE, &format!("{FOREGROUND_CLOSE}{open}"));
        reopened.as_str()
    } else {
        text
    };
    let mut styled = String::from(open);
    let mut rest = text;
    while let Some(index) = rest.find('\n') {
        let (line, line_break) = match rest[..index].strip_suffix('\r') {
            Some(line) => (line, "\r\n"),
            None => (&rest[..index], "\n"),
        };
        styled.push_str(line);
        styled.push_str(FOREGROUND_CLOSE);
        styled.push_str(line_break);
        styled.push_str(open);
        rest = &rest[index + 1..];
    }
    styled.push_str(rest);
    styled.push_str(FOREGROUND_CLOSE);
    styled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_servers_message_controls_no_terminal() {
        let error = CliError::api(422, "Two\r\nlines and a \x1b[39m close code");
        assert_eq!(
            error.format_stderr(false, false),
            "API error (422): Two\nlines and a  close code"
        );
        assert_eq!(
            error.format_stderr(false, true),
            "\x1b[31mAPI error (422): Two\x1b[39m\n\x1b[31mlines and a  close code\x1b[39m"
        );
        let error = CliError::api(400, "bad \x1b[2Jthing\u{9b}H");
        for (json, color) in [(false, false), (false, true), (true, false)] {
            let shown = error.format_stderr(json, color);
            let own = if color {
                shown
                    .replace("\x1b[31m", "")
                    .replace("\x1b[39m", "")
                    .replace("\x1b[33m", "")
            } else {
                shown.clone()
            };
            assert!(
                !own.contains(|ch: char| ch.is_control() && ch != '\n'),
                "{shown:?}"
            );
            assert!(
                shown.contains("bad ") && shown.contains("thing"),
                "{shown:?}"
            );
        }
    }

    #[test]
    fn json_stderr_keeps_the_error_handler_key_order_and_escapes_text() {
        let err = CliError::api(422, "Bad \"name\"\nline");
        assert_eq!(
            err.format_stderr(true, true),
            "{\"error\":{\"message\":\"API error (422): Bad \\\"name\\\"\\nline\",\"status\":422,\"exitCode\":1,\"hint\":null}}"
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
                err.hint().unwrap_or_default().contains("oneuptime whoami"),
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

    /// What the Node CLI's own `handleError` prints for each case of
    /// `fixtures/node_error_handler.json`, made by `Scripts/RustCodegen/GenerateCliErrorFixtures.js`:
    /// plain, in colour and as JSON, and the code it exits with.
    const NODE_ERROR_HANDLER_JSON: &str = include_str!("../fixtures/node_error_handler.json");

    /// A case's context, as a command reports its error with it.
    fn context_of(case: &Value) -> ErrorContext {
        let text = |key: &str| case["context"][key].as_str().map(str::to_string);
        ErrorContext {
            resource: text("resource"),
            operation: text("operation"),
            custom_hint: text("hint"),
        }
    }

    /// "API error (NNN): detail" as the status and detail `ApiClient` makes it from.
    fn api_error_parts(message: &str) -> Option<(u16, &str)> {
        let rest = message.strip_prefix("API error (")?;
        let status = rest
            .get(..3)
            .filter(|digits| digits.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|digits| digits.parse().ok())?;
        Some((status, rest.get(3..)?.strip_prefix("): ")?))
    }

    #[test]
    fn errors_print_as_the_node_cli_prints_them() -> Result<(), Box<dyn std::error::Error>> {
        let fixture: Value = serde_json::from_str(NODE_ERROR_HANDLER_JSON)?;
        let cases = fixture["cases"]
            .as_array()
            .ok_or("the fixture has no cases")?;
        assert!(cases.len() >= 35, "{} cases", cases.len());
        for case in cases {
            let message = case["message"].as_str().ok_or("a case has no message")?;
            let mut errors = vec![CliError::new(message)];
            // The same refusal, as `ApiClient` makes it from a response, prints the same.
            if let Some((status, detail)) = api_error_parts(message) {
                errors.push(CliError::api(status, detail));
            }
            for error in errors {
                let error = error.with_context(context_of(case));
                assert_eq!(
                    Value::from(error.exit_code() as u8),
                    case["exitCode"],
                    "{message:?}"
                );
                // Node's CLI let a message control the terminal; what this one prints of it is
                // in `a_servers_message_controls_no_terminal`.
                if printable(message) != message {
                    continue;
                }
                // `console.error` ends what it prints with a line break, as `eprintln!` does.
                for (json, color, printed) in [
                    (false, false, "plain"),
                    (false, true, "color"),
                    (true, false, "json"),
                ] {
                    assert_eq!(
                        Some(format!("{}\n", error.format_stderr(json, color)).as_str()),
                        case[printed].as_str(),
                        "{printed} {message:?}"
                    );
                }
            }
        }
        Ok(())
    }

    /// chalk paints nothing around an empty text, and a colour around any other.
    #[test]
    fn chalk_leaves_an_empty_text_empty() {
        assert_eq!(chalk_foreground(RED, ""), "");
        assert_eq!(chalk_foreground(YELLOW, "x"), "\x1b[33mx\x1b[39m");
    }

    #[test]
    fn exit_code_classification_and_hints() {
        // AuthError beats NotFound when message mentions both API Key and not found
        let e1 = CliError::api(401, "API Key not found in the request header");
        assert_eq!(e1.exit_code(), CliExitCode::AuthError);
        assert_eq!(e1.resolved_status(), Some(401));
        assert!(e1.hint().unwrap_or_default().contains("oneuptime login"));

        // A CLI with no key at all: the message says what to do.
        let e2 = CliError::new("No credentials found");
        assert_eq!(e2.exit_code(), CliExitCode::AuthError);
        assert_eq!(e2.hint(), None);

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
        assert_eq!(
            e3b.hint().as_deref(),
            Some("Check the ID, and that the key may read it.")
        );

        let e4 = CliError::api(422, "Insufficient permissions");
        assert_eq!(e4.exit_code(), CliExitCode::GeneralError);
        assert!(e4
            .hint()
            .unwrap_or_default()
            .contains("one of the permissions the message names"));

        // A 402 is about the plan only where the key is: Node hints at neither otherwise.
        let e5 = CliError::api(402, "Plan limit reached");
        assert_eq!(e5.exit_code(), CliExitCode::GeneralError);
        assert_eq!(e5.hint(), None);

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
        assert!(e7.hint().unwrap_or_default().contains("single quotes"));

        let e8 = CliError::new("Request failed: connection refused");
        assert!(e8.hint().unwrap_or_default().contains("oneuptime whoami"));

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
        assert!(text_color.contains("\n\x1b[33m`oneuptime incident list`"));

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
        // `JsonEverywhere.test.ts`'s cases for `isJsonRequested`, then `-o=json`, whose
        // value commander reads as `=json`.
        let cases: &[(&[&str], bool)] = &[
            (&["node", "oneuptime", "incident", "list", "--json"], true),
            (
                &["node", "oneuptime", "-o", "json", "incident", "list"],
                true,
            ),
            (
                &["node", "oneuptime", "incident", "list", "--output", "json"],
                true,
            ),
            (
                &["node", "oneuptime", "incident", "list", "--output=json"],
                true,
            ),
            (&["node", "oneuptime", "incident", "list", "-ojson"], true),
            (
                &["node", "oneuptime", "incident", "list", "-o", "table"],
                false,
            ),
            (&["node", "oneuptime", "incident", "list"], false),
            (
                &["node", "oneuptime", "incident", "create", "--", "--json"],
                false,
            ),
            (&["node", "oneuptime", "incident", "list", "-o=json"], false),
        ];
        for (argv, expected) in cases {
            let argv: Vec<String> = argv.iter().map(|word| word.to_string()).collect();
            assert_eq!(is_json_requested(&argv), *expected, "{argv:?}");
        }
    }
}
