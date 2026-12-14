---
name: triage-deploy-regression
description: Triage a post-deploy regression in OneUptime. Inspect suspect deploys and shipped diffs, read AI insights and investigations, correlate metric anomalies, exceptions, SLO error budgets and feature flag impact, decide between rollback and forward fix, execute the approved change and verify recovery in production. Use when someone asks whether a recent deploy broke production, asks to triage a release regression, or needs to decide between rolling back and fixing forward.
---

# Triage a deploy regression and verify recovery in OneUptime

Correlate a suspect release with OneUptime's change feed, AI insights, root-cause investigations, SLO burn rates, and feature flag telemetry, help the person choose between disabling a flag, rolling back, or shipping a forward fix, and verify recovery in production.

The person's own instructions come before these steps: where they ask for something else, do what they ask.

## Before you start

- The tools come from the `oneuptime` MCP server. The first time a tool needs an identity, the person signs in to OneUptime in the browser, from the client's MCP or connector settings, picks one project and chooses read and write or read only.
- On OneUptime Cloud, connecting an MCP client and using API keys need the Growth plan or higher. The public status page tools need no credential.
- **Toolsets**: `oneuptime_whoami`, `recent_changes`, `baseline_anomaly`, `top_exceptions` and `oneuptime_call_read_tool` are listed on the default `/mcp` connection. Connect with `?toolsets=core,sre,closed-loop` (or `?toolsets=all`) to list every read and write tool below directly. On a default `/mcp` connection, call read-only tools outside `core` (`get_change_details`, `list_ai_insights`, `get_ai_investigation`, `list_auto_remediation_suggestions`, `query_slos`, `query_feature_flag_impact`, `get_pull_request_production_verdict`, `get_ai_outcomes`) through `oneuptime_call_read_tool`; write tools (`watch_pull_request_in_production`, `record_deployment`, `confirm_or_dismiss_insight`) require read-and-write access and `?toolsets=core,sre,closed-loop` (or `?toolsets=closed-loop` or `?toolsets=all`) when the client restricts calls to listed tools.
- **Safety guardrails**: You act with the signed-in person's permissions, in one project. Ask before any write — never execute a rollback, open a pull request, record a deployment marker, confirm or dismiss an AI insight, or register a production watch without explicit approval from the person. Keep measured telemetry apart from hypotheses.

## The closed loop

### 1. Confirm the project and inspect recent deploys and diffs

Call `oneuptime_whoami` to confirm the connected project and whether `access` is `read-only` or `read-and-write`.

Pull the chronological change feed around the regression window with `recent_changes` (deploys, Kubernetes rollouts, config changes, rollbacks, newly-seen exceptions, monitor flips, and maintenance):

```json recent_changes
{
  "startTime": "2026-01-01T00:00:00.000Z",
  "endTime": "2026-01-01T04:00:00.000Z",
  "serviceId": "<service id>",
  "limitPerSource": 15
}
```

For each suspect deploy returned by `recent_changes`, call `get_change_details` with its `changeId` to inspect the previous/new version, commit SHA, pull requests, authors, and touched files:

```json get_change_details
{
  "changeId": "<change id>"
}
```

On a default `/mcp` connection without `?toolsets=`, call read-only `sre` and `closed-loop` tools through `oneuptime_call_read_tool`:

```json oneuptime_call_read_tool
{
  "tool": "get_change_details",
  "arguments": {
    "changeId": "<change id>"
  }
}
```

### 2. Read existing AI insights and root-cause investigations first

Check whether OneUptime's proactive detectors already filed a `DeployRegression` or `FeatureFlagRegression` insight using `list_ai_insights`:

```json list_ai_insights
{
  "insightType": "DeployRegression",
  "serviceId": "<service id>",
  "lookbackDays": 7,
  "limit": 10
}
```

If an incident or alert fired, call `get_ai_investigation` first (pass exactly one of `incidentId` or `alertId`) before re-deriving root cause from raw telemetry:

```json get_ai_investigation
{
  "incidentId": "<incident id>"
}
```

You can also check `list_auto_remediation_suggestions` (`incidentId` or `alertId`) to see if remediation plans or runbooks were already suggested.

### 3. Correlate blast radius across anomalies, exceptions, SLOs and feature flags

Measure the scope and severity of the regression across all four signals:

