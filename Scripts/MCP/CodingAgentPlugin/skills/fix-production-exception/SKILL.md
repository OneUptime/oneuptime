---
name: fix-production-exception
description: Fix a production exception end to end in OneUptime. Pull curated exception, code-mapping, trace and log context, reproduce with a failing test (Red-to-Green), implement a minimal fix, open a pull request, register it for production verification and monitor the post-deploy verdict. Use when someone asks to fix a production exception, resolve a recurring error from OneUptime, or ship a verified bug fix.
---

# Fix a production exception and verify it in OneUptime

Run OneUptime's closed fix-and-verify loop for a production exception: inspect curated telemetry and source mappings, prove the failure with a local Red-to-Green test, fix the root cause, open a pull request, attach it to OneUptime's production verifier, and confirm the post-deploy verdict.

The person's own instructions come before these steps: where they ask for something else, do what they ask.

## Before you start

- The tools come from the `oneuptime` MCP server. The first time a tool needs an identity, the person signs in to OneUptime in the browser, from the client's MCP or connector settings, picks one project and chooses read and write or read only.
- On OneUptime Cloud, connecting an MCP client and using API keys need the Growth plan or higher. The public status page tools need no credential.
- **Toolsets**: `oneuptime_whoami`, `top_exceptions`, `get_trace`, `log_histogram`, `list_exception_instances` and `oneuptime_call_read_tool` are listed on the default `/mcp` connection. Connect with `?toolsets=core,sre,closed-loop` (or `?toolsets=all`) to list every read and write tool below directly. On a default `/mcp` connection, call read-only tools outside `core` (`find_code_for_exception`, `search_logs`, `get_pull_request_production_verdict`) through `oneuptime_call_read_tool`; write tools (`watch_pull_request_in_production`) require read-and-write access and `?toolsets=core,sre,closed-loop` (or `?toolsets=closed-loop` or `?toolsets=all`) when the client restricts calls to listed tools.
- **Safety guardrails**: You act with the signed-in person's permissions, in one project. Ask before any write — committing, pushing, opening a pull request, or registering a production watch — unless the person already asked you to do it. Never copy raw customer PII, tokens, or secrets from telemetry into tests, source files, commit messages, or pull requests.

## The closed loop

### 1. Confirm the project and access

Call `oneuptime_whoami`. It names the connected project and, for a sign-in, says whether `access` is `read-only` or `read-and-write`. On a read-only connection you can still diagnose and write the local fix, then tell the person that registering the production watch requires reconnecting with read-and-write access.

### 2. Rank active exceptions

Start with `top_exceptions` rather than scanning raw exception rows. It groups exceptions by fingerprint, ranks them by occurrence count, and includes `firstSeenAt`, `lastSeenAt`, releases, and resolved stack locations:

```json top_exceptions
{
  "lastSeenWithinHours": 24,
  "includeResolved": false,
  "limit": 10
}
```

If several exceptions match what the person described, show the top candidates with their occurrence counts, first-seen release, and service, and ask which one to fix. Keep the chosen exception's `id` (passed as `exceptionId`), `fingerprint` (passed as `exceptionFingerprint`), and service ID (`serviceId`).

### 3. Gather code, log and trace context

Bridge directly from the exception to its source files and line numbers with `find_code_for_exception`:

```json find_code_for_exception
{
  "exceptionId": "<exception id>"
}
```

On a default `/mcp` connection without `?toolsets=`, invoke the same read-only tool through `oneuptime_call_read_tool`:

```json oneuptime_call_read_tool
{
  "tool": "find_code_for_exception",
  "arguments": {
    "exceptionId": "<exception id>"
  }
}
```

Next, check onset timing and error volume around the failure window with `log_histogram`:

```json log_histogram
{
  "startTime": "2026-01-01T00:00:00.000Z",
  "endTime": "2026-01-01T06:00:00.000Z",
  "severityTexts": ["Error", "Fatal"],
  "serviceId": "<service id>"
}
```

Pull representative error log lines and a failing `traceId` with `search_logs` (pass `bodySearchText`, `traceId`, `serviceId`, `severityTexts`, and `limit` up to 50):

