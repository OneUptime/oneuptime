# MCP Server

The OneUptime MCP server lets an AI assistant work with your OneUptime project directly. Connect Claude, Cursor, VS Code with GitHub Copilot or any other client of the Model Context Protocol (MCP), and ask it to look into an incident, query logs and traces, acknowledge an alert or set up a monitor: it calls OneUptime's tools with your permissions, or an API key's.

:::cards
- [Connect a client](#connect-a-client): Give your client the server's address and sign in.
- [Signing In with OneUptime](#signing-in-with-oneuptime): What a connected client may do, and how to disconnect it.
- [Getting Your API Key](#getting-your-api-key): For an agent that runs unattended.
- [Troubleshooting](#troubleshooting): Sign-in, permission and connection problems.
:::

This page is about AI assistants that connect to OneUptime. To let OneUptime AI use the tools of other MCP servers instead, such as AWS's or GitHub's, see [External MCP Servers](/docs/ai/external-mcp-servers).

## How it works

The MCP server is part of every OneUptime instance, at `/mcp` on the same address as the dashboard, and speaks the streamable HTTP transport. There is nothing to install.

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **Self-hosted**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="How a client reaches your project"
flowchart TB
    C["Your MCP<br/>client:<br/>Claude,<br/>Cursor,<br/>VS Code"] -->|"HTTP to /mcp"| M["OneUptime's<br/>MCP server"]
    M --> W{"How does the<br/>client<br/>identify<br/>itself?"}
    W -->|"it signed in"| P["As you,<br/>in the<br/>project<br/>you chose"]
    W -->|"an API key"| K["As the<br/>key, in<br/>the key's<br/>project"]
    W -->|"neither"| U["Public<br/>status<br/>page tools only"]
    P --> A["OneUptime's API,<br/>with exactly those<br/>permissions"]
    K --> A
```

The server is stateless: it issues no session ids, and every request stands on its own, so it works behind load balancers and with several replicas.

## What the tools cover

- **Monitors**: create and configure monitors, check their status and review their history.
- **Incident response**: create, acknowledge and resolve incidents, add internal or public notes, and follow them to resolution.
- **Alerts**: acknowledge and resolve alerts, add notes, and manage alert states and severities.
- **Teams and on-call**: manage teams and on-call policies.
- **Status pages**: manage status pages and post announcements.
- **Scheduled maintenance**: create and manage maintenance events.
- **Telemetry**: query logs, metrics, traces, exceptions, monitor logs, security events and more, read-only.

There are create, get, list, update, delete and count tools for 68 kinds of record, list and count tools for 9 kinds of telemetry, and tools made for incident response. A kind of record with no field you can change once it is made, such as an incident's link to an alert, has no update tool. Read-only tools carry `readOnlyHint` and every tool that changes something carries `destructiveHint`, so a client can run read-only calls on its own and ask you before any change. `openWorldHint` marks the tools that reach past your project: the public status page tools; the changes that are shown on a status page and sent to its subscribers, such as a new incident, a change of its state or a public note; invitations, which are emailed to people who need not be in your project yet; and the tools that make or change a monitor, a data store or a BI tool, since OneUptime then reaches the address you give it. A failed tool call comes back as a tool result (`isError: true`) with a `statusCode`, the details and a suggestion, not as an MCP protocol error, so the agent can read the failure and correct itself. By default, `tools/list` returns the curated `core` toolset (up to 60 tools) so IDE clients stay within their tool limits; append `?toolsets=core,incidents,monitors,telemetry` or `?toolsets=all` to choose which tool groups are listed. Date and color fields accept plain ISO-8601 strings (`"2026-07-04T00:00:00Z"`) and hex colors (`"#ff0000"`) as well as typed objects.

## Before you begin

- A OneUptime instance: OneUptime Cloud or self-hosted.
- An MCP client, such as Claude Code, Claude, VS Code with GitHub Copilot or Cursor.
- A OneUptime account to sign in with, or a OneUptime API key for an agent that runs unattended. The public status page tools need neither.
- On OneUptime Cloud, the Growth plan or higher: connecting an MCP client is available on the same plans as API keys.

## Connect a client

Give the client the server's address and nothing else. The first time it needs your data, it opens OneUptime in your browser for you to sign in (see [Signing In with OneUptime](#signing-in-with-oneuptime)). On a self-hosted instance, use `https://your-oneuptime-domain.com/mcp` in place of `https://oneuptime.com/mcp`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
Then run `/mcp` inside Claude Code and choose **oneuptime** to sign in.
@tab Claude
In Claude, open **Customize → Connectors**, choose **Add custom connector**, and enter `https://oneuptime.com/mcp`. Claude asks you to sign in to OneUptime the first time it needs your data.
@tab VS Code
Add this to your MCP configuration (see [VS Code with GitHub Copilot](#vs-code-with-github-copilot) for where it lives). VS Code opens OneUptime for you to sign in when you start the server:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab ChatGPT
In ChatGPT, open Settings > Apps & Connectors, choose Create, and enter `https://oneuptime.com/mcp`. ChatGPT asks you to sign in to OneUptime the first time it needs your data.
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
Then run `codex mcp login oneuptime` to sign in.
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp"
    }
  }
}
```
:::

Any other client that supports MCP authorization works the same way: give it the address and it discovers everything else. See [Signing In (OAuth 2.1)](#signing-in-oauth-21) for the protocol.

The dashboard has these steps too, with your instance's address filled in: **Project Settings → AI → MCP Server**. And from any resource (a monitor, an incident, a status page, and so on), expand **Developer** in its side menu and choose **AI Assistants**: that page also suggests prompts that name the resource and its ID, so the assistant finds it straight away. For a resource the MCP server has no tools for yet, such as a monitor group, the page shows how an assistant that can run commands can work with it through the REST API instead.

## Signing In with OneUptime

The simplest way to connect is to give your MCP client the server's address and nothing else. The first time the client needs your data, it opens a OneUptime page in your browser:

:::steps
1. Sign in to OneUptime, if you are not signed in already.
2. Choose the project the client should work in.
3. Choose **Read and write**, or **Read only**.
4. Click **Authorize**.
:::

The client then acts as you in that project. There is no API key to create, copy or rotate, and nothing secret is stored in a configuration file.

What a connected client can do:

- **It has your permissions, and never more.** Whatever your teams allow you to do in the project is what the client can do. If your role changes or you leave the project, that applies to the client's very next request. Leaving the project also disconnects the client: its authorization is deleted, and you connect it again if you rejoin.
- **Read only means read only.** A client authorized as read only can use the `get_`, `list_` and `count_` tools. Tools that create, update, delete, acknowledge or resolve are refused, by the MCP server and by the OneUptime API behind it. You can never give a client more access than it asked for.
- **It is for one project.** To use a second project, connect the client again and choose that project.
- **It works only through the MCP server.** The client's access token is accepted by the MCP endpoint and nowhere else. It cannot be used to call the OneUptime REST API directly.
- **Instance administrators get no special treatment.** A client connected by a master admin has what that person's teams grant in the project, not instance-wide access.

### Managing Connected Clients

Every client connected by signing in is listed on **Project Settings → AI → MCP Server**, under **Connected MCP Clients**, with who connected it, what it may do and when it was last used. You see the clients you connected; Project Owners and Project Admins see everyone's.

Click **Disconnect** to sign a client out. It stops working at once.

A client stays connected for as long as it is used. One that has not been used for 30 days has to sign in again.

### Controlling Who Can Connect Clients

Every project member can connect an MCP client by default. To stop the members of a team from doing so, open the team's **Permissions** page, open **More settings** at the bottom, and add the **Authorize MCP Client** permission under **Block Permissions**. Clients those members already connected stop working at once.

If the project requires single sign-on, sign in to the project with SSO in your browser before you authorize a client. The client's connection lasts as long as that SSO sign-in does; when it lapses, or the SSO provider you signed in with is turned off or deleted, connect the client again.

On OneUptime Cloud, connecting an MCP client is available on the same plans as API keys (Growth and above).

On the Enterprise Edition, every change a connected client makes is recorded in the audit log under the person who connected it, with the name of the client. Changes made with an API key show the name of the key.

## Getting Your API Key

Use an API key for an agent that runs unattended, such as a scheduled job or a CI pipeline, where nobody is there to sign in.

:::steps
### Create the key

Go to **Project Settings → Advanced → API Keys** and click **Create API Key**. Give it a name, such as "MCP Server".

### Choose what it may do

Under **Access**, pick **Viewer** for an agent that only reads, or **Project Admin** for one that also creates, updates and deletes (see [API Key Permissions](#api-key-permissions)).

### Copy the key

Click **Create API Key**. OneUptime shows the key once, in the **Copy Your API Key** dialog: copy it before you press **Done**.
:::

API keys belong to one project: the MCP server takes the project from the key, so create tools never need a `projectId` argument.

> [!WARNING]
> Never give an AI agent a master key. A OneUptime master API key is also accepted on this header and grants admin access to the whole instance. Always use a project API key with the least the agent needs: a read-only key is enough for every `get_`, `list_` and `count_` tool.

## Connecting with an API key

Send the key in the `x-api-key` header. A request that carries an API key is never asked to sign in. On a self-hosted instance, use your own domain in place of `oneuptime.com`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
Add this to `claude_desktop_config.json`, in `~/Library/Application Support/Claude/` on macOS, `%APPDATA%\Claude\` on Windows or `~/.config/Claude/` on Linux:
```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab VS Code
The input variable with `"password": true` asks for the key when the server starts, rather than keeping it in plain text:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "${input:oneuptime-api-key}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "oneuptime-api-key",
      "description": "OneUptime API Key",
      "password": true
    }
  ]
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab ChatGPT
```json
{
  "url": "https://oneuptime.com/mcp",
  "headers": {
    "x-api-key": "your-api-key-here"
  }
}
```
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
:::

## VS Code with GitHub Copilot

VS Code 1.99 and later supports MCP servers natively in GitHub Copilot Chat.

:::steps
### Check what you need

VS Code 1.99 or later, with the GitHub Copilot extension installed and signed in, and GitHub Copilot Chat turned on.

### Open the MCP configuration

Press `Ctrl+Shift+P` (`Cmd+Shift+P` on macOS), type "MCP: Open User Configuration" and press Enter. It opens, or creates, the `mcp.json` file. For one workspace only, create `.vscode/mcp.json` in it instead.

### Add OneUptime

Paste the VS Code configuration above: the one with no key to sign in, or the one with an API key.

### Start the server

Press `Ctrl+Shift+P` (`Cmd+Shift+P` on macOS), type "MCP: List Servers", and choose **oneuptime** to start it. VS Code asks you to trust the server the first time, then to sign in or to enter your API key.

### Ask Copilot

Open GitHub Copilot Chat in agent mode and ask, for example, "What monitors do I have in OneUptime?", "Show me recent incidents" or "Create a new monitor for https://example.com".
:::

## Authentication

The MCP server works in three ways.

### Public Tools (No Authentication Required)

Without an API key or a sign-in, a client can use the public tools:

- **`oneuptime_help`**: help and guidance about OneUptime's MCP tools
- **`oneuptime_list_resources`**: the resources and what you can do with each
- **`oneuptime_describe_resource`**: a resource's fields, and how to filter, sort and select on them
- **`search_docs`**: search OneUptime's built-in documentation
- **`read_docs`**: read a documentation page in full Markdown
- **`get_public_status_page_overview`**: the overview of a public status page
- **`get_public_status_page_incidents`**: the incidents of a public status page
- **`get_public_status_page_scheduled_maintenance`**: its maintenance events
- **`get_public_status_page_announcements`**: its announcements

The public status page tools take a status page's ID (a UUID) or its domain name. To use only these, connect with the address and no credentials:

```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```

A status page's owners can turn MCP access off for that page: on the status page, open **Sharing & Reports** in the **Advanced** section of its side menu, open the **MCP** tab, and switch off **Enable MCP Server**. The switch saves as soon as it is flipped. MCP access is on by default. While it is off, the four `get_public_status_page_*` tools return an error for that status page; the status page website, its RSS feed and its public JSON API are unaffected, and the status page tools that need sign-in (`get_status_page`, `list_status_pages` and so on) keep working for the page's own project.

### Signing In (OAuth 2.1)

Every other tool needs to know who is calling. A client that sends no credentials and calls one of them gets `401 Unauthorized` with a `WWW-Authenticate` header that points at the server's protected resource metadata. That is the signal an MCP client acts on to sign you in; `initialize`, `tools/list` and the public tools never ask for it.

The server implements the [MCP authorization specification](https://modelcontextprotocol.io/specification/latest/basic/authorization):

- **Flow**: OAuth 2.1 authorization code with PKCE (`S256` only). Access tokens are sent as `Authorization: Bearer`.
- **Discovery**: protected resource metadata (RFC 9728) and authorization server metadata (RFC 8414). The issuer and the resource are both `https://<host>/mcp`.
- **Client identity**: a Client ID Metadata Document (the client ID is an `https` URL the server fetches), or Dynamic Client Registration (RFC 7591). No client has to be registered by an administrator.
- **Scopes**: `mcp:read` for the `get_`, `list_` and `count_` tools; `mcp:write` adds every tool that changes something, and includes `mcp:read`. A read-only token that calls a write tool gets `403` with `error="insufficient_scope"`.
- **Token lifetimes**: an access token lasts one hour. A refresh token lasts 30 days and is replaced every time it is used; using a refresh token that was already replaced ends the connection.
- **Resource indicators** (RFC 8707): a token is issued for `https://<host>/mcp` and is not accepted anywhere else.
- **Revocation** (RFC 7009): revoking either token ends the connection.

### API Key

An agent that runs unattended sends a OneUptime API key in one of these headers:

- `x-api-key`: your OneUptime API key
- `Authorization`: a bearer token with your API key (e.g. `Bearer your-api-key-here`)

The `Bearer` scheme is case-insensitive. A request that carries an API key is never asked to sign in.

On OneUptime Cloud, API keys work only while the project is on **Growth** or above. Below it, every tool that needs the key answers `402` with a message that names the plan, and the agent is told not to retry. Nothing is deleted: the key works again as it is once the project is back on Growth, with nothing to reconnect. A client connected by signing in acts as a person and keeps working ([API keys and SCIM below their plan](/docs/api-reference/api-reference#api-keys-and-scim-below-their-plan)).

## Available Endpoints

| Endpoint | Method | Description |
| --- | --- | --- |
| `/mcp` | POST | JSON-RPC requests for tool calls and other operations |
| `/mcp` | GET | Without an SSE `Accept` header: a short JSON description of the server. With one: `405`, because the stateless server offers no standalone SSE stream (clients that follow the specification carry on without it) |
| `/mcp` | DELETE | Does nothing: the server is stateless, so there is no session to end |
| `/mcp/health` | GET | Health check |
| `/mcp/tools` | GET | The list of tools, as plain REST |

MCP clients that sign in also use the OAuth endpoints below. A client finds them by itself; they are listed for people who write a client or set up a proxy.

| Endpoint | Method | Description |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | Protected resource metadata (RFC 9728). Also at `/.well-known/oauth-protected-resource/mcp` |
| `/.well-known/oauth-authorization-server/mcp` | GET | Authorization server metadata (RFC 8414). Also at `/mcp/.well-known/oauth-authorization-server` |
| `/mcp/oauth/authorize` | GET | Authorization endpoint: where the client sends your browser to sign in |
| `/mcp/oauth/token` | POST | Token endpoint: exchanges an authorization code or a refresh token |
| `/mcp/oauth/register` | POST | Dynamic Client Registration (RFC 7591) |
| `/mcp/oauth/revoke` | POST | Token revocation (RFC 7009) |

To check that the server runs, and to list its tools:

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))

Every other tool this page names works.

## Tools for incident response

Beside the tools for each kind of record, the server has tools made for responding to incidents and alerts:

- **`acknowledge_incident`** / **`resolve_incident`**: move an incident to the project's Acknowledged or Resolved state, as the dashboard's button does
- **`acknowledge_alert`** / **`resolve_alert`**: the same for alerts
- **`add_incident_note`**: add a note to an incident with `visibility: "internal"` (only the people who can see the incident, the default) or `visibility: "public"` (posted to the status page). Markdown is supported
- **`add_alert_note`**: add an internal note to an alert

A typical loop: `list_incidents` → `acknowledge_incident` → investigate with `list_logs` → `add_incident_note` (public) → `resolve_incident`.

The **`oneuptime_whoami`** tool returns the project your credentials belong to (its ID and name). For a client that signed in, it also says who it is signed in as and whether it may make changes. It is a good first call for an agent to find its bearings, and since create tools take `projectId` from the credentials, the agent never has to pass a project ID.

The **`get_setup_health`** tool checks what is misconfigured or missing in the project (monitors with no on-call policy, unverified notification methods, disconnected probes, status pages without monitors) and returns the recommended fix for each finding. It changes nothing. It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

The **`oneuptime_call_read_tool`** tool runs any project read-only tool discovered through `oneuptime_list_resources` — such as `list_security_events`, `get_runbook` or `get_data_table_lineage` — even when it is not listed directly in the default `core` toolset. Pass `tool` and an optional `arguments` object. It changes nothing and refuses write tools; connect with `?toolsets=all` or a domain toolset to call write tools outside `core`.

The **`get_data_table_freshness`** tool tells an agent whether a table Data Observability watches is fresh, before it uses the data: fresh or late by the table's own rhythm, when it last changed, its open alerts, and how the latest run of each pipeline that writes it went. Pass `table` as `schema.table`, the table's name alone, or its ID. It changes nothing.

The **`get_data_table_lineage`** tool tells an agent what a watched table is built from and what is built from it, before it changes the table or trusts its data: the tables upstream and downstream that are late, dropped, have open alerts or whose pipeline failed its last run, nearest first, with how many steps away each is, then the rest, the pipelines that load its sources from outside and the BI dashboards built on it. It goes three steps each way, or up to five with `depth`. Pass `table` as for `get_data_table_freshness`. It changes nothing.

The **`oneuptime_move_in_list`** tool moves a row of an ordered list, such as an incident severity, an incident state or a monitor status, to another row's place, as dragging it in the dashboard does: the rows in between step one place, and it answers with each row whose number changed. Pass `resource` (such as `Incident Severity`), the row's `id` and `placeOfId`, the ID of the row whose place it takes. Writing a row's number with its `update_` tool places only that row, beside any row that already has that number.

## Tools for investigating

These tools find out what happened in your project, from its telemetry, its infrastructure, its incidents and alerts, its monitors and SLOs, and the people who were paged. They change nothing, so a read-only connection can use them too:

- **`lookup_context`**: the project's services, its metric names and the attributes its telemetry carries, so the other tools are called with exact names
- **`search_logs`** / **`log_histogram`**: the log lines that match, and how many there are of each severity over time
- **`get_trace`** / **`query_traces`**: one trace's spans as a tree, and how long operations take and how often they fail
- **`query_metrics`**: a metric over time, as one number or as one series for each value of an attribute
- **`baseline_anomaly`**: whether a metric is normal for this hour of the week, judged by its earlier weeks
- **`top_exceptions`**: the open exceptions seen most, when each was first and last seen, and where in the code it happened
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: where a profiled service spends its CPU time or memory, what took more of it after a change, and one function's part of it
- **`recent_changes`**: deploys, changes in connected cloud accounts, new exceptions, monitors that went down or up, and maintenance, in one list, the newest first
- **`get_change_details`**: one change from `recent_changes`, by its `changeId`: its service, version, commit and environment, and for a deploy whose commit is in a repository connected to OneUptime on GitHub, GitLab, Forgejo or Gitea that you can read, the commits it shipped since the service's previous deploy, with their pull or merge requests and the files they touched
- **`query_feature_flag_impact`**: whether a variant of a feature flag your telemetry names (OpenTelemetry `feature_flag.*`) did worse than the flag's baseline: its span error rate, p99 latency, exceptions per span and RUM sessions with an error, the regressions first
- **`find_code_for_exception`**: for an exception from `top_exceptions`, the repository connected to OneUptime its code is in and the files and lines its stack trace names, each with whether `read_code_file` opens it
- **`search_code`** / **`read_code_file`**: the file paths of a repository connected to OneUptime that match a part of their name, and a file's lines, numbered, on its main branch, another branch or a commit, with values that look like secrets or personal data hidden
- **`query_incidents`** / **`query_alerts`**: the open ones, or the latest, with their state, severity and owners; or one of them in full, by its ID
- **`search_incidents`** / **`search_alerts`**: past ones that say what happened, in any words, the closest first
- **`get_incident_timeline`** / **`get_alert_timeline`**: what was done about one of them, when and by whom: its state changes, notes and feed
- **`get_ai_investigation`**: what OneUptime AI's investigation of one of them found: the root cause analysis it posted to the timeline, how its latest runs went, or why none has run yet
- **`query_monitors`**: the monitors with their status, what is broken first, or one of them with its owners and when its status last changed
- **`query_slos`**: the SLOs with how they did at their last evaluation, or one of them with its rules and its error budget policy
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: whom each on-call policy pages, who is on call now, and the pages that were sent and who acknowledged them. Who was notified is each person's own to read, so signed in you see whether you were, and an API key is refused `query_on_call_pages`
- **`query_runbooks`**: the runbooks, or one of them with what each step does and how its latest runs went
- **`query_rum_applications`** / **`query_rum_web_vitals`**: the applications people use and whether data comes from each, and how quickly the pages of one show, against the time before
- **`query_ai_insights`**: the early warnings OneUptime AI found in the telemetry (new or spiking exceptions, error-log spikes, slower traces, drifting metrics), the latest first, with how each was triaged; or one of them with its evidence
- **`list_ai_insights`**: the same insights as the closed-loop toolset lists them: by severity, type and verdict too, with the AI runs that triaged and fixed each and a link to each, or one of them with its evidence
- **`list_auto_remediation_suggestions`**: the fixes OneUptime AI proposed for the incidents and alerts you can see, the latest first: each with its runbook or command plan, why AI proposed it, whether it ran and whether the fix held. By incident, alert, status or verification
- **`list_code_tasks`**: what people and OneUptime asked AI to do in the code of the repositories you can read, the latest first, as **Code** lists it: each request's state, its latest reply, its pull request and the lines it changed. In one repository, by state, title or number, or the pull requests' production reviews
- **`get_ai_outcomes`**: what OneUptime AI's work came to over the last twelve weeks, as **AI** > **Results** shows it: the pages it kept from waking people, the fixes production verified, the root causes people confirmed, what it did for Data Security and the leaks caught before they merged, week by week. With `part` and `outcome`, the records one of those numbers counts
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: the infrastructure the project watches (hosts, clusters, Docker and Podman hosts, virtualization and storage, databases, network devices, serverless functions, IoT fleets and cloud resources) and when each was last seen, and one resource's metrics, log volume or operations
- **`query_containers`**: the containers of a Docker or Podman host: those that stopped reporting first, then the ones that use the most CPU or memory, or restart most
- **`search_security_events`** / **`security_event_summary`**: what was done, by whom and to what, and how many events there were of each class and severity. These two name addresses and people, which every other tool's answer leaves out

A tool reads what the API key or the person signed in may read in the dashboard, and nothing more. Its answer leaves out secrets, and personal data but for the security events', and links to the dashboard page that shows the same. To list them all, connect with `?toolsets=sre`.

The **`confirm_or_dismiss_insight`** tool does what the **Confirm** and **Dismiss** buttons of an insight do: `verdict: "Confirmed"` says the finding was worth raising, and `verdict: "Dismissed"` says it was not and closes the insight. Confirming a dismissed insight opens it again. Your answers tell OneUptime which of its findings help. It changes the insight, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`start_code_task`** tool asks AI to work in a repository, as the request box in **Code** does: `message` says what to investigate or fix, and an `incidentId`, `alertId` or `aiInsightId` gives it what you are looking at. It is held to what asking in **Code** is held to: the project's plan, permission to edit the repository, AI switched on in the project, the repository's connection, an LLM provider, the day's limits and a Runner online. The task starts from the repository's main branch, or from `baseBranch`, and opens a pull request when it changes code; `list_code_tasks` shows how it goes. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`watch_pull_request_in_production`** tool asks OneUptime to follow a pull request it did not open, a person's or another agent's, through its merge and deploy to a production verdict: `pullRequestUrl`, or `codeRepositoryId` and `pullRequestNumber`, names it, and `checkType` says what production must show, such as an exception that stops or a span that gets faster. The **`get_pull_request_production_verdict`** tool reads where a followed pull request stands: not started, waiting for its deploy, watching, verified, regressed or unverifiable, with what was deployed and when. Watching a pull request changes what OneUptime follows, so a read-only connection can only read verdicts.

The **`trigger_runbook`** tool starts a run of a runbook, as **Run** on its page does: `runbookId` names it, an `incidentId`, `alertId` or `scheduledMaintenanceId` links the run to what it is about, and `inputs` gives its steps their values. It is held to what starting a run in the dashboard is held to: permission to run runbooks, a grant whose labels reach the runbook, an incident, alert or maintenance event you can read, and for a private incident or alert, its owners. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

The **`trigger_workflow`** tool runs a workflow, as **Run Workflow** in its Builder does: `workflowId` names it, `data` gives its trigger what to run with, `isDryRun` runs it without the steps that change things, and `failOnUnresolvedReferences` stops it on a `{{...}}` reference that resolves to nothing. A workflow whose trigger acts on a record takes the record by its number, such as `INC-8`, or by its ID. It is held to what running a workflow in the dashboard is held to: permission to run workflows, a grant whose labels reach the workflow, and the permissions the workflow runs with. A workflow that is off runs only when a person starts it, as a test run, so an API key cannot start one. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

## Tools for setting things up

The server also has Ask AI's setup actions, one call each: what you set up, rather than one record at a time. Each makes the records Ask AI and the guided setups make for the same answers, with the same checks:

- **`set_up_website_monitoring`**: a website or API monitor for an address, which opens an incident when the address does not answer or answers with an error. You own it, and an address a monitor already checks gets no second one
- **`set_up_service_monitor`**: one of the monitors the telemetry guided setup recommends for a service that sends telemetry, for failing requests, slow requests, unhandled exceptions or a spike in error logs. It opens an alert for your team, and a monitor the service has already gets no second one
- **`set_up_paging`**: in a project that pages nobody yet, its first on-call policy, which pages you and the people and teams you name for every new incident and alert
- **`add_to_on_call_policy`**: members and teams added to an on-call policy the project has, at one of its levels or as a new level that pages them when nobody acknowledges. Someone a level pages already is not added twice. Someone invited who has not joined yet is added by the address they were invited at, and paged once they join. An address with no invitation to the project is not added
- **`invite_people`**: people invited to the project by email. Each of them gets an invitation email in your name, and an address in the project already is not invited again. They are paged only once they join, and `add_to_on_call_policy` can add them to an on-call policy by their address before that
- **`set_how_to_reach_me`**: how pages reach you, such as a text at once and a call after five minutes. It replaces your How to Reach Me, and uses only the methods you have verified. An SMS or call number an admin added for you counts as verified here where your server pages it before you verify it
- **`publish_status_page`**: a public status page that shows the monitors you name
- **`add_monitors_to_status_page`**: monitors put on a status page the project has
- **`who_is_told`**: who is told when a monitor goes down, and what would stop them being reached. It changes nothing

They act as you, signed in with OAuth: a project API key cannot use the eight that make something. Your client asks you before each of them, and its answer says what was made. What is missing, such as a permission, an address or room in the plan, is said before anything is made.

## Tools for Data Security

The server also has [Ask AI's Data Security actions](/docs/data-security/integrations#ask-ai), one call each. Each makes the very change its button makes in Data Security, as you and with your permissions, after the same checks:

- **`query_data_security_proposals`**: what OneUptime AI proposes, waiting for a person, riskiest first. With `which: "data-types"`, the data types it found that scans do not look for yet: each one's name, category and sensitivity, how it was proven, and the stores and fields it is in, never a value. It changes nothing
- **`draft_data_security_rule`**: a residency, owner or label rule drafted from a sentence, such as "EU personal data must stay in the EU", with the stores it matches today. It changes nothing
- **`scrub_data_security_finding`**: **Scrub It** on a finding in telemetry
- **`judge_data_security_finding`**: **Confirm**, or **Not Sensitive** with a reason, and the same for the findings like it
- **`change_data_security_issue`**: **Reopen**, **Assign**, **Accept Risk** or **Not an Issue**
- **`set_data_store_owners`**: a store's owners, added or removed
- **`save_data_security_rule`**: a rule `draft_data_security_rule` drafted
- **`respond_on_data_store`**: a response action through the store's cloud connection, such as **Block Public Access**
- **`fix_data_security_issue_with_ai`**: **Fix with AI**, a pull request for someone to review and merge
- **`decide_data_security_proposal`**: **Approve** or **Dismiss** on a proposal

Ask AI asks a person before some of these in every mode, on a card that says what changes, what stops working and what it costs: responding on a store, **Not Sensitive**, **Accept Risk**, **Not an Issue**, changing a store's owners, saving a rule, deciding a proposal, a scrub that something reads, and **Confirm** in a project that pages someone for a Critical issue. This server cannot show you that card, so it refuses those, says why, and names the page in OneUptime where you make the change. Nothing is ever run without it.

The create, update and delete tools are held to the same, for a client signed in with OAuth and for an API key alike, whatever its permissions: a write that makes one of those changes is refused in the same words, with the same page. `update_data_security_issue` does not set `status` to `Accepted` or `Not an issue`, `update_data_store_finding` does not turn on `isSuppressed`, nor `isConfirmed` where a Critical issue pages someone, and `create_residency_rule` saves no rule. Nor do they make what OneUptime AI asks a person before whatever its rules say: a data type turned off in `disabledDataTypeIds`, a place left out of a store's scans in `scanExclusions`, or a security playbook step that contains a threat, or responds on a data store, with nobody's approval. And `update_label` does not rename a label that says production, such as `Production` or `env: prod`, to a name that does not, nor does `delete_label` delete one: such a label keeps the cloud resources it is on from off-hours schedules and from AI rules that act without asking, and the refusal names **Project Settings → Basic → Labels**, where you make the change.

Every other write is made as before: an issue reopened, assigned or resolved, a finding made sensitive again, a rule renamed or turned off, a data type turned back on, any other label renamed or deleted. `oneuptime_describe_resource` says which writes of a resource are refused, and the agent is told not to retry one, nor to make it another way.

The others act as you, signed in with OAuth: a project API key cannot use them, and uses only the two that change nothing. On a self-hosted server, `MCP_READ_ONLY=true` leaves only the tools that change nothing, and `MCP_ALLOW_DESTRUCTIVE=false` refuses removing a store's owners, which deletes them.

## Querying Telemetry

Logs, metrics, traces (spans), exceptions, monitor logs and the other kinds of telemetry come as read-only `list_` and `count_` tools (`list_logs`, `list_metrics`, `list_spans`, `list_exception_instances`, `list_monitor_logs` and their `count_` twins). Telemetry arrives through OpenTelemetry, so there are no create tools.

Always query telemetry with a time range. A query field takes a value, or an operator object:

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

The operators are `EqualTo`, `NotEqual`, `IsNull`, `NotNull`, `EqualToOrNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`, `Search` and `Includes`. Sort values are `"ASC"` or `"DESC"`.

The `list_` and `count_` tools take any field, which keeps the list of tools small enough for a client to load at once. To see a resource's fields, what each one means and which operators it takes, an agent calls `oneuptime_describe_resource` with the resource or one of its tools, such as `Incident` or `list_incidents`.

The other `list_` tools, of incidents, monitors and every other kind of record, sort the way the API does: a field takes a direction, or `{ "direction": "DESC", "nulls": "LAST" }` to put the records with no value in it last, and a relation of one record sorts by a field of the record it names, as in `{ "incidentSeverity": { "order": "ASC" } }`. `oneuptime_describe_resource` marks each such relation `sort`, and names the fields it sorts by under `sortBy`.

## Field Selection and Pagination

`get_` and `list_` tools take an optional `select` array of field names. By default every readable field comes back except the heavy ones (JSON, very long text and HTML columns), which must be asked for in `select`. A state, a status or a severity comes back with its name beside its ID: an incident's `currentIncidentState` as `{"_id": ..., "name": "Resolved", "isResolvedState": true}`, its `incidentSeverity` with its `name`, an alert's state and severity the same way, and a monitor's `currentMonitorStatus` with whether it is operational or offline. So an agent can tell which incidents are still open, and how severe each one is, from `list_incidents` alone.

List tools page with `limit` (10 by default, 100 at most) and `skip`, and every list answer says exactly what it returned:

```json
{
  "returnedCount": 10,
  "totalCount": 42,
  "skip": 0,
  "limit": 10,
  "hasMore": true,
  "data": ["..."]
}
```

## Usage Examples

### Everyday questions

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### Monitors and incidents

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### Status pages

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### Public Status Page Queries (No API Key Required)

These work without credentials, with the public status page tools alone:

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### Several steps at once

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## API Key Permissions

| What the agent does | Pick under **Access** |
| --- | --- |
| Only reads | **Viewer**, or add read permissions on the key's page |
| Also creates, updates and deletes | **Project Admin**, or add the Project Admin role on the key's page |

Give each key the least it needs, rotate keys regularly, keep a separate key for each environment, and watch what each key does in OneUptime.

## Self-Hosted Configuration

Signing in works out of the box on a self-hosted instance. Two settings change it:

| Environment variable | Helm value | What it does |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | Set to `true` to switch sign-in off. The OAuth endpoints stop being served and the MCP server accepts API keys only. Nothing is deleted; connected clients work again when it is switched back. |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | Set to `true` on an instance that cannot reach the internet. A client may identify itself with a URL that OneUptime fetches; with this set, clients register with your instance directly instead, which needs no outbound request. |

If you run your own reverse proxy in front of OneUptime, forward `/.well-known/oauth-protected-resource` and `/.well-known/oauth-authorization-server` (and everything under them) to OneUptime along with `/mcp`. The bundled ingress already does.

The server builds every OAuth URL from the `HOST` and `HTTP_PROTOCOL` settings, so they have to match the address people use to reach your instance.

## Troubleshooting

### Sign-In Issues

- **The client never asks me to sign in**: the client may not support MCP authorization, or it may be configured with an API key header, which takes precedence. Remove the header to sign in instead.
- **My project is greyed out on the authorization page**: the page says why next to the project name - the project's plan does not include connecting MCP clients, the project requires SSO and this browser has not signed in to it with SSO, or your team is blocked from connecting clients.
- **A tool is refused as "read-only"**: the client was authorized as read only. Connect it again and choose **Read and write**.
- **The client stopped working**: it was disconnected, was not used for 30 days, you were removed from the project, or the project's SSO sign-in lapsed or its provider was turned off. Connect it again.
- **Self-hosted - the client says it cannot find the authorization server**: check that `HOST` and `HTTP_PROTOCOL` match your public address, and that your proxy forwards the `/.well-known/oauth-*` paths.

### Permission Errors

The API key, or for a client that signed in your own account, needs the right permissions: read access to list records, write access to create and update them, and delete access to remove them.

### Connection Issues

Check that the OneUptime address is right and reachable, that the API key is valid, and that the health endpoint answers (see [Available Endpoints](#available-endpoints)).

### Invalid API Key

- Check the API key in your OneUptime settings, without extra spaces or characters
- Check that the key has not expired
- On OneUptime Cloud, a `402` that says API keys need the Growth plan means the project is below it: upgrade the project in **Project Settings → Billing and Invoices → Billing**, and the same key works again

### Session Errors

The MCP server is stateless: it neither issues nor tracks session ids, so every request works against any replica. A client that sends an `mcp-session-id` header from an older server version can leave it out; it is ignored. Update an older client configuration that expects the server to return a session id.

## Available Resources

| Area | Records with create, get, list, update, delete and count tools |
| --- | --- |
| Monitoring | Monitor, Monitor Status, Monitor Status Event |
| Incidents | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| Alerts | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| Status pages | Status Page, Status Page Announcement |
| Scheduled maintenance | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| Teams and on-call | Team, On-Call Policy, On-Call Schedule |
| Labels | Label |
| Services, SLOs and hosts | Service, Service Level Objective, Host |
| Workflows and runbooks | Workflow, Runbook |
| Security | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| Data security | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| Data observability | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| Cloud | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| Area | Telemetry with list and count tools only |
| --- | --- |
| Observability | Log, Metric, Span, Exception Instance, Monitor Log |
| Security | Security Event, Threat Intel Indicator |
| Changes and cost | Change Event, Kubernetes Cost Allocation |

The tools are named in snake case: `create_incident`, `get_incident`, `list_incidents`, `update_incident`, `delete_incident` and `count_incidents`, or `list_logs` and `count_spans` for telemetry. `create_incident` and `create_alert` also take `ownerUsers` and `ownerTeams`: the IDs of the users and teams who own the record from the start, who are told it was created.

## Next steps

:::cards
- [Ask AI](/docs/ai/ask-ai): Ask about your project inside OneUptime instead.
- [OneUptime API Reference](/docs/api-reference/api-reference): The REST API behind every tool.
- [Permissions](/docs/permissions/index): What a role, a team or an API key may do.
:::
