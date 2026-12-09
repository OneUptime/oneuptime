---
name: verify-pr-in-production
description: Register and monitor any human or coding-agent pull request through merge, deploy and multi-metric production verification in OneUptime. Attach target checks or deploy guardrails, record deployment markers when needed, poll live verdicts and subscribe to live SSE or signed webhook regression wakeups. Use when someone asks to watch a pull request in production, verify a deploy after merge, check a PR's production verdict, or set up live regression wakeups.
---

# Verify a pull request in production with OneUptime

Attach any pull or merge request (opened by a person or a coding agent on GitHub, GitLab, Forgejo, or Gitea) to OneUptime's merge -> deploy -> production verification loop, poll its live verdict, and optionally stream live regression wakeups over SSE or signed webhooks.

The person's own instructions come before these steps: where they ask for something else, do what they ask.

## Before you start

- The tools come from the `oneuptime` MCP server. The first time a tool needs an identity, the person signs in to OneUptime in the browser, from the client's MCP or connector settings, picks one project and chooses read and write or read only.
- On OneUptime Cloud, connecting an MCP client and using API keys need the Growth plan or higher. The public status page tools need no credential.
- **Toolsets**: `oneuptime_whoami`, `recent_changes` and `oneuptime_call_read_tool` are listed on the default `/mcp` connection. Connect with `?toolsets=core,sre,closed-loop` (or `?toolsets=closed-loop` or `?toolsets=all`) to list `watch_pull_request_in_production`, `get_pull_request_production_verdict`, `record_deployment` and `get_ai_outcomes` directly. On a default `/mcp` connection, read-only `get_pull_request_production_verdict` and `get_ai_outcomes` can also run through `oneuptime_call_read_tool`; write tools (`watch_pull_request_in_production`, `record_deployment`) require read-and-write access and `?toolsets=core,sre,closed-loop` (or `?toolsets=closed-loop` or `?toolsets=all`) when the client restricts calls to listed tools.
- **Repository prerequisite**: The pull request's repository must already be connected in OneUptime under **Code**, and registering a watch requires edit access to that repository.
- **Safety guardrails**: You act with the signed-in person's permissions, in one project. Ask before any write — calling `watch_pull_request_in_production`, calling `record_deployment`, or creating or deleting `/mcp/webhooks` subscriptions — unless the person already asked you to do it. Keep API keys and webhook signing secrets in a secret store, never in code or git.

## 1. Confirm the project and choose the verification check

Call `oneuptime_whoami` to confirm the connected project and whether `access` is `read-only` or `read-and-write`.

Choose the `checkType` for `watch_pull_request_in_production` that matches what the pull request changes:

| `checkType` | What it verifies after deploy | Required target fields |
| ----------- | ----------------------------- | ---------------------- |
| `DeployGuardrail` | Error rate, p99 latency, new exceptions, and SLO error-budget burn rate | `serviceId` or `monitorIds` (optional `guardrailWatchHours`, `1` to `168`) |
| `Exception` | Target exception stops recurring | `exceptionId`, `exceptionFingerprint`, or an exception `insightId` |
| `Performance` | Service or span p99 latency improves without regressing | `serviceId` (optional `spanName`) or a performance `insightId` |
| `Profile` | Hot function CPU or memory own-code share drops | `serviceId` and `profileFunction` (optional `profileFileName`, `profileType`), or a profile `insightId` |
| `Recurrence` | Linked incident, alert, or monitor stops recurring | `incidentId`, `alertId`, or `monitorIds` |
| `Telemetry` | Newly added spans or logs arrive in production | `telemetrySignals` (`Spans`, `Logs`) and `telemetryCandidates` (optional `serviceId`) |
| `LogPattern` | Log error, noise, trace-context, or silent-failure fix holds | `logKind` (`ErrorPattern`, `NoisyPattern`, `ErrorLogSpike`, `NoTraceContext`, `SilentFailures`) and matching `serviceId`, `logPattern`, `logSearchText`, or `spanName` |
| `MetricHealth` | Metric cardinality, histogram buckets, missing metrics, or drift fix holds | `metricKind` (`HighCardinalityAttribute`, `HighCardinalityName`, `HistogramBuckets`, `MissingMetrics`, `MissingRequestMetrics`, `MetricDrift`) and matching `serviceId`, `metricName`, `attributeKey`, or `namePattern` |

## 2. Register the pull request

Ask the person for confirmation before calling `watch_pull_request_in_production`. Identify the PR by `pullRequestUrl` (GitHub `/pull/<number>`, GitLab `/-/merge_requests/<number>`, or Forgejo/Gitea `/pulls/<number>`) or by both `codeRepositoryId` and `pullRequestNumber`.

```json watch_pull_request_in_production
{
  "pullRequestUrl": "https://github.com/org/repo/pull/123",
  "checkType": "DeployGuardrail",
  "serviceId": "<service id>",
  "guardrailWatchHours": 4,
  "postVerdictComment": true,
  "source": "coding-agent"
}
```

- Registration is idempotent per pull request: repeating the call returns `alreadyRegistered: true` rather than creating duplicate watches.
- Set `postVerdictComment: true` if the person wants OneUptime to post (and edit in place if status later changes) the terminal verdict comment on the PR.
- Save the returned `pullRequestId` for polling.

## 3. Record the deployment marker (when CI does not send one)

OneUptime advances a merged PR from `WaitingForDeploy` to `Watching` once it records a deployment change event matching the service (and commit SHA or deploy timestamp).

