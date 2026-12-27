//! The tasks about an exception: its fix, a test that reproduces it, and how the code
//! handles it.

use super::{
    cut, in_folder, md_code_span, md_fenced, md_text, one_line, short_title,
    PULL_REQUEST_TITLE_LENGTH, STACK_TRACE_LENGTH,
};
use crate::code_agent::ProductionQuestion;
use crate::code_fix_task::{found_section, link_address, non_empty, number};
use serde_json::Value;

/// The most lines of a trace that are named as the source maps resolved them.
const MAX_RESOLVED_FRAMES: usize = 10;

/// What is done about the exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExceptionKind {
    /// Its cause is fixed.
    Fix,
    /// A test is written that fails because of it.
    RegressionTest,
    /// The code handles it better.
    Handling,
}

/// An exception as the server describes it.
#[derive(Debug, Clone)]
pub(in crate::code_fix_task) struct ExceptionTask {
    kind: ExceptionKind,
    id: String,
    exception_type: String,
    message: String,
    stack_trace: String,
    verdict: Option<String>,
    service: Option<String>,
    source_context: String,
    /// Why its pull request is opened, and where it is in OneUptime.
    why: String,
}

impl ExceptionTask {
    pub(super) fn read(kind: ExceptionKind, details: &Value) -> Self {
        let exception = details.get("exception").unwrap_or(&Value::Null);
        let text = |key: &str| non_empty(exception.get(key));
        let service =
            |of: &Value| non_empty(of.get("service").and_then(|service| service.get("name")));
        Self {
            kind,
            id: text("id").unwrap_or_default(),
            exception_type: text("exceptionType")
                .map_or_else(|| "exception".to_string(), |name| one_line(&name)),
            message: text("message").unwrap_or_default(),
            stack_trace: text("stackTrace").unwrap_or_default(),
            verdict: text("aiClassification"),
            service: service(details)
                .or_else(|| service(exception))
                .map(|name| one_line(&name)),
            source_context: source_context(exception),
            why: why_section(details),
        }
    }

    /// The title of its pull request and the first line of its commit: the exception's type
    /// and the service, never the message, which can hold what a user typed.
    pub(super) fn title(&self) -> String {
        let prefix = match self.kind {
            ExceptionKind::Fix => "fix: resolve",
            ExceptionKind::RegressionTest => "test: reproduce",
            ExceptionKind::Handling => "chore(errors): improve handling of",
        };
        let service = self
            .service
            .as_deref()
            .map(|name| format!(" in {name}"))
            .unwrap_or_default();
        short_title(
            &format!("{prefix} {}{service}", self.exception_type),
            PULL_REQUEST_TITLE_LENGTH,
        )
    }

