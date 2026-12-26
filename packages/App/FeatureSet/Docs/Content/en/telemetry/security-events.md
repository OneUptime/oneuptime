# Security Events (SIEM)

OneUptime keeps security events beside your logs, traces and metrics, and gives every one the same shape, [OCSF](https://schema.ocsf.io/) (the Open Cybersecurity Schema Framework), whatever format it arrived in. Send events from any source, search them, and find the ones that matter with Sigma detection rules, threat intelligence and monitors. What they find becomes [cases](/docs/telemetry/security-cases) to work, and playbooks respond to them.

:::cards
- [Send events](#send-security-events): An HTTPS POST, a Fluent Bit output, or a connection to a security product.
- [Search and correlate](#explore-security-events): The Events explorer and the Correlate graph.
- [Hunts](#hunts): Saved searches that run on a schedule and tell people when they find something.
- [Detection rules](#detection-rules): Sigma rules that open cases and alerts.
- [Monitors](#security-events-monitors): Counts over a rolling window, with a status that recovers.
:::

## How it works

```mermaid title="From a security source to an alert"
flowchart TB
    subgraph sources["Sources"]
        direction LR
        api["Ingest API"] ~~~ connections["Connections: Sentinel,<br/>CrowdStrike and more"]
    end
    sources --> normalize["Normalized to OCSF,<br/>tagged with threat intel"]
    normalize --> events["Security events"]
    events --> rules["Detection rules<br/>(Sigma)"]
    events --> monitors["Security Events<br/>monitors"]
    rules --> act["Cases, alerts<br/>and findings"]
    monitors --> act
```

Open **Products → Security Events**, under **Security**. Its menu has a section for each part of Security, and a page of its own for each thing in it:

| Page | Section | What it is for |
| --- | --- | --- |
| **Overview** | Overview | How Security is set up, what needs someone now, and how fast cases are handled |
| **Open Cases** | Security Cases | The queue: every case not closed yet, grouped by what it is about |
| **Assigned to Me** | Security Cases | The open cases assigned to you |
| **Unassigned** | Security Cases | The open cases nobody has picked up |
| **Closed Cases** | Security Cases | The cases closed with a verdict, the latest first |
| **All Cases** | Security Cases | Every case, open or closed |
| **Events** | Events | Search and filter every event, and open one to see all its fields |
| **Hunts** | Events | Searches saved from Events, opened again in one click or run on a schedule that tells people when they find something |
| **Hunt Library** | Events | Ready-made hunts to try on Events or add to your hunts, each with the events it reads and whether they arrive |
| **Campaigns** | Events | Every address that sent attack requests, and whether any of its requests got through |
| **Entity Risk** | Events | Every user, host and address scored by what was found about it this week, the riskiest first |
| **Correlate** | Events | A graph of the events that share a host, a user or an IP address |
| **Detection Rules** | Detections | Sigma rules that run on a schedule and open cases |
| **Rule Exceptions** | Detections | What your rules skip on purpose, such as a scanner or a planned test, each with who added it and why |
| **Watchlists** | Detections | The lists your rules match against, such as VIP users, critical hosts, known-bad file hashes and the addresses admins may sign in from |
| **Rule Library** | Detections | Ready-made detection rules to add, each with the events it reads and whether they arrive, the recommended ones marked |
| **Threat Intel** | Detections | STIX/TAXII feeds of known-bad indicators |
| **ATT&CK Coverage** | Detections | The MITRE ATT&CK techniques your rules cover |
| **Playbooks** | Playbooks | Steps that run on cases, by themselves or by hand |
| **Approvals** | Playbooks | The playbook steps waiting for someone to approve or reject them |
| **Playbook Runs** | Playbooks | What each playbook did, step by step |
| **Automatic Response** | Playbooks | The policies that challenge or block an attacking address as the detection is made, each with its trial run and guardrails |
| **Blocklist** | Playbooks | The addresses your project blocks, until when, and where each block is enforced |
| **Blocklist Feeds** | Playbooks | The secret URLs your firewalls and proxies read the blocklist from, and each one's fetches |
| **Protected Entities** | Playbooks | The users, hosts and addresses no playbook contains and no block touches |
| **Settings** | AI | Whether OneUptime AI triages each new case |
| **Connections** | Connections | Your logs, the security products OneUptime polls, and the SIEMs it sends to |
| **Setup Guide** | Connections | Snippets to send events, filled in with your ingestion key |
| **Case Priorities** | Settings | How urgent a case is: the project's own priorities, most urgent first |
| **Response Targets** | Settings | How fast a case at each priority must be taken on and contained |
| **Case Statuses** | Settings | The steps a case moves through, and what a case in each counts as |
| **Custom Fields** | Settings | The fields your team fills in on every case, such as the business unit it is about |
| **Note Templates** | Settings | Ready-made text for the notes your team writes on its cases |
| **Numbering** | Settings | The text in front of case numbers, and the number the next case gets |
| **Risk Scoring** | Settings | Whether an entity's risk opens a case, at what risk, and how much each entity matters |
| **Erasure Requests** | Settings | People erased from Security Events on request, and what each erasure changed |

**Detections**, **Playbooks**, **AI**, **Connections** and **Settings**, set up once, stay folded until you open them. New to Security? [Get Started with Security](/docs/telemetry/security-getting-started) sets it up in two clicks.

## Before you begin

Security data is read only by the Project Owner and Project Admin roles and by the three Security roles; other roles see nothing in Security Events. See [Roles](/docs/permissions/reference#roles).

| Role | What it can do |
| --- | --- |
| Security Admin | Everything: events, cases, playbooks, detection rules, threat intel feeds and connections |
| Security Member | Read events and threat intel, work cases, run playbooks and approve their steps, block addresses, and create, change and delete detection rules and feeds. It can't set up playbooks or connections, or delete security data. |
| Security Viewer | Read events, cases, playbooks, the blocklist, rules, feeds, indicators and connections |

## Send security events

:::steps
### Create an ingestion key

Open **Project Settings → Telemetry & APM → Ingestion Keys** and click **Create Ingestion Key**. Security events use the same keys as the rest of your telemetry.

### Post your events

Send JSON to `/security-events/v1/ingest` with the key in `x-oneuptime-token`:

:::tabs
@tab OCSF
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=ocsf" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -H "x-oneuptime-service-name: my-security-source" \
  -d '{ "events": [ { "class_uid": 3002, "severity_id": 4, "status": "Failure", "message": "Failed logon for alice", "actor": { "user": { "name": "alice" } }, "src_endpoint": { "ip": "203.0.113.7", "hostname": "laptop-alice" } } ] }'
```
@tab Google UDM
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=udm" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "metadata": { "event_type": "USER_LOGIN" }, "principal": { "hostname": "laptop-alice", "user": { "userid": "alice" }, "ip": ["203.0.113.7"] }, "security_result": [{ "severity": "HIGH", "action": ["BLOCK"] }] } ] }'
```
@tab Generic JSON
```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: YOUR_INGESTION_TOKEN" \
  -d '{ "events": [ { "severity": "high", "event_type": "ssh_brute_force", "message": "12 failed SSH logins in 60s", "username": "root", "hostname": "web-01", "src_ip": "203.0.113.7" } ] }'
```
:::

The endpoint answers `200` once the events are queued. An event sent without a time, like these, is placed at the moment it arrives.

### Find them in Events

Open **Products → Security Events → Events**. The events show within a few seconds, with their severity, class, user, host and IP addresses filled in.
:::

### Formats

| `format` | What it reads | Also accepted |
| --- | --- | --- |
| `ocsf` | OCSF event JSON (`class_uid`, `severity_id` and so on) | None |
| `udm` | Google SecOps (Chronicle) UDM events (`metadata.event_type` and so on) | `chronicle`, `google-secops` |
| `google-secops-alert` | Google SecOps detections and alerts: SOAR webhooks and the detections stream | `secops-alert`, `detection` |
| `crowdsec` | CrowdSec's alerts, as its `http` notification plugin sends them (see [CrowdSec](/docs/integrations/crowdsec)) | `crowdsec-alert` |
| `neuvector` | NeuVector (SUSE Security) JSON webhook and syslog payloads: runtime threats, incidents, violations, CVE scan reports and compliance findings (see [NeuVector](/docs/integrations/neuvector)) | `neuvector-webhook` |
| `generic` | Any other JSON, read by common field names | None |

Name the format with `?format=`, with the `x-oneuptime-security-event-format` header, or with a top-level `"format"` field. Leave it out, and each event's format is worked out on its own, so one webhook can mix detections with raw events.

- The body can be one event, an array of events, or `{ "events": [...] }`.
- A batch can be gzip-compressed, sent with `Content-Encoding: gzip`: it is read as the same batch uncompressed. Fluent Bit's `http` output compresses with `compress gzip`, Vector's `http` sink with `compression = "gzip"`, and Logstash's `http` output with `http_compression => true`. Only JSON is read compressed: a compressed body of any other type is refused with `400`.
- The `x-oneuptime-service-name` header names the telemetry service the events belong to. Without it, they belong to the service named after the first event's product or vendor, or to `Security Events`.
- Nothing is dropped because it didn't map: every field of the source arrives in the event's attributes.

### Generic JSON fields

A generic event is read by common field names:

| Field of the event | Read from the first of |
| --- | --- |
| `message` | `message`, `msg`, `summary`, `description`, `title` |
| `severityName` | `severity`, `severity_name`, `level`, `priority`, `risk_level` |
| `time` | `timestamp`, `time`, `@timestamp`, `event_time`, `created_at` |
| `principalUser` | `user`, `username`, `user_name`, `account`, `actor` |
| `principalHost` | `host`, `hostname`, `computer`, `device`, `machine` |
| `principalIp` | `source_ip`, `src_ip`, `client_ip`, `ip` |
| `targetIp` | `destination_ip`, `dest_ip`, `dst_ip`, `target_ip` |
| `className` | `event_type`, `category`, `type`, `action` |
| `ruleName` | `rule`, `rule_name`, `signature`, `detection` |
| `productName` | `product`, `product_name`, `source`, `log_source` |
| `processName` | `process_name`, `process.name`, `proc.name`, `comm` |
| `processPath` | `process_path`, `Image`, `NewProcessName`, `exe`, `process.executable` |
| `processCommandLine` | `command_line`, `CommandLine`, `cmdline`, `process.command_line`, `proc.cmdline`, `process` |
| `parentProcessName` | `parent_process_name`, `process.parent.name`, `proc.pname` |
| `parentProcessPath` | `parent_process_path`, `ParentImage`, `ParentProcessName`, `process.parent.executable` |
| `parentProcessCommandLine` | `parent_command_line`, `ParentCommandLine`, `process.parent.command_line`, `proc.pcmdline` |

A severity word becomes an OCSF level: `info` reads as Informational, `warning` as Low, `error` as Medium, `alert` as Critical and `emergency` as Fatal.

### Forward with Fluent Bit

To send security logs you already collect, such as auditd, syslog or Falco, add an `http` output to Fluent Bit:

```ini title="fluent-bit.conf"
[OUTPUT]
    Name             http
    Match            security.*
    Host             oneuptime.com
    Port             443
    tls              On
    URI              /security-events/v1/ingest
    Format           json
    compress         gzip
    Json_date_key    timestamp
    Json_date_format iso8601
    Header           x-oneuptime-token YOUR_INGESTION_TOKEN
    Header           x-oneuptime-service-name my-security-source
    Retry_Limit      5
```

The **Setup Guide** page, under **Connections**, has these snippets with your own host and key filled in.

### Find security events in your logs

**Your logs**, at the top of **Connections**, turns the logs you already send OneUptime into a source. With **Find security events in your logs** on, the project's new logs are read every minute, and each SSH or Windows sign-in, sudo command, cloud audit record, security product's CEF or LEEF record, Palo Alto Networks, FortiGate or Cisco ASA firewall record, Kubernetes audit record, web attack and request for a sensitive file in them is stored as a security event. See [Get Started with Security](/docs/telemetry/security-getting-started#find-security-events-in-your-logs) for what each kind covers.

Each kind reaches OneUptime as ordinary logs:

| Kind | Send it from |
| --- | --- |
| SSH sign-ins, sudo | A Linux machine's journal or auth log, with the [OpenTelemetry Collector](/docs/telemetry/host-otel-collector) |
| Windows events | The collector's `windowseventlog` receiver on the machine, or a forwarder that writes each event as JSON, such as NXLog or Winlogbeat. A [host](/docs/telemetry/hosts) added to OneUptime also reads Sysmon, Microsoft Defender and PowerShell where it has them |
| AWS CloudTrail | A trail delivered to CloudWatch Logs, read by the collector's `awscloudwatch` receiver, or, for an account connected under **Cloud**, [Cloud audit logs](#read-your-cloud-accounts-audit-logs) |
| Google Cloud audit logs | A log sink to Pub/Sub, read by the collector's `googlecloudpubsub` receiver with `encoding: raw_text`, or, for a project connected under **Cloud**, its [stream](/docs/telemetry/cloud-streaming-google-cloud) or [Cloud audit logs](#read-your-cloud-accounts-audit-logs) |
| Azure activity and Entra ID logs | A diagnostic setting that streams to an Event Hub, read by the collector's `azureeventhub` receiver with `format: raw`, or to the event hub of a connected subscription's [stream](/docs/telemetry/cloud-streaming-azure), or, for a subscription's Activity Log, connected under **Cloud**, [Cloud audit logs](#read-your-cloud-accounts-audit-logs) |
| Azure Key Vault, Storage and SQL logs | A resource's diagnostic setting that streams to an Event Hub, read by the collector's `azureeventhub` receiver with `format: raw`, or the diagnostic settings of a connected subscription's [stream](/docs/telemetry/cloud-streaming-azure), with its logs. See [Azure resources' own audit logs](#azure-resources-own-audit-logs) |
| OpenStack audit trail | A cloud's notifications and audit filter sent to its logs with `driver = log`, read by the agent's [logs profile](/docs/telemetry/openstack#who-did-what) |
| CEF, LEEF | The product's syslog, relayed by [rsyslog](/docs/telemetry/syslog) |
| Palo Alto Networks, FortiGate, Cisco ASA | The firewall's own syslog, relayed by [rsyslog](/docs/telemetry/syslog) |
| Kubernetes audit logs | The API server's audit log file, read by the collector's `filelog` receiver |
| Web attacks | A web server's access log, or HAProxy's, read by the collector's `filelog` receiver |

On **Your logs**, each kind says when it was last found, and **Check a log line** shows what a line you paste becomes, before any arrives. OneUptime reads it as the scans read your logs, with your [trusted proxies](#trusted-proxies) and your access logs' settings, so it names the client the stored event will, and saves nothing.

A threat a security product writes in your logs, such as a CEF or LEEF finding or a Palo Alto Networks, FortiGate or Cisco ASA threat, opens a [case](/docs/telemetry/security-cases) as a connected product's alert does, and adds to the risk of the user, host or address it names. **Open cases from**, on **Your logs**, says from which severity: **High and above** unless you choose another, or **Never**. The product's sign-ins and blocked connections stay events, for your rules to read.

A record that reaches OneUptime two ways is stored once: a Microsoft Entra ID sign-in its connection reads and Azure's export of it in your logs, a CloudTrail record in your logs and in a connected AWS account's audit log, or an audit record a cloud account's stream sends that **Cloud audit logs** reads too.

#### Azure resources' own audit logs

A key vault, a storage account and an Azure SQL database each keep an audit log of their own, which records every request. Only what a security team looks at becomes a security event:

| Resource | What becomes a security event |
| --- | --- |
| Key vault (`AuditEvent`) | A request the vault refused; a secret handed out; a secret, key, certificate or the vault deleted, purged or backed up; its access policy changed; and a change to what it holds. Not the 401 every Azure SDK client gets on its first call, made without a token to learn the tenant: Key Vault logs it under its `Authentication` operation |
| Storage account (`StorageRead`, `StorageWrite`, `StorageDelete`) | A request refused for want of a right; one served with no credential at all, but a static website's pages and a CORS preflight; a container's, share's, queue's or table's access list changed, or the whole of one deleted; and a write or delete a shared access signature (SAS) signed. Not a read that succeeded, a SAS read included |
| Azure SQL (`SQLSecurityAuditEvents`) | A failed sign-in; a sign-in on a new connection, not a pooled connection's reuse; a permission granted, denied or revoked, a role's member or a password changed, an impersonation, and a login, user or role created, altered or dropped; and an action whose permission check failed. Not a batch, the bulk of an audit |

A storage account's successful reads are most of what it logs: a SAS is how most apps hand files to browsers. They stay in Logs, whole, on the account's **Logs** tab: search there for `"type":"SAS"` to see what a shared access signature read. Each event names its resource by its ID, a storage service's its account too, so it shows on that resource's **Security Events** page, and a record that arrives twice is stored once.

### Read your cloud accounts' audit logs

An AWS account, Google Cloud project or Azure subscription [connected under **Cloud**](/docs/telemetry/cloud-accounts) needs no log pipeline. Turn on **Cloud audit logs**, under **Your OneUptime data** on **Connections**, and each read of the account keeps its audit log as security events:

| Cloud | What is read |
| --- | --- |
| AWS | CloudTrail's management events that change something, in each Region the account uses: console sign-ins, changes and calls AWS refused |
| Google Cloud | The Admin Activity audit log: changes to resources and to who may reach them, and calls Google refused |
| Azure | The Activity Log: changes made in the subscription, operations that failed, Azure Policy refusals and Defender for Cloud alerts |

- Each record is read as **Your logs** reads it from a pipeline, so the rule library's CloudTrail, Google Cloud and Azure rules match it.
- An event is stamped when it is stored, with the record's own time in `oneuptime.cloud.record_time`: an audit log reaches OneUptime minutes late, and a rule reads events by their time.
- The account's own read brings nothing more: data events, Data Access logs and Microsoft Entra ID's logs still take **Your logs** or a [connection](/docs/integrations/microsoft-entra-id).
- Each event names the cloud resources its record is about by their own IDs - an ARN, an Azure resource ID, a Google Cloud resource name - so it shows on each one's **Security Events** page, and on a serverless function's once its telemetry sets `cloud.account.id` and `cloud.region`.

### OneUptime's own probes in your network flows

Turn on **Network flows**, under **Your OneUptime data** on **Connections**, and the flows your network devices export are read for port scans, network sweeps, traffic with known-bad addresses and large transfers out. A probe's own work looks like a scan there: polling 40 devices over SNMP reaches port 161 on 40 hosts every five minutes. So traffic from one of OneUptime's own probes that is exactly what the probe is set to do is set aside:

- the network devices it polls, pinged and asked over SNMP on their port;
- the range of each of its discovery scans, while the scan runs;
- the hosts and ports its monitors check.

It is kept as an Informational event, `oneuptime-probe-traffic`, naming the probe, and no rule reads it. **Network flows** says how many it set aside in the last day, with **See them**. Anything else from a probe's address is counted as anyone's traffic is, and a sweep or scan beyond the probe's work is reported, naming the probe. A probe is known by the address it checks in from and the addresses on its own network interfaces, which it lists each time it checks in. A custom probe without host networking, such as a Kubernetes pod or a container on a Docker bridge network, is known by its host's addresses too, which `PROBE_HOST_IP_ADDRESSES` gives it: until it has them, its polling leaves from an address it is not known by and is reported as sweeps. See [What a probe sends when it checks in](/docs/probe/custom-probe#what-a-probe-sends-when-it-checks-in).

### Connect a security product

**Connections** polls a security product for you and imports its new records as security events. A connection holds the product's settings and an encrypted credential; a worker polls it on the interval you set and skips records it already imported. A saved credential is only ever sent to the address it was entered for: changing the server, the region or the tenant asks for it again.

| Product | Imports | Setup guide |
| --- | --- | --- |
| Google SecOps (Chronicle) | Rule detections, curated detections and alerts, as Detection Findings | [Google SecOps](/docs/integrations/google-secops) |
| Microsoft Sentinel | Incidents, as Incident Findings | [Microsoft Sentinel](/docs/integrations/microsoft-sentinel) |
| Microsoft Defender XDR | Alerts, as Detection Findings | [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr) |
| CrowdStrike Falcon | Alerts, as Detection Findings | [CrowdStrike Falcon](/docs/integrations/crowdstrike-falcon) |
| Splunk Enterprise Security | Notable events, or any search, as Detection Findings | [Splunk Enterprise Security](/docs/integrations/splunk) |
| Elastic Security | Detection alerts, as Detection Findings | [Elastic Security](/docs/integrations/elastic-security) |
| AWS Security Hub | Findings, as Detection and Compliance Findings | [AWS Security Hub](/docs/integrations/aws-security-hub) |
| Okta System Log | Sign-in, MFA, account and policy events | [Okta System Log](/docs/integrations/okta) |
| Microsoft Entra ID | Sign-ins, directory changes and risk detections, failed background and app sign-ins if you choose, and the Microsoft 365 audit log's mail forwarding, sharing and phishing verdicts | [Microsoft Entra ID](/docs/integrations/microsoft-entra-id) |
| Google Workspace | Sign-ins, Google's own findings, admin changes and app grants, and Drive sharing | [Google Workspace](/docs/integrations/google-workspace) |
| Cloudflare | What its firewall blocked, challenged and logged at the edge, as HTTP Activity | [Cloudflare](/docs/integrations/cloudflare) |
| CrowdSec | The alerts its notification plugin sends, as Detection Findings, and bans of the addresses you block | [CrowdSec](/docs/integrations/crowdsec) |
| NeuVector | Container runtime alerts and CVE scan reports pushed via JSON webhook, plus container quarantine from playbooks | [NeuVector](/docs/integrations/neuvector) |

- The product's own alerts at or above **Open Cases From** (**High and above** unless you choose another level, or **Never**) open [cases](/docs/telemetry/security-cases), grouped by the user, host or address they are about.
- A connection reads records by the time the product created them, not by the time of the activity they describe. A SIEM rule that runs hourly creates detections long after the events it matched, and they are still imported.
- The first poll looks back 24 hours, so a new connection shows recent records at once.
- A CrowdSec connection is never polled: CrowdSec sends each alert as it raises it, through the notification the connection's **Send alerts** gives.
- **Test connection**, in the connection's row, checks access to the product and that OneUptime's own workers are running, and imports nothing. **Run now** polls straight away.

## What an event holds

Every event is stored with typed fields and its source payload:

| Group | Fields |
| --- | --- |
| Classification | `categoryName`, `className`, `activityName`, `statusName`, with their OCSF ids (`categoryUid`, `classUid`) |
| Severity | `severityName`, one of Unknown, Informational, Low, Medium, High, Critical, Fatal or Other, and `severityId` |
| Who did it | `principalUser`, `principalHost`, `principalIp`, `principalProcess` |
| What it touched | `targetUser`, `targetHost`, `targetIp`, `targetPort`, `targetResource` |
| The process | `processName`, `processPath` and `processCommandLine`: in a process activity the process launched, opened, injected into or ended, otherwise the process that acted. `parentProcessName`, `parentProcessPath` and `parentProcessCommandLine`: the process that started it |
| Source | `productName`, `vendorName`, `ruleId`, `ruleName`, `eventUid` |
| Content | `message`, `mitreTactics`, `mitreTechniques` and `observables`: every user, host, IP address, domain and hash taken from the event |
| Attributes | The whole source payload, flattened to dotted keys |

Events stored before OneUptime 14.0.84 leave the process fields empty and name their process only as `principalProcess`, the process that acted. They are not filled in afterwards: they keep what they were stored with until their retention ends.

### Which address an event names

An event names the address a request came from only when the request's sender could not have written it. That address is verified, and it becomes the event's **Principal IP**: detection rules count it, threat intelligence matches it, and a case's **Response Plan** offers to block it. Any other address a request names is claimed: the event keeps it as **Claimed IP**, and nothing counts or blocks it.

- The connection's own address is verified: a server span's `network.peer.address`, the first field of a web server's access log line, or the client HAProxy writes first in its own. Nobody can write it into a request.
- Behind a proxy you trust, the connection's address is the proxy's, and the client is the address the proxy forwarded in `X-Forwarded-For`. Each proxy appends the address it took the connection from, so OneUptime reads the header from the right and takes the first address that is no proxy you trust. What a sender writes in the header lands on its left, and stays a claim.
- An address a request names about itself is claimed: `client.address`, which instrumentation fills from the left of the header, the rest of `X-Forwarded-For`, and `Forwarded`.

A claimed address is never blocked from a case: anyone can send `X-Forwarded-For: 192.0.2.44`, and a block would cut off whoever 192.0.2.44 is. An event with only a claimed address has a **Response Plan** that tells you to find the real one in your load balancer's or firewall's logs.

An event whose client a proxy you trust forwarded says which proxies it came through, as **Forwarded By**: in the order `X-Forwarded-For` lists them, the connection's own address last. They are in `oneuptime.request.forwarded_by`, and **Check a log line** says why each is trusted.

Record two things on your app's server spans so its addresses are verified: the connection's own address, `network.peer.address`, which OpenTelemetry's HTTP instrumentations set, and, behind a proxy, the `X-Forwarded-For` header, which they record as `http.request.header.x-forwarded-for` once you list it in `OTEL_INSTRUMENTATION_HTTP_CAPTURE_HEADERS_SERVER_REQUEST`. A JSON access log is read the same way: its client field, such as `remote_addr`, is the connection's address, and its `http_x_forwarded_for` field is the header.

#### Trusted Proxies

Security Events trusts a proxy to say who its client was when its address is:

| Trusted | Why |
| --- | --- |
| Listed under **Trusted Proxies** | You listed it |
| In the published ranges of an edge you connected, such as [Cloudflare](/docs/integrations/cloudflare) | While the connection exists |
| One of your own application load balancers: its public addresses, an AWS load balancer's own private addresses, an Azure Application Gateway's subnet, or a Google Cloud proxy-only subnet only your Application Load Balancers connect from | Unless you turn **Your Load Balancers** off |
| One of Google's front ends, behind your Google Cloud Application Load Balancer | With your load balancers, unless a TCP or SSL proxy load balancer of yours connects from them too |
| Private, loopback or link-local, such as `10.0.0.5` | While **Private Addresses** is on |

Where one of your load balancers that works at the TCP level connects from is never trusted, even listed: see [Proxies that work at the TCP level](#proxies-that-work-at-the-tcp-level).

**Security Events → Connections → More settings** holds **Trusted Proxies**, the list you write, and **Trusted Automatically**, which shows the rest and why. List a proxy under **Trusted Proxies**, one address or range a line, when nothing else trusts it: a CDN you have not connected, a load balancer that reaches your app over the internet, a reverse proxy such as nginx on a server with a public address in front of your app, or, while **Private Addresses** is off, an HTTP proxy inside your network, such as your ingress. Until you do, every attack through it is blamed on the proxy. A range wider than a proxy's, such as `0.0.0.0/0`, is refused: it would trust every address, so anyone could choose the address an attack is blamed on. A Project Owner, Project Admin or Security Admin edits the list, and every change is in the project's [audit log](/docs/configuration/audit-logs).

Your own application load balancers are the ones your [connected cloud accounts](/docs/telemetry/cloud-accounts) list: AWS Application Load Balancers, AWS Classic Load Balancers whose every listener is HTTP or HTTPS, Google Cloud Application Load Balancers and Azure Application Gateways. Each adds the client it forwards to `X-Forwarded-For`, and each is trusted by the addresses it reaches your app from, so that an attack through it is never blamed on the load balancer:

- Its public addresses. A Google Cloud load balancer appends its own address after the client's, and an Application Gateway reaches a public backend from its own address.
- An AWS load balancer's own private addresses, which it reaches your app from: its network interfaces in its subnets. Nothing else in those subnets is trusted. OneUptime reads them with `ec2:DescribeNetworkInterfaces`; if **Trusted Automatically** says a load balancer's private addresses couldn't be read, run your AWS connection's setup command again. A load balancer's new addresses are trusted after its cloud account's next read.
- An Azure Application Gateway's subnet, which can hold nothing but application gateways, while every gateway in it forwards HTTP. A gateway with a TCP or TLS listener passes on what a client wrote, so neither its subnet nor its public address is trusted.

**Your Load Balancers**, on **Trusted Automatically**, lists them, and a Project Owner, Project Admin or Security Admin can turn it off.

Behind a Google Cloud global external Application Load Balancer, or a classic one, your app's connections come from Google's front ends, not from the load balancer's own address. So while a connected Google Cloud project has one, Security Events trusts the front ends' ranges too: `35.191.0.0/16`, `130.211.0.0/22` and `2600:2d00:1:1::/64`, as Google's [load balancing firewall rules](https://cloud.google.com/load-balancing/docs/firewall-rules) list them. **Your Load Balancers** shows them on the list's last line, with the load balancers that bring them, and its switch turns them off too. Nobody outside Google connects from these ranges, and trusting them never lets anyone name a client: a request through somebody else's load balancer ends its `X-Forwarded-For` with that load balancer's address, which is not yours, so the event names it. But Google's TCP and SSL proxy load balancers connect from the same ranges and pass a request on as the client sent it, so while one of yours exists, or not every load balancer could be listed, the ranges are not trusted, and the line says why. If such a load balancer is in a Google Cloud project you have not connected, connect it, or turn **Your Load Balancers** off. Older versions of these docs said to list `35.191.0.0/16` and `130.211.0.0/22` under **Trusted Proxies**: while a TCP or SSL proxy load balancer of yours connects from them, they are not trusted even listed, and **Trusted Proxies** warns about each range of yours that holds them. You can take them off the list: **Your Load Balancers** trusts them when it's safe to.

Nothing else of yours is trusted automatically: not your hosts, Kubernetes nodes, probes or virtual machines, a NAT gateway, or a Network, Gateway or Azure load balancer. They forward nobody, or pass a request on as it came, so whatever runs on them could name any client: a request a monitor sends with headers of its own, a pod, a laptop behind the gateway. If one of them is your proxy, add it to **Trusted Proxies**. A Kubernetes ingress is trusted as the load balancer it is: a GKE ingress is a Google Cloud Application Load Balancer, an AKS Application Gateway ingress an Application Gateway, and an EKS ingress of class `alb` an AWS Application Load Balancer. An ingress controller inside your cluster forwards from a private address, which is trusted while **Private Addresses** is on; while it's off, list its addresses.

A change to any of these takes effect within a minute, and a new load balancer is trusted within five.

#### Proxies that work at the TCP level

A proxy that works at the TCP level adds nothing to `X-Forwarded-For`: it passes on the header the client wrote, and your app sees the connection come from the proxy. Trusted, it would let a client choose the address an attack is blamed on, and get somebody else's address blocked. Examples are an AWS Network Load Balancer without client IP preservation, Google Cloud's proxy Network Load Balancers, HAProxy in `mode tcp`, nginx's `stream` module, and a Kubernetes Service with `externalTrafficPolicy: Cluster`, which hands your ingress each connection from a node's address.

OneUptime finds the ones your [connected cloud accounts](/docs/telemetry/cloud-accounts) list, and never trusts the addresses they connect from, even where **Trusted Proxies** lists them:

- A Google Cloud regional or cross-region proxy Network Load Balancer: the proxy-only subnet of its region and VPC network, which every load balancer there shares, by its IPv4 range and, when the subnet is dual-stack, its IPv6 range. While only your Application Load Balancers use a proxy-only subnet, nothing else can be in it, and it is trusted as theirs.
- A Google Cloud global external or classic proxy Network Load Balancer: Google's front ends.
- An AWS Network Load Balancer that doesn't keep the client's own address, from its own addresses, one in each of its subnets, so anything else of yours in those subnets that is a proxy is still trusted: one with a target group of instances or IP addresses, over TCP or TLS, whose client IP preservation is off (IP targets have it off unless you turn it on); a dualstack one, which hands an IPv6 client to IPv4 targets from its own address; or one whose target groups OneUptime couldn't read. While its own addresses can't be read, none of its subnets is trusted.
- An AWS Classic Load Balancer with a TCP or SSL listener, from the subnets it is in.
- An Azure Application Gateway with a TCP or TLS listener: its subnet and its public address.

**Trusted Automatically** lists them under **Not trusted, even if listed**, each with why. Behind one, keep the client's own address on the connection: turn on client IP preservation, or put an Application Load Balancer in front. AWS load balancers are read as your cloud account's inventory is, so a change shows after its next read.

For a proxy OneUptime can't see, turn off **Private Addresses**, on **Trusted Automatically**. Off, a private address is trusted only when it's listed under **Trusted Proxies** or is one of your load balancers', so list your HTTP proxies inside your network first: until you do, every attack through one is blamed on it. A new project starts with **Private Addresses** off. A project from before it keeps trusting private addresses as it did: **Trusted Automatically** says what that risks, and so does the Security Events **Overview**, once, to whoever may change it, until it's off or someone dismisses the notice. A Project Owner, Project Admin or Security Admin flips it, and every change is in the project's audit log.

Whatever you choose, an address is never blocked automatically when it came through a private address that isn't listed or one of your load balancers': [automatic response](/docs/telemetry/security-automatic-response) leaves it for a person, and a playbook's **Block Address** step waits for approval, even one whose approval is turned off, naming the proxy it came through. A case's **Response Plan** says so beside the address's block: through which proxy it came, why OneUptime doesn't trust that proxy, and how to list it. A person who blocks it from there decides for themselves. Behind a private HTTP proxy of yours, list it under **Trusted Proxies**, and automatic response acts on what it forwards.

#### Access logs that end with X-Forwarded-For

Behind a load balancer, many web servers log the forwarded address last, as nginx's own `main` format does:

```nginx
log_format main '$remote_addr - $remote_user [$time_local] "$request" '
                '$status $body_bytes_sent "$http_referer" '
                '"$http_user_agent" "$http_x_forwarded_for"';
```

A line never says what its fields are, so its last field is read as `X-Forwarded-For` only once you turn on **Logs End With X-Forwarded-For**, on **Access Logs** under **More settings**, and then only:

- when the line's first field is a proxy you trust: a line from a client that reached your web server directly is that client's;
- in the combined format, with exactly one quoted field after the user agent and nothing after it;
- when that field is `-` or a list of addresses whose last has no port.

Leave it off when your format ends with another header that holds an address, such as `X-Real-IP`, or when your web server writes headers without escaping their quotes, as Express's `morgan` does: a request's own user agent could then add a field. A JSON access log needs no switch, since its fields are named.

#### Your own log format

If your web servers put `X-Forwarded-For` anywhere but last, give their format: **Log Format**, on **Access Logs** under **More settings**. Paste your nginx `log_format` as your `nginx.conf` writes it, or start from a known one, nginx's `main` or ingress-nginx's `upstreaminfo`. For example, a format that logs how long each request took after the header:

```nginx
log_format timed '$remote_addr - $remote_user [$time_local] "$request" '
                 '$status $body_bytes_sent "$http_referer" '
                 '"$http_user_agent" "$http_x_forwarded_for" $request_time';
```

Each line in your format is read field by field: the address that connected from `$remote_addr`, and `X-Forwarded-For` from `$http_x_forwarded_for`, wherever the format puts it. It is read as any `X-Forwarded-For` is: only when `$remote_addr` is a proxy you trust, and from the right. No other field is ever taken for either, and a line that is not in your format is read as before, with **Logs End With X-Forwarded-For** deciding its last field.

- nginx escapes the quotes a client sends, as `\x22`, so every quote in a line is one of your format's. A line with more quotes than your format, as a server that does not escape them writes (`escape=none`, Express's `morgan`), is no line of your format, and nothing in it is read as one.
- **Log Format** refuses a format whose `X-Forwarded-For` or `$remote_addr` cannot be told apart from the fields beside it, such as an unquoted header between two fields a client writes, and says to quote it, as `"$http_x_forwarded_for"`.
- ingress-nginx's `upstreaminfo` logs no `X-Forwarded-For`, so each line's client is its `$remote_addr`. If an Application Load Balancer or another HTTP proxy is in front of it, add `"$http_x_forwarded_for"` to your `log-format-upstream` to read the client it forwarded. Behind a Network Load Balancer, which passes on the header the client wrote, don't.
- When nginx sets `$remote_addr` from `X-Forwarded-For` itself, with its realip module or ingress-nginx's `use-forwarded-headers`, it believes whoever `set_real_ip_from` or `proxy-real-ip-cidr` names, and ingress-nginx's default names everyone. Log the address that really connected, `$realip_remote_addr`, beside `$http_x_forwarded_for`: Security Events then reads `$realip_remote_addr` as the connection, `$remote_addr` only as a claim, and decides with your Trusted Proxies.

A Project Owner, Project Admin or Security Admin gives it, and every change is in the project's audit log.

#### HAProxy's own logs

HAProxy's `option httplog` and `option httpslog` lines are read as HAProxy writes them, also behind the syslog header rsyslog adds in `/var/log/haproxy.log`, and need no **Log Format**: a format you gave for your web servers leaves them as they are. Each event names the client, what HAProxy answered and the request, and keeps the frontend, backend and server in `haproxy.frontend_name`, `haproxy.backend_name` and `haproxy.server_name`.

- HAProxy writes the address that connected to it. Behind a load balancer, have HAProxy write the client instead: accept the PROXY protocol from the load balancer (`accept-proxy` on its `bind` line), or set the client from the load balancer's `X-Forwarded-For` with `http-request set-src`, for the load balancer's connections only. Nothing a request carries, such as a header HAProxy captured, is read as the client.
- The size HAProxy logs counts the headers, so a 200 for a file that holds secrets, such as `/.env`, says nothing of what was sent, and is no event. The access log of the web server behind HAProxy records the size of what it sent.

### Hidden by a scrub rule

An IP Address scrub rule that redacts or masks your logs or traces hides the address an attack came from before Security Events reads them. The event is still stored, with no address, and wherever it would name the address it says a scrub rule hid it:

- **Principal IP**, in the event's panel, names the rule that hid it when it can, as a link to the logs' or traces' **Scrub Rules**. The filter beside it shows every event whose address a scrub rule hid.
- **Target IP** says the same when a rule hid where a connection went: a firewall's destination, or where data was sent. The filter beside it shows every event whose target address a scrub rule hid.
- **What happened next** says the request came from an address a scrub rule hid, and **Campaigns** groups such requests into one row of their own.
- A case whose events all lost their address says so on its **Response Plan**: in place of blocking the address, it tells you to find it in your load balancer's or firewall's logs and block it there, with **Open Scrub Rules**.
- The **Overview** names the rule that hides the addresses Security Events reads, with **Open Scrub Rules** too.

A rule that hashes keeps the address for Security Events, so the event names it, unless its token is older than 30 days or was made before tokens had a key: see [Scrub sensitive data](/docs/telemetry/drop-filters-and-scrub-rules#scrub-sensitive-data). To find these events, search `@oneuptime.request.client_address_hidden:scrub-rule`. What the rule left in the address's place, such as `[REDACTED]`, is in `oneuptime.request.client_address_scrubbed`. For a destination, search `@oneuptime.target_address_hidden:scrub-rule`.

A detection rule that counts per address should count per `principalIp` or `targetIp`, which name the address behind a hashing rule's token, as the Rule Library's rules do. A format's own address field, such as `openstack.audit.initiator_address` or `asa.src_ip`, holds only an address the log wrote, so it stays empty wherever a scrub rule hid one.

A rule that redacts or masks a user hides them the same way: where the event would name the user, **Principal User** or **Target User** says a scrub rule hid them. Where Security Events reads a user, a rule that hashes keeps the user for it: a request's `enduser.id` or `user.id`, an AI call's user, and a user a log line names, such as a cloud audit log's principal. So the event names the user behind the token, a case about them names the account, and a playbook can act on it as on any other user. What the rule left is in `oneuptime.principal_user_hashed_as` or `oneuptime.target_user_hashed_as`, so you can find the user in your logs and traces, which hold only the token. A token with no user kept for it, such as one made before tokens had a key, stays the event's user: rules count it as one account, and no playbook acts on it. A case whose events all had their user hidden says so on its **Response Plan**: in place of suspending the account, it tells you to find it in your identity provider's or your app's own logs, with **Open Scrub Rules**.

The event's panel says so under the user it names in **Principal User** and **Target User**: "Hashed in your logs as" the token, or "Hashed in your traces as" it for a user read from your traces. The token is a link that searches your logs or traces for it, from a day before the event to a day after, in the field the user was read from: a log line's body or one of its attributes, or a span's attribute, such as `user.id` or an AI call's user. That field is in `oneuptime.principal_user_hashed_field` or `oneuptime.target_user_hashed_field`. A user erased on request reads **Erased on request** instead, and the event shows their token: see [Erase a person](#erase-a-person).

## Explore security events

**Events** is a telemetry explorer like the Logs and Traces explorers: a chart of the window's events by severity, a sidebar of facets, the list, and a panel with every field and attribute of the event you open. The window, the filters and the search all live in the URL, so a filtered view can be shared and survives a refresh.

### Search

The search bar speaks the same language as the other telemetry explorers (see [Search Syntax](/docs/telemetry/search-syntax)):

| Syntax | Means | Example |
| --- | --- | --- |
| free text | The message contains it | `failed logon` |
| `"quoted phrase"` | Keep the words together | `"brute force"` |
| `<field>:<value>` | A typed field | `severity:Critical` |
| `@<attribute>:<value>` | A source attribute | `@threat.matched:true` |
| `-<filter>` | Not this | `-severity:Informational` |
| `<field>:(a OR b)` | Any of these values | `severity:(High OR Critical)` |
| `<field>:a*` | `*` is any text, `?` one character | `host:web-*` |
| `@<attribute>:*` | The attribute is present | `@threat.indicator_id:*` |
| `@<attribute>:~text` | The attribute contains the text | `@finding_info.title:~ransom` |
| `<field>:%<watchlist>%` | The field is on a [watchlist](#watchlists) | `user:%vip_users%` |

A field is either a short name (`severity`, `class`, `category`, `activity`, `status`, `vendor`, `product`, `rule`, `user`, `host`, `ip`, `targetuser`, `targethost`, `targetip`, `processname`, `commandline`, `parentprocessname`, `observable`, `tactic`, `technique`, `requestoutcome`, `trace`, `session`) or the field's own name, such as `severityName` or `principalHost`. Any other name is read as a source attribute. `observable:<value>` finds every event that mentions a value, on whichever side of the activity it was.

### Facets

The sidebar counts the window's events by **Source**, **Severity**, **Request Outcome**, **Event Class**, **Category**, **Activity**, **Status**, **Vendor**, **Product**, **Detection Rule**, **Principal User**, **Principal Host**, **Process** and **Parent Process**. Click a value to keep only its events, or the minus beside it to leave them out. Click it again to undo. The chart and every count describe exactly the events in the list.

### What happened next

An event read from a log line written inside a traced request is followed into that request. Its panel says how far the request got (**Rejected**, **Reached App**, **Errored** or **Reached Database**), who sent it, and links to its trace, its exception, its session replay and the log line itself. A log line, a trace and an exception that are part of an attack say so on their own pages too.

### A sensitive file your site served

A request for a file that holds secrets, such as `/.env`, `/.git/config`, `/.aws/credentials` or a copy of `wp-config.php`, is a leak when your site answered it with the file itself: whoever asked holds its passwords, keys and tokens. A single-page app answers every path it does not have with its own page and a 200, so a 200 alone never says so. OneUptime reads what the answer carried:

- A type that is no web page, such as `text/plain` or `application/octet-stream`: the file itself.
- A web page, or JSON for a file that is not JSON: your site's own page.
- Nothing in it: nothing was taken.
- A size and no type, as a web server's access log records it: the file itself when no other path got that size and your site answers 404 for the paths it does not have, and your site's own page when the same size answered two different paths. A request with nothing beside it, such as a scanner's lone `/.env`, is judged by what your site answered in the last day. When nothing tells, the request is no event.

A served file is Critical, and the Rule Library's **Sensitive file served** opens a case on it, with steps to take the file down and rotate what it holds. Every one of these requests counts toward **Scanning for sensitive files** too, a single-page app's included. An admin page your site serves, such as WordPress's, is never one, and `wp-config.php` that WordPress ran is your site's own. Cloudflare's firewall events do not say what your origin sent, so a request Cloudflare let through counts toward scanning only. An event's panel says what your site sent under **What happened next**. A project that turned on the recommended rules before **Sensitive file served** was one, and runs every other one, got it on upgrade, and **Overview** says so.

### Campaigns

**Campaigns** lists every address that sent attack requests as one row, with the kinds of attack, the tools and the requests it sent, and how many got through. The ones whose requests reached your app come first. A row your blocklist already holds says until when it is blocked or challenged, and names the range or network that holds it.

To block several attackers at once, select their rows and press **Block Addresses**. One dialog lists every address it blocks and every one it leaves out, with why: already blocked, one of your own or a protected one, one a signed-in user used in the last 30 days, or one OneUptime could not check. It blocks for 24 hours unless you choose another length, or challenges with **Challenge Instead**, and each block goes on your [blocklist](/docs/telemetry/security-cases#blocklist) as yours.

**Group by network** puts the addresses of one network on one row: by its ASN where your [Cloudflare](/docs/integrations/cloudflare) connection's events name one, and otherwise by its /24 for IPv4 or its /48 for IPv6. An ASN's row lists the ranges its addresses sent from. **Challenge This Network** says what it will do, where and for how long before it does it: 24 hours unless you choose another length, and the next step of the ladder for a network challenged before. Cloudflare holds a range in its challenge list, and an ASN as an IP Access Rule, which every plan has. A network's **View requests** opens what it sent in **Events**: an ASN's by the ASN its Cloudflare events carry, and a range's as a search for its addresses, such as `ip:203.0.113.*`, which you can change.

- A network that holds an address a signed-in user used in the last 30 days, or one of your own, is never challenged, and the dialog names who or what.
- A range wider than a /24 (a /48 for IPv6), and a whole ASN, take a Security Admin, a Project Admin or a Project Owner. An ASN's row also offers each of its ranges, which anyone who can block may challenge.
- When OneUptime cannot tell who uses a network, because it is a whole ASN or a scrub rule hides client addresses, only a Security Admin, a Project Admin or a Project Owner can challenge it, once they tick that they know.
- Nothing is blocked or challenged while Security Events is switched off on the server.

### Correlate

**Correlate** draws the events around a host, a user or an IP address: their event classes around what you searched, marked by their worst severity, and the other values seen in the same events on the outer ring. Click a class to list its events, or a value to correlate on it next. Every observable in an event's panel on **Events** opens **Correlate** on it.

## Hunts

A hunt is a search over your security events kept with a name: the search bar's text, the sidebar's filters, and how far back it looks. Open it again in one click, run it on a schedule that tells people when it finds something, and keep the events it finds on a case.

### Save a search as a hunt

On **Events**, search and filter until the list shows what you are after, then open **Hunts** on the toolbar and choose **Save as Hunt**. Name it, choose whether it runs on a schedule, and its page opens. **Events → Hunts** lists the project's hunts, each with its search, how often it runs, who it tells and what its last run found; **Create Hunt** there takes the search as you would type it on **Events**. A project keeps up to 200 hunts. A search can read a [watchlist](#watchlists), as `user:%vip_users%` does, and a hunt that reads a list the project does not have is refused when you save it.

A hunt's page is its search, opened on the Events explorer. Change the search or the filters there, and the hunt's header offers **Save Changes** and **Discard Changes**. **Edit** changes its name, its search, how far back it looks, its schedule and who it tells, and **Delete Hunt** is in its menu. A Security Member or higher can save, change and delete hunts, and a Security Viewer can open them.

A hunt saved with filters from the Events sidebar shows them in **Edit** under **Filters**, as Events draws them, each with an x to take it off. Add filters on the hunt's page, from the sidebar.

### Start from the Hunt Library

**Events → Hunt Library** lists ready-made hunts for what security teams look for most, such as failed sign-ins, encoded PowerShell, the AWS root account and shells opened in Kubernetes pods. Each shows what it finds, its search as you would type it on **Events**, and whether the events it reads arrive, as the **Rule Library** does for its rules. Narrow them by **Hunt category**, **Data** and **Status**, or search them.

**Try it** opens the search on **Events**, over the hunt's window, and saves nothing. **Add** saves it at once as one of the project's hunts, named and described in your language and not scheduled, as every new hunt is. It then says **Added**, and **Open** opens it, where you can give it a schedule.

### Run a hunt on a schedule

| Schedule | Runs |
| --- | --- |
| **Not Scheduled** | Only when you open it |
| **Every Hour**, **Every 6 Hours**, **Every Day**, **Every Week** | On its own, that often |

A scheduled hunt tells the people and teams you choose under **Notify**: at least one, and at most 50 in all. Each run:

- reads the events that arrived after the run before, up to two minutes ago, whenever they happened, so every event is searched once, even one that arrives late. The first run reads from when the schedule was set or the search last changed, and after an outage a run catches up on at most a day more than its interval. An event that arrives more than a day after it happened is stored and searchable, but no run counts it.
- counts the events its search finds there, exactly as **Events** would list them, reading only what the person it runs as can read.
- when it finds events, tells the people the hunt names, and the members of the teams it names, who can read hunts and security events.

A run opens no case and raises no alert: write what should open cases as a [detection rule](#detection-rules). A run whose search takes too long, or that cannot read the events, says why on the hunt and is tried again within the hour, from where it stopped.

A scheduled hunt runs as the person who last set its schedule, changed its search or saved it with **Edit**. An API key cannot set a schedule. When that person leaves the project or can no longer read security events, the hunt says so: open **Edit** and save it to run it as you.

### Run history

Each scheduled run is kept for 90 days. **Run history**, at the end of the line that says what a hunt's runs found, lists them newest first: when each ran and when the events it searched arrived, then how many it found, with **Show them** to open exactly those events on the hunt's page; that it found nothing; or why it could not run. Whoever can open a hunt can read its runs.

### Who is told

The notification **Hunt found security events** names the hunt and its search, how many events its run found and when they arrived, in your time zone and on the clock you chose in [your profile](/docs/introduction/your-account#edit-your-details), and links to the hunt's page on exactly those events: the **Arrived** filter over the day before them, which you can take off to see everything else in that time; no event's own words are in it. Everyone has it by email and push, and chooses its channels under **User Settings → Notification Settings**. Like other routine emails, it can be held back in an [email rollup](/docs/emails/notification-rollup).

To post what hunts find to Slack, Microsoft Teams, Mattermost or Matrix, add a rule to **Hunt Rules** under **Products → Security Events → Workspace → Slack** (or **Microsoft Teams**, or **Mattermost**, or **Matrix**), below the rules that post [security cases](/docs/telemetry/security-cases#post-to-slack-microsoft-teams-mattermost-and-matrix-channels). A rule names the channels to post to (and, in Microsoft Teams, the chats) and, if you want, the hunts it is for by **Security Hunt Name**: a name that is, contains, starts with or ends with your text. Each time a scheduled run finds events, it posts the hunt, its search, how many events and when, with a link to them, and none of an event's own words. A hunt rule is set up by a role that may set up security playbooks, such as Project Owner, Project Admin or Security Admin.

### Keep events on a case

Select events on **Events** or on a hunt's page and choose **Bulk Actions → Add to Case**, or open one event and choose **Add to Case**. Pick an open case by its number or title. Up to 100 events go at a time.

OneUptime reads each event again as you and keeps it on the case's **Evidence** page as it was, so the case still shows it after the event's retention ends. An event you cannot read is not kept, and one the case keeps already is left as it is. An event found from a hunt names the hunt, and **View Event** opens it as it was kept.

Hunts have the same REST API as the rest of OneUptime, under `/security-hunt`, and `POST /security-case-evidence/add-events` keeps events on a case. A hunt's runs are read under `/security-hunt-run`. See [API Reference](/docs/api-reference/api-reference).

## Detection rules

A detection rule is a [Sigma](https://sigmahq.io/) rule, an open YAML format for describing suspicious activity, that OneUptime runs on a schedule against your events, or on each event as it arrives. When it matches, it opens or joins a [case](/docs/telemetry/security-cases), opens an alert, optionally an incident, and writes a Detection Finding back into the events. The **Rule Library** has ready-made rules to start from.

```mermaid title="How a detection rule fires"
flowchart TB
    tick["Every minute: rules<br/>whose interval is due"] --> query["Events since<br/>the rule's last run"]
    query --> count["Counted per value of<br/>the Group By Field"]
    count --> check{"Count reaches the<br/>Match Count Threshold?"}
    check -->|"Yes"| fire["A case, an alert,<br/>an optional incident<br/>and a Detection Finding"]
    check -->|"No"| wait["Nothing, until<br/>the next run"]
```

### Create a rule

:::steps
1. Open **Products → Security Events → Detections → Detection Rules** and click **Create Detection Rule**.
2. In **Sigma Rule**, paste the rule's YAML into **Sigma Rule (YAML)**. It is parsed when you save, so a mistake shows in the form.
3. The **Name** fills in from the rule's `title`: type over it to call the rule something else. A new rule runs; **Enabled** is on its edit form.
4. In **On Match**, keep **Open a Case on Match** on to group its matches into cases, by the value the rule groups by.
5. Under **Alerts and Incidents**, choose what else a match raises: **Create an alert** (the default), **Declare an incident**, **Both** or **Neither**, with an optional **Alert Severity** or **Incident Severity**.
6. **More fields** holds the **Description**, **Write Detection Finding on Match** (on), **Run in Real Time** (off), how matches are counted, and **Response Steps**: what to do when the rule opens a case, each step under the part of the case's Response Plan you pick, at most 10. Drag a step by its grip, or use **Move Up** and **Move Down**: the case's plan shows each part's steps in the order you give them. See [Evaluation settings](#evaluation-settings).
:::

A first rule, which matches failed logons from outside `10.x.x.x`:

```yaml title="failed-logon-burst.yml"
title: Failed logon burst
description: Repeated authentication failures from one source.
level: high
tags:
  - attack.t1110
  - attack.ta0006
detection:
  selection:
    className: Authentication
    statusName: Failure
  filter_internal:
    principalIp|startswith: '10.'
  condition: selection and not filter_internal
```

### What a rule can say

OneUptime runs the boolean core of Sigma:

- Selections are field maps (every field must match; a list of values matches any of them) or keyword lists, which match anywhere in the message.
- Conditions combine selections with `and`, `or`, `not` and parentheses, or with `1 of selection_*`, `all of selection_*`, `any of them` and `all of them`.
- Field modifiers: `contains`, `startswith`, `endswith`, `all`, `re`, `cased`, `gt`, `gte`, `lt`, `lte`, `cidr`, `exists`, `windash` and `expand`, which reads a [watchlist](#watchlists). Text is compared ignoring case, unless you add `cased`. A field that holds several values, such as `observables`, matches when any of them does.
- A field is a typed field (`principalUser`), a common Sigma spelling of one (`CommandLine`, `src_ip`, `Hostname`), or any attribute key, spelled as it is in the event (`threat.matched`).
- `Image` and `CommandLine` read the process the event is about, the one that started in a process launch (`processPath`, `processCommandLine`), and `ParentImage` and `ParentCommandLine` the process that started it (`parentProcessPath`, `parentProcessCommandLine`). `principalProcess` is the process that acted, which in a launch is the parent.
- `level` sets the severity: `informational`, `low`, `medium`, `high` or `critical`, and `medium` when missing. ATT&CK ids in `tags` (`attack.t1110`, `attack.ta0006`) fill the finding's MITRE fields.

Aggregations such as `| count() by principalIp > 5` are refused when you save: use a [correlation rule](#correlation-rules), or **Group By Field** and **Match Count Threshold**, instead. `logsource` is informational only and narrows nothing: put that filter in a selection, such as `className: Authentication`. A `timeframe` is ignored, because the rule's interval sets its window.

### Correlation rules

A [Sigma correlation](https://sigmahq.io/docs/meta/correlations.html) fires on several events together rather than one. Paste it into **Sigma Rule (YAML)** with the rules it reads, as YAML documents separated by `---`, or name rules the project already has by their Sigma `name` or `id`. The **Rule Library** has ready-made ones, such as failed sign-ins followed by a success.

| Type | Fires when | Shown as |
| --- | --- | --- |
| `event_count` | One group reaches a number of events within the `timespan` | Event count |
| `value_count` | One group shows a number of different values of a field within the `timespan` | Distinct values |
| `temporal` | Every rule matches for the same group within the `timespan`, in any order | Events together |
| `temporal_ordered` | The rules match in their order for the same group within the `timespan` | Sequence |
| `new_value` | A group shows a value of a field it has not shown within the `timespan` | First seen |

```yaml title="failed-then-success.yml"
title: Failed sign-ins, then a success from the same address
level: high
correlation:
  type: temporal_ordered
  rules:
    - failed_sign_ins
    - successful_sign_in
  group-by:
    - principalIp
  timespan: 10m
---
title: Five failed sign-ins
name: failed_sign_ins
correlation:
  type: event_count
  rules:
    - failed_sign_in
  group-by:
    - principalIp
  timespan: 10m
  condition:
    gte: 5
---
title: Failed sign-in
name: failed_sign_in
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
---
title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection
```

- A group is the value of the `group-by` fields, such as one address. Counts are rolling: a burst that two runs split is still counted whole within its `timespan`, which is at most 24 hours.
- `new_value` is OneUptime's own type, since Sigma has no "first seen" correlation: it compares with up to 30 days of history. `value_sum`, `value_avg`, `value_percentile` and `value_median` are refused when you save.
- The **Type** column of **Detection Rules** names each rule's kind, and the form says in a sentence what the rule looks for.

### Evaluation settings

| Field | What it does |
| --- | --- |
| **Evaluation Interval (Minutes)** | How often the rule runs: whole minutes, 1 to 1440. A new rule's form starts at 5. In real time, the length of the windows a rule that counts reads. |
| **Run in Real Time** | Off on a new rule. On, the rule checks each event as it arrives instead of every interval; see [Real-time rules](#real-time-rules). |
| **Group By Field** | Optional. Matches that share this field's value, such as `principalHost`, are counted, alerted and deduplicated together: one alert per host instead of hundreds. |
| **Distinct Count Field** | Optional. Count the different values of this field instead of the matching events. Empty values are not counted. |
| **Match Count Threshold** | A group fires only when its count reaches this number within one window of the rule's interval: 1 to 1000000, and 1 fires on any match. |

Group By and Distinct Count take the same field names as the rule. With them, the threshold says "this many, from the same thing, in one window", with no monitor on top:

| Goal | Group By Field | Distinct Count Field | Threshold |
| --- | --- | --- | --- |
| Alert on any match | Empty | Empty | 1 |
| One alert per host | `principalHost` | Empty | 1 |
| Brute force: 5 failed logons from one IP | `principalIp` | Empty | 5 |
| Password spraying: one IP failing against 5 different accounts | `principalIp` | `principalUser` | 5 |
| Port scan: one IP reaching 20 different ports | `principalIp` | `targetPort` | 20 |

A rule with a **Group By Field** that needs more than one event in a group, through a threshold above 1 or a **Distinct Count Field**, leaves out the events that have no value for its field: counted, they would all add up as one value, every failed sign-in with no address as one IP address. A rule that fires on each event keeps firing for them. **Detection Rules** says under a rule's name how many of the last day's matching events it couldn't count, and the line opens why: how many had no value, and how many of those a scrub rule hid, with **Open Scrub Rules**. A rule that could count none of what it matched can't fire, and its **Status** says **Needs attention**. **Run on Past Events** says the same for the period it reads.

### When a rule runs

OneUptime checks every minute for enabled rules whose interval has passed since their last run. Each run reads the events that reached OneUptime between the previous run and two minutes ago, whenever they happened, then moves on. The two minutes leave room for events still being written:

- A rule that counts, and a correlation, count in windows as long as the interval, back to back on the clock: with a 10-minute interval, failures at 09:58 and 10:01 fall in different windows and are counted apart, so leave headroom when you choose a threshold.
- After a gap, such as a worker outage or a rule turned back on, the next run covers the whole gap, up to the last 24 hours.
- While events that arrived wait to be stored, such as while ClickHouse takes no new data, rules read only what arrived before the oldest of them, and go on from there once it is stored, so none is missed. They wait up to an hour for a server that is behind while another one stores, and up to a day while none does. After that they go on, and the rule's **Last Error** says for a day which time was not fully read. Threat intel checks, hunts, forwarding and the checks of your logs, traces and network flows wait the same way.
- A run that fails, such as one that takes too long or cannot write a case, an alert or an incident, leaves the rule where it was: its **Status** says **Run failed**, and it is tried again at its next interval, or within the hour when its interval is longer. The run that works reads everything that arrived since the last one that did, however long ago, a day at a time. Each match opens its case, alert and incident once, however often its run is done again. What still cannot be written after three runs or more is given up, so that the rule goes on, and its **Last Error** says for a day what is missing.
- An event that arrives late is still read, once, by the next run, and counted in the window it happened in: a group fires when its window reaches the count, and at most once a window. One that arrives more than a day after it happened is stored and searchable, but the rule's runs don't read it; **Run on Past Events** does. That is on purpose, so a backfill of history doesn't open alerts about the past: when any arrived that late in the last 7 days, a notice above the rules says how many, from which sources and when they happened, and opens **Run on Past Events** over that time.
- Every group that reaches the threshold becomes a Detection Finding, up to 10,000 a run. Alerts, incidents and cases open for the 100 with the highest counts; the rest share one case about the rule, and the rule's **Last Error** says how many groups matched.

### Real-time rules

Any rule but one with a `re` modifier can run in real time instead of on its interval: turn on **Run in Real Time**, under **More fields** on the **On Match** step. Every event OneUptime receives, from every source, is then checked against the rule as it arrives:

- A rule that fires on one event, with a **Match Count Threshold** of 1 and no **Distinct Count Field**, opens its case, alert and finding within seconds of each match, and has no interval.
- A rule that counts, and a correlation, count in the windows their schedule reads: back to back on the clock, each as long as the **Evaluation Interval (Minutes)**. A group fires the moment its window reaches the count, even when the event that makes it arrives late, and at most once a window, so a burst that goes on fires again in the next one. A correlation's `timespan` still rolls across windows.
- A project runs at most 50 rules in real time, since every event is checked against each.
- In **Detection Rules**, a real-time rule's **Status** says **Real time**, and so does its interval column, after the interval of a rule that counts. A check that fails, or cannot write what it matched, shows in its **Last Error**, as a run's does, and is tried again for about 40 minutes.
- Turned on, the rule first reads what arrived since its last run, so nothing falls between its schedule and real time. Turned off, it goes back to its interval, from two minutes before.
- Disabled and enabled again, a real-time rule first reads the time it was off, up to the last 24 hours, as a scheduled rule does.
- Exceptions and watchlists apply to it as to any rule, and **Run on Past Events** reads it like any other.

### Severity

A rule's `level` is the severity of its findings: `informational`, `low`, `medium`, `high` and `critical` become Informational, Low, Medium, High and Critical. Its alerts and incidents take one of your project's severities, in this order:

1. The rule's **Alert Severity** (or **Incident Severity**), when set.
2. Your severity named after the level, such as High, whatever its case.
3. By rank: `critical` and `high` rules take your most severe severity, the others your least severe.

> [!TIP]
> Name your alert severities after the Sigma levels (Critical, High, Medium, Low, Informational), and every rule lands on the right one without a setting per rule.

### Alerts and findings

Each firing group opens an alert titled `[Detection] <rule name> — <group value>`, or `[Detection] <rule name>` for a rule without a Group By Field. While it is open, more matches for that group don't open another. A rule only sees matches and can't tell that an attack has stopped, so its alerts stay open until someone resolves them.

A Detection Finding is a security event of class `Detection Finding` (OCSF class 2004) from the product `OneUptime Detections`, with the rule's MITRE tags, the group value first in `observables`, and these attributes:

| Attribute | Value |
| --- | --- |
| `oneuptime.detection.rule_id` | The id of the rule that fired |
| `oneuptime.detection.rule_name` | The rule's name |
| `oneuptime.detection.match_count` | How many events are behind the finding |
| `oneuptime.detection.distinct_count` | How many different values are behind it, for a rule with a Distinct Count Field |
| `oneuptime.detection.group_value` | The group's value, for a rule with a Group By Field |
| `oneuptime.detection.sigma_id` | The Sigma rule's own `id` |

Findings are ordinary events: search them in **Events** and pivot on them in **Correlate**. To try a new rule quietly, turn off every action but the finding until you trust it.

### Exceptions

An exception is something a rule skips because you expect it, such as a vulnerability scanner, a nightly backup job or a planned penetration test. It quiets the rule for that one thing without turning it off, and the rule's other matches still fire. Every exception is listed under **Products → Security Events → Detections → Rule Exceptions**: add one there with **Add Rule Exception**, with **Add Exception** in a rule's row, or with **Add Exception** in a detection's row on a case, which starts with the detection's rule and what it fired for.

| What the rule skips | What it matches |
| --- | --- |
| **An entity** | A user, host or IP address wherever an event names it: as who acted (`principalUser`, `principalHost`, `principalIp`), as who was acted on (`targetUser`, `targetHost`, `targetIp`), or among its `observables` |
| **A value** | One field's value, the field named as a rule names it: `processName`, `principalUser` or an attribute key such as `http.user_agent` |
| **A time window** | Every event from **Starts At** to **Ends At**, at most 30 days apart |

- Values match whatever their case, and `*` stands for any run of characters: `svc-*` skips every service account, and `*.lab.example.com` every host of a domain. An IP address can be a range, such as `10.20.0.0/16`. A value of only `*` is refused: to stop a rule, turn it off.
- Events from OneUptime's own audit log name a project API key in `principalUser` as `api-key:` followed by its ID, so two keys with one name are two actors, and no playbook offers a key as a user to suspend. The key's name stays in the event's message and in `audit.api_key_name`. An exception for a key's name, as a user or as a value of `principalUser`, still skips every key of that name, and one for `api-key:` followed by the key's ID skips that key alone.
- Each exception says why in its **Reason**, which everyone who reads the list sees, and keeps who added it and when. An entity or a value can have an **Expires At**, after which the rule sees it again; a time window ends by itself.
- **Status** says where each one stands: **Active**, **Upcoming** for a window that has not started, **Expired** or **Ended**. Under a rule's name in **Detection Rules**, a line counts its active exceptions, and **View Exceptions** in the rule's row opens the list filtered to it.
- Skipped events are left out before the rule counts anything, so they never count toward its **Match Count Threshold** and open no case, alert, incident or finding. Exceptions apply to every run of the rule, correlations included, and to **Run on Past Events**, but never to a test attack, which checks that events get through.
- A rule has at most 100 exceptions. Whoever may edit detection rules adds, changes and removes them, every Security role can read them, and each change is kept in the project's audit log.

### Watchlists

A watchlist is a list your team keeps once and any rule can read, such as VIP users, critical hosts, known-bad file hashes or the addresses admins may sign in from. Every list is under **Products → Security Events → Detections → Watchlists**: create one there with **Create Watchlist**, which asks for its name and what it holds, or add a common one from **Start with a common list**. A list's page shows its values, and **Use This List** gives a selection that reads the list, to copy into a rule, and the search that reads it on **Events** or in a hunt.

A rule reads a list with `expand` and the list's name between `%` signs. This rule fires when an admin signs in from an address that is not on the allowed list:

```yaml title="admin-sign-in-from-outside.yml"
title: Admin sign-in from outside the allowed addresses
detection:
  admin_sign_in:
    className: Authentication
    principalUser|expand: '%admins%'
  allowed:
    principalIp|expand: '%admin_addresses%'
  condition: admin_sign_in and not allowed
level: high
```

- A list holds users, hosts, IP addresses, file hashes, domains, URLs, processes or other values, chosen when it is created. A value matches whatever its case, and `*` stands for any run of characters: `svc-*` matches every service account. An IP address list also takes ranges, such as `10.20.0.0/16`, and a file hash list takes MD5, SHA-1, SHA-256 and SHA-512 hashes.
- Add values one at a time with **Add Value**, or many at once with **Import Values**: paste them, or choose a `.txt` or `.csv` file, one value a line, with an optional note after a comma. **Add to the list** keeps the values already on it, and **Replace the list** removes the ones the import does not have.
- A value can have an **Expires At**: from then on no rule, monitor, hunt or search reads it, and OneUptime removes it from the list within a minute. Left empty, it stays until someone removes it.
- **Export Values** downloads a list's values as a CSV file with the columns `value`, `note` and `expires`, which **Import Values** reads back. A file whose first line names these columns gives each value its note and when it expires: a date such as `2026-12-31`, or a date and time in UTC.
- A list can be read from a file at an https address instead, again **Every Hour**, **Every 6 Hours** or **Every Day**: choose **A file at an address** under **More fields** when you create it. Each read makes the list what the file holds, read as an import reads it. A read that fails changes no value and the list's page says why, and **Read Now** reads it at once.
- Instead of keeping values, a list of IP addresses, file hashes, domains or URLs can follow a threat intel feed: its values are the feed's active indicators of the list's kind, kept up to date as the feed is read.
- `expand` is used alone, since the list's values say how they match. A field that holds several values, such as `observables`, matches when any of them is on the list. **Read By** names the rules, Security Events monitors and hunts that read each list, and under a rule's YAML its form names the lists the rule reads.
- A rule names a list whatever the case. A rule, a monitor or a hunt that names a list the project does not have is refused when you save it, and a list that one of them reads cannot be renamed or deleted until nothing reads it.
- A change to a list reaches every rule that reads it at the rule's next run. Correlation rules and **Run on Past Events** read lists too.
- A Security Events monitor reads lists in its **Filter by Watchlists**, and a search on **Events** or in a hunt reads one as `user:%vip_users%`. A minus in front, as in `-ip:%admin_addresses%`, keeps the events whose field is not on the list.
- A list holds at most 5,000 values, at most 100 of them with `*` and 100 of them ranges, and a project has at most 200 lists: for a longer list, follow a threat intel feed. Whoever may create, edit or delete detection rules may do the same to lists, and whoever may edit detection rules adds, changes and removes their values. Every Security role can read them, and each change is kept in the project's audit log.

### Run on Past Events

**Run on Past Events** shows what a rule would have found had it been running, without opening, sending or writing anything. It is in a rule's row, for the rule as saved, and under **Sigma Rule (YAML)** in the rule's form, for the rule as it stands there, before you save it. Pick **Last 24 hours**, **Last 7 days** or **Last 30 days**.

- A rule is counted as its runs count it: in windows as long as its **Evaluation Interval (Minutes)**, a group firing in a window when its count there reaches the **Match Count Threshold**. A correlation is read over the whole period, and lists the groups it would have matched, each with what happened.
- The answer says how many times the rule would have fired, how many times a day, for how many users, hosts or addresses, and how many events matched. The 50 groups that fired most are listed, each with its events and when it last fired.
- A saved rule's exceptions apply, and the answer says how many events they skipped and how many firings they prevented. A rule that would not have fired says how close it came: how many events matched, and the threshold no group reached in one window.
- A rule that would fire more than 20 times a day fires more than a person can look at, and the answer says so, with ways to make it quieter.
- It reads only the sources you can read. A run that takes longer than 45 seconds is stopped and says so: pick a shorter period.

## Security Events monitors

A Security Events monitor counts the events that match its filters over a rolling window and runs the usual monitor criteria on the count: it changes the monitor's status, opens alerts or incidents, and pages on-call. Create one under **Monitors → Create Monitor**, with **Security Events** as the type; it is listed there with your other monitors.

Its form shows **Monitor events that include this text**, **Monitor Security Events for (time)**, **Event Severity** and **Event Class**. **Filter by Service**, **Filter by Attributes** and **Filter by Watchlists** wait under **More fields**, whose header shows the ones a monitor uses. **Filter by Watchlists** keeps the events whose field is, or is not, on one of your [watchlists](#watchlists). Its criteria check **Security Event Count**.

An event counts from when it arrives, for as long as the window, even when it happened earlier. One that arrives more than a day after it happened is not counted. A connection imports the events of several minutes at once each time it polls, so to alert on a number of events, or on none arriving, choose a window at least as long as its interval.

| | Detection rule | Security Events monitor |
| --- | --- | --- |
| Matches | A Sigma rule | Filters on severity, class, message, service, attributes and watchlists |
| Window | Back to back, one per run | Rolling: the last 5 seconds to 24 hours |
| Counts per group | Yes, with **Group By Field** | No: one count for everything that matches |
| Opens | Alerts, incidents and findings | A status, alerts and incidents |
| Recovers | No: alerts stay open until resolved | Yes: the status returns when the count does |

Write the detection itself as a rule, with its threshold. Use a monitor when you want a rolling window, a status that recovers on its own, a status page, or different on-call policies per criteria.

### Watch your detections

Findings are events, so a monitor can watch the rules themselves:

- Storms: a monitor on the `Detection Finding` class, counting every finding. Twenty different rules firing in an hour is a signal no single rule can see.
- Rate changes: filter on one rule's `oneuptime.detection.rule_id`. A rule that fires weekly firing fifty times an hour needs a different response.
- Silence: findings falling to zero, when you normally see a few, usually means a source stopped sending. Use a criteria that checks for a count below a number.

The **Create Monitor** action in a rule's row opens a new monitor already set up this way: the `Detection Finding` class, the rule's id (never its name, which a rename would change), and the last hour. Such a monitor counts findings, one per group per run, not the events behind them. To need a number of events before anything fires, use the rule's **Match Count Threshold**.

## Threat intelligence

**Threat Intel** subscribes STIX/TAXII feeds of known-bad IP addresses, domains, URLs, email addresses and file hashes. Events that mention one are tagged with `threat.*` attributes as they arrive, which rules and monitors can filter on, and every minute recent events are matched against the feeds, opening alerts and findings like a rule does. See [Threat Intelligence](/docs/telemetry/threat-intelligence).

## Retention and billing

Security events are billed per GB ingested, like the rest of your telemetry, and kept for your telemetry retention: the project's **Default Retention (Days)**, under **Project Settings → Telemetry & APM → Data Retention**, or a retention set on the telemetry service they belong to. When an event's retention ends, it is deleted.

Everything in Security Events that reads past events reads only the events still kept, and says when it would need more:

- A **First seen** rule whose timespan is longer than events are kept tells a value is new by the days that are kept: with a 30-day timespan and 15 days kept, its alerts and cases say `First awsRegion in 15 days`, and a value last seen 20 days ago reads as new. Its row reads **Needs attention**, and **View Error** says what to change. The rule form and a rule's details in the Rule Library say so before it is saved or added. A count or a sequence whose window is longer than events are kept counts only those.
- **Run on Past Events** over a period that starts before the kept events says that security events are kept for 15 days, so it looked back 15 days, and what it did not find is said of those days only. An event that happened earlier but arrived late is still kept, and still read. A **First seen** rule says how much of the 30 days before the period it could see.
- A hunt whose **Time Range** is longer than events are kept finds nothing older, and its form says so.

**Project Settings → Telemetry & APM → Data Retention** lists the enabled rules that look back further than its **Default Retention (Days)**. To cover them, keep events longer, with **Change Retention** under a rule, or shorten a rule's timespan to what is kept. OneUptime keeps 15 days unless you change it, because retention sets what your telemetry costs and how long personal data in events, such as addresses and user names, is kept. A new retention applies to events that arrive from then on, so rules see further back as those events age.

## Erase a person

When someone asks you to erase their data, for example under GDPR Article 17, erase them from Security Events in **Security Events → Settings → Erasure Requests**. Select **Erase Person** and enter their user ID or email address as your logs held it before your Hash scrub rule hid it, or the token an event shows in its place. An email address is erased in lower case too. Add your own **Reference**, such as the request's ticket number, never the person's name.

What it does:

- Within a minute, Security Events stops naming the person. The user vault refuses their tokens from then on, so no event, case or playbook names them again, even when a later event carries the same token: that event keeps the token as its user, as for any token with no user kept for it. Keeping a token that comes back would name the person again, which is what they asked you to stop.
- Within a few minutes, it deletes the vault's entries of them and puts the token back in their place in the events that named them through the vault: **Principal User**, **Target User**, the observables and the attributes. It does the same in the Detection Findings a detection rule or a threat intel feed wrote about them, in their message, observables and attributes, and marks each of those findings with `oneuptime.finding_user_erased`. It takes them out of the titles, entities and kept events of cases and detections, and out of entity risk, also where a correlation joins them with another value, such as `alice@example.com / 203.0.113.7`.
- The fingerprints of what named them change too. A detection rule or a threat intel feed fingerprints the value it groups on, such as a user, with a key of your project's own, so no one can work out a fingerprint from a guess. The person's fingerprints, in a Detection Finding's event ID, in detections, and in the alerts and incidents a detection opened, become the token's: the fingerprint a rule makes when it next matches them, so an open alert goes on grouping those matches. This includes a correlation that writes no Detection Findings and opens no cases: the erasure reads its values from the titles of the alerts and incidents it opened, and from the risk of the other entities in its group, and keeps only the ones their fingerprints prove.
- When a threat intel feed lists their email address, nothing OneUptime wrote about the match points at the feed's indicator any more. In the Detection Finding, the events the feed matched, the detection and the case, and the alert or incident the match opened, the indicator's ID becomes `[INDICATOR:…]`, a fingerprint of the token, and the indicator's name and confidence go: `(email-addr, confidence 80)` reads `(email-addr)`. In a small feed whose few addresses each have a confidence of their own, the confidence alone could point back at one address, and so could a band of it, so none is kept. For the same reason the Detection Finding and the detection take the severity a match on an indicator with no confidence has, **Medium**, whatever the indicator's confidence made it. The feed and the indicator's type stay. The events also lose the address the feed matched, `threat.indicator_value`, which gets the token.
- What that confidence decided is worked out again as if the indicator had none, where nobody set it by hand. A case the match opened takes the most urgent priority its detections give now, the priority people were told about it at is never more urgent than that, and its response targets not met or missed yet move as a change of priority moves them. An alert or incident the match opened takes the severity a match with no confidence gets, the line that announced it says that one, and its reminders and an incident's SLA deadlines follow. Nobody is paged or told again: no on-call policy runs and nothing is posted. A line on the case's timeline, or on the alert's or incident's feed, says it was worked out again for an erasure, never what it was. A case a person opened, or whose priority a person, a playbook or OneUptime AI changed, keeps its priority, and an alert or incident whose severity was changed, or is not the one the confidence gave, keeps its severity.
- A playbook run or an action of OneUptime AI that waits for approval to act on them is withdrawn, and says why.

Each request shows its status, **Queued**, **Erasing**, **Erased** or **Failed**, and what it changed: the vault entries deleted, the events and cases unnamed and the proposals withdrawn. While it reads **Erasing**, a line under it says how far it has got: taking the person out of cases and events, waiting for those changes to be applied, reading the Detection Findings (which pass, and up to which finding's time), when the final check starts, and the final check itself. Erasing starts two minutes after the request is filed, once every OneUptime server has stopped naming the person, and a request reads **Erased** only when every change has been applied and a last read of the project's Detection Findings finds nothing left to change. That read waits until no detection that read the person's name can still be running, so a request usually reads **Erased** about 15 minutes after it is filed. A project with more events or Detection Findings than one run can read is read over several runs, each going on where the last one stopped. A request that fails is tried again, and after five attempts it reads **Failed** with the reason, and the project's Owners are emailed. Security Events still refuses to name the person, and filing the request again retries it.

What it leaves:

- What people wrote: notes, closing notes, tasks, evidence, custom fields and what OneUptime AI wrote about a case.
- Events that named the person because your logs, or a product you connected, held them in clear, and your logs and traces themselves, which hold only the token.
- Notifications already sent, the titles and descriptions of incidents and alerts a detection opened (apart from a threat intel feed's indicator ID and confidence), a case's activity, exports, backups and the audit log.
- A case's priority, or an alert's or incident's severity, that was set by hand, as above. And the severity of an episode the alert or incident joined: an episode's severity only rises with its members', and stays as it is.
- A threat intel feed's own indicators. The feed goes on listing the address, and its indicators stay as the feed has them. Which feed matched, the indicator's type and when stay too, so a feed that lists a single email address, or each of its few addresses at a different time, can still point at the person.
- The risk that a correlation counted for the other entities in its group, when the correlation also groups on a value that carries no risk, such as a process, and opens no alert, incident or case. Nothing left says what that value was, so the fingerprint of the group stays as it was.
- On a self-hosted OneUptime whose `ENCRYPTION_SECRET` changed, tokens made before the change: erase each one by the token an event shows.

The request keeps who filed it and when, your reference and the person's tokens, which is how the vault goes on refusing them. The user ID or email address, and the names the erasure finds the person under, are stored encrypted, where no page, export or API can read them, and are wiped once the erasure is done; ClickHouse is only ever sent the tokens. Requests can't be edited or deleted: they are your record of the erasure.

Project Owners, Project Admins, Security Admins and anyone with Create Security Erasure Request, such as your privacy officer, can file a request, from the page or through the API's `/security-user-erasure-request`. Every Security role can read them.

## Troubleshooting

:::details Events don't appear
Check the key in `x-oneuptime-token` and the path, `/security-events/v1/ingest`. Then check the window in **Events**, the past day unless you change it: an event is placed at its own time, so one with an older timestamp falls outside it.
:::

:::details A rule never matches
Check its **Status**: a **Disabled** rule does not run, and when it reads **Run failed**, **View Error** in its row shows why. Open an event you expected to match and compare it with the rule, field by field: a plain value must equal the whole field, so use `contains` or `*` for part of one. An attribute is named as it is in the event (`threat.matched`, not `attributes.threat.matched`). With a threshold above 1, the matches must fall in one run, or in one window for a rule in real time.
:::

:::details Run in Real Time can't be turned on
The rule reads a regular expression, itself or in a rule its correlation reads, and the form says so: use `contains`, `startswith` or `endswith` in place of `re`. A project runs at most 50 rules in real time: turn it off on another rule first.
:::

:::details A real-time rule that counts fired once for a long burst
It fires the moment a group reaches its count in a window, and at most once a window: the events after that in the same window join no new detection. If the burst goes on, the next window fires again. On its schedule, it would have fired once for that window too, minutes later.
:::

:::details A rule matched, but no alert opened
**Alerts and Incidents** is set to **Declare an incident** or **Neither**, or an alert for the same rule and group value is still open, and later matches are folded into it. A project needs at least one alert severity for rules to open alerts.
:::

:::details A rule opens too many alerts
Each value of the **Group By Field** gets its own alert: group by something coarser, raise the threshold, or add a Distinct Count Field. To care about the rate rather than each match, set **Alerts and Incidents** to **Neither** and put a monitor on the rule's findings.
:::

:::details A rule fires on something you expect
Add an exception for it rather than turning the rule off: **Add Exception** in the detection's row on its case starts with the rule and what it fired for. To change the rule itself, **Run on Past Events** under its YAML shows what the change would have found before you save it.
:::

:::details An exception doesn't skip what it should
Check its **Status** in **Rule Exceptions**: an **Expired** one skips nothing, and a time window skips only the events between its two times. An entity is looked for as who acted, as who was acted on and among the event's `observables`; to skip a value of another field, add **A value** that names the field. Without a `*`, a value must equal the whole field: `svc-*` skips `svc-backup`, and `svc-` does not.
:::

:::details A rule that reads a watchlist doesn't match
Open the list and check its values: a value without `*` must equal the whole field, whatever its case, and a list that follows a threat intel feed holds only the feed's active indicators of its kind. Check that the rule reads the field your events fill: **Use This List** starts with the field a list of its kind is usually in. A change to a list reaches a rule at the rule's next run.
:::

:::details A watchlist can't be renamed or deleted
Rules, monitors or hunts still read it by its name, and the message names them. Change the name in them, or take the list out of them, then rename or delete it.
:::

:::details A list read from an address shows an error
Its page says why under **Read From an Address**, with what the address answered, and the list keeps the values of its last read that worked. The address must start with `https`, answer from the internet without a sign-in, and download a text or CSV file of at most 4 MB, not a web page. Fix it in **Edit**, then choose **Read Now**.
:::

:::details Run on Past Events finds nothing
It reads only the period you pick and the sources you can read. When events matched but no group reached the **Match Count Threshold** in one window, the answer says how many matched: lower the threshold, or count over a longer **Evaluation Interval (Minutes)**.
:::

## Next steps

:::cards
- [Threat Intelligence](/docs/telemetry/threat-intelligence): Match your events against STIX/TAXII feeds.
- [Security Cases and Playbooks](/docs/telemetry/security-cases): Work what your rules find, and respond with playbooks.
- [Google SecOps](/docs/integrations/google-secops): Bring Chronicle's detections and events in.
- [Search Syntax](/docs/telemetry/search-syntax): Everything the search bar understands.
- [Permission Reference](/docs/permissions/reference): The Security roles, and what each can do.
:::
