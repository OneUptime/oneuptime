//! A request for a well-known sensitive file or admin page (`SensitiveFileProbe.ts`, #10745,
//! #10912): `/.env`, `/.git`, `/wp-admin`... read from the request's path and its status, and
//! what the site answered - refused, the file itself, its own page, or nothing.

use super::js::{js_decode_uri_component, js_len, js_lower, js_trim};
use super::json::{parse as parse_json, JsValue};
use super::request_outcome::{request_outcome_from_status_code, SecurityEventRequestOutcome};

/// How a pattern matches a request's path segments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensitivePathMatch {
    /// A folder anywhere in the path.
    Folder,
    /// The last segment.
    File,
    /// The last segment, or it with a suffix after a dot.
    FileWithSuffix,
    /// The path ends with these segments.
    Ending,
    /// The path is this one segment.
    Root,
}

/// One sensitive path, as it is counted (`SensitiveFileProbePath`).
#[derive(Debug, Clone, Copy)]
pub struct SensitiveFileProbePath {
    /// The path as it is counted: "/.env".
    pub path: &'static str,
    /// Whether it holds secrets a site could serve.
    pub holds_secrets: bool,
    /// Whether the file itself is JSON.
    pub is_json_file: bool,
    /// How a request's path matches it.
    pub patterns: &'static [(SensitivePathMatch, &'static [&'static str])],
}

use SensitivePathMatch::{Ending, File, FileWithSuffix, Folder, Root};

/// `SENSITIVE_FILE_PROBE_PATHS`.
pub const SENSITIVE_FILE_PROBE_PATHS: &[SensitiveFileProbePath] = &[
    SensitiveFileProbePath {
        path: "/.env",
        holds_secrets: true,
        is_json_file: false,
        patterns: &[(FileWithSuffix, &[".env"])],
    },
    SensitiveFileProbePath {
        path: "/.git",
        holds_secrets: true,
        is_json_file: false,
        patterns: &[(Folder, &[".git"])],
    },
    SensitiveFileProbePath {
        path: "/.svn",
        holds_secrets: true,
        is_json_file: false,
        patterns: &[(Folder, &[".svn"])],
    },
    SensitiveFileProbePath {
        path: "/.hg",
        holds_secrets: true,
        is_json_file: false,
        patterns: &[(Folder, &[".hg"])],
    },
    SensitiveFileProbePath {
        path: "/.aws",
        holds_secrets: true,
        is_json_file: false,
        patterns: &[(Folder, &[".aws"])],
    },
    SensitiveFileProbePath {
        path: "/.ssh",
        holds_secrets: true,
        is_json_file: false,
        patterns: &[(Folder, &[".ssh"])],
    },
    SensitiveFileProbePath {
        path: "/.vscode",
        holds_secrets: true,
        is_json_file: true,
        patterns: &[(Folder, &[".vscode"]), (File, &["sftp-config.json"])],
    },
    SensitiveFileProbePath {
        path: "/.htpasswd",
        holds_secrets: true,
        is_json_file: false,
        patterns: &[(File, &[".htpasswd"])],
    },
    SensitiveFileProbePath {
        path: "/.npmrc",
        holds_secrets: true,
        is_json_file: false,
        patterns: &[(File, &[".npmrc"])],
    },
    SensitiveFileProbePath {
        path: "/wp-config.php",
        holds_secrets: true,
        is_json_file: false,
        patterns: &[(FileWithSuffix, &["wp-config"])],
    },
    SensitiveFileProbePath {
        path: "/phpinfo.php",
        holds_secrets: false,
        is_json_file: false,
        patterns: &[(File, &["phpinfo.php"])],
    },
    SensitiveFileProbePath {
        path: "/web.config",
        holds_secrets: true,
        is_json_file: false,
        patterns: &[(File, &["web.config"])],
    },
    SensitiveFileProbePath {
        path: "/actuator/env",
        holds_secrets: true,
        is_json_file: true,
        patterns: &[
            (Ending, &["actuator", "env"]),
            (Ending, &["actuator", "heapdump"]),
        ],
    },
    SensitiveFileProbePath {
        path: "/wp-admin",
        holds_secrets: false,
        is_json_file: false,
        patterns: &[
            (Ending, &["wp-admin"]),
            (Ending, &["wp-admin", "install.php"]),
            (Ending, &["wp-admin", "setup-config.php"]),
            (File, &["wp-login.php"]),
        ],
    },
    SensitiveFileProbePath {
        path: "/phpmyadmin",
        holds_secrets: false,
        is_json_file: false,
        patterns: &[
            (Ending, &["phpmyadmin"]),
            (Ending, &["phpmyadmin", "index.php"]),
        ],
    },
    SensitiveFileProbePath {
        path: "/server-status",
        holds_secrets: false,
        is_json_file: false,
        patterns: &[(Root, &["server-status"]), (Root, &["server-info"])],
    },
];

/// The longest request target read for a sensitive path.
pub const MAX_PROBE_TARGET_LENGTH: usize = 2000;

/// `readRequestPathSegments`: a target's path, decoded once, lower case, split at its slashes,
/// each segment without its `;` parameters - its query and fragment left out.
pub fn read_request_path_segments(target: &str) -> Vec<String> {
    let mut text = js_trim(target);

    if text.is_empty() || js_len(text) > MAX_PROBE_TARGET_LENGTH {
        return Vec::new();
    }

    if let Some(scheme) = text.find("://") {
        if scheme < 10 {
            text = match text[scheme + 3..].find('/') {
                Some(offset) => &text[scheme + 3 + offset..],
                None => "/",
            };
        }
    }

    for end in ['?', '#'] {
        if let Some(at) = text.find(end) {
            text = &text[..at];
        }
    }

    let decoded = if text.contains('%') {
        js_decode_uri_component(text).unwrap_or_else(|| text.to_owned())
    } else {
        text.to_owned()
    };

    js_lower(&decoded)
        .split('/')
        .map(|segment| {
            let without = match segment.find(';') {
                Some(at) => &segment[..at],
                None => segment,
            };

            js_trim(without).to_owned()
        })
        .filter(|segment| !segment.is_empty())
        .collect()
}

fn matches_pattern(segments: &[String], pattern: SensitivePathMatch, names: &[&str]) -> bool {
    let last = segments.last().map(String::as_str).unwrap_or("");

    match pattern {
        Folder => names
            .iter()
            .any(|name| segments.iter().any(|segment| segment == name)),
        File => names.contains(&last),
        FileWithSuffix => names
            .iter()
            .any(|name| last == *name || last.starts_with(&format!("{name}."))),
        Ending => {
            segments.len() >= names.len()
                && segments[segments.len() - names.len()..]
                    .iter()
                    .zip(names)
                    .all(|(segment, name)| segment == name)
        }
        Root => segments.len() == 1 && names.contains(&last),
    }
}

/// `readSensitivePath`: the sensitive path a target asks for, as it is counted.
pub fn read_sensitive_path(target: &str) -> Option<&'static str> {
    let segments = read_request_path_segments(target);

