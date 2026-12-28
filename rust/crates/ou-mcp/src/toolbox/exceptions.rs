//! Exceptions: a project's top ones, each with where in the code it happened
//! (`Common/Server/Utils/AI/Toolbox/ExceptionTools.ts`), its stack frames resolved through the
//! source maps uploaded for its release (`ExceptionStackFrameEnricher`).

use std::time::Duration as StdDuration;

use chrono::Duration;
use futures::{stream, StreamExt as _};
use ou_ai::read_widgets::{ReadWidget, RecordList};
use ou_ai::setup_actions::words::Sentence;
use ou_ai::ToolResultSerializer;
use ou_db_pg::PgRow;
use ou_sandbox::js::utf16::{utf16_len, utf16_slice};
use ou_telemetry::stack_trace_parser::parse_stack_trace_all_languages;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::args::Args;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{moment_text, plain, text, wire_date, Page, Reader};
use super::serialize::{serialize_rows, Row, HIDE_ALL};
use super::shown::{figure, item};
use super::ToolOutput;

/// How long all the stack traces of one answer may take to resolve: what is not by then is shown
/// as it was sent.
const RESOLVE_TIMEOUT: StdDuration = StdDuration::from_millis(2_500);
/// How many stack traces are resolved at a time.
const RESOLVES_AT_ONCE: usize = 4;
/// The most of one stack trace read, in UTF-16 units, and the most frames of it.
const MAX_STACK_TRACE_LENGTH: usize = 64 * 1024;
const MAX_FRAMES: usize = 100;
/// The most resolved frames named for one exception, and the most lines of source shown.
const MAX_FRAMES_NAMED: usize = 5;
const MAX_SNIPPET_LINES: usize = 5;
const MAX_SNIPPET_LINE_LENGTH: usize = 240;

/// The files a source map can be of.
const SCRIPT_EXTENSIONS: [&str; 8] = ["js", "mjs", "cjs", "jsx", "ts", "tsx", "mts", "cts"];

/// A stack frame as the route that resolves them answers it (`ResolvedStackFrame`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Frame {
    function_name: String,
    file_name: String,
    line_number: u32,
    column_number: Option<u32>,
    in_app: bool,
    resolved: bool,
    original_file_name: Option<String>,
    original_line_number: Option<u32>,
    original_column_number: Option<u32>,
    original_function_name: Option<String>,
    source_code_snippet: Option<Snippet>,
}

/// The source around a resolved frame's line.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Snippet {
    start_line: u32,
    lines: Vec<String>,
    highlight_line: u32,
}

impl Frame {
    /// The file it is in, by its source's name once resolved.
    fn file(&self) -> &str {
        match (&self.original_file_name, self.resolved) {
            (Some(original), true) if !original.is_empty() => original,
            _ => &self.file_name,
        }
    }

    /// Where it is, as a person writes it (`formatFrameLocation`): `src/cart.ts:42:7 (total)`.
    pub(super) fn location(&self) -> String {
        let file = self.file();
        let original_line = self
            .original_line_number
            .filter(|line| self.resolved && *line > 0);
        let line = original_line.unwrap_or(self.line_number);
        let column = self
            .original_column_number
            .filter(|_| self.resolved)
            .or(self.column_number);
        let place = match (file.is_empty(), line > 0) {
            (true, _) => "<unknown>".to_owned(),
            (false, false) => file.to_owned(),
            (false, true) => match column {
                Some(column) => format!("{file}:{line}:{column}"),
                None => format!("{file}:{line}"),
            },
        };
        match self.function() {
            "" | "<anonymous>" => place,
            function => format!("{place} ({function})"),
        }
    }

    fn function(&self) -> &str {
        self.original_function_name
            .as_deref()
            .filter(|name| self.resolved && !name.is_empty())
            .unwrap_or(&self.function_name)
    }

    /// Whether a source map may know it (`isSourceMapCandidateFrame`): a script's frame with a
    /// line, or one of a bundle at an address with no extension.
    fn may_have_a_source_map(&self) -> bool {
        if self.line_number == 0 || self.file_name.trim().is_empty() {
            return false;
        }
        let name = self.file_name.trim();
        let is_address = name
            .get(..8)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
            || name
                .get(..7)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http://"));
        let path = name.split(['?', '#']).next().unwrap_or(name);
        let base = path.rsplit('/').next().unwrap_or(path);
        match base.rsplit_once('.') {
            Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => {
                SCRIPT_EXTENSIONS.contains(&extension.to_lowercase().as_str())
            }
            _ => is_address,
        }
    }
}