```json search_logs
{
  "startTime": "2026-01-01T00:00:00.000Z",
  "endTime": "2026-01-01T06:00:00.000Z",
  "severityTexts": ["Error", "Fatal"],
  "serviceId": "<service id>",
  "limit": 20
}
```

Inspect the end-to-end span waterfall of a failing request with `get_trace` (or check individual occurrences with `list_exception_instances` when you need a `traceId` or raw `stackTrace`):

```json get_trace
{
  "traceId": "<trace id>"
}
```

Keep what you measured from telemetry separate from what you infer about the code, and tell the person which is which.

### 4. Reproduce with a failing test first (Red-to-Green)

Read the implicated source files in the local repository and inspect the exact lines named by `find_code_for_exception` and the stack trace.

1. Write a deterministic unit or integration test that triggers the exact exception path using minimal synthetic inputs (never real production secrets or customer data).
2. Run the test **before** changing production code and confirm it fails for the exact same reason seen in production (**Red**).
3. If the exception cannot be reproduced locally (for example, it depends on external state or missing schema context), tell the person what is missing instead of guessing.

### 5. Implement a minimal fix and verify locally (Green)

1. Fix the underlying root cause cleanly. Do not swallow exceptions, silence logs, or relax authentication, authorization, or tenant checks just to hide the error.
2. Re-run the new reproduction test and confirm it passes (**Green**).
3. Run the relevant existing tests, type-check, and linter for the touched files.

### 6. Open a pull request and register it for production verification

Present the root cause, the Red-to-Green test evidence, and the diff to the person. Once they approve, commit, push, and open a pull request on GitHub, GitLab, Forgejo, or Gitea.

Then ask the person before calling `watch_pull_request_in_production` (write tool in the `closed-loop` toolset) so OneUptime automatically watches the pull request through merge, deploy, and post-deploy exception verification:

```json watch_pull_request_in_production
{
  "pullRequestUrl": "https://github.com/org/repo/pull/42",
  "checkType": "Exception",
  "exceptionId": "<exception id>",
  "serviceId": "<service id>",
  "postVerdictComment": true,
  "source": "coding-agent"
}
```

- Pass `pullRequestUrl`, or pass both `codeRepositoryId` and `pullRequestNumber`.
- For `checkType: "Exception"`, pass `exceptionId`, `exceptionFingerprint`, or an exception `insightId`.
- Calling `watch_pull_request_in_production` more than once for the same pull request is idempotent and returns `alreadyRegistered: true`.
- Keep the returned `pullRequestId` for verdict polling.

### 7. Monitor the post-deploy production verdict

Poll `get_pull_request_production_verdict` with `pullRequestId`, `pullRequestUrl`, or both `codeRepositoryId` and `pullRequestNumber`:

```json get_pull_request_production_verdict
{
  "pullRequestId": "<pull request id>"
}
```

- The verdict progresses through `NotStarted` (PR still open), `WaitingForDeploy` (merged, waiting for a deploy change event), and `Watching` (deployed, verification window running) until `isFinal` becomes `true` with `Verified`, `Regressed`, or `Unverifiable`.
- Never tell the person the bug is fixed in production until `status` is `Verified`.
- If `status` is `Regressed`: read `productionSummary` and `verdictCommentUrl`, re-run `top_exceptions` and `log_histogram` after `deployedAt`, and ask the person whether to revert or open a follow-up fix.

## When a tool fails

A failed tool answers with `statusCode`, `details`, and a `suggestion`. Read the suggestion before retrying.

- `402`: the project's billing plan does not allow this action. Do not retry. A project owner can update it under **Project Settings > Billing and Invoices > Billing**.
- A write refused on a read-only connection, or when the server operator set `MCP_READ_ONLY`, cannot be worked around: ask the person to reconnect with read-and-write access or register the watch in OneUptime.
- If a closed-loop write tool is not listed in the client, ask the person to connect to `/mcp?toolsets=core,sre,closed-loop` (or `/mcp?toolsets=all`).
- If `watch_pull_request_in_production` reports that the repository is not connected, the person needs to connect it in OneUptime under **Code** first.
