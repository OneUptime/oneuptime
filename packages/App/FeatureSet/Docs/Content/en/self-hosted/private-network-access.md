# Private Network Access

OneUptime refuses to send certain outbound requests to hosts that resolve into a private, loopback or link-local range. If you have tried to point a workflow at an internal tool, you have seen the message:

> Webhook URL resolves to a private, loopback, or link-local address and is not allowed

That default is correct for the hosted product, where anyone can sign up and a webhook target is untrusted input. On a self-hosted instance it gets in the way of an ordinary thing: posting an alert to a self-hosted Mattermost, Jira or ticketing system that only exists on your own network.

This page explains how to allow it, deliberately and narrowly. Three switches decide it, each for its own kind of connection, and they are configured on different machines:

| What you want to reach internally | Where the setting lives | Default on a self-hosted install |
| --- | --- | --- |
| Workflows, project webhooks, on-call user webhooks | The **API server**'s environment | Private addresses refused |
| Data sources, LLM providers, SMTP servers, OIDC discovery and other connections | The **API server**'s environment | Private addresses allowed |
| API, Website, External Status Page, Custom JavaScript Code and Synthetic **monitors** | The **probe**'s own environment | Private addresses refused |

```mermaid title="Three switches, each for its own kind of connection"
flowchart LR
    subgraph Server["The OneUptime server"]
        direction TB
        Webhooks["Workflows<br/>and webhooks"]
        Outbound["Data sources,<br/>LLM providers,<br/>SMTP and other<br/>connections"]
    end
    subgraph Probe["Each probe"]
        Monitors["API, Website,<br/>External Status<br/>Page, Custom<br/>JavaScript Code<br/>and Synthetic<br/>monitors"]
    end
    Private["Your private<br/>network"]
    Webhooks -->|"off by default"| Private
    Outbound -->|"on by default"| Private
    Monitors -->|"off by default"| Private
```

Network-native monitor types such as Ping, Port, SSL Certificate, DNS, DNSSEC, SNMP / Network Device, SQL Query, Database Health and Network Path use their own transports. The setting on this page governs the requests that return arbitrary response content to a project: API, Website, External Status Page, Custom JavaScript Code and Synthetic monitors, a Synthetic monitor's browser and its script's HTTP requests alike.