/// The frames of a stack trace in any language OneUptime reads, none of them resolved.
pub(super) fn parse_frames(stack_trace: &str) -> Vec<Frame> {
    let bounded = match utf16_len(stack_trace) > MAX_STACK_TRACE_LENGTH {
        true => utf16_slice(stack_trace, 0, MAX_STACK_TRACE_LENGTH),
        false => stack_trace.to_owned(),
    };
    parse_stack_trace_all_languages(&bounded)
        .into_iter()
        .take(MAX_FRAMES)
        .map(|frame| Frame {
            function_name: frame.function_name,
            file_name: frame.file_name,
            line_number: frame.line_number.unwrap_or(0),
            column_number: frame.column_number,
            in_app: frame.in_app,
            ..Frame::default()
        })
        .collect()
}

/// `frames` as the source maps of the release they were thrown in name them, when there are any
/// (`enrich`): those of the latest release it was seen in, else of the first. A resolve that
/// fails leaves them as they were sent.
pub(super) async fn resolve_frames(
    read: Reader<'_>,
    service_id: Option<&str>,
    releases: [Option<String>; 2],
    frames: Vec<Frame>,
) -> Vec<Frame> {
    let Some(service_id) = service_id else {
        return frames;
    };
    if !frames.iter().any(Frame::may_have_a_source_map) {
        return frames;
    }
    let mut asked: Vec<String> = Vec::new();
    for release in releases.into_iter().flatten() {
        let release = release.trim().to_owned();
        if release.is_empty() || asked.contains(&release) {
            continue;
        }
        let sent: Vec<Value> = frames
            .iter()
            .map(|frame| {
                json!({
                    "functionName": frame.function_name,
                    "fileName": frame.file_name,
                    "lineNumber": frame.line_number,
                    "columnNumber": frame.column_number,
                    "inApp": frame.in_app,
                })
            })
            .collect();
        let answer = read
            .post(
                "/api/telemetry/exceptions/resolve-stack-trace",
                json!({ "serviceId": service_id, "serviceVersion": release, "frames": sent }),
            )
            .await;
        match answer {
            Ok(answer) => {
                let resolved: Vec<Frame> = answer
                    .get("frames")
                    .cloned()
                    .and_then(|frames| serde_json::from_value(frames).ok())
                    .unwrap_or_default();
                if resolved.iter().any(|frame| frame.resolved) {
                    return resolved;
                }
            }
            Err(error) => {
                tracing::debug!(error = %error.message, "an exception's stack trace was not resolved");
            }
        }
        asked.push(release);
    }
    frames
}

/// The frame that says best where an exception happened (`pickLeadFrame`): the application's own
/// code, resolved, before anything else.
fn lead_frame(frames: &[Frame]) -> Option<&Frame> {
    frames
        .iter()
        .find(|frame| frame.resolved && frame.in_app)
        .or_else(|| frames.iter().find(|frame| frame.resolved))
        .or_else(|| frames.iter().find(|frame| frame.in_app))
        .or_else(|| frames.first())
}