    if segments.is_empty() {
        return None;
    }

    SENSITIVE_FILE_PROBE_PATHS
        .iter()
        .find(|sensitive| {
            sensitive
                .patterns
                .iter()
                .any(|(pattern, names)| matches_pattern(&segments, *pattern, names))
        })
        .map(|sensitive| sensitive.path)
}

/// What the site answered a request for a sensitive file (`SensitiveFileAnswer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SensitiveFileAnswer {
    /// Refused or does not have it (4xx).
    Refused,
    /// The file itself.
    File,
    /// Its own page.
    OwnPage,
    /// Nothing.
    Empty,
    /// Not known yet: decided before the event is stored.
    Unconfirmed,
}

impl SensitiveFileAnswer {
    /// Node's value.
    pub fn as_str(self) -> &'static str {
        match self {
            SensitiveFileAnswer::Refused => "refused",
            SensitiveFileAnswer::File => "file",
            SensitiveFileAnswer::OwnPage => "own-page",
            SensitiveFileAnswer::Empty => "empty",
            SensitiveFileAnswer::Unconfirmed => "unconfirmed",
        }
    }

    /// The answer a value names.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "refused" => Some(SensitiveFileAnswer::Refused),
            "file" => Some(SensitiveFileAnswer::File),
            "own-page" => Some(SensitiveFileAnswer::OwnPage),
            "empty" => Some(SensitiveFileAnswer::Empty),
            "unconfirmed" => Some(SensitiveFileAnswer::Unconfirmed),
            _ => None,
        }
    }
}

/// A request for a sensitive file, and what the site answered (`SensitiveFileRequest`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SensitiveFileRequest {
    /// The path, as it is counted.
    pub path: &'static str,
    /// What the site answered.
    pub answer: SensitiveFileAnswer,
}

const MAX_CONTENT_TYPE_LENGTH: usize = 200;

/// `readContentType`: a Content-Type without its parameters, lower case; a JSON list's first.
pub fn read_content_type(value: &str) -> String {
    let mut text = js_trim(value).to_owned();

    if text.starts_with('[') && js_len(&text) <= MAX_CONTENT_TYPE_LENGTH {
        text = match parse_json(&text) {
            Some(JsValue::Array(items)) => match items.first() {
                Some(JsValue::String(first)) => first.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        };
    }

    if text.is_empty() || js_len(&text) > MAX_CONTENT_TYPE_LENGTH {
        return String::new();
    }

    let without = match text.find(';') {
        Some(at) => &text[..at],
        None => text.as_str(),
    };

    js_lower(js_trim(without))
}

/// `isWebPageContentType`.
pub fn is_web_page_content_type(content_type: &str) -> bool {
    content_type == "text/html" || content_type == "application/xhtml+xml"
}

/// `isJsonContentType`.
pub fn is_json_content_type(content_type: &str) -> bool {
    content_type == "application/json" || content_type.ends_with("+json")
}

/// `readBodySize`: digits, or "-" for none (0); `None` for anything else.
pub fn read_body_size(value: &str) -> Option<f64> {
    let text = js_trim(value);

    if text == "-" {
        return Some(0.0);
    }

    if text.is_empty() || text.len() > 15 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    text.parse::<f64>().ok()
}

/// `readBodySize` of a number.
pub fn read_body_size_number(value: f64) -> Option<f64> {
    (value.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&value)).then_some(value)
}

