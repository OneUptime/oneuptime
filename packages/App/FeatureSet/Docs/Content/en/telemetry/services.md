# Services

Services lists the applications and microservices you run. OneUptime adds a service the first time its telemetry arrives, then brings its logs, traces, metrics, exceptions, incidents and owners together on one page, so anyone can find what a service does, who owns it and how it is doing. To choose between a service, a monitor group and a label, see [Which One Do I Use?](/docs/introduction/which-one#monitor-group-service-or-label).

:::cards
- [How a service gets into the catalog](#how-a-service-gets-into-the-catalog): Its `service.name`, on its first telemetry.
- [Find a service](#find-a-service): The list, its filters and its columns.
- [A service's pages](#a-services-pages): Everything about one service.
- [Archive or delete a service](#archive-or-delete-a-service): Keep the history, or remove it.
:::

## How a service gets into the catalog

You do not have to create services. Every batch of telemetry names the service that sent it in its `service.name` resource attribute. OneUptime files the batch under the service with that name, and creates the service when the project has none.

```mermaid title="Where a batch of telemetry goes"
flowchart TB
    batch["Telemetry with a<br/>service.name"] --> find{"A service with<br/>that name?"}
    find -->|"Yes"| known["Filed under<br/>that service"]
    find -->|"No"| create["Service created,<br/>named after it"]
    create --> rules["Label and owner<br/>rules run"]
    known --> update["Last Seen and<br/>details updated"]
    rules --> update
```

- **The name is the service's identity.** It is compared without regard to case, so `Checkout-API` and `checkout-api` are one service. A new `service.name` starts a new service.
- **Two services never share a display name.** When a new `service.name` is already the **Display Name** of another service, the new service is shown with a number behind it, such as `checkout-api (2)`. Its telemetry is its own, and you can rename both services.
- **Containers name themselves.** Telemetry from the Docker and Podman agents names a service after its container when it has no `service.name`.
- **An ingestion key can name the service.** OpenTelemetry data sent with a key that has a **Pinned Service Name** is filed under that name, whatever its `service.name` says. See [Ingestion Keys](/docs/telemetry/ingestion-keys#lock-down-a-browser-key).
- **Browsers and phones are not services.** Telemetry from a browser or a mobile app, and everything sent with a Browser or Mobile key, belongs to a [RUM application](/docs/rum/applications) instead.
- **Labels can come with the telemetry.** A resource attribute named `oneuptime.label.<name>` adds the label `<name>:<value>` to the service, such as `oneuptime.label.team=payments` for `team:payments`.

Each time telemetry arrives, the service's **Last Seen** moves forward, and its details are refreshed from the resource attributes that come with it:

| Detail | From the attribute |
| --- | --- |
| Service Version | `service.version` |
| Deployment Environment | `deployment.environment.name`, or `deployment.environment` |
| Service Namespace | `service.namespace` |
| Runtime | `process.runtime.name` and `process.runtime.version` |
| Technology | `telemetry.sdk.language`, or the runtime |
| Cloud | `cloud.provider`, `cloud.platform`, `cloud.region` and `cloud.account.id` |

## Before you begin

- **Telemetry arriving** with a `service.name`. See [OpenTelemetry](/docs/telemetry/open-telemetry): `OTEL_SERVICE_NAME` sets it.
- **A role that reads services.** Project Owner, Project Admin, Project Member, Viewer, Settings Admin, Settings Member or Settings Viewer, or a custom role with the Read Service permission. Creating, changing and deleting services takes Project Owner, Project Admin, Project Member, Settings Admin or Settings Member, or the matching service permissions.

## Find a service

Go to **Products → Resources → Services**. **All Services** lists every service with its **Name**, **Health**, **Description**, **Technology**, **Last Seen**, **Labels** and **Owners**.

- Search by name or description, and filter by owner or label with the bar above the list.
- Select several services to add labels or owners to all of them at once, or to archive them.
- Click a service to open its pages.

To add a service before its telemetry arrives, for example to set its owners first, click **Create Service** and enter its **Name** exactly as its `service.name` will be. Label and owner rules run on it as on a discovered service. Once it is saved, the OpenTelemetry setup guide opens with that name in every snippet, and its last step, **Wait for it to connect**, says when the service's first data arrives.

## A service's pages

A service's side menu has six sections:

| Section | Pages |
| --- | --- |
| **Basic** | **Overview**: requests, error rate and p95 latency from its spans, charts, runtime deployments, catalog metadata and details. **Recommendations**: ready-made monitors for the service, picked for its language. **Monitors**: the monitors watching this service, where you can link existing monitors or create a new one pre-linked here. **Dependencies**: upstream callers and downstream services, databases and queues discovered from telemetry. **SLOs**: the SLOs that measure its requests, where you can create one that already measures the service. **Owners**: the people and teams responsible for it. **Custom Fields**: your project's own custom metadata fields on the service. **Feed**: everything that happened to it, from how it was created to every change since. |
| **Telemetry** | Its **Logs**, **Security Events**, **Traces**, **Metrics**, **Profiles**, **Exceptions** and **Source Maps**, already filtered to this service. |
| **Activity** | The **Incidents**, **Alerts** and **Scheduled Maintenance** events that affect it. |
| **Security** | **Data Security**: the sensitive data its logs, traces and exceptions carry, and what to fix ([Sensitive Data in Telemetry](/docs/data-security/telemetry)). **Compliance**: how that data stands against each framework, with a switch that turns a framework or a requirement off for this service ([Data Security Compliance](/docs/data-security/compliance#on-a-resources-page)). It appears once Data Security has scanned the service's telemetry, and starts collapsed. |
| **Developer** | **Terraform**, **Crossplane**, **API**, **CLI** and **AI Assistants**: the service managed from code. It starts collapsed. |
| **Advanced** | **Settings**, **Audit Logs** and **Delete Service**. **Advanced** starts collapsed: expand it first. |

Beside its name, a service's **Overview** says whether its telemetry is arriving: **Receiving data** while something has arrived in the last 30 minutes, **No recent data** once nothing has, and **Waiting for data** before its first telemetry. A service that sends spans only while it handles requests shows **No recent data** whenever nobody calls it, so that alone is not a fault.

Owners matter beyond the page: a role whose scope is Owned reads the telemetry of the services you or your teams own. See [Telemetry](/docs/permissions/index#telemetry).

A service's **Overview** has a **Used by** card: the monitors watching the service, and the SLOs that measure them. Archiving or deleting the service, on its pages or from the list, says these first. What you may not open is counted, not named.

## Change a service

:::steps
### Open its settings

Open the service, expand **Advanced** in its side menu and click **Settings**.

### Rename or describe it

On **Service Details**, click **Edit Details** to change its **Display Name**, **Description**, **Service Name (service.name)** or **Labels**. Telemetry is matched by **Service Name (service.name)**, so renaming the display name is safe and keeps existing telemetry attached to the same service.

### Pick its color and tech stack

On **Service Settings**, click **Edit Settings**. The **Service Color** marks the service in charts and lists; a new service gets one of its own. **Tech Stack** is optional: leave it empty to show the language detected from its telemetry.

### Set operational metadata

On **Operational Metadata**, click **Edit Operational Metadata** to set the service's **Service Tier**, **Lifecycle**, **Default On-Call Policy**, **Repository URL** and **Primary Runbook URL**.
:::

The same page holds the service's retention, folded under **More settings**. The **Telemetry Data Retention** and **Retention by Telemetry Type** cards keep its telemetry for longer or shorter than the project's default retention. They are part of the [Enterprise Edition](/docs/self-hosted/enterprise), and of the Scale plan on OneUptime Cloud; without them the page shows what they add, and the service keeps the project's retention.

## Set labels and owners automatically

Rules give new services their labels and owners as they are created, discovered ones included. Find them under **Services → Settings → Owner Rules** and **Services → Settings → Label Rules**; **Settings** starts collapsed in the side menu. See [Label and Owner Rules](/docs/configuration/label-and-owner-rules).

## Archive or delete a service

Archive a service you no longer watch but whose history you want to keep. An archived service is hidden from **All Services**, but it keeps collecting telemetry. Archive it from its **Settings** page, or select several in the list. To bring one back, open **Services → Advanced → Archived**.

> [!WARNING]
> Deleting a service also deletes its source maps, and the metric pipeline rules and LLM cost budgets set for it. If OneUptime still receives its telemetry, the service is added back, without the labels, owners and settings you gave it. The [scrub rules](/docs/telemetry/drop-filters-and-scrub-rules#scrub-sensitive-data) for it stay, and scrub that telemetry as before. To take it off the list and keep everything, archive it instead.

## Troubleshooting

:::details A service shows up twice
Two `service.name` values reached OneUptime, for example from two versions of your setup, or after a rename on one side only. Telemetry is matched by name: make every instance report the same `service.name`, then archive or delete the service you no longer need.
:::

:::details My service is not in the catalog
Check that its telemetry carries a `service.name`. Telemetry from a browser or a mobile app goes to Real User Monitoring instead, and a host or cluster without a service name is filed under that host or cluster.
:::

:::details Last Seen is behind
**Last Seen** is updated about once a minute, not on every batch, so it can trail live telemetry by a minute or so.
:::

:::details A service shows No recent data
Nothing has arrived for it in the last 30 minutes. That is expected for a service that sends telemetry only while it handles requests, when nobody calls it. If it should be busy, check that it is running, that its OpenTelemetry exporter can reach OneUptime, and that it still reports the same `service.name`: a new name starts a new service.
:::

## Next steps

:::cards
- [Logs Explorer](/docs/telemetry/logs-explorer): Search a service's logs.
- [Traces Explorer](/docs/telemetry/traces-explorer): Follow its requests.
- [Exceptions](/docs/telemetry/exceptions): Triage the errors it throws.
- [Label and Owner Rules](/docs/configuration/label-and-owner-rules): Give new services labels and owners.
:::
