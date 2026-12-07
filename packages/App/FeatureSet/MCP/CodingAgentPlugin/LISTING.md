![OneUptime](assets/logo.png)

# OneUptime for coding agents

{{intro}} This plugin gives your coding agent OneUptime's hosted MCP server and eight skills for the moments you reach for OneUptime while you work: instrumenting an app, setting up monitoring, working an incident, scripting OneUptime in CI, and running OneUptime's closed fix-and-verify loop for production exceptions, profile hotspots, deploy regressions and pull request verification.

## What you can do

{{capabilities}}

## Skills

| Skill                            | Use it to                                                                                                                                      |
| -------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------- |
| `add-opentelemetry`              | Add OpenTelemetry to an application and send its traces, metrics and logs to OneUptime.                                                        |
| `set-up-monitoring`              | Create monitors, who is paged, and a status page for a service.                                                                                |
| `investigate-incident`           | Find an active incident, read its logs, exceptions and traces, keep notes on it and resolve it.                                                |
| `use-oneuptime-cli`              | Use the OneUptime CLI in scripts and CI, where no MCP client is available.                                                                     |
| `fix-production-exception`       | Pull curated exception, code-mapping, trace and log context, reproduce with a failing test, fix, open a PR and verify the post-deploy verdict. |
| `optimize-hot-code-from-profile` | Pull continuous profile hotspots and slow traces, benchmark, optimize, open a PR and verify the post-deploy CPU and latency delta.             |
| `triage-deploy-regression`       | Correlate deploys, diffs, AI insights, investigations, anomalies, SLOs and feature flags to decide rollback vs forward fix and verify recovery. |
| `verify-pr-in-production`        | Register and monitor any pull request through merge, deploy and production verification, or subscribe to live SSE/webhook regression wakeups.  |

## Try asking

{{prompts}}

- Add OpenTelemetry to this app and send it to OneUptime.
- Set up a monitor and a status page for this service.
- Add a step to this pipeline that stops the deploy while an incident is open.
- Fix the top production exception for this service and watch the PR in production.
- Find the hottest CPU function from continuous profiles, optimize it, and verify the post-deploy delta.
- Check whether today's deploy caused a regression and help decide whether to roll back or fix forward.

## Requirements

- A OneUptime account. On OneUptime Cloud, connecting an MCP client and using API keys need the Growth plan or higher. The public status page tools need no credential.
- A coding agent that loads plugins and supports sign-in to remote MCP servers, such as Antigravity, Claude Code or Cursor.

## Connect

The plugin adds the MCP server at {{serverUrl}}. There is no key to copy. The first time a tool needs your data, you sign in to OneUptime in your browser, choose the project your agent may work in, and choose read and write or read only. In Claude Code, run `/mcp` and choose **oneuptime** to sign in.

In Antigravity, open **Customizations → Installed**, and under **MCP Servers** choose **Authenticate** next to OneUptime's server.

Your agent can do only what your role in that project allows. You can disconnect it at any time in OneUptime under **Project Settings → AI → MCP Server**.

The plugin connects to OneUptime Cloud at {{serverUrl}}, which lists the curated `core` toolset by default (including flagship SRE intelligence tools and `oneuptime_call_read_tool` for read-only tools across the server). To list all SRE intelligence and closed-loop write tools (such as `watch_pull_request_in_production` and `record_deployment`) directly, connect to `{{serverUrl}}?toolsets=core,sre,closed-loop`. For a self-hosted OneUptime, add `https://your-oneuptime-domain.com/mcp` (or `https://your-oneuptime-domain.com/mcp?toolsets=core,sre,closed-loop`) to your client as an MCP server: the skills work the same way.

## What the plugin runs, sends and fetches

- The plugin holds the address of the MCP server and the skills, which are Markdown. It has no hooks, scripts or bundled programs, and it starts nothing by itself.
- Your client connects to {{serverUrl}}. The tools you approve read and change records in the OneUptime project you signed in to. OneUptime's [privacy policy]({{privacyPolicyURL}}) and [terms]({{termsOfServiceURL}}) apply.
- The skills are instructions for your agent, which asks for your approval as your client is set up to. They can have it install the OpenTelemetry SDK in your project, install the `@oneuptime/cli` package from npm, run `oneuptime` commands, call `https://oneuptime.com/otlp/v1/validate` with `curl` to check an ingestion key, and subscribe to live closed-loop events via `GET /mcp/events` or signed webhooks via `/mcp/webhooks` on your OneUptime server.
- Keys stay with you. The plugin stores no credentials, and the skills tell your agent to keep API keys and ingestion keys in your secret store.

## Support

See the [MCP server documentation]({{homepage}}), or contact [OneUptime support]({{supportURL}}).

## License

Apache-2.0. See `LICENSE`.