:::cards
- [Webhooks and workflows](#webhooks-and-workflows): Allow a webhook to post into your network.
- [Other outbound connections](#other-outbound-connections): Data sources, LLM providers and mail servers.
- [Probes and monitors](#probes-and-monitors): Let a probe check private sites.
- [Verifying it works](#verifying-it-works): Read which switch a refusal names.
:::

## What is blocked, and what can be unblocked

Blocked targets fall into two tiers.

| Tier | Ranges | Can it be allowed? |
| --- | --- | --- |
| **Private** | RFC-1918 (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), CGNAT (`100.64.0.0/10`), IPv6 unique-local (`fc00::/7`) and site-local (`fec0::/10`) | Yes |
| **Forbidden** | Loopback (`127.0.0.0/8`, `::1`), the unspecified address, link-local (`169.254.0.0/16`, `fe80::/10`), multicast, reserved, broadcast, and the names `localhost` and `metadata.google.internal` | Only by naming the exact host or CIDR in the webhook allowlist. Never for monitors. |

The cloud metadata endpoint `169.254.169.254` sits in the forbidden tier for a reason. On a cloud VM it hands out the instance's IAM credentials to anything that can make an HTTP request from the machine, so no blanket setting will ever open it.

IPv6 spellings that carry an IPv4 target inside them — IPv4-mapped (`::ffff:10.0.0.5`), IPv4-compatible (`::10.0.0.5`), NAT64, 6to4, Teredo — are classified by the IPv4 address they reach, however they are written, so they cannot be used to smuggle a forbidden address past a private-tier allowance.

## Webhooks and workflows

These sinks are covered, because the target is a URL an authenticated member of your project wrote:

- Workflow **API** components (GET / POST / PUT / PATCH / DELETE)
- The workflow **Mattermost** component
- HTTP requests made by the workflow **Custom JavaScript** component
- Project webhook notifications (incidents, alerts, monitors, on-call, scheduled maintenance, status page events)
- On-call **user webhooks**
- The push servers of phones that get their pages through [UnifiedPush](/docs/self-hosted/push-notifications#air-gapped-push-with-unifiedpush)
- Status page webhook subscribers your team adds, from the dashboard, with an API key or by a workflow
- Form **On Submit** webhooks

**Not** covered, and never will be: **webhook subscribers who sign up on a status page**. Any visitor to a public status page can sign one up, so relaxing that sink would let anyone on the internet make your server POST into your private network. Their webhooks reach public addresses only, even after someone on your team edits one. This is not configurable.

Outbound connections that are not webhooks — external data sources, LLM providers, SMTP servers (a project's SMTP settings and the workflow **Email** component), SMTP OAuth token endpoints, OIDC discovery and Runbook HTTP steps — are governed separately, by `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, and already permit private ranges on self-hosted installs. See [Other outbound connections](#other-outbound-connections).

### Configuring the API server

Set one or both of these on the API server and restart. They are off by default, so an instance that sets neither behaves exactly as it did before.

| Variable | Helm value | What it allows |
| --- | --- | --- |
| `ALLOW_PRIVATE_NETWORK_WEBHOOKS` | `webhooks.allowPrivateNetwork` | The whole private tier, when set to `true`. |
| `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` | `webhooks.privateNetworkAllowlist` | The hosts and CIDRs it names, whatever their tier. |

:::tabs
@tab Docker Compose
```bash title="config.env"
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
PRIVATE_NETWORK_WEBHOOK_ALLOWLIST=mattermost.internal,*.svc.cluster.local,10.20.0.0/16
```
@tab Kubernetes
```yaml title="values.yaml"
webhooks:
  allowPrivateNetwork: true
  privateNetworkAllowlist: "mattermost.internal,10.20.0.0/16"
```
:::

On Docker Compose, `config.env` has an `ALLOW_PRIVATE_NETWORK_WEBHOOKS=false` line: change it rather than adding a second one, then run `npm run start`. On Kubernetes, upgrade the release.

Allowlist entries may be separated by commas, spaces or newlines, and each one may be:

- a hostname — `mattermost.internal`
- a wildcard — `*.svc.cluster.local` (matches subdomains, not the bare suffix)
- an IPv4 or IPv6 address — `10.20.30.40`, `fd00::1`
- a CIDR — `10.20.0.0/16`, `fd12:3456::/32`

A scheme, port, path or userinfo on an entry is stripped, so pasting the webhook URL you already have works. An entry that is neither a host name nor an address, such as `10.0.0.256`, allows nothing: the server names it in its log as it starts.

A hostname named in the allowlist is trusted **without a DNS check** — that is the point of naming it, since it is expected to resolve somewhere the blocklist would refuse. An address entry is matched against the literal in the URL and against every address DNS returns for it.

> [!CAUTION]
> **Never put `169.254.169.254`, or any range containing it, in the allowlist.** On a cloud VM that gives every project member your instance's IAM credentials.

## Other outbound connections

A second guard covers outbound connections whose target a project member chooses but which are not webhooks:

- external data sources (PostgreSQL, MySQL, SQL Server, ClickHouse, Elasticsearch and REST API connections), security event connections such as Splunk, and threat intel feeds
- LLM providers, including a self-hosted Ollama or vLLM
- SMTP servers — a project's SMTP settings and the workflow **Email** component — and SMTP and workflow OAuth token URLs
- OIDC discovery for single sign-on
- status page and dashboard custom domain verification
- Runbook HTTP steps
- the Grafana OnCall API URL an import reads from (**Project Settings** > **Advanced** > **Import from another tool**)

This guard works the other way round from the webhook settings. On a self-hosted install it **allows** the private tier by default, because the database, mail server or model server these connect to usually lives on your own network. The forbidden tier — loopback, link-local and the cloud metadata endpoint — is refused either way, and there is no allowlist for it.

`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` tightens it. Set it to `true` to refuse the private tier for these connections as well, for example when the projects on your instance belong to people who should not reach your internal network:

:::tabs
@tab Docker Compose
```bash title="config.env"
DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true
```
@tab Kubernetes
```yaml title="values.yaml"
outboundConnections:
  blockPrivateNetwork: true
```
:::

This setting does not apply to a Global LLM Provider, which an administrator configures rather than a project (with the `GLOBAL_LLM_PROVIDER_*` variables, the Helm chart's `vllm.globalProvider`, or in the Admin Dashboard under **Settings** > **Global LLM Providers**): such a provider can still reach private addresses, though loopback and link-local stay refused for it too.

`true` turns it on, written in any case; any other value leaves it off, and OneUptime logs a warning naming it. On an instance with `BILLING_ENABLED=true` it is always on, whatever you set. It does not change which targets the webhook settings above or the probe setting below allow; each gate is configured on its own. It does change how refusals read, for webhooks and workflow requests too: with it on, a refused host name is reported without saying what it resolved to (see [Verifying it works](#verifying-it-works)).

On Docker Compose, `config.env` has a `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false` line (add it if your `config.env` predates it). Change that line to `true` rather than adding a second one, then run `npm run start` so the containers are recreated with the new value; `docker compose restart` does not re-read `config.env`. On Kubernetes, set it in your values file and upgrade the release; the chart passes it to the app and worker pods.

With it on, a refused host name is reported without saying what it resolved to, for example _"LLM provider host ollama.internal could not be reached."_ A name that does not resolve at all gets the same message, so project members cannot use these fields to find out which internal names exist. An address typed as an IP is still named along with the reason, for example _"LLM provider host 10.0.4.12 is not allowed: private network address."_ With `LOG_LEVEL=DEBUG`, the app logs the address each refused name resolved to.

Behind an outbound proxy, the connections made over HTTP go through it, as webhooks do: data sources and security event connections read over HTTP, threat intel feeds, LLM providers, OAuth token URLs, OIDC single sign-on, external calendars, MCP servers, backups, custom domain verification, Runbook HTTP steps and the Grafana OnCall import use the proxy set in `HTTPS_PROXY`, `HTTP_PROXY` or `ALL_PROXY`, whether it is named by address or by host name. A user name or password with a character a URL reserves, such as `@`, `:` or `%`, is written percent-encoded, as in `http://user:p%40ss@proxy.internal:3128` for the password `p@ss`, and OneUptime signs in with it decoded. OneUptime still checks the address first and never follows a redirect, but the proxy looks the name up and makes the connection, so refuse link-local destinations on the proxy itself, `169.254.169.254` above all. The server's own requests to the services it works with take the proxy too: email through Amazon SES, Mailgun, Postmark, Resend, SendGrid and Microsoft Graph, SMS and calls through Twilio, push notifications to the mobile app and to browsers, Continue with Google and Sign in with Microsoft, Zoom, Google Meet and Microsoft Teams meetings, Google SecOps, the cloud marketplaces, and AWS STS for the server's own AWS role. The Microsoft Teams bot goes through the proxy too: when it fetches the keys it checks each message from Teams with, when it gets its tokens from Microsoft, and when it replies. When the proxy refuses a request, the error says so, with what the proxy answered (`407` when it did not take the user name and password), and never names the proxy. A host in `NO_PROXY` is connected to directly, at the address OneUptime checked where it checks one: list your internal hosts there, by name, by a suffix such as `.corp.example` or by an address range such as `10.0.0.0/8`. Twilio's own client read `HTTP_PROXY` alone: when that is the only proxy set, SMS and calls still go through it, and the server logs once that its other HTTPS requests go directly. The EC2 instance metadata service and the ECS and EKS Pod Identity agents, which give the server its own AWS credentials, answer this machine alone, so they are always asked directly. Database and SMTP connections and Git servers always connect directly, without a proxy.

## Behind an outbound proxy

Set the proxy in one place:

:::tabs
@tab Docker Compose
```bash title="config.env"
HTTPS_PROXY=http://proxy.corp.example:3128
HTTP_PROXY=http://proxy.corp.example:3128
NO_PROXY=.corp.example,10.0.0.0/8
```
@tab Kubernetes
```yaml title="values.yaml"
outboundProxy:
  httpsProxy: http://proxy.corp.example:3128
  httpProxy: http://proxy.corp.example:3128
  noProxy: .corp.example,10.0.0.0/8
```
:::

On Docker Compose, the app and the global Runner take them, and so do the worker, the critical worker and the telemetry writer of the scale overlay. The probe takes `GLOBAL_PROBE_1_HTTPS_PROXY_URL` and the settings beside it, and the Docker daemon a proxy of its own: see [Behind an outbound proxy](/docs/installation/docker-compose#behind-an-outbound-proxy). Run `npm start` after you change them. On Kubernetes, the chart sets them on every pod that runs OneUptime's code, the global Runner and the probes included: see [Behind an outbound proxy](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#behind-an-outbound-proxy) in the chart's reference.

OneUptime's own services are always reached directly, whatever `NO_PROXY` says, so you do not list them there. They are the hosts that `SERVER_APP_HOSTNAME`, `SERVER_HOME_HOSTNAME`, `DATABASE_HOST`, `CLICKHOUSE_HOST`, `VALKEY_HOST` and `TELEMETRY_WRITER_URL` name, and every Kubernetes Service: a name that ends in `.svc`, or in `.svc.cluster.local` (`.svc.` and your cluster's domain, when it has another). This machine (`localhost`, `127.0.0.1` and `::1`) is reached directly too, unless the proxy runs on it. List your other internal hosts in `NO_PROXY`, such as an API that a webhook or a Runbook HTTP step calls.

The proxy itself can be reached over TLS: its URL then begins with `https://`. OneUptime checks the certificate of such a proxy too. **Allow self-signed certificates** and a step's **CA certificate** are about the server a request goes to, never about the proxy. If your own certificate authority signed the proxy's certificate, have OneUptime trust that authority, as the next section says.

To see what the server uses, open the Support Bundle in the Admin Dashboard. Its `outboundProxy` names the proxy by host and port, never its user name or password, and lists the hosts reached directly whatever `NO_PROXY` says.

To see what gets through, open **Network & domains** under **OneUptime Health** in the Admin Dashboard and choose **Run again**. Its **Outbound** card connects to each service your settings use, the way OneUptime's own requests do, and says for each whether it went directly or through the proxy, and what stopped it: a name that does not resolve, a firewall that refuses or drops the connection, the proxy refusing the tunnel (`407` when it did not take the user name and password), or a certificate signed by an authority the server does not trust.

## Trust your own certificate authority

OneUptime refuses a server whose certificate your own certificate authority signed until it trusts that authority: an internal webhook, an SMTP relay, an SSO provider, a site a probe monitors, or a proxy that inspects TLS. Give it the authority's certificate, in PEM form, with one setting:

:::tabs
@tab Docker Compose
```bash title="config.env"
TRUSTED_CA_CERTIFICATES_FILE=./certs/ca-certificates.pem
```
@tab Kubernetes
```yaml title="values.yaml"
ssl:
  trustedCaBundle:
    existingConfigMap: corp-ca
    key: ca.crt
```
:::

On Docker Compose, the file is on the server, and Docker Compose mounts it in every container that runs OneUptime's code: see [Trust your own certificate authority](/docs/installation/docker-compose#trust-your-own-certificate-authority). Run `npm start` after you set it. On Kubernetes, the chart mounts the ConfigMap, or the Secret that `existingSecret` names, in every pod that runs OneUptime's code, the global Runner and the probes included. `pem` takes the certificates themselves instead: see [Trust your own certificate authority](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#trust-your-own-certificate-authority) in the chart's reference. Either way, OneUptime trusts your certificate authorities besides the public ones, and so do the browsers of synthetic monitors.

`NODE_EXTRA_CA_CERTS` in `config.env` reaches no container. Turning certificate checks off, with `NODE_TLS_REJECT_UNAUTHORIZED=0` or the chart's `ssl.skipVerification`, lets anyone on the network read and change what OneUptime sends. **OneUptime Health** in the Admin Dashboard flags it, and names the setting above for your installation.

## Probes and monitors

Five monitor types are affected: **API**, **Website**, **External Status Page**, **Custom JavaScript Code** and **Synthetic**. On a stock probe they can reach public HTTP(S) targets, but refuse private address space. API, Website and External Status Page monitors validate and pin DNS results for every connection and revalidate each redirect; Custom JavaScript Code applies the same address policy in its sandbox bridge; a Synthetic monitor's browser and its script's HTTP requests all go out through a proxy on the probe that applies it to every page, request, WebSocket and redirect, connecting only to the address it checked; a navigation it refuses fails with the reason as the script's error, and is named in the run's log.

The switch is read by the **probe process from its own environment**, not from the API server's, and every probe reads it: the ones bundled with Docker Compose, the ones the Helm chart deploys, and any [custom probe](/docs/probe/custom-probe) you run yourself. Whoever deploys a probe controls its environment, and they are the party who knows which network that probe can see — a custom probe is usually a different machine, often run by a different person, and it never reads the API server's configuration.

:::tabs
@tab Docker Compose
`config.env` already has a `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=false` line: change that line to `true` rather than adding a second one, because when a variable appears twice the later line wins. Then run `npm run start`, which recreates the containers with the new value; `docker compose restart` does not re-read `config.env`. Every bundled probe reads that one line, so it applies to `probe-1` and, where your stack runs a second probe, `probe-2`.

```bash title="config.env"
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
```
@tab Kubernetes
Set it per probe in your values file and upgrade the release. Each entry under `probes:` is a separate probe, so set it on every one that should reach private addresses:

```yaml title="values.yaml"
probes:
  one:
    allowPrivateNetworkMonitors: true
```
:::

On a custom probe, set `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true` in that probe's own environment and restart it. The value must be exactly `true`; anything else, such as `TRUE` or `1`, leaves the switch off and the probe says so in a startup warning, whatever `LOG_LEVEL` is set to.

The bundled probes are **global probes**: they register themselves with the instance's `REGISTER_PROBE_KEY`, and every project on the instance can select them. Turning the switch on for a bundled probe therefore lets monitors from **every project on the instance** reach private addresses through it. That is usually what a single-team install wants. Where projects should not share that reach — separate teams, or customers you host — leave it off on the bundled probes and deploy a private (custom) probe inside each network instead, turned on only there.

There is one exception. A probe that registers itself with `REGISTER_PROBE_KEY` and has `BILLING_ENABLED=true` in its own environment — a global probe of the hosted, open-signup product, where anyone can sign up and every project shares the global probes — stays public-only even with the switch on, and logs a startup warning that it is ignoring it. The probes bundled with Docker Compose and the Helm chart are given the instance's `BILLING_ENABLED` automatically; give it to any other `REGISTER_PROBE_KEY` probe you run for such an instance. A probe cannot tell that it is global in any other way, so a global probe created in the Admin Dashboard and run with `PROBE_ID` and `PROBE_KEY` honors the switch like a private one: do not turn it on there if projects should not share that probe's network. A private probe honors the switch on any instance.

Every probe logs its effective private-network policy when it starts: whether private network monitoring is on or off, and why. A value that is being ignored, and a global probe that the switch opens to every project, are logged as warnings at any `LOG_LEVEL`. The routine on or off line, and the `Settings of this probe` JSON that records the same decision under `allowPrivateNetworkMonitors`, are logged at `LOG_LEVEL=INFO`, the default of Docker Compose and the Helm chart. A Docker Compose install made before that default may still run at `LOG_LEVEL=ERROR`, which does not print them: set `LOG_LEVEL=INFO` to see them there. Check that log first when a monitor on a probe you just changed is still refused.

Turning it on does **not** open loopback, link-local or the cloud metadata endpoint. Those stay refused on every probe, which matters most for probes that run in a network the monitor's author does not own.

> [!WARNING]
> Leave it off on probes you operate on behalf of other people.

Behind an outbound proxy (`HTTPS_PROXY_URL`, `HTTP_PROXY_URL`), a probe sends its monitors' HTTP requests through it, apart from the hosts its `NO_PROXY` names, and a proxy outside your network usually cannot reach a private address. List those hosts in the probe's `NO_PROXY` as you list them for the server: by name, by a suffix such as `.corp.example` or by an address range such as `10.0.0.0/8`. A range matches a monitor whose URL holds an address in it, not a host name that resolves into it. Every monitor on the probe reads the list the same way: see [Connecting through a proxy](/docs/probe/custom-probe#connecting-through-a-proxy). The requests of Custom Code monitors go directly, without the proxy.

## Verifying it works

Run the workflow or monitor again. If it is still refused, the error message names which gate is closed:

- _"...points to a private network address and is not allowed. Self-hosted instances can allow this by setting `ALLOW_PRIVATE_NETWORK_WEBHOOKS`..."_ — the API server setting is missing.
- _"...is not allowed. This subscriber signed up on the status page, so its webhook must be on the public internet."_, or _"...is not allowed. Use a webhook URL on the public internet."_ on the status page itself — the webhook belongs to a subscriber who signed up on the status page, which no setting covers. Have your team add it as a webhook subscriber instead, from the dashboard, with an API key or by a workflow.
- _"...private network address... Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it."_ — a private (custom) probe ran the monitor, and its switch is off. Note that this is set on the probe, not on the API server.
- _"...private network address... Set PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true on the probe running this monitor to allow it (probes.<name>.allowPrivateNetworkMonitors in the Helm chart). This is a global probe, so that allows it for every project on this instance; otherwise, select a private probe deployed on that network."_ — a bundled (global) probe ran the monitor, and its switch is off. Turn it on for that probe as described above if every project on the instance may reach that network; otherwise select a private probe on the monitor.
- _"...Global probes cannot monitor private network addresses. Deploy and select a private probe for this target."_ — a global probe with `BILLING_ENABLED=true` in its environment ran the monitor. Auto-registered global probes stay public-only there, whatever their switch says; deploy a private probe inside the target's network and select it on the monitor.
- _"Monitor target host ... could not be reached."_ — an API, Website, External Status Page or Synthetic monitor whose target is a **hostname** reports this when the name resolves to a refused address as well as when DNS fails, so a monitor cannot be used to map which internal names exist. The error details shown with it mention `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` either way; they do not say which case applied. If the name points at a private address, check the probe's startup log for its private-network policy; when it is off, the fix is the same as for the messages above. With `LOG_LEVEL=DEBUG`, the probe also logs the exact reason for each refused name.
- _"Request URL could not be reached."_ — the same rule for a **Custom JavaScript Code** monitor: a script that requests a **hostname** gets this both when the name resolves to a refused address and when DNS fails. With `LOG_LEVEL=DEBUG`, the probe logs the exact reason.
- _"Webhook URL could not be reached."_ or, from a workflow, _"Request URL could not be reached."_ — the instance runs with `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true` (or `BILLING_ENABLED=true`), so a refused **hostname** is not explained: it either resolved to a refused address or did not resolve at all. With `LOG_LEVEL=DEBUG`, the app or worker logs which one, and the address.
- _"...points to a private, loopback, or link-local address and is not allowed."_ — the target is in the forbidden tier. For a webhook, name the exact host or CIDR in `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` if you really need it. For a monitor, there is no override.
- _"...hostname could not be resolved via DNS."_ — the container cannot resolve the name. Check that it shares a network with the target.

## Security notes

Opening this up is a real change to what your OneUptime instance can be made to reach, so it is worth being deliberate about:

- **Prefer the allowlist to the blanket boolean.** Naming `mattermost.internal` is a much smaller grant than opening every RFC-1918 address.
- **Anyone who can author a workflow or an API, Website, External Status Page, Custom JavaScript Code or Synthetic monitor, or add a status page subscriber, can reach anything you allowed.** Treat membership in those projects accordingly.
- **The response body comes back.** A workflow API component returns the status, headers and body into the workflow log, so an allowed host is readable, not just writable.
- **Redirects are never followed** on webhook requests, so an allowed public host cannot bounce the server to an internal one on a second hop.
- **OneUptime connects to the address it checked.** A webhook's host name is looked up once, when its URL is checked, and the request goes to an address that lookup approved, so a name that answers differently a moment later (DNS rebinding) is never connected to. TLS still checks the certificate against the name in the URL.
- **Through an outbound proxy, the proxy connects.** If the API server sends through a proxy set in `HTTPS_PROXY`, `HTTP_PROXY` or `ALL_PROXY` (apart from the hosts in `NO_PROXY`), webhooks keep going through it: OneUptime still checks the address first and never follows a redirect, but the proxy looks the name up and makes the connection. Refuse private and link-local destinations on the proxy itself, `169.254.169.254` above all.
- **Scope by probe rather than instance-wide where you can.** A probe deployed inside one network is a narrower grant than opening the API server's egress.

## Next steps

:::cards
- [Custom Probes](/docs/probe/custom-probe): Run a probe inside the network it should check.
- [Workflow configuration](/docs/workflows/configuration): What workflow steps can reach and do.
- [LLM Providers](/docs/ai/llm-provider): Connect OneUptime AI to a model on your network.
- [Architecture](/docs/self-hosted/architecture): Which part of a self-hosted install makes each connection.
- [Behind a VPN or Firewall](/docs/self-hosted/behind-a-firewall): The other way round: what reaches your server from outside.
:::
