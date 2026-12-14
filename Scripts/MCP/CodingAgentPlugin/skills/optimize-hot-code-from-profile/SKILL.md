---
name: optimize-hot-code-from-profile
description: Optimize CPU or memory hotspots using OneUptime continuous profiling and distributed traces. Pull profile hotspots, compare profile windows, inspect callers and slow traces, benchmark locally before changing code, open a pull request, and verify the post-deploy latency and CPU delta in production. Use when someone asks to speed up a slow service, reduce CPU or memory usage, investigate a continuous profile hotspot, or optimize a slow endpoint.
---

# Optimize hot code from continuous profiles in OneUptime

Run OneUptime's closed optimization loop: isolate application own-code CPU or memory hotspots, correlate them with slow traces and metric anomalies, benchmark locally before editing, ship a minimal optimization pull request, register it with OneUptime's production verifier, and verify the post-deploy delta.

The person's own instructions come before these steps: where they ask for something else, do what they ask.

## Before you start

- The tools come from the `oneuptime` MCP server. The first time a tool needs an identity, the person signs in to OneUptime in the browser, from the client's MCP or connector settings, picks one project and chooses read and write or read only.
- On OneUptime Cloud, connecting an MCP client and using API keys need the Growth plan or higher. The public status page tools need no credential.
- **Toolsets**: `oneuptime_whoami`, `get_profile_hotspots`, `get_trace`, `baseline_anomaly` and `oneuptime_call_read_tool` are listed on the default `/mcp` connection. Connect with `?toolsets=core,sre,closed-loop` (or `?toolsets=all`) to list every read and write tool below directly. On a default `/mcp` connection, call read-only tools outside `core` (`lookup_context`, `compare_profiles`, `get_profile_function`, `query_traces`, `get_pull_request_production_verdict`) through `oneuptime_call_read_tool`; write tools (`watch_pull_request_in_production`) require read-and-write access and `?toolsets=core,sre,closed-loop` (or `?toolsets=closed-loop` or `?toolsets=all`) when the client restricts calls to listed tools.
- **Safety guardrails**: You act with the signed-in person's permissions, in one project. Ask before any write — committing, pushing, opening a pull request, or registering a production watch — unless the person already asked you to do it. Do not optimize code without a measured hotspot and a local baseline benchmark, and never trade away correctness, error handling, or tenant isolation for speed.

## The closed loop

### 1. Confirm the project and resolve service and metric identifiers

Call `oneuptime_whoami` to verify the connected project and whether `access` is `read-only` or `read-and-write`.

Resolve the target service name to its exact `serviceId` (and exact metric names for anomaly checks with `type: "metricNames"`) using `lookup_context`:

```json lookup_context
{
  "type": "services",
  "nameSearch": "checkout"
}
```

On a default `/mcp` connection without `?toolsets=`, call read-only `sre` tools through `oneuptime_call_read_tool`:

```json oneuptime_call_read_tool
{
  "tool": "lookup_context",
  "arguments": {
    "type": "services",
    "nameSearch": "checkout"
  }
}
```

### 2. Pull continuous profile hotspots

Call `get_profile_hotspots` with `onlyOwnCode: true` so the ranking surfaces functions in the application's own code (ranked by own-code share, including library/runtime time they directly cause) rather than opaque runtime internals:

```json get_profile_hotspots
{
  "serviceId": "<service id>",
  "startTime": "2026-01-01T00:00:00.000Z",
  "endTime": "2026-01-01T01:00:00.000Z",
  "profileType": "cpu",
  "onlyOwnCode": true,
  "limit": 10
}
```

- Use `profileType` matching what the service reports (for example, `cpu`, `wall`, or memory/allocation profile kinds); omit `profileType` to let OneUptime pick the service's default profile kind.
- Record the top candidate's exact `functionName`, `fileName`, line number, self share, and total share.

### 3. Diff profiles, inspect callers and correlate slow traces

Check whether the hotspot grew after a recent deploy or between two time windows using `compare_profiles` (pass `changeTime` + `windowMinutes`, or explicit `beforeStartTime`/`beforeEndTime`/`afterStartTime`/`afterEndTime`):

```json compare_profiles
{
  "serviceId": "<service id>",
  "profileType": "cpu",
  "changeTime": "2026-01-01T00:00:00.000Z",
  "windowMinutes": 60,
  "limit": 8
}
```

Inspect the hottest line, heaviest caller chains, and callees of the chosen function with `get_profile_function` (pass optional `fileName`, `beforeStartTime`, and `beforeEndTime` when comparing two windows):

```json get_profile_function
{
  "functionName": "renderPricingMatrix",
  "serviceId": "<service id>",
  "profileType": "cpu",
  "startTime": "2026-01-01T00:00:00.000Z",
  "endTime": "2026-01-01T01:00:00.000Z"
}
```