const SCRIPT_EXTENSIONS: [&str; 6] = [".php", ".phtml", ".asp", ".aspx", ".jsp", ".cgi"];

fn is_script(segments: &[String]) -> bool {
    let last = segments.last().map(String::as_str).unwrap_or("");

    SCRIPT_EXTENSIONS
        .iter()
        .any(|extension| last.ends_with(extension))
}

fn read_served_answer(
    definition: &SensitiveFileProbePath,
    segments: &[String],
    status_code: i32,
    content_type: &str,
    body_size: Option<f64>,
) -> Option<SensitiveFileAnswer> {
    let is_empty = status_code == 204 || body_size == Some(0.0);
    let is_the_files_type = !content_type.is_empty()
        && !is_web_page_content_type(content_type)
        && !(is_json_content_type(content_type) && !definition.is_json_file);

    if is_script(segments) {
        return (is_the_files_type && !is_empty).then_some(SensitiveFileAnswer::File);
    }

    if is_empty {
        return Some(SensitiveFileAnswer::Empty);
    }

    if !content_type.is_empty() {
        return Some(if is_the_files_type {
            SensitiveFileAnswer::File
        } else {
            SensitiveFileAnswer::OwnPage
        });
    }

    Some(SensitiveFileAnswer::Unconfirmed)
}

/// `readSensitiveFileRequest`: a request for a sensitive path the site refused, or a file that
/// holds secrets it answered - read for what it sent.
pub fn read_sensitive_file_request(
    target: &str,
    status_code: i32,
    content_type: &str,
    body_size: Option<f64>,
) -> Option<SensitiveFileRequest> {
    let path = read_sensitive_path(target)?;

    if request_outcome_from_status_code(status_code) == Some(SecurityEventRequestOutcome::Rejected)
    {
        return Some(SensitiveFileRequest {
            path,
            answer: SensitiveFileAnswer::Refused,
        });
    }

    if !(200..=299).contains(&status_code) {
        return None;
    }

    let definition = SENSITIVE_FILE_PROBE_PATHS
        .iter()
        .find(|candidate| candidate.path == path)?;

    if !definition.holds_secrets {
        return None;
    }

    read_served_answer(
        definition,
        &read_request_path_segments(target),
        status_code,
        &read_content_type(content_type),
        body_size.and_then(read_body_size_number),
    )
    .map(|answer| SensitiveFileRequest { path, answer })
}

/// `SENSITIVE_FILE_PROBE_WORDS`: a line asking for a sensitive path holds one of these.
pub const SENSITIVE_FILE_PROBE_WORDS: [&str; 20] = [
    "/.env",
    "/.git",
    "/.svn",
    "/.hg",
    "/.aws",
    "/.ssh",
    "/.vscode",
    "/sftp-config.json",
    "/.htpasswd",
    "/.npmrc",
    "/wp-config",
    "/phpinfo.php",
    "/web.config",
    "/actuator/env",
    "/actuator/heapdump",
    "/wp-admin",
    "/wp-login.php",
    "/phpmyadmin",
    "/server-status",
    "/server-info",
];

/// `REFUSED_STATUS_LOG_WORDS`: a 4xx, as access logs write it.
pub const REFUSED_STATUS_LOG_WORDS: [&str; 9] = [
    "\" 4",
    "status\":4",
    "status\": 4",
    "status\":\"4",
    "status\": \"4",
    "status_code\":4",
    "status_code\": 4",
    "status_code\":\"4",
    "status_code\": \"4",
];

/// `SENSITIVE_FILE_SECRET_WORDS`: the paths of files that hold secrets.
pub const SENSITIVE_FILE_SECRET_WORDS: [&str; 14] = [
    "/.env",
    "/.git",
    "/.svn",
    "/.hg",
    "/.aws",
    "/.ssh",
    "/.vscode",
    "/sftp-config.json",
    "/.htpasswd",
    "/.npmrc",
    "/wp-config",
    "/web.config",
    "/actuator/env",
    "/actuator/heapdump",
];

/// `SERVED_STATUS_LOG_WORDS`: a 2xx, as access logs write it.
pub const SERVED_STATUS_LOG_WORDS: [&str; 9] = [
    "\" 2",
    "status\":2",
    "status\": 2",
    "status\":\"2",
    "status\": \"2",
    "status_code\":2",
    "status_code\": 2",
    "status_code\":\"2",
    "status_code\": \"2",
];