    pub(super) fn prompt(&self, folder: Option<&str>) -> String {
        let Self {
            exception_type,
            message,
            stack_trace,
            source_context,
            ..
        } = self;
        let prompt = match self.kind {
            ExceptionKind::Fix => {
                let production = ProductionQuestion::Exception.instructions();
                format!(
                    r#"You are a software engineer fixing a bug in a codebase.

## Exception Information

**Exception Type:** {exception_type}

**Error Message:**
{message}

**Stack Trace:**
```
{stack_trace}
```{source_context}

## Task

Please analyze the stack trace and fix the exception. Here are the steps to follow:

1. Identify the root cause of the exception from the stack trace
2. Find the relevant source files in the codebase
3. Implement a fix for the issue
4. Make sure your fix handles edge cases appropriately
5. The fix should be minimal and focused - only change what's necessary

## Guidelines

- Do NOT add excessive error handling or logging unless necessary
- Do NOT refactor unrelated code
- Keep the fix simple and targeted
- Preserve existing code style and patterns
- If you cannot determine how to fix the issue, explain why

## Hard Rules — never break these

- NEVER delete or weaken input validation, authentication, authorization,
  payment/plan checks, rate limits, or state-machine invariants to make an
  error stop occurring. If the exception is thrown by an intentional check
  rejecting bad or unauthorized input, that check is working: the correct
  fix is to validate earlier, return a clearer error to the caller, or make
  no change — never to remove the check.
- If the exception reflects invalid END-USER input or an expected denial
  (a 4xx-style condition) rather than a code defect, prefer improving the
  validation and the error message over changing behavior. If no safe code
  change exists, make no changes and explain why.
- NEVER change shared utilities or cross-cutting contracts to suppress a
  single call site's error; fix the call site.
- If the throw site interpolates dynamic values (IDs, emails, domains,
  file paths, request payloads) directly into the exception message,
  rewrite that message to be parameterized: keep the message static and
  move the dynamic values into structured attributes/fields. This keeps
  user data out of error messages and stops the same root cause from
  splintering into many separate exception groups.

{production}

Please proceed with analyzing and fixing this exception."#
                )
            }
            ExceptionKind::RegressionTest => {
                format!(
                    r#"You are a software engineer writing a regression test for a bug in a codebase.

## Exception Information

**Exception Type:** {exception_type}

**Error Message:**
{message}

**Stack Trace:**
```
{stack_trace}
```{source_context}

## Task

Write ONLY a failing regression test that reproduces this exception. Do NOT fix the bug. Here are the steps to follow:

1. Identify from the stack trace which code path raises the exception
2. Discover the repository's existing test framework and conventions (look at existing test files, test directories, package manifests, and CI configuration)
3. Write a single focused test (or a minimal set of tests) that exercises that code path with inputs that trigger this exception
4. Place the test where the repository's conventions say tests for that code belong, following its naming and style exactly

## Requirements

- The test MUST FAIL on the current code, and it must fail for this exception's reason (same exception type / message) — not because of setup mistakes, missing imports, or wrong assertions
- Do NOT modify any production/source code — only add test code
- Do NOT fix the bug, work around it, or weaken the test so it passes
- Do NOT introduce a new test framework or new dependencies — use what the repository already uses
- Name the test so a reader knows it reproduces this production exception
- Add a short comment in the test explaining that it was generated from a production exception observed by OneUptime and that it should start passing once the underlying bug is fixed
- If reproducing the exception requires stubbing external services, keep the stubs minimal and local to the test
- If you cannot write a test that reproduces this exception, explain why and make no changes

Please proceed with writing the failing regression test."#
                )
            }
            ExceptionKind::Handling => {
                let verdict = self
                    .verdict
                    .as_ref()
                    .map(|classification| {
                        format!(r#"
**AI Triage Verdict:** {classification} (this exception was triaged as NOT being a code defect — that is why this task improves its handling instead of "fixing" it)
"#)
                    })
                    .unwrap_or_default();
                format!(
                    r#"You are a software engineer improving how a codebase HANDLES and REPORTS an error. You are explicitly NOT fixing a bug — the error below is believed to be expected behavior (invalid user input, an intentional denial, or an operational condition), and your job is to make the code deal with it better.

## Exception Information

**Exception Type:** {exception_type}
{verdict}
**Error Message:**
{message}

**Stack Trace:**
```
{stack_trace}
```{source_context}

## Task

Locate the throw site from the stack trace and improve the error handling around it. Apply whichever of these apply (and nothing else):

1. **Parameterize the error message.** If the message interpolates dynamic values (IDs, emails, domains, file paths, user-provided values), make the message static and move the dynamic values into structured error fields/attributes or structured logging. This keeps user data out of error text and lets error-tracking group all variants as one issue.
2. **Validate earlier, fail clearer.** If bad input travels deep into the stack before exploding (e.g. a malformed ID reaching the database driver), add validation at the boundary where the input enters, returning a clear, actionable client error (the 4xx-equivalent for this codebase's conventions).
3. **Make the error actionable.** If a caller/end user sees this error, rewrite it to say what was wrong and what to do about it — without echoing the offending value back verbatim.
4. **Mark expected errors as handled in telemetry.** If this codebase records exceptions via OpenTelemetry (or a similar SDK) and this error is expected/operational, record it as handled (e.g. exception.escaped=false, span status set deliberately, or log-level warning instead of an exception event) so it stops being reported as an unhandled production exception.

## Hard Rules — never break these

- Do NOT change business behavior: every input that was accepted before must still be accepted, and every input that was rejected must still be rejected.
- NEVER delete or weaken input validation, authentication, authorization, payment/plan checks, rate limits, or state-machine invariants.
- NEVER change shared utilities or cross-cutting contracts to suppress a single call site's error; work at the call site.
- Do NOT swallow errors: an error that was surfaced must still be surfaced (just better).
- Keep the change minimal and focused; preserve existing code style and patterns.
- If none of the improvements apply, make no changes and explain why.

Please proceed."#
                )
            }
        };
        in_folder(folder, prompt)
    }

    pub(super) fn commit_message(&self) -> String {
        let title = self.title();
        let Self {
            exception_type, id, ..
        } = self;
        match self.kind {
            ExceptionKind::Fix => {
                format!(
                    r#"{title}

This commit fixes an exception detected by OneUptime.

Exception Type: {exception_type}
Exception ID: {id}

Automatically generated by OneUptime AI Agent."#
                )
            }
            ExceptionKind::RegressionTest => {
                format!(
                    r#"{title}

This commit adds a failing regression test that reproduces an exception
detected by OneUptime. It does not fix the underlying bug — the test
should fail until the bug is fixed.

Exception Type: {exception_type}
Exception ID: {id}

Automatically generated by OneUptime AI Agent."#
                )
            }
            ExceptionKind::Handling => {
                format!(
                    r#"{title}

This commit improves how the code handles and reports an expected error
observed by OneUptime. It does not change business behavior.

Exception Type: {exception_type}
Exception ID: {id}

Automatically generated by OneUptime AI Agent."#
                )
            }
        }
    }

    pub(super) fn pull_request_body(&self, summary: &str) -> String {
        let exception_type = md_text(&self.exception_type);
        let message = md_text(&self.message);
        let why = &self.why;
        let service = md_text(self.service.as_deref().unwrap_or("Unknown Service"));
        let stack_trace = md_fenced(&cut(&self.stack_trace, STACK_TRACE_LENGTH));
        match self.kind {
            ExceptionKind::Fix => format!(
                r#"## Exception Fix

{why}This pull request was automatically generated by OneUptime AI Agent to fix an exception.

### Exception Details

**Service:** {service}
**Type:** {exception_type}
**Message (dynamic values and secrets redacted):** {message}

### Stack Trace

{stack_trace}

### Summary of Changes

{summary}

---

> **Review before merging.** The fix is AI-authored: verify it actually addresses the exception before approving. Nothing is merged automatically.

*This PR was automatically generated by [OneUptime AI Agent](https://oneuptime.com)*"#
            ),
            ExceptionKind::RegressionTest => {
                format!(
                    r#"## Regression Test

{why}This pull request was automatically generated by OneUptime AI Agent from a production exception. It adds a **failing regression test** that reproduces the exception — it does **not** fix the underlying bug.

> **This test SHOULD FAIL** on the current code until the underlying bug is fixed. Once the bug is fixed, the test should pass and will guard against the exception regressing.

### Exception Details

**Service:** {service}
**Type:** {exception_type}
**Message (dynamic values and secrets redacted):** {message}

### Stack Trace

{stack_trace}

### Summary of Changes

{summary}

---

> **Review before merging.** Confirm the test reproduces the exception (it should fail on the current code) before approving. Nothing is merged automatically.

*This PR was automatically generated by [OneUptime AI Agent](https://oneuptime.com)*"#
                )
            }
            ExceptionKind::Handling => {
                let verdict = self
                    .verdict
                    .as_ref()
                    .map(|verdict| format!(" (triage verdict: {})", md_code_span(verdict)))
                    .unwrap_or_default();
                format!(
                    r#"## Error Handling Improvement

{why}This pull request was automatically generated by OneUptime AI Agent. The exception below was assessed as **expected behavior rather than a code defect**{verdict}, so this PR improves how the code handles and reports it — parameterized error messages, earlier validation, clearer errors, and/or telemetry hygiene. It does **not** change business behavior.

### Exception Details

**Service:** {service}
**Type:** {exception_type}
**Message (dynamic values and secrets redacted):** {message}

### Stack Trace

{stack_trace}

### Summary of Changes

{summary}

---

> **Review before merging.** Verify the change keeps behavior identical (only handling/reporting should differ) before approving. Nothing is merged automatically.

*This PR was automatically generated by [OneUptime AI Agent](https://oneuptime.com)*"#
                )
            }
        }
    }
}

/// Why the pull request is opened, for a task a finding of OneUptime started, and a link to the
/// exception in OneUptime. Empty when the server says neither.
fn why_section(details: &Value) -> String {
    let found = details
        .get("startedBy")
        .filter(|by| by.is_object())
        .map(|by| {
            found_section(
                &one_line(&non_empty(by.get("finding")).unwrap_or_default()),
                non_empty(by.get("findingUrl")).as_deref(),
                by.get("isStartedByOneUptime").and_then(Value::as_bool) == Some(true),
            )
        });
    let link = details
        .get("exception")
        .and_then(|exception| non_empty(exception.get("url")))
        .and_then(|url| link_address(&url))
        .map(|address| format!("[Open the exception in OneUptime]({address})"));
    found
        .into_iter()
        .chain(link)
        .map(|part| format!("{part}\n\n"))
        .collect()
}

/// Where the trace's lines are in the source files, and the code around them, when the
/// source maps uploaded for the release say so.
fn source_context(exception: &Value) -> String {
    let mut parts = Vec::new();
    let frames: Vec<String> = exception
        .get("resolvedFrames")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|frame| frame.get("resolved").and_then(Value::as_bool) == Some(true))
        .filter_map(resolved_frame)
        .take(MAX_RESOLVED_FRAMES)
        .collect();
    if !frames.is_empty() {
        parts.push(format!(
            "**Source-Map Resolved Frames:**\n{}",
            frames.join("\n")
        ));
    }
    if let Some(code) = non_empty(exception.get("sourceCodeContext")) {
        parts.push(format!(
            "**Source Code Snippets (from source maps):**\n```\n{code}\n```"
        ));
    }
    if parts.is_empty() {
        return String::new();
    }
    format!("\n\n{}", parts.join("\n\n"))
}

/// One line of the trace by its place in the source: "- `src/pay.ts:12:5` in `charge`".
fn resolved_frame(frame: &Value) -> Option<String> {
    let file = non_empty(frame.get("originalFileName"))?;
    let line = number(frame.get("originalLineNumber"))
        .filter(|line| *line > 0)
        .or_else(|| number(frame.get("lineNumber")))
        .unwrap_or_default();
    let column = number(frame.get("originalColumnNumber"))
        .map(|column| format!(":{column}"))
        .unwrap_or_default();
    let function = non_empty(frame.get("originalFunctionName"))
        .or_else(|| non_empty(frame.get("functionName")))
        .filter(|name| name != "<anonymous>")
        .map(|name| format!(" in `{name}`"))
        .unwrap_or_default();
    Some(format!("- `{file}:{line}{column}`{function}"))
}
