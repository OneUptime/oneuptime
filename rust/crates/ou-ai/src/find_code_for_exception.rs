//! OneUptime AI's `find_code_for_exception` (Node's `FindCodeForExceptionTool`, `CodeTools.ts`):
//! from an exception, the connected repository its code lives in and the source files and lines
//! its stack trace names - each frame's runtime path matched to a path of the repository's
//! tree, so `read_code_file` opens it - the bridge from a telemetry signal to the code.
//!
//! The repositories are resolved and read as Code reads them ([`CodeFixReadiness`]): the app
//! installs its own at boot ([`install_code_readiness`]); a server that installed none reads no
//! repository, and says so.

use std::sync::{Arc, OnceLock};

use ou_db_pg::InteractionProps;
use ou_telemetry::source_maps::ResolvedStackFrame;
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

use crate::agentic::ToolExecutionOutcome;
use crate::change_code::code_tool_repositories;
use crate::code_task::readiness::{CodeFixReadiness, ExceptionTrace};
use crate::code_task::{normalize_path, utf16_prefix};
use crate::stack_frame_enricher::{self, format_source_snippets, EnrichInput};

/// The most frames an answer lists (Node's `slice(0, 15)`).
const MAX_FRAMES: usize = 15;

/// The most of one value a row shows, in UTF-16 units (the serializer's `MAX_FIELD_LENGTH`).
const MAX_FIELD_LENGTH: usize = 4000;

/// The most source snippets an answer shows.
const MAX_SNIPPETS: usize = 3;

static READINESS: OnceLock<Arc<CodeFixReadiness>> = OnceLock::new();

/// Installs what the code tools resolve and read repositories with (once, at boot): `false`
/// when it already was.
pub fn install_code_readiness(readiness: Arc<CodeFixReadiness>) -> bool {
    READINESS.set(readiness).is_ok()
}

/// What the server installed, when it did.
pub fn installed_code_readiness() -> Option<Arc<CodeFixReadiness>> {
    READINESS.get().cloned()
}

/// What a server that installed nothing answers.
pub const NOT_READ_HERE: &str =
    "This server reads no connected repository for OneUptime AI, so nothing was read.";

/// A value as a row writes it: cut to [`MAX_FIELD_LENGTH`].
fn field(value: &str) -> String {
    if value.encode_utf16().count() <= MAX_FIELD_LENGTH {
        value.to_string()
    } else {
        format!("{}\u{2026} [truncated]", utf16_prefix(value, MAX_FIELD_LENGTH))
    }
}

/// One row as Node's serializer writes it: `field=value` joined by ` | `, an empty value left
/// out.
fn row(fields: &[(&str, String)]) -> String {
    let parts: Vec<String> = fields
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(name, value)| format!("{name}={}", field(value)))
        .collect();
    format!("- {}", parts.join(" | "))
}

/// The exception's first line (`summarizeExceptionForLlm`): its type, its message and how many
/// times it happened.
fn describe_exception(exception_type: Option<&str>, message: Option<&str>, count: i64) -> String {
    let line = row(&[
        (
            "exceptionType",
            exception_type
                .filter(|kind| !kind.is_empty())
                .unwrap_or("Error")
                .to_string(),
        ),
        ("message", message.unwrap_or_default().to_string()),
        ("occurrences", count.to_string()),
    ]);
    format!(
        "exception: {}",
        line.strip_prefix("- ").unwrap_or(line.as_str())
    )
}

/// A frame's runtime path as a path of the repository's tree, or none unless the match is
/// unambiguous (`matchFrameToRepositoryPath`): the exact path, else the one path it is the end
/// of.
pub fn match_frame_to_repository_path(raw: &str, tree: &[String]) -> Option<String> {
    if tree.is_empty() {
        return None;
    }
    let normalized = normalize_path(raw)?;
    if tree.iter().any(|path| *path == normalized) {
        return Some(normalized);
    }
    let suffix = format!("/{normalized}");
    let mut matches = tree.iter().filter(|path| path.ends_with(&suffix));
    match (matches.next(), matches.next()) {
        (Some(only), None) => Some(only.clone()),
        _ => None,
    }
}