Check `recent_changes` first to see whether CI/CD already recorded the release. If not, ask the person before calling `record_deployment`:

```json record_deployment
{
  "title": "Deploy checkout-api v2.4.1",
  "eventType": "deployment",
  "serviceId": "<service id>",
  "version": "2.4.1",
  "previousVersion": "2.4.0",
  "commitSha": "abc1234def5678",
  "environment": "production",
  "pullRequest": "https://github.com/org/repo/pull/123"
}
```

- `eventType` accepts `deployment`, `config-change`, `scaling`, `rollback`, `feature-flag`, and `custom`.
- Include `commitSha` and `serviceId` (or `serviceName`) so OneUptime links the deploy accurately to the watched PR.

## 4. Poll the live production verdict

Poll `get_pull_request_production_verdict` using `pullRequestId`, `pullRequestUrl`, or both `codeRepositoryId` and `pullRequestNumber`:

```json get_pull_request_production_verdict
{
  "pullRequestUrl": "https://github.com/org/repo/pull/123"
}
```

On a default `/mcp` connection without `?toolsets=`, call the same read-only tool via `oneuptime_call_read_tool`:

```json oneuptime_call_read_tool
{
  "tool": "get_pull_request_production_verdict",
  "arguments": {
    "pullRequestId": "<pull request id>"
  }
}
```

| `status` | `isFinal` | What it means |
| -------- | --------- | ------------- |
| `NotStarted` | `false` | Pull request is still open and has not merged yet |
| `WaitingForDeploy` | `false` | Pull request merged; waiting for a deploy change event |
| `Watching` | `false` | Deploy detected; production verification window is actively running |
| `Verified` | `true` | Target check and deploy guardrails passed in production |
| `Regressed` | `true` | Target check or guardrails regressed; inspect `productionSummary` and `verdictCommentUrl`, then ask the person whether to revert or open a follow-up fix |
| `Unverifiable` | `true` | Insufficient production telemetry arrived during the watch window |

Never claim a PR is verified in production while `isFinal` is `false` or `status` is `Unverifiable`. To inspect 12-week project-wide PR verification outcomes, call `get_ai_outcomes`:

```json get_ai_outcomes
{
  "part": "pullRequestFixes",
  "limit": 10
}
```

## 5. Subscribe to live regression wakeups (SSE and signed webhooks)

For long-running coding agents or CI harnesses that should wake up immediately without tight polling, OneUptime exposes tenant-scoped live event endpoints on the same host (using your OAuth Bearer token or project API key in `x-api-key`). On a self-hosted OneUptime instance, replace `https://oneuptime.com` with your server's base URL.

The closed-loop event types are `fix.regressed`, `fix.verified`, `pr.ci_failed`, `deploy.regressed`, and `insight.code_fault`.

### Live SSE stream (`GET /mcp/events`)

Filter the stream with query parameters `types` (comma-separated event types), `serviceId`, and `codeRepositoryId`:

```bash
curl -N -H "x-api-key: $ONEUPTIME_API_KEY" \
  "https://oneuptime.com/mcp/events?types=fix.regressed,fix.verified,pr.ci_failed,deploy.regressed"
```

Each event arrives as an SSE frame (`id:`, `event:`, `data:`) containing `eventId`, `type`, `timestamp`, `summary`, `details`, and `deepLinkUrl`, with periodic heartbeat comments.

### Signed outbound webhooks (`POST /mcp/webhooks`, `GET /mcp/webhooks`, `DELETE /mcp/webhooks/:id`)

Ask the person before registering or deleting a webhook subscription.

- **`POST /mcp/webhooks`** creates a subscription with JSON body `{ "url": "https://agent.example.com/oneuptime-events", "eventTypes": ["fix.regressed", "fix.verified", "deploy.regressed"] }` (optional `secret` of 16 to 256 characters, `serviceIds`, `codeRepositoryIds`, `enabled`). The server returns `secret` once on creation; store it in your secret store immediately (`GET /mcp/webhooks` omits `secret` and returns `hasSecret: true`).
- **Verify every delivery**: OneUptime signs each webhook request body with HMAC-SHA256 and sends `X-OneUptime-Signature-256` formatted as `sha256=<hex digest>`, along with `X-OneUptime-Event`, `X-OneUptime-Delivery`, and `X-OneUptime-Timestamp`. Verify `X-OneUptime-Signature-256` against the raw request body using constant-time comparison before acting on the payload.
- **`DELETE /mcp/webhooks/:id`** removes a subscription (requires write access and destructive operations allowed on the server).

## When a tool fails

A failed tool answers with `statusCode`, `details`, and a `suggestion`. Read the suggestion before retrying.

- `402`: the project's billing plan does not allow this action. Do not retry. A project owner can update it under **Project Settings > Billing and Invoices > Billing**.
- A write refused on a read-only connection, or when the server operator set `MCP_READ_ONLY` (or disabled `MCP_ALLOW_DESTRUCTIVE` for webhook deletion), cannot be worked around: ask the person to reconnect with read-and-write access or manage it in OneUptime.
- If `watch_pull_request_in_production` or `record_deployment` is not listed, ask the person to connect to `/mcp?toolsets=core,sre,closed-loop` (or `/mcp?toolsets=all`).
- If `watch_pull_request_in_production` reports the repository is not found or permission is denied, verify the repository is connected in OneUptime under **Code** and the signed-in role has repository edit access.