Correlate the CPU or memory hotspot with slow end-to-end operations using `query_traces`:

```json query_traces
{
  "serviceId": "<service id>",
  "groupBy": "name",
  "metric": "p99Duration",
  "startTime": "2026-01-01T00:00:00.000Z",
  "endTime": "2026-01-01T01:00:00.000Z",
  "limit": 10
}
```

Drill into a representative slow trace waterfall with `get_trace` (`traceId`) to see whether the bottleneck is repeated sequential calls (N+1), redundant serialization/parsing, lock contention, or excessive allocations.

Quantify whether the service's CPU, memory, or latency metric is anomalous versus its hour-of-week baseline with `baseline_anomaly`:

```json baseline_anomaly
{
  "metricName": "process.cpu.utilization",
  "entityId": "<service id>",
  "sensitivity": "Medium",
  "windowDays": 14
}
```

Separate measured telemetry (shares, p99 durations, anomaly sigma) from hypotheses before touching code.

### 4. Benchmark and cover behavior locally before editing

Read the hot function and its callers in the local repository.

1. Add or verify unit tests covering the function's exact inputs, outputs, and edge cases so behavior cannot drift.
2. Write a repeatable, deterministic local benchmark or timing harness that exercises the hot path at realistic input scale (never using real customer data) and record the **before** numbers (ops/sec, duration, allocations, or query count).
3. Confirm your benchmark actually spends time in the same code path highlighted by `get_profile_function`.

### 5. Optimize cleanly and measure the local delta

1. Make the smallest, clearest optimization that removes the measured bottleneck (for example: eliminating redundant allocations or regex compilations, batching N+1 calls, fixing O(n^2) lookups, or memoizing pure work with bounded caches).
2. Re-run the correctness tests, linter, and type-check.
3. Re-run the benchmark and compare **before vs after** numbers. If the local gain is negligible, reconsider the approach instead of shipping complex code.

### 6. Open a pull request and register a production profile or latency watch

Summarize the profile evidence, trace correlation, local benchmark delta, and diff for the person. Once they approve, open a pull request on GitHub, GitLab, Forgejo, or Gitea.

Then ask the person before calling `watch_pull_request_in_production` (write tool in the `closed-loop` toolset):

- For a profiled function hotspot, use `checkType: "Profile"` with `serviceId`, `profileFunction`, and optional `profileFileName` and `profileType`:

```json watch_pull_request_in_production
{
  "pullRequestUrl": "https://github.com/org/repo/pull/88",
  "checkType": "Profile",
  "serviceId": "<service id>",
  "profileFunction": "renderPricingMatrix",
  "profileFileName": "src/pricing/matrix.ts",
  "profileType": "cpu",
  "postVerdictComment": true,
  "source": "coding-agent"
}
```

- When optimizing a specific span's p99 latency rather than a single profiled function, register `checkType: "Performance"` with `serviceId` and optional `spanName` (or `insightId` if linked to a latency insight).
- Pass `pullRequestUrl`, or pass both `codeRepositoryId` and `pullRequestNumber`. Keep the returned `pullRequestId`.

### 7. Verify the post-deploy latency and CPU delta

Poll `get_pull_request_production_verdict` with `pullRequestId`, `pullRequestUrl`, or both `codeRepositoryId` and `pullRequestNumber`:

```json get_pull_request_production_verdict
{
  "pullRequestId": "<pull request id>"
}
```

- Wait for the lifecycle to advance from `NotStarted` -> `WaitingForDeploy` -> `Watching` until `isFinal` is `true` (`Verified`, `Regressed`, or `Unverifiable`).
- Once deployed (`deployedAt` is populated), you can also re-run `compare_profiles` with `changeTime` set to `deployedAt` and `baseline_anomaly` on the target CPU/latency metric to confirm the own-code share and p99 latency improved without regressing sibling operations.
- Never claim the optimization improved production until `status` is `Verified` (or measured post-deploy metrics confirm it). If `status` is `Regressed`, report `productionSummary` and ask the person whether to revert or iterate.

## When a tool fails

A failed tool answers with `statusCode`, `details`, and a `suggestion`. Read the suggestion before retrying.

- If `get_profile_hotspots` returns no profiles for the service, fall back to `query_traces` + `get_trace` + `baseline_anomaly` and tell the person continuous profiling is not yet ingesting data for that service.
- `402`: the project's billing plan does not allow this action. Do not retry. A project owner can update it under **Project Settings > Billing and Invoices > Billing**.
- A write refused on a read-only connection, or when the server operator set `MCP_READ_ONLY`, requires reconnecting with read-and-write access or registering the watch in OneUptime.
- If a closed-loop write tool is not listed, ask the person to connect to `/mcp?toolsets=core,sre,closed-loop` (or `/mcp?toolsets=all`).