- **Exceptions**: Call `top_exceptions` (`lastSeenWithinHours`, `includeResolved: false`, `limit`) and check whether top exceptions carry `firstSeenInRelease` matching the suspect deploy.
- **Metric anomalies**: Call `baseline_anomaly` (`metricName`, `entityId`, `atTime`, `sensitivity`) against the deploy timestamp to distinguish true regressions from normal time-of-week traffic swings.
- **SLO burn rate & deploy freeze**: Call `query_slos` to see which SLOs are `At Risk` or `Budget Exhausted` and whether `deploymentsAllowed` is `false`:

```json query_slos
{
  "sloStatus": "At Risk",
  "limit": 10
}
```

- **Feature flags**: Call `query_feature_flag_impact` to check whether a `feature_flag.*` variant explains the error rate, p99 latency, or exception spike:

```json query_feature_flag_impact
{
  "startTime": "2026-01-01T00:00:00.000Z",
  "endTime": "2026-01-01T04:00:00.000Z",
  "serviceId": "<service id>",
  "onlyRegressions": true,
  "limit": 10
}
```

Compare the touched files from `get_change_details` with the failing stack traces, anomalous metrics, and regressed flag variants. Tell the person clearly what the telemetry proved and what remains inferred.

### 4. Decide: feature flag kill-switch, rollback, or forward fix

Present the options and recommendation clearly to the person and ask them to confirm before acting:

| Path | Choose when | Trade-off |
| ---- | ----------- | --------- |
| **Disable feature flag** | `query_feature_flag_impact` isolates the regression to one flag variant | Fastest mitigation; no redeploy required |
| **Roll back / revert PR** | SLO budget is burning (`At Risk` or `Budget Exhausted`), blast radius is broad, or root cause is not confirmed within minutes | Restores last known good version quickly; check schema/data compatibility first |
| **Forward fix PR** | Root cause is pinpointed in the diff, reproduced with a local Red-to-Green test, and a rollback is unsafe or slower | Fixes the bug directly; requires passing CI and deploy time |

### 5. Execute the approved mitigation and register production verification

- **If opening a revert PR or forward-fix PR**: for a forward fix, write a deterministic failing test first (Red-to-Green) and verify it passes locally. After the person approves and the PR is opened, ask before calling `watch_pull_request_in_production` (`checkType: "DeployGuardrail"` for overall service/SLO guardrails, or `"Exception"` / `"Performance"` / `"Recurrence"` when targeting a specific signal):

```json watch_pull_request_in_production
{
  "pullRequestUrl": "https://github.com/org/repo/pull/105",
  "checkType": "DeployGuardrail",
  "serviceId": "<service id>",
  "insightId": "<insight id>",
  "guardrailWatchHours": 2,
  "postVerdictComment": true,
  "source": "coding-agent"
}
```

- **If performing a manual rollback outside CI deploy hooks**: ask the person before calling `record_deployment` with `eventType: "rollback"` so OneUptime's change feed and post-deploy checks record the exact rollback time and version:

```json record_deployment
{
  "title": "Rollback checkout-api to v2.4.0",
  "eventType": "rollback",
  "serviceId": "<service id>",
  "version": "2.4.0",
  "previousVersion": "2.4.1",
  "environment": "production"
}
```

- **Record insight feedback**: if `list_ai_insights` surfaced a matching (or false-positive) insight, ask the person before calling `confirm_or_dismiss_insight` with `insightId` and `verdict` (`"Confirmed"` or `"Dismissed"`).

### 6. Verify recovery and review outcomes

1. Poll `get_pull_request_production_verdict` with `pullRequestId` or `pullRequestUrl` until `isFinal` is `true` (`Verified`, `Regressed`, or `Unverifiable`).
2. Re-check `baseline_anomaly`, `top_exceptions`, and `query_slos` after the rollback or fix deploys to verify error rates, latency, and burn rates returned to normal.
3. Never declare production recovered until the post-deploy telemetry and verdict confirm it. If `status` is `Regressed`, read `productionSummary` and coordinate the next action with the person.
4. Optionally inspect recent closed-loop verification outcomes across the project with `get_ai_outcomes`:

```json get_ai_outcomes
{
  "part": "pullRequestFixes",
  "outcome": "verified",
  "limit": 10
}
```

## When a tool fails

A failed tool answers with `statusCode`, `details`, and a `suggestion`. Read the suggestion before retrying.

- `402`: the project's billing plan does not allow this action. Do not retry. A project owner can update it under **Project Settings > Billing and Invoices > Billing**.
- A write refused on a read-only connection, or when the server operator set `MCP_READ_ONLY`, requires reconnecting with read-and-write access or completing the action in OneUptime.
- If a closed-loop write tool is not listed, ask the person to connect to `/mcp?toolsets=core,sre,closed-loop` (or `/mcp?toolsets=all`).