/// A frame as the answer lists it, and whether `read_code_file` opens its path.
fn frame_row(frame: &ResolvedStackFrame, tree: &[String]) -> (String, bool) {
    let file = match (&frame.original_file_name, frame.resolved) {
        (Some(original), true) if !original.is_empty() => original.as_str(),
        _ => frame.file_name.as_str(),
    };
    let line = match frame.original_line_number {
        Some(original) if frame.resolved && original != 0 => original,
        _ => frame.line_number,
    };
    let function = match &frame.original_function_name {
        Some(original) if frame.resolved && !original.is_empty() => original.as_str(),
        _ => frame.function_name.as_str(),
    };
    let path = match_frame_to_repository_path(file, tree);
    let openable = path.is_some();
    let mut fields = vec![
        ("file", path.unwrap_or_else(|| file.to_string())),
        ("line", line.to_string()),
        ("function", function.to_string()),
        ("isApplicationCode", frame.in_app.to_string()),
        ("openableWithReadCodeFile", openable.to_string()),
    ];
    if frame.resolved {
        fields.push(("sourceMapResolved", "true".to_string()));
    }
    (row(&fields), openable)
}

/// `find_code_for_exception` for `project_id`, as `props` may read it, through `readiness`.
pub(crate) async fn find_code_for_exception(
    readiness: &CodeFixReadiness,
    project_id: Uuid,
    props: &InteractionProps,
    args: &Value,
) -> Result<ToolExecutionOutcome, String> {
    let Some(exception_id) = args
        .get("exceptionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return Err("exceptionId is required. Get one from top_exceptions.".to_string());
    };
    let pool = readiness.pool();
    let exception = sqlx::query(
        r#"SELECT "exceptionType", "message", "stackTrace",
                  "occuranceCount"::bigint AS "occuranceCount", "primaryEntityId",
                  "firstSeenInRelease", "lastSeenInRelease"
           FROM "TelemetryException"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(exception_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("Could not read the exception: {error}"))?
    .ok_or_else(|| format!("No exception found with id {exception_id} in this project."))?;
    let text = |column: &str| {
        exception
            .try_get::<Option<String>, _>(column)
            .ok()
            .flatten()
    };
    let stack_trace = text("stackTrace").unwrap_or_default();
    let count = exception
        .try_get::<Option<i64>, _>("occuranceCount")
        .ok()
        .flatten()
        .unwrap_or(0);
    let described = describe_exception(
        text("exceptionType").as_deref(),
        text("message").as_deref(),
        count,
    );
    if stack_trace.trim().is_empty() {
        return Ok(ToolExecutionOutcome {
            success: true,
            text: format!("{described}\n\nThis exception has no stack trace recorded, so its code location cannot be determined. Consider search_code if you know roughly what the code is called."),
            row_count: Some(0),
            error_message: None,
        });
    }
    let service_id = exception
        .try_get::<Option<Uuid>, _>("primaryEntityId")
        .ok()
        .flatten();
    let service_text = service_id.map(|id| id.to_string());
    let last_seen_in = text("lastSeenInRelease");
    let first_seen_in = text("firstSeenInRelease");
    let enriched = stack_frame_enricher::enrich(
        Some(pool),
        EnrichInput {
            project_id,
            service_id: service_text.as_deref(),
            service_version: last_seen_in.as_deref(),
            fallback_service_version: first_seen_in.as_deref(),
            stack_trace: &stack_trace,
            include_snippets: true,
        },
        ou_telemetry::source_maps::max_bytes_per_resolve(),
    )
    .await;

    // Every repository may be the one: no run holds this read to some.
    let resolution = readiness
        .resolve_for_run_with_evidence(
            project_id,
            ExceptionTrace {
                stack_trace: Some(&stack_trace),
                service_id,
                last_seen_in_release: last_seen_in.as_deref(),
                first_seen_in_release: first_seen_in.as_deref(),
            },
            None,
            &ou_code_host::allowance::EVERY_CODE_REPOSITORY,
        )
        .await
        .map_err(|error| error.to_string())?;
    // The resolution reads as OneUptime: the repository is named only to whoever may read it.
    let readable = match &resolution {
        Some(resolution) => code_tool_repositories(
            readiness.db(),
            project_id,
            props,
            Some(resolution.id),
        )
        .await
        .map_err(|error| error.to_string())?
        .readable
        .into_iter()
        .next()
        .map(|repository| (repository, resolution)),
        None => None,
    };

    let frames = &enriched.frames;
    // The application's frames first: a library's is almost never where the fix goes.
    let app_frames: Vec<&ResolvedStackFrame> = frames.iter().filter(|frame| frame.in_app).collect();
    let selected: Vec<ResolvedStackFrame> = if app_frames.is_empty() {
        frames.iter().take(MAX_FRAMES).cloned().collect()
    } else {
        app_frames.into_iter().take(MAX_FRAMES).cloned().collect()
    };
    // A frame's runtime path is opened only as a path of the repository's tree.
    let tree: Vec<String> = match (&readable, readiness.readers()) {
        (Some((repository, _)), Some(readers)) => readers
            .code_tree(project_id, repository)
            .await
            .map(|tree| tree.as_ref().clone())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let rows: Vec<(String, bool)> = selected
        .iter()
        .map(|frame| frame_row(frame, &tree))
        .collect();

    let mut header = vec![described];
    match &readable {
        Some((repository, resolution)) => {
            let id = resolution.id;
            header.push(format!(
                "resolvedRepository: {}",
                repository.full_name()
            ));
            header.push(format!("repositoryId: {id}"));
            header.push(format!(
                "howResolved: {} ({})",
                resolution.method, resolution.evidence
            ));
            header.push(if rows.iter().any(|(_, openable)| *openable) {
                format!("Use read_code_file with repositoryId={id} and a file path below that has openableWithReadCodeFile=true, passing aroundLine=<the frame's line>.")
            } else {
                "None of these frames could be matched to a file in the repository's tree, so their paths are raw runtime paths and read_code_file will not open them. Use search_code to find the real path first.".to_string()
            });
        }
        None => header.push("resolvedRepository: none \u{2014} could not match this stack trace to any connected repository you can read. Say so rather than guessing which repo or file it is.".to_string()),
    }
    if enriched.resolved_count > 0 {
        let release = enriched
            .resolved_service_version
            .as_deref()
            .map(|release| format!(" (release {release})"))
            .unwrap_or_default();
        header.push(format!(
            "sourceMaps: resolved {} of {} stack frame(s) via uploaded source maps{release}.",
            enriched.resolved_count,
            frames.len()
        ));
    }
    if frames.iter().all(|frame| !frame.in_app) && !frames.is_empty() {
        header.push("note: every frame looks like library/framework code, so these are NOT application code.".to_string());
    }
    let snippets = if enriched.resolved_count > 0 {
        format_source_snippets(&selected, MAX_SNIPPETS)
    } else {
        String::new()
    };
    let frames_text = if rows.is_empty() {
        format!("\n\nThe stack trace could not be parsed into frames. Raw stack trace:\n{stack_trace}")
    } else {
        let listed: Vec<&str> = rows.iter().map(|(line, _)| line.as_str()).collect();
        let snippets = if snippets.is_empty() {
            String::new()
        } else {
            format!("\n\nresolved source snippets:\n{snippets}")
        };
        format!(
            "\n\nstack frames (most recent first):\n{}{snippets}",
            listed.join("\n")
        )
    };
    Ok(ToolExecutionOutcome {
        success: true,
        text: format!("{}{frames_text}", header.join("\n")),
        row_count: Some(rows.len()),
        error_message: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(paths: &[&str]) -> Vec<String> {
        paths.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_runtime_path_is_matched_to_the_tree_only_when_it_is_unambiguous() {
        let paths = tree(&["src/orders/parser.ts", "lib/a/util.ts", "lib/b/util.ts"]);
        assert_eq!(
            match_frame_to_repository_path("/app/src/orders/parser.ts", &paths).as_deref(),
            Some("src/orders/parser.ts")
        );
        assert_eq!(
            match_frame_to_repository_path("/srv/orders/parser.ts", &paths).as_deref(),
            Some("src/orders/parser.ts")
        );
        assert_eq!(match_frame_to_repository_path("/app/util.ts", &paths), None);
        assert_eq!(
            match_frame_to_repository_path("/app/node_modules/x/index.js", &paths),
            None
        );
        assert_eq!(match_frame_to_repository_path("/app/src/orders/parser.ts", &[]), None);
    }

    #[test]
    fn the_exception_is_one_row_of_its_type_message_and_count() {
        assert_eq!(
            describe_exception(None, Some("total is undefined"), 12),
            "exception: exceptionType=Error | message=total is undefined | occurrences=12"
        );
        assert_eq!(
            describe_exception(Some("TypeError"), None, 0),
            "exception: exceptionType=TypeError | occurrences=0"
        );
    }
}
