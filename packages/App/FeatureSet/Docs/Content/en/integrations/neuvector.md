# NeuVector

Receive [NeuVector](https://open-docs.neuvector.com/) (SUSE Security) container runtime alerts and CVE scan reports in OneUptime's Security Events as they happen, tie findings to the Kubernetes clusters and nodes you monitor, and quarantine compromised containers from Security Playbooks. NeuVector's JSON webhook pushes events outbound over HTTPS to a NeuVector connection using HTTP Basic Auth, so nothing is polled and your controller never needs inbound internet access unless you enable container quarantine.

:::cards
- [Set up the connection](#set-up-the-connection): Create a NeuVector connection, configure its JSON webhook and attach Response Rules.
- [What is received](#what-is-received): How NeuVector threats, incidents, violations, CVE reports and compliance findings map to OCSF events and Entity Risk.
- [Quarantine containers with playbooks](#quarantine-containers-with-playbooks): Isolate compromised containers and Kubernetes pods with approval, Protected Entities and one-click release.
- [Troubleshooting](#troubleshooting): What each error means and how to fix it.
:::

## How it works

```mermaid title="From a NeuVector event to a security case and quarantine"
flowchart TB
    nv["NeuVector raises an<br/>alert or CVE report"] --> rule["A Response Rule fires<br/>the oneuptime webhook"]
    rule --> ingest["POST to OneUptime<br/>with Basic Auth"]
    ingest --> event["Stored as OCSF,<br/>linked to cluster"]
    event --> play["Opens a case or<br/>updates Entity Risk"]
```

NeuVector's Response Rules send matching security events and CVE scan reports through a JSON webhook to OneUptime's Security Events ingest (`/security-events/v1/ingest?connection=<id>&format=neuvector`). Because NeuVector webhooks authenticate with HTTP Basic Auth rather than custom headers, OneUptime accepts username `oneuptime` with your server telemetry ingestion key as the password, keeping the secret out of the URL.

- Runtime threats, incidents, network policy violations and denied admission control events are stored as [OCSF](https://schema.ocsf.io/) Detection Finding events (class `2004`) and open cases at the connection's **Open Cases From** severity.
- CVE scan reports (`Container.Scan.Report`, `Host.Scan.Report`, `Registry.Scan.Report`, `Platform.Scan.Report`) are stored as Vulnerability Finding events (class `2002`). They do not open a noisy case on every scan; instead, they add risk points once per report type to the affected node's **Entity Risk**, so high-severity CVEs combine with runtime alerts to open a case when risk crosses your threshold.
- Compliance violations are stored as Compliance Finding events (class `2003`) and feed **Entity Risk** the same way.
- `Container.Quarantined` and `Container.Unquarantined` events are stored as Informational events and never open cases, preventing feedback loops when OneUptime quarantines a workload.

## Before you begin

- In OneUptime, the Project Owner, Project Admin or Security Admin role. Security Members and Security Viewers can see connections, but cannot change them.
- NeuVector 5.x (written against NeuVector v5.7.0) with access to `Settings > Configuration > Webhooks` and `Policy > Response Rules`.
- Outbound HTTPS from the NeuVector controller to your OneUptime installation.
- To quarantine containers from playbooks too: OneUptime able to reach the NeuVector controller REST API (typically port `10443`) and a NeuVector API key (or user account) with permission to view and quarantine workloads.

## Set up the connection

:::steps
### Add the connection in OneUptime

Open **Products → Security Events → Connections** (`/dashboard/{projectId}/security-events/connections`), click **Add connection**, choose **NeuVector**, and click **Next**. To receive alerts and CVE reports alone, leave every controller setting empty; to enable container quarantine, fill in the controller settings below.

### Test it before you save

Click **Test these settings** under **Test before saving**. With no Controller URL set, the test confirms push-only mode without making outbound requests. With a Controller URL set, OneUptime checks connectivity, TLS verification, authentication and workload read access. Click **Next**, give the connection a **Name** on the **Alerts** step, choose **Open Cases From**, and save.

### Add the JSON webhook in NeuVector

Saving the connection opens **Send alerts** (which you can reopen from the connection's row). Pick a server ingestion key, then in the NeuVector console open `Settings > Configuration > Webhooks`, click `Add`, turn on `Use Basic Auth`, and enter:

| NeuVector field | Value |
| --- | --- |
| Name | `oneuptime` |
| Type | `JSON` |
| URL | `https://oneuptime.com/security-events/v1/ingest?connection=YOUR_CONNECTION_ID&format=neuvector` |
| Username | `oneuptime` |
| Password | Your OneUptime server telemetry ingestion key |

### Attach Response Rules

Open `Policy > Response Rules` and add rules whose `Actions` include `webhook` pointing to `oneuptime`:

- `Security Event` rule: matches runtime threats, process/file/privilege incidents and network policy violations.
- `CVE Report` rule (optional): forwards container, host, registry and platform vulnerability scan reports.

As soon as a matching event fires, **Send alerts** reports the arrival time and links directly to **View alerts**.
:::

| Setting | What to enter |
| --- | --- |
| **Controller URL** | Only to quarantine containers: where OneUptime reaches the NeuVector controller REST API, over `https` (typically port `10443`), such as `https://neuvector-controller.example.com:10443`. |
| **Username** | Under **More fields**, optional: only when signing in with a NeuVector user account instead of an API key. Needs a role allowed to quarantine workloads. |
| **API key** | Only to quarantine containers: a NeuVector API key in `name:secret` format with permission to view and quarantine workloads. Recommended over username and password; encrypted at rest and never returned by the API. |
| **Password** | Under **More fields**, optional: the password for the NeuVector user account above, when not using an API key. Encrypted at rest and never returned by the API. |
| **CA certificate** | Under **More fields**, optional: your cluster or private CA's certificate in PEM format when it signed the controller's certificate. OneUptime verifies the controller's TLS certificate against it and never skips TLS verification. |

## What is received

Every NeuVector event is stored with vendor and product `NeuVector` and mapped to OCSF:

| NeuVector payload | OCSF class | Opens cases | Feeds Entity Risk |
| --- | --- | --- | --- |
| Threats (`threat_id`, IPS/WAF/DLP) | Detection Finding (`2004`) | At **Open Cases From** | Yes |
| Runtime Incidents (process, privilege, file, tunnel, package) | Detection Finding (`2004`) | At **Open Cases From** | Yes |
| Network Policy Violations (`policy_action`) | Detection Finding (`2004`) | At **Open Cases From** | Yes |
| Admission Control (`Denied`, `Violation`) | Detection Finding (`2004`) | At **Open Cases From** | Yes |
| CVE Scan Reports (`*.Scan.Report`) | Vulnerability Finding (`2002`) | Via Entity Risk threshold | Yes (once per report type) |
| Compliance Violations (`Compliance.*.Violation`, CIS) | Compliance Finding (`2003`) | Via Entity Risk threshold | Yes (once per check type) |
| `Container.Quarantined` / `Container.Unquarantined` | Detection Finding (`2004`, Informational) | Never | No |
| `Exposure.Report` (if forwarded via JSON syslog) | Network Activity (`4001`, Informational) | Never | No |

Each event ties back to the infrastructure OneUptime already monitors:

- `host_name` populates **Principal Host** and **Target Host**, linking directly to OneUptime **Hosts**, **Kubernetes Nodes** and **Entity Risk**.
- `cluster_name` is stored in observables and `k8s.cluster.name`, linking to your **Kubernetes Cluster** and any **Incident** affecting it.
- Container and pod workloads are attached as **Container** entities formatted as `<namespace>/<workload_name>` (or `<workload_name>` for standalone containers), so cases group per compromised pod rather than merging unrelated pods on the same node.
- Critical and high CVE IDs from scan reports are stored in `neuvector.cve.*` attributes and observables so you can search any CVE across clusters.

## Quarantine containers with playbooks

When your NeuVector connection has a **Controller URL** and credentials configured, Security Playbooks can isolate and release compromised containers:

- **Quarantine the container in NeuVector** — resolves the case's **Container** entity in NeuVector and calls `PATCH /v1/workload/{id}` with `{"config": {"quarantine": true}}`, blocking all network traffic to and from that pod. Because it is a disruptive action, it waits for approval by default.
- **Release the container in NeuVector** — lifts quarantine (`{"config": {"quarantine": false}}`), also available as a one-click **Release** undo directly on the playbook run.

Important safety behaviours:

- **Containers and pods only:** NeuVector's REST API quarantines container and pod workloads, not Kubernetes worker nodes or Linux hosts. Host-only alerts are never sent to NeuVector quarantine.
- **Pod container resolution:** In Kubernetes, NeuVector only accepts quarantine on the pod container (`share_ns_with` empty). If a container ID points to a child application container, OneUptime automatically follows `share_ns_with` to quarantine the pod container.
- **Ambiguity protection:** If a bare container name without a namespace matches multiple running pods across namespaces, OneUptime refuses to guess and fails the step clearly rather than quarantining the wrong pod.
- **Protected Entities:** Add critical namespaces or workloads under **Security Events → Protected Entities** with type **Container** (for example `kube-system/*` or `neuvector/*`) so playbooks never quarantine them.

## Troubleshooting

| Symptom | Cause and fix |
| --- | --- |
| Webhook returns HTTP `401` | Check that `Use Basic Auth` is enabled in NeuVector with username `oneuptime` and an active server telemetry ingestion key as the password. |
| Webhook returns HTTP `400` | Verify the URL includes `?connection=<id>&format=neuvector` copied from **Send alerts**, and that the NeuVector webhook `Type` is set to `JSON`. |
| Controller test fails with an untrusted certificate error | NeuVector controllers commonly use a self-signed or cluster CA certificate on port `10443`. Paste the signing CA certificate (PEM) under **More fields → CA certificate**. |
| Quarantine returns HTTP `401` or `403` | Confirm the **API key** is formatted as `name:secret`, has not expired, and belongs to a NeuVector role permitted to view and quarantine workloads. |
| Quarantine reports that the workload cannot be quarantined | Host-network pods (`hostNetwork: true`) and NeuVector's own system containers have `cap_quarantine: false` in NeuVector and cannot be quarantined. |

:::details NeuVector sends its alerts, but none is stored
OneUptime stores what NeuVector sends within the request that brings it, whether or not background workers run: nothing is stored later. When it cannot store an alert, it answers `503` with `Retry-After`, and **Test connection** shows a failed **Security event storage** check. On a self-hosted install, check that ClickHouse runs and that the app can reach it.
:::

## Next steps

:::cards
- [Security Events](/docs/telemetry/security-events): Search, correlate and alert on what NeuVector sends.
- [Security Cases](/docs/telemetry/security-cases): Work the cases NeuVector's detections open, and quarantine containers from playbooks.
- [Integrations Overview](/docs/integrations/index): The other tools you can connect.
:::
