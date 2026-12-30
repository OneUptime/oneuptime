# Which One Do I Use?

Some things in OneUptime look alike. This page puts each set side by side, with what each one is for, so you pick the right one the first time. Each table fits on one screen, and its first column opens the page that covers that choice in full.

:::cards
- [Incident, alert or another kind of problem?](#incident-alert-or-another-kind-of-problem): What a problem becomes in OneUptime.
- [Workflow, runbook, playbook or AI rule?](#workflow-runbook-playbook-or-ai-rule): What to automate with.
- [Monitor group, service or label?](#monitor-group-service-or-label): How to group what you monitor.
- [Probe, agent, collector or Runner?](#probe-agent-collector-or-runner): What to install, and the key each one takes.
- [Dashboard, public dashboard or status page?](#dashboard-public-dashboard-or-status-page): What to share, and with whom.
- [Server / VM monitor or Hosts?](#server-vm-monitor-or-hosts): Two ways to watch a machine.
- [Website, API, Synthetic or Real User Monitoring?](#website-api-synthetic-or-real-user-monitoring): How to watch what users reach.
- [Drop filter, scrub rule, log pipeline or Scrub It?](#drop-filter-scrub-rule-log-pipeline-or-scrub-it): Where to filter, redact or reshape telemetry.
- [Which AI feature should I use?](#which-ai-feature-should-i-use): Every AI capability in OneUptime, side by side.
- [Cloud, App Platforms or Serverless?](#cloud-app-platforms-or-serverless): Which cloud view to open.
- [Which database product should I use?](#which-database-product-should-i-use): Observability, health checks, SQL assertions, data quality and security.
:::

## Incident, alert or another kind of problem?

Most problems are an incident or an alert: pick by who the problem affects. The others are records OneUptime keeps for you, and each of them can lead to an incident or an alert.

| Record | What it is | Use it when |
| --- | --- | --- |
| [Incident](/docs/incidents/index) | A problem that affects your users. It can page whoever is on call and show on your status pages. | Customers notice, or soon will: an outage, a slowdown, a checkout that fails. |
| [Alert](/docs/alerts/index) | A problem for your team. It can page whoever is on call, but it never shows on a status page. | Your team should act before users notice: a disk filling up, a certificate about to expire. |
| [Episode](/docs/incidents/episodes) | A group of related incidents, or of related alerts, worked as one. | One cause raised many incidents or alerts. Grouping rules open episodes for you. |
| [Exception](/docs/telemetry/exceptions) | Every occurrence of one error your code throws, grouped, with its stack trace. | You want to fix a bug. An Exceptions monitor can raise an alert or an incident when errors spike. |
| [AI insight](/docs/ai/ai-sre#insights-proactive-detection) | A problem OneUptime found in your telemetry before anything paged, such as a spike in error logs. | You want early warnings. An insight never pages anyone and never opens an incident: it waits in an inbox. |
| [Security case](/docs/telemetry/security-cases) | One threat worth looking into, with every detection about the same user, host or address in it. | Your security team investigates. **Declare Incident** on a case opens an incident when users are affected. |

An alert can be linked to the incident it turned out to be part of, so starting with an alert loses nothing.

## Workflow, runbook, playbook or AI rule?

All four can run by themselves. Pick by what they act on and who wrote the steps.

| Tool | What it does | Use it when |
| --- | --- | --- |
| [Workflow](/docs/workflows/index) | Blocks on a canvas that run when their trigger fires: an incident is created, a schedule comes due, another tool calls a URL. | You want to connect OneUptime to other tools, or act on its records, without writing code. |
| [Runbook](/docs/runbooks/index) | Your response procedure as steps, from manual checklists to scripts, HTTP requests and kubectl, run on an incident, an alert or a maintenance event. | Responders should follow the same steps every time. Runbook rules start a runbook on the incidents that match. |
| [Playbook](/docs/telemetry/security-cases#playbooks) | Steps that respond to a security case: preserve the evidence, page whoever is on call, suspend a user. | Your security team responds to the same kind of threat the same way every time. |
| [AI rule](/docs/ai/ai-sre#which-incidents-are-investigated-and-fixed) | Decides which new incidents and alerts OneUptime AI investigates and fixes, and whether it asks first. | OneUptime AI should work on only some incidents, or fix without asking. With no rule, it investigates every one. |

## Monitor group, service or label?

All three bring things together, for different readers. They also work together: a service's monitors can make up one monitor group, and all of them can carry the same label.

| Choice | What it is | Use it when |
| --- | --- | --- |
| [Monitor group](/docs/monitor/monitor-groups) | Several monitors rolled into one status, the worst among them, with its own uptime. | Customers should see one row on a status page for something made of several monitors, such as Checkout. |
| [Service](/docs/telemetry/services) | An application OneUptime found in your telemetry, with its logs, traces, metrics, incidents and owners on one page. | You want everything about one application in one place. It appears by itself from its `service.name`. |
| [Label](/docs/configuration/label-and-owner-rules) | A tag you put on monitors and most other records. A record can carry many. | You want to filter lists, limit a team's permissions, or pick records out in rules. |

Monitor groups start turned off: turn them on under **Project Settings → Basic → Products**.

## Probe, agent, collector or Runner?

Most of OneUptime needs nothing installed: install something only to reach what OneUptime cannot see from outside. Each one connects out, with a key of its own kind.

| Install | What it does | Install it when | Key it takes |
| --- | --- | --- | --- |
| [Custom probe](/docs/probe/custom-probe) | Runs your monitors' checks from inside your network. | What you check is behind your firewall. OneUptime's own probes check what is public. | Its own probe ID and key |
| [Infrastructure agent](/docs/monitor/server-monitor) | Reports one machine's CPU, memory, disks and processes to a legacy Server / VM monitor. | You maintain an existing Server / VM monitor; use Hosts for new servers. | The monitor's secret key |
| [OpenTelemetry Collector](/docs/telemetry/hosts) | Sends a machine's metrics, logs and processes. **Add Host** installs it with one command. | You want a machine under **Hosts**, with its telemetry. | An ingestion key |
| [Kubernetes agent](/docs/telemetry/kubernetes-agent) | Collects a cluster's metrics, events, logs and traces. You install it with Helm. | You run Kubernetes. | An ingestion key |
| [Runner](/docs/runbooks/agents) | Runs runbook steps, such as Bash, SSH and kubectl, inside your infrastructure. | Your runbooks need to reach your own hosts and clusters. | Its own Runner ID and key |

### Ingestion key or API key?

| Key | What it lets you do | Where you create it |
| --- | --- | --- |
| [Ingestion key](/docs/telemetry/ingestion-keys) | Send telemetry into the project, and nothing else. | **Project Settings → Telemetry & APM → Ingestion Keys** |
| [API key](/docs/permissions/index#api-keys) | Read and change the project through the API, the CLI, Terraform or an AI assistant, with the permissions you give it. | **Project Settings → Advanced → API Keys** |

Neither works in place of the other.

## Dashboard, public dashboard or status page?

Pick by who should see it.

| Share | Who sees it | Use it when |
| --- | --- | --- |
| [Dashboard](/docs/dashboards/index) | People who sign in to your project. | Your team watches charts and lists: an on-call screen, a team's own view. |
| [Public dashboard](/docs/dashboards/sharing) | Anyone with its link, unless you add a password, limit it to some IP addresses or host it on your own domain. | People outside the project should see your charts, such as a partner or a screen on the wall. |
| [Status page](/docs/status-pages/index) | Your customers, in public, or only the private users you let in. | Customers want to know whether your services work, and to be told about incidents and maintenance. |

A status page speaks in incidents and in the names you give your monitors; a dashboard shows the numbers behind them.

## Server / VM monitor or Hosts?

Use Hosts for all new Linux, Windows and macOS servers. Server / VM monitors are legacy: existing ones keep working, and Create Monitor no longer offers them.

| Choice | What it gives you | Use it when |
| --- | --- | --- |
| [Server / VM monitor](/docs/monitor/server-monitor) | Legacy monitor fed by the Infrastructure Agent, with criteria that raise alerts or incidents on CPU, memory, disk or processes. | You already have Server / VM monitors running and want to keep them as they are. |
| [Hosts](/docs/telemetry/hosts) | Recommended for all new servers: OpenTelemetry Collector managed over OpAMP, with metrics, logs, processes, Host monitors and links to services and traces. | You are onboarding any new server or VM, or want fleet-wide infrastructure observability and remote config. |

A Server / VM monitor uses the monitor's secret key; Hosts uses an ingestion key.

## Website, API, Synthetic or Real User Monitoring?

The first three run checks from probes on a schedule. The fourth measures what real browsers and mobile apps actually experience.

| Choice | How it checks | Use it when |
| --- | --- | --- |
| [Website monitor](/docs/monitor/website-monitor) | Loads a URL from a probe and checks HTTP status, response time, headers and page text. | You want fast uptime checks for a web page or storefront. |
| [API monitor](/docs/monitor/api-monitor) | Sends an HTTP request with custom method, headers and body, then evaluates JSON fields, status and latency. | You want to verify REST, GraphQL or webhook endpoints. |
| [Synthetic monitor](/docs/monitor/synthetic-monitor) | Runs a Playwright script in a real headless browser across multi-step flows such as sign-in and checkout. | You need to test interactive user journeys, JavaScript rendering or screenshots. |
| [Real User Monitoring](/docs/rum/index) | Collects page loads, Core Web Vitals, network calls and frontend errors from real visitor sessions. | You want to see how real users experience your app across devices and regions. |

Use probes to catch outages even when traffic is zero, and Real User Monitoring to see how live users experience the site.

## Drop filter, scrub rule, log pipeline or Scrub It?

All four control what gets stored in your telemetry. Pick by whether you want to discard data, mask fields, transform logs or run automated PII protection.

| Tool | What it does | Use it when |
| --- | --- | --- |
| [Drop filter](/docs/telemetry/drop-filters-and-scrub-rules) | Drops matching logs, metrics or traces at ingest before they are stored or billed. | Noisy health checks or debug telemetry waste storage and budget. |
| [Scrub rule](/docs/telemetry/drop-filters-and-scrub-rules) | Masks or hashes sensitive fields inside logs, traces or metrics at ingest. | You know the exact keys or patterns, such as tokens or emails, to redact on arrival. |
| [Log pipeline](/docs/telemetry/log-pipelines) | Parses, enriches, renames and remaps log attributes with ordered processors. | Raw log lines need structured fields, severity mapping or normalization. |
| [Scrub It](/docs/data-security/telemetry) | Data Security's automated PII and secret detection across telemetry streams, with policy controls and findings. | You want continuous sensitive-data discovery and compliance redaction across all telemetry. |

Drop filters and scrub rules run at ingest before storage; log pipelines reshape what remains.

## Which AI feature should I use?

OneUptime includes six AI capabilities for different jobs: asking questions, investigating incidents, running ops tasks, fixing code, connecting external agents and observing your own LLMs.

| Feature | What it does | Use it when |
| --- | --- | --- |
| [Ask AI](/docs/ai/ask-ai) | Interactive chat over your project's logs, metrics, traces, incidents and monitors, with citations. | You want quick answers and queries across your live operational data. |
| [OneUptime AI](/docs/ai/ai-sre) | Investigates new incidents and alerts automatically across telemetry and posts findings to the timeline. | You want automated root-cause analysis whenever something pages. |
| [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents) | Autonomous agents that diagnose and remediate infrastructure issues using your runbooks and Runners. | You want guided or automated operational fixes on hosts and clusters. |
| [Code](/docs/ai/ai-agent) | Connects to your code repositories, diagnoses bugs from exceptions or incidents and opens pull requests. | You want AI to trace errors to source lines and draft code fixes. |
| [MCP Server](/docs/ai/mcp-server) | Exposes OneUptime tools over Model Context Protocol to external AI clients such as Claude, Cursor and VS Code. | You want your own coding or ops assistant to read and act on OneUptime. |
| [AI / LLM Observability](/docs/telemetry/ai-llm-observability) | Monitors your own AI applications: model latency, token usage, cost, prompts and errors via OpenTelemetry. | You build LLM features and want to observe their performance and spend. |

The first five help you run OneUptime; AI / LLM Observability monitors the AI apps you build.

## Cloud, App Platforms or Serverless?

All three show what you run at cloud providers. Pick by the abstraction layer your workload runs on.

| View | What it tracks | Use it when |
| --- | --- | --- |
| [Cloud](/docs/telemetry/cloud-accounts) | Cloud provider accounts (AWS, GCP, Azure), infrastructure resources, IAM posture and cloud spend. | You want account-wide visibility across VMs, buckets, networks and billing. |
| [App Platforms](/docs/telemetry/cloud-environments) | The managed platforms your apps run on: Amazon ECS and Fargate, Elastic Beanstalk, App Runner, Google Cloud Run, App Engine, Azure Container Apps, Container Instances and App Service. | Your apps deploy to a PaaS where builds, deployments and logs live on the platform. |
| [Serverless](/docs/telemetry/serverless-functions) | Function-as-a-Service workloads such as AWS Lambda, Cloud Functions and Azure Functions. | You track invocations, cold starts, duration and errors per function. |

Connect a cloud account, and Cloud lists what is in it, functions included. An app on a managed platform appears in App Platforms, and a function in Serverless, when its first OpenTelemetry data arrives.

## Which database product should I use?

Databases show up in five places in OneUptime because telemetry, uptime checks, query assertions, data quality and security answer different questions.

| Product | What it checks | Use it when |
| --- | --- | --- |
| [Databases](/docs/telemetry/databases) | Database telemetry: query latency, slow queries, connections, locks and throughput via OpenTelemetry. | You want deep performance observability for PostgreSQL, MySQL, MongoDB or Redis. |
| [Database Health monitor](/docs/monitor/database-health-monitor) | Probes connectivity, replication lag, pool saturation and engine health on a schedule. | You want alerts when a database becomes unreachable or unhealthy. |
| [SQL monitor](/docs/monitor/sql-monitor) | Runs a custom SQL query on a schedule and checks the returned rows or values against criteria. | You want to assert business or operational invariants directly from query results. |
| [Data Observability](/docs/data-observability/index) | Tracks table freshness, volume, schema drift and anomalies across warehouses and pipelines. | Data teams need to know when analytical tables go stale or break silently. |
| [Data Security](/docs/data-security/index) | Discovers sensitive data, monitors risky access patterns and enforces compliance policies on data stores. | Security teams need to find exposed PII and audit database access. |

Start with Databases for performance, Database Health monitor for uptime and Data Observability for warehouse freshness.

## Next steps

:::cards
- [Glossary](/docs/introduction/glossary): Every word OneUptime uses, in a sentence or two.
- [Core Concepts](/docs/introduction/core-concepts): How the pieces connect, on one page.
- [Quickstart](/docs/introduction/quickstart): A monitor, a page and a status page in fifteen minutes.
:::