/// The source around the first resolved frame that has it, the application's own code first
/// (`formatSourceSnippets`, one snippet); none when no frame has any.
fn source_snippet(frames: &[Frame]) -> Option<String> {
    let has_source = |frame: &&Frame| {
        frame.resolved
            && frame
                .original_file_name
                .as_deref()
                .is_some_and(|name| !name.is_empty())
            && frame
                .source_code_snippet
                .as_ref()
                .is_some_and(|snippet| !snippet.lines.is_empty())
    };
    let frame = frames
        .iter()
        .filter(has_source)
        .find(|frame| frame.in_app)
        .or_else(|| frames.iter().find(has_source))?;
    let snippet = frame.source_code_snippet.as_ref()?;
    let line = frame
        .original_line_number
        .filter(|line| *line > 0)
        .unwrap_or(snippet.highlight_line);
    let heading = match frame.function() {
        "" | "<anonymous>" => format!("{}:{line}", frame.file()),
        function => format!("{}:{line} ({function})", frame.file()),
    };
    let lines = snippet
        .lines
        .iter()
        .take(MAX_SNIPPET_LINES)
        .zip(snippet.start_line..)
        .map(|(source, number)| {
            let clipped = match utf16_len(source) > MAX_SNIPPET_LINE_LENGTH {
                true => format!("{}...", utf16_slice(source, 0, MAX_SNIPPET_LINE_LENGTH)),
                false => source.clone(),
            };
            let marker = if number == snippet.highlight_line {
                ">"
            } else {
                " "
            };
            format!(
                "{marker} {number} | {}",
                ToolResultSerializer::redact(&clipped).text
            )
        });
    Some(
        std::iter::once(heading)
            .chain(lines)
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// What an exception's stack trace is resolved by: its frames, the service that threw it, and the
/// releases it was seen in, the latest first.
struct Thrown {
    frames: Vec<Frame>,
    service_id: Option<String>,
    releases: [Option<String>; 2],
}

impl Thrown {
    fn of(exception: &PgRow) -> Self {
        Self {
            frames: parse_frames(&text(exception, "stackTrace").unwrap_or_default()),
            service_id: text(exception, "primaryEntityId"),
            releases: [
                text(exception, "lastSeenInRelease"),
                text(exception, "firstSeenInRelease"),
            ],
        }
    }

    async fn resolve(self, read: Reader<'_>) -> Vec<Frame> {
        resolve_frames(read, self.service_id.as_deref(), self.releases, self.frames).await
    }
}

/// `top_exceptions`: the exceptions seen most, with when each was first and last seen, and where
/// in the code it happened.
pub(super) async fn top_exceptions(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let hours = args.number("lastSeenWithinHours", 168, 1, 720);
    let page = Page {
        skip: u32::try_from(args.number("skip", 0, 0, 500)).unwrap_or(0),
        limit: u32::try_from(args.number("limit", 10, 1, 25)).unwrap_or(10),
    };
    let mut query = Map::from_iter([(
        "lastSeenAt".to_owned(),
        json!({
            "_type": "GreaterThanOrEqual",
            "value": wire_date(args.now() - Duration::hours(hours)),
        }),
    )]);
    if !args.boolean("includeResolved").unwrap_or(false) {
        query.insert("isResolved".to_owned(), json!(false));
    }
    if let Some(service_id) = args.string("serviceId") {
        query.insert("primaryEntityId".to_owned(), json!(service_id));
    }
    let total = read.count("TelemetryException", query.clone()).await?;
    let exceptions = read
        .records(
            "TelemetryException",
            Value::Object(query),
            json!({
                "_id": true,
                "message": true,
                "exceptionType": true,
                "fingerprint": true,
                "occuranceCount": true,
                "firstSeenAt": true,
                "lastSeenAt": true,
                "isResolved": true,
                "primaryEntityId": true,
                "stackTrace": true,
                "firstSeenInRelease": true,
                "lastSeenInRelease": true,
            }),
            json!({ "occuranceCount": "DESC" }),
            page,
        )
        .await?;

    let deadline = tokio::time::Instant::now() + RESOLVE_TIMEOUT;
    let thrown: Vec<Thrown> = exceptions.iter().map(Thrown::of).collect();
    let frames: Vec<Vec<Frame>> = stream::iter(thrown)
        .map(|thrown| async move {
            let sent = thrown.frames.clone();
            tokio::time::timeout_at(deadline, thrown.resolve(read))
                .await
                .unwrap_or(sent)
        })
        .buffered(RESOLVES_AT_ONCE)
        .collect()
        .await;

    let rows: Vec<Row> = exceptions
        .iter()
        .zip(&frames)
        .map(|(exception, frames)| exception_row(exception, frames))
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = page.saying_which_rows(rows.len(), total, &result.text);
    let within = ("hours", figure(hours));
    let list = (!rows.is_empty()).then(|| {
        let drawn = ["type", "message", "occurrences", "isResolved", "lastSeenAt"];
        let title = Sentence::of(
            "Top exceptions ({{count}})",
            vec![("count", figure(rows.len()))],
        );
        ReadWidget::records(
            RecordList::Exceptions,
            &title,
            rows.iter().map(|row| item(row, &drawn)).collect(),
        )
        .saying(&Sentence::of(
            "Last {{hours}}h, by occurrence count",
            vec![within.clone()],
        ))
    });
    Ok(ToolOutput::of(
        result,
        Sentence::of(
            "Top exceptions, last {{hours}}h ({{count}} found)",
            vec![within.clone(), ("count", figure(total))],
        ),
        CitationTarget::page("Exceptions"),
    )
    .showing(list))
}

fn exception_row(exception: &PgRow, frames: &[Frame]) -> Row {
    let value = |key: &str| plain(exception, key).cloned().unwrap_or(Value::Null);
    let mut row: Row = vec![
        ("id", value("_id")),
        ("type", value("exceptionType")),
        ("message", value("message")),
        ("occurrences", value("occuranceCount")),
        ("firstSeenAt", moment_text(exception, "firstSeenAt")),
        ("lastSeenAt", moment_text(exception, "lastSeenAt")),
        ("isResolved", value("isResolved")),
        ("fingerprint", value("fingerprint")),
    ];
    if let Some(lead) = lead_frame(frames) {
        row.push(("topFrame", json!(lead.location())));
    }
    if frames.iter().any(|frame| frame.resolved) {
        let named: Vec<String> = frames
            .iter()
            .filter(|frame| frame.resolved || frame.in_app)
            .take(MAX_FRAMES_NAMED)
            .map(Frame::location)
            .collect();
        if !named.is_empty() {
            row.push(("resolvedFrames", json!(named.join("; "))));
        }
        if let Some(snippet) = source_snippet(frames) {
            row.push(("sourceSnippet", json!(snippet)));
        }
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(file: &str, line: u32, function: &str, in_app: bool) -> Frame {
        Frame {
            function_name: function.to_owned(),
            file_name: file.to_owned(),
            line_number: line,
            in_app,
            ..Frame::default()
        }
    }

    #[test]
    fn a_frame_is_where_its_source_is_once_resolved() {
        let mut sent = frame("dist/main.a8f1.js", 1, "t", true);
        sent.column_number = Some(48219);
        assert_eq!(sent.location(), "dist/main.a8f1.js:1:48219 (t)");
        let resolved = Frame {
            resolved: true,
            original_file_name: Some("src/cart.ts".to_owned()),
            original_line_number: Some(42),
            original_column_number: Some(7),
            original_function_name: Some("total".to_owned()),
            ..sent.clone()
        };
        assert_eq!(resolved.location(), "src/cart.ts:42:7 (total)");
        assert_eq!(frame("", 0, "<anonymous>", false).location(), "<unknown>");
        assert_eq!(frame("app.py", 0, "", false).location(), "app.py");
    }

    #[test]
    fn only_a_scripts_frame_is_looked_up_in_source_maps() {
        for (file, line, wanted) in [
            ("https://cdn.acme.com/main.js?v=3", 1, true),
            ("https://cdn.acme.com/bundle", 1, true),
            ("/srv/app/cart.tsx", 10, true),
            ("/srv/app/cart.py", 10, false),
            ("Cart.java", 10, false),
            ("/srv/bin/app", 10, false),
            ("main.js", 0, false),
            ("", 1, false),
        ] {
            assert_eq!(
                frame(file, line, "f", true).may_have_a_source_map(),
                wanted,
                "{file}"
            );
        }
    }

    #[test]
    fn the_lead_frame_is_the_applications_own_resolved_code_first() {
        let library = frame("node_modules/x.js", 1, "x", false);
        let own = frame("src/a.js", 2, "a", true);
        let resolved = Frame {
            resolved: true,
            ..library.clone()
        };
        assert_eq!(
            lead_frame(&[library.clone(), own.clone()]),
            Some(&own),
            "own code"
        );
        assert_eq!(
            lead_frame(&[own.clone(), resolved.clone()]),
            Some(&resolved),
            "resolved"
        );
        assert_eq!(lead_frame(std::slice::from_ref(&library)), Some(&library));
        assert_eq!(lead_frame(&[]), None);
    }

    #[test]
    fn a_snippet_marks_its_line_and_is_redacted() {
        let frames = [Frame {
            resolved: true,
            in_app: true,
            original_file_name: Some("src/cart.ts".to_owned()),
            original_line_number: Some(12),
            original_function_name: Some("total".to_owned()),
            source_code_snippet: Some(Snippet {
                start_line: 11,
                lines: vec![
                    "const key = 'password=hunter22';".to_owned(),
                    "return cart.items.length;".to_owned(),
                ],
                highlight_line: 12,
            }),
            ..Frame::default()
        }];
        assert_eq!(
            source_snippet(&frames).as_deref(),
            Some("src/cart.ts:12 (total)\n  11 | const key = 'password=[redacted];\n> 12 | return cart.items.length;")
        );
        assert_eq!(source_snippet(&[frame("a.js", 1, "a", true)]), None);
    }

    #[test]
    fn exception_row_includes_top_frame_resolved_frames_and_redacted_snippet() {
        let frames = [
            Frame {
                resolved: true,
                in_app: true,
                original_file_name: Some("src/checkout.ts".to_owned()),
                original_line_number: Some(42),
                original_function_name: Some("charge".to_owned()),
                source_code_snippet: Some(Snippet {
                    start_line: 41,
                    lines: vec![
                        "const token = 'secret';".to_owned(),
                        "throw new Error('declined');".to_owned(),
                    ],
                    highlight_line: 42,
                }),
                ..Frame::default()
            },
            frame("node_modules/lib/index.js", 10, "wrap", false),
        ];
        let exc = json!({
            "_id": "exc-1",
            "exceptionType": "PaymentError",
            "message": "Card declined",
            "occuranceCount": 7,
            "firstSeenAt": "2026-06-01T10:00:00Z",
            "lastSeenAt": "2026-06-01T11:00:00Z",
            "isResolved": false,
            "fingerprint": "fp-1",
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let row = exception_row(&exc, &frames);
        assert!(row
            .iter()
            .any(|(k, v)| *k == "topFrame" && v == &json!("src/checkout.ts:42 (charge)")));
        assert!(row
            .iter()
            .any(|(k, v)| *k == "resolvedFrames" && v == &json!("src/checkout.ts:42 (charge)")));
        assert!(row.iter().any(
            |(k, v)| *k == "sourceSnippet" && v.as_str().is_some_and(|s| s.contains("> 42 |"))
        ));
    }
}
