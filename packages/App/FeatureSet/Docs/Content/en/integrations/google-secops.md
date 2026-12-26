# Google SecOps

Bring [Google SecOps](https://cloud.google.com/security/products/security-operations) (formerly Chronicle) alerts and detections into OneUptime's Security Events. There you search them beside your logs, traces and metrics, correlate them with every other source, and page on-call for the ones that matter.

:::cards
- [Choose how to connect](#choose-how-to-connect): A SOAR playbook webhook, the managed connector, or UDM forwarding.
- [Set up the managed connector](#set-up-the-managed-connector): A service account key, and the connection's form.
- [How the connector polls](#how-the-connector-polls): Three reads of every window, and their budgets.
- [Troubleshooting](#troubleshooting): What Last Error says, and what to do.
- [Send security events to Google SecOps](#send-security-events-to-google-secops): OneUptime's detections, in Google SecOps.
:::

## Choose how to connect

| Way | What arrives | Use it when |
| --- | --- | --- |
| A SOAR playbook webhook | Each alert a playbook posts, within seconds | You run SOAR playbooks, and want their alerts in OneUptime with no polling. |
| The managed connector | Alerts, and rule detections if you choose, polled on an interval | You want OneUptime to fetch them for you, with nothing to configure in SecOps. |
| UDM event forwarding | Raw UDM events, for full search and correlation | You already export UDM events, and want every one of them. |

Every way normalizes what arrives to [OCSF](https://schema.ocsf.io/), the Open Cybersecurity Schema Framework that OneUptime stores every security event in, so detection rules and dashboards work the same whatever the source.

## Before you begin

- For the managed connector, in OneUptime, the Project Owner, Project Admin or Security Admin role. Security Members and Security Viewers can read connections, but cannot create them.
- For the webhook and UDM forwarding, an ingestion key: open **Project Settings → Telemetry & APM → Ingestion Keys** and click **Create Ingestion Key**.
- For the managed connector, the right to create a Google Cloud service account, on the project your SecOps instance is bound to.

## Send alerts from a SOAR playbook

Google SecOps SOAR playbooks can post alerts to any HTTP endpoint. Point one at OneUptime's security events ingest.

:::steps
### Add an HTTP request action

In your SecOps SOAR playbook, add an **HTTP request** action that runs on new alerts.

### Point it at OneUptime

Set its **Method** to `POST`, and its **URL** to `https://oneuptime.com/security-events/v1/ingest`, or `https://<your-host>/security-events/v1/ingest` on a self-hosted install. Add these headers:

```text
Content-Type: application/json
x-oneuptime-token: <your telemetry ingestion key>
```

Send the alert's JSON as the **Body**. A detection, rule details with the matched UDM events under `collectionElements`, is recognized on its own, stored as a Detection Finding event, and the users, hosts and IPs of its matched events are kept as observables.

### Check that alerts arrive

Run the playbook. Its alerts show in **Products → Security Events** within seconds.
:::

## Forward UDM events

For full search and correlation, forward the UDM events themselves, for example from a BigQuery export pipeline, a Cloud Function, or any forwarder you already run:

```bash
curl -X POST "https://oneuptime.com/security-events/v1/ingest?format=udm" \
  -H "Content-Type: application/json" \
  -H "x-oneuptime-token: <your telemetry ingestion key>" \
  -d '{
    "events": [
      {
        "metadata": {
          "event_type": "USER_LOGIN",
          "event_timestamp": "2026-08-21T10:00:00Z",
          "vendor_name": "Google",
          "product_name": "Google SecOps"
        },
        "principal": { "user": { "userid": "alice" }, "ip": ["203.0.113.7"] },
        "target": { "hostname": "vpn-gw-01" },
        "security_result": [{ "severity": "HIGH", "action": ["BLOCK"] }]
      }
    ]
  }'
```

- `format` can be `udm`, `ocsf`, `google-secops-alert` or `generic`. Leave it out, and the format is detected event by event.
- The body can be one event, a list of events, or `{ "events": [...] }`.
- `x-oneuptime-service-name` names the telemetry service the events belong to. Without it, they belong to the service named after the payload's product.

## Set up the managed connector

OneUptime polls your tenant's detections and alerts on an interval, with no SOAR configuration. Google SecOps is a provider of Security Event Connections, so it is created, tested, polled and diagnosed on the same page and in the same way as every other managed connector.

:::steps
### Create a service account key

In Google Cloud, create a service account on the project your SecOps instance is bound to, and grant it the **Chronicle API Viewer** role (`roles/chronicle.viewer`). That role includes the `legacySearchDetections`, `legacySearchCuratedDetections`, `countAllCuratedRuleSetDetections` and `legacyFetchAlertsView` permissions the connector reads with.

On the service account's **Keys** tab, add a key of type **JSON** and download it. You paste the whole file into the connection. Its `token_uri` must be an `https` URL on a Google host, which a key downloaded from Google Cloud already is.

### Find the region and the instance resource name

In Google SecOps, open **SIEM Settings → Profile**. The instance resource name has the form `projects/{project}/locations/{location}/instances/{instance}`, where the instance component is the SecOps instance ID; a connection display name or service-account name is not a substitute. The region is the regional endpoint that serves that location, and it must match the locations segment of the instance resource name, or the connection is rejected when you save it.

### Add the connection

Open **Products → Security Events → Connections** (`/dashboard/{projectId}/security-events/connections`), select **Add connection**, choose **Google SecOps**, and fill in the form with the settings in the table below.

### Test before saving

Select **Test these settings** under **Test before saving** before you save. The test runs against the values on the form without storing anything, so a malformed key, a missing role or a wrong instance is caught before the connection exists. On the edit form the same button tests the **Region**, **Instance resource name** and **Data to import** shown on screen with the stored key; a credential field left blank keeps the stored key. When anything tested differs from what the connection has saved, including a newly entered key, no run-history row is recorded, because the connection does not have those settings yet.
:::

| Setting | Where to find it | Required |
| --- | --- | --- |
| **Region** | The Google SecOps regional endpoint (`us`, `europe`, `asia-southeast1`, ...) that matches the location in your instance resource name. There is no default, so a tenant outside the US cannot save the wrong endpoint by accident. | Yes |
| **Instance resource name** | Google SecOps **SIEM Settings → Profile**: `projects/{project}/locations/{location}/instances/{instance}`. | Yes |
| **Close alerts when their case closes** | On the form's last step, off until you turn it on. On, closing a case closes its Google SecOps alerts: see [Close alerts when their case closes](#close-alerts-when-their-case-closes). | No |
| **Service account JSON** | Google Cloud, the service account's **Keys** tab. Paste the whole JSON key file. Write-only: encrypted at rest, never returned by the API, never shown back on the page. Use **Update credentials** on the connection to rotate it. | Yes |
| **Data to import** | **Alerts** are always imported because Google's alerts API always returns them. Select **Detections** to also import rule matches that did not generate an alert. This does not forward raw UDM events: forward those yourself, as above. | Alerts always |

The polling step of the form asks for a **Name**, an optional **Description**, whether the connection is **Enabled**, and the **Poll Interval (Minutes)**: a whole number from `1` to `1440`, default `5`. Anything outside that range is rejected when you save.

New detections are imported as Detection Finding events attributed to a `Google SecOps` telemetry service.

## Read connection health

The connections list shows **Name**, with the connection's provider and its Data to import selection underneath, **Health**, **Last Polled** and **Last Event Imported**. **Status** (Enabled or Disabled), **Interval (Minutes)** and **Last Successful Poll** wait in **Customize Columns**. When a connection has an error, **View Error** appears in its **Actions** column, next to **Test connection**, **Run now**, **Diagnostics**, **Edit** and **Update credentials**. Enabled means automatic polling is configured. Last Polled records an attempt; a successful empty window does not establish that a particular detection was imported.

**Health** reads **Last poll succeeded** only once an event has been imported. Until then a succeeding connection reads **Polling, no events imported yet**, which is the state to investigate with Test connection. The other states are **No records returned**, **Partial import**, **Catching up**, **Last poll failed**, **Poll overdue**, **Schedule paused** and **Waiting for first poll**; hover a state for what it means.

> [!NOTE]
> The connector uses the Chronicle `v1alpha` legacy detections and alerts APIs, which Google ships as pre-GA. When a poll fails, the connection's **Last Error** field stores the complete error message with credentials redacted, behind a prefix naming the step that failed, including the case where Chronicle answers `200` and puts the rejection inside the body. Select **View Error** in the connection's **Actions** column to read the message, then **Copy Error** in the dialog to copy it for support.

## How the connector polls

```mermaid title="One poll of the managed connector"
flowchart TB
    poll["Each poll reads one<br/>window of time"] --> rule["1. Rule detections,<br/>by created time"]
    rule --> curated["2. Curated rule<br/>detections, by<br/>created time"]
    curated --> alerts["3. The alerts view,<br/>by detection time"]
    alerts --> merge["Merged by detection<br/>ID, skipping those<br/>already imported"]
    merge --> events["Stored as Detection<br/>Finding events"]
```

Once a minute a background worker queues a poll for every enabled connection whose interval has passed since it was last polled. Each poll is a run in the connection's history, executed by a worker. It reads one time window three ways and merges the results by detection id, so a record returned by more than one pass is stored once:

1. **Rule detections by created time.** `legacy:legacySearchDetections` with `ruleId=-` (every revision of every rule) and `listBasis=CREATED_TIME`, following `nextPageToken` until the page is the last one.
2. **Curated rule detections by created time.** `legacy:legacySearchCuratedDetections`, the same way, once per curated (Google-authored) rule. That endpoint takes one curated rule id (`ur_...`) and has no "every rule" wildcard, so the pass first calls `:countAllCuratedRuleSetDetections` for the week before the window through its end, and searches each curated rule that produced detections. A curated rule that has not fired in that week has nothing to import. A tenant without curated-rule access answers this pass with `400`, `403` or `404`; that is recorded as a warning on the run, not as a failure.
3. **The alerts view by detection time.** `legacy:legacyFetchAlertsView`, which covers telemetry alerts, SOAR alerts and machine-intelligence alerts as well as rule alerts. The endpoint has no pagination, so a response Google limits is split into smaller windows and read again.

The alerts view can only filter by detection time, and Google often makes an alert readable long after its detection time (ingestion delay, scheduled rules, re-runs over late data). A scheduled poll therefore also **sweeps the alerts view over the 24 hours before its window**, alerts only, recorded as the **Read late alerts by detection time** check. Records already imported are skipped, so the sweep's repeats show up under **Already imported**. The sweep is best effort: when Google limits it, its budget runs out or it fails, the run gets a warning, but the poll is not Partial or Failed and the cursor still moves, because the day it reaches back over was already read by earlier polls.

Polling by **created time** is the whole design. A Google SecOps rule runs on a schedule (every 10 minutes, hourly, daily), and the detection it creates carries a `detectionTime` that is the end of the rule's time window or the time of the matched event, while `createdTime` is when the detection engine actually produced it. A detection created at 10:05 for a window ending 09:00 has a detection time that is already behind a cursor that moved past 09:00 several polls ago, so a connector that polls by detection time never sees it, and neither does any late-arriving event. Reading by created time makes each poll ask "what did Google create since I last looked", which is the question that has an answer. Every run records its creation lag, how many fetched records were created more than one poll interval (plus a minute) after their detection time, and the largest gap, so the effect is visible in Diagnostics.

The first poll of a new connection looks back **24 hours** by created time. Every poll after that resumes from the connection's stored cursor with a **1 minute** overlap; a record created on a window boundary is read by both polls and stored once, because polls skip events already stored with the same source identifier. Each scheduled poll reads at most **24 hours** past the cursor, so a connection with an older saved cursor catches up in consecutive 24 hour windows (Health reads **Catching up**) instead of discarding the intervening detections. Use **Import this time range** in Diagnostics for records created before the first 24 hour window.

### When a window holds more than one poll can read

The connector gives each poll fixed budgets: the rule detections pass has **20** search pages, the curated pass has up to **200** requests (the count plus at least one page per curated rule that fired in the past week, busiest rules first), the alerts view and its late-alert sweep share **16** requests, and the whole read stops after **4 minutes**. The curated pass starts no further curated rule once 60% of that time is spent, so the alerts view still runs. When a poll cannot search every active curated rule, it records a warning naming how many were not searched rather than holding the cursor, because a shorter window would still have every one of those rules to search. A pass that a budget stopped part way is recorded as a warning check that names the budget (for example `Read rule detections by created time was stopped by the request budget after 20 requests.`), and a pass the budget never let start is a skipped check with the same reason in the run's warnings, never a success. A window with more detections than that cannot be read in one poll, and polling never re-reads the same window forever:

1. **Narrow.** Google's search endpoints return the newest detections first, so a poll that stops early has no point it can resume from. The poll is recorded as **Partial**, the cursor stays where it was, and the next poll reads half as long a window from the same starting point, with the warning `This window holds more records than one poll can read; the next poll reads a {n} minute window from the same starting point.` Halving continues down to one minute until a window fits.
2. **Grow back.** Every complete poll doubles the next window, up to the 24 hour maximum, so a burst costs a few short polls rather than a permanently slow connection.
3. **Move past a single minute.** If even one minute holds more detections than a poll can read, polling moves the cursor past that minute so newer detections keep arriving. The run is **Partial** and the same text leads **Last Error**: `More records were created in the one minute from {start} to {end} than one poll can read. Polling moved past this minute so newer records keep arriving; use Import this time range in Diagnostics on this minute to recover what one run can read.` To recover what one run can read, open **Diagnostics**, choose a custom range covering that minute (the range inputs use your local time; the message is in UTC) and run **Import this time range**; an import has the same per-run limits as a poll. Already imported detections are skipped.

A Partial poll also stores its warnings in **Last Error**, where they stay until a complete poll clears them. A poll that fails outright (an error, not too many records) keeps its cursor and window length and is retried on the next tick. The one exception is a request that timed out: the next poll reads half as long a window from the same starting point (`The source did not answer in time for this window; the next poll reads a {n} minute window from the same starting point.`), since a window too heavy to answer in time would otherwise time out on every retry. Shortening the poll interval changes none of this: the window is decided by the cursor and the last poll's outcome, not by how often polls run.

## Test connection

**Test connection**, on the connection's row or in **Diagnostics**, runs synchronously in the API process. It does not need a background worker, which is exactly why it can tell you when no worker is running. The checklist:

1. **Configuration**: every field is present and well formed: a supported **Region** that matches the instance's location, an **Instance resource name** of the right shape, and a **Service account JSON** key with `client_email`, a readable `private_key` and a Google `token_uri`. Nothing is contacted if this fails.
2. **Authenticate with Google**: the key is exchanged for an access token at Google's OAuth endpoint, before Chronicle is contacted.
3. **Read rule detections**, **Read curated rule detections** and **Read the alerts view**: a one-record probe of each pass over the last 24 hours. The curated check reads the curated rule counts for the last 7 days and probes the curated rule with the most detections; with no curated rule fired in that week it passes with nothing to probe. A curated read answered with `400`, `403` or `404` is a warning, because the tenant may simply have no curated-rule access.
4. **Detections available to import**: what Google has with the saved **Data to import** selection and with the other one (Alerts only, or Alerts and **Detections**) over the last 24 hours and the last 7 days: the alerts view's matched count and one created-time search page per range, reported as a number or as `1000+`. When the saved selection has nothing but the other one does, the check warns: your rules create detections but alerting is not enabled on them. Edit the connection and select **Detections** under **Data to import**, or enable alerting on the rules in Google SecOps.
5. **Background workers**, **Poll scheduler** and **Security event storage**: whether a process is consuming OneUptime's Worker queue, whether the minute-cadence poll job is registered, and whether the security event store answers the same duplicate lookup polling runs before every insert, so a broken analytics database fails here with a name rather than an hour later as a poll error.
6. **Scheduled polling** (saved connections only): whether polling is enabled, whether a queued run is stuck waiting for a worker, and whether the connection is being polled on schedule.

Every request in a test has a 20 second deadline. Tests leave the polling cursor and event store untouched. A saved connection tested with its saved settings gets a run-history row of type test, and the row's details show the same checklist.

## Preview, run and import on demand

Open **Diagnostics** on a connection to see recent runs and operate the connector. Project Owners, Project Admins and Security Admins can start operations. Security members and viewers can read the history.

- **Run now** queues a poll immediately, using the normal cursor and ingestion path, even while scheduled polling is disabled. Queued and running states remain visible while the worker executes the request. If a run remains queued, check that workers are processing the Worker queue; the **Background workers** check in Test connection says whether any process is.
- **Preview detections** reads a selected time range without importing or changing the cursor. Use the last hour, 24 hours, 7 days, or a custom range of up to 7 days. The range matches the SecOps alerts view, which reads by detection time, and the two search passes read detections created in it as well as detections whose detection time falls in it, so previewing yesterday shows detections created yesterday about older events as well. The preview shows detection time and creation time separately. Results reflect the connection's saved **Data to import** selection.
- **Import this time range** imports the selected range, after you confirm it, without moving the polling cursor. It is also how you recover a minute that polling moved past, as described above. Preview the range first. Repeated polls and imports skip events already stored with the same source identifier in the project. Imports may trigger configured detection rules and monitors just like scheduled polling.

Each run's details show the **Requested window (UTC)**, the connection's **Data to import** selection and five counts:

| Count | What it counts |
| --- | --- |
| **Returned by Google SecOps** | Records Google handed back across the three passes, after merging by id. |
| **Imported into OneUptime** | Rows written to the event store. |
| **Already imported** | Records skipped because the same source identifier is already stored in this project; the 1 minute overlap and re-runs make this normal. |
| **Rejected** | Returned objects that are not Google SecOps detections. They are counted and warned about, never retried, and do not hold the cursor. |
| **Failed** | Records that could not be normalized. A poll retries them in a shorter window. |

**Provider details** add the **Time basis read**, the records **Returned by each pass** (rule detections, curated rule detections and the alerts view) and the **Creation lag**. The checks, one per pass, the warnings and sample detections follow. A scheduled poll's details also show the **Window read by this poll** and what the **Next scheduled poll reads**, and a Partial poll says whether it kept its starting point and narrowed the next window, or moved past a single minute it names. **Success**, **No records returned**, **Partial** and **Failed** are distinct outcomes.

Use **View events in this time range** on a run to open the event-time range of the detections it returned. A detection created today with yesterday's detection time can otherwise be hidden by a recent-events filter. Run history preserves failures after a later complete poll clears Last Error. Use **Copy diagnostics** when contacting support; service-account credentials and tokens are never included.

## Why am I not seeing events?

Work through these in order. Each one is distinguishable from the next in **Diagnostics** or from **Test connection**.

1. **Data to import.** By default only **Alerts** are imported, and a rule detection is only an alert when alerting is enabled on the rule in Google SecOps. A tenant whose rules create detections without alerting polls honestly empty forever. Run **Test connection**: the **Detections available to import** check counts with and without **Detections** and says so when selecting it would add records. Edit the connection and select **Detections** under **Data to import**, or enable alerting on the rules.
2. **Rule run frequency and detection latency.** Detections are created when the rule runs, which can be up to an hour or a day after the events they describe. The connector polls by created time, so they arrive on the first poll after Google creates them, not at their detection time. A rule you just enabled has created nothing yet, and a quiet tenant has nothing to create. The availability check reports how many detections were created in the last 24 hours and 7 days; zero with and without **Detections** means Google has nothing for OneUptime to import yet.
3. **Read the last run's counts.** In Diagnostics, **Returned by Google SecOps** with zero **Imported into OneUptime** and a matching **Already imported** count is the connector working as designed: those detections were imported by an earlier poll. **Rejected** records are objects Google returned that are not detections at all.
4. **Is anything polling at all?** Last Polled reading `Never` with an empty Last Error means no poll has finished for this connection. Test connection reports **Background workers** (processes consuming the Worker queue), **Poll scheduler** (the minute-cadence scheduler registration) and **Scheduled polling** (this connection's own schedule, including an overdue poll or a run stuck in queued). See the Troubleshooting entry below for the deployment settings that cause it.
5. **Look in the right place.** Events are stored under their detection time, which can be hours or days before the time they were created and imported, so a "last hour" filter in Security Events hides a detection imported a minute ago about yesterday. Use **View events in this time range** on a run in Diagnostics: it opens the event-time range of the detections that run returned.

## How severity is set

Google SecOps stores a detection's severity in different places depending on who wrote the rule, and OneUptime reads them in this order, using the first one that names a severity:

1. **Google's own severity** (`detection[].severity`). Google sets this on curated rules, such as Applied Threat Intelligence and the curated rule sets.
2. **The alert's severity** (the Collection's `severity`), for SOAR alerts and webhook bodies.
3. **The rule's `meta` severity.** For a custom YARA-L rule, Google leaves `detection[].severity` empty and returns the rule's `meta` section as `ruleLabels`. OneUptime reads the `severity` label, which is the value the Google SecOps rules dashboard shows. Info, Informational, Low, Medium, High and Critical are recognized, in any letter case.
4. **The rule's `$risk_score` outcome**, if the rule sets no severity, graded with [Google's recommended ranges](https://docs.cloud.google.com/chronicle/docs/yara-l/outcome-syntax): 90–100 Critical, 80–89 High, 50–79 Medium, 20–49 Low, 1–19 Informational. OneUptime only uses a score the rule sets itself. It ignores the `riskScore` Google fills in for rules without one (40 for alerting rules, 15 otherwise), because that default says nothing about how severe the detection is.

A detection that none of these grade is shown as Unknown. To grade a custom rule, add a severity to its `meta` section in Google SecOps, for example `severity = "High"`, or set `$risk_score` in its `outcome` section. Detections the rule creates after that are imported with that severity.

## Close alerts when their case closes

With **Close alerts when their case closes** on, closing a [security case](/docs/telemetry/security-cases#close-a-case) closes the Google SecOps alerts it came from. Each alert is marked closed with the case's verdict, a True Positive as malicious and a False Positive or Benign Positive as not malicious, and with the case's closing note and a link back to the case. The case's timeline says how many alerts were closed.

- The service account needs `chronicle.legacies.legacyUpdateAlert`, which the `roles/chronicle.editor` role has. The `roles/chronicle.viewer` role reads alerts but cannot close them, and a `403` says so on the case.
- An alert Google SecOps no longer has is skipped. When Google SecOps cannot be reached, OneUptime tries again for about an hour, then writes on the case what it could not close.

## Watch your other events for its indicators

A [threat intel feed](/docs/telemetry/threat-intelligence#how-google-secops-is-read) whose **Source** is **Google SecOps** reads the indicators Google SecOps's threat intelligence found in its events, through this connection, and watches the rest of your project's events for them: the sign-ins, network flows and endpoint events Google SecOps never saw.

## Send security events to Google SecOps

OneUptime can also send what it finds to Google SecOps, so the SIEM your team works in sees OneUptime's detections next to its own. Each security event is imported as a UDM event, with its severity, its MITRE ATT&CK tags and the rule that found it:

| Security event | UDM event type |
| --- | --- |
| A sign-in | `USER_LOGIN` |
| A sign-out | `USER_LOGOUT` |
| A process launched, opened, injected into or ended | `PROCESS_LAUNCH`, `PROCESS_OPEN`, `PROCESS_INJECTION`, `PROCESS_TERMINATION` |
| A process that raised its privileges | `PROCESS_PRIVILEGE_ESCALATION` |
| Any other process activity | `PROCESS_UNCATEGORIZED` |
| A network connection | `NETWORK_CONNECTION` |
| Anything else, or an event without the fields its type needs | `GENERIC_EVENT` |

In a process event the `principal` is the process that acted and the `target` the process it acted on: in a launch, the parent and the process it started.

:::steps
### Create a key that can import events

In Google Cloud, create a service account on the project your SecOps instance is bound to, and grant it a role with the `chronicle.events.import` permission, such as **Chronicle API Editor** (`roles/chronicle.editor`). On its **Keys** tab, add a key of type **JSON** and download it.

### Add the destination

Open **Products → Security Events → Connections**. Under **Send to your SIEM**, click **Add destination**, choose Google SecOps under **SIEM** and click **Next**. Choose the **Region**, fill in the **Instance resource name** as for the connector above, and paste the key into **Service account JSON**. A saved credential is only ever sent to the address it was entered for: changing the address asks for it again.

### Send a test event

Click **Send a test event**. One `GENERIC_EVENT` from the product `OneUptime Security Events` goes to Google SecOps with the settings on the form, and nothing is saved. It shows in Google SecOps within a few minutes.

### Choose what to send

Under **What to send**, keep **Detections only**, what your rules and threat intel found and the alerts your connected products raised, or choose **All security events**. Click **Start sending**.
:::

- A destination sends the events that arrive from the moment it is saved, never the project's history, and sends new ones every minute.
- Alerts OneUptime imported from Google SecOps are never sent back to it.
- An event Google SecOps refuses is named in **View Error**, and the **Status** reads **Some events not sent**. OneUptime sends it again after five minutes, then less often, for up to 7 days; up to 200 events wait at a time.
- When Google SecOps does not answer, or refuses the settings or every event, the destination keeps its place and tries again on the next run. Its **Status** reads **Failing**, and **View Error** says what Google SecOps answered. After an hour, your Security Admins, or your Project Owners where there is none, get an email.
- What arrived more than a day ago and could not be sent yet is no longer sent. **View Error** says how many events that was, and when they arrived.
- An event that arrives more than a day after it happened, such as from a laptop that was offline, is not sent. **View Error** says how many there were, and when they arrived.

## Troubleshooting

:::details Custom-rule detections show severity Unknown while curated ones are graded
The rule sets no severity. Add `severity = "Low"`, `"Medium"`, `"High"` or `"Critical"` to the rule's `meta` section, or set `$risk_score` in its `outcome` section (see [How severity is set](#how-severity-is-set)). Releases before this change also ignored a custom rule's `meta` severity; upgrading re-grades the detections those releases imported, using the rule labels stored with each detection.
:::

:::details Alerts appear in Google SecOps but never in OneUptime
Upgrade to a release that reads curated rule detections one curated rule at a time and sweeps the alerts view for late alerts. Earlier releases sent `ruleId=-` to `legacySearchCuratedDetections`, which has no wildcard, so Google answered every curated search with an empty success; and they read the alerts view only over the poll's own few minutes of detection time, so an alert Google made readable later was never seen. Both looked like a healthy, quiet connection. After upgrading, use **Import this time range** in Diagnostics to import the last 7 days.
:::

:::details Google returns zero records
Check the exact time window, the time basis and the saved **Data to import** selection in Diagnostics, and run Test connection to read the availability counts with and without **Detections**. A non-alerting rule match requires the **Detections** checkbox. Preview a period covering both its detection time and creation time. The initial scheduled poll looks back 24 hours by created time; use **Import this time range** for older records.
:::

:::details Health is Partial import
Open the latest run in **Diagnostics** and read its warnings; the same warnings are in Last Error. `This window holds more records than one poll can read; ...` means polling is narrowing its window from the same starting point and needs no action: it grows back once polls complete. `More records were created in the one minute from ...` means polling moved past that minute; import it with **Import this time range** to recover the detections it skipped. A warning that says a pass was stopped by, or not run because of, the request budget or the poll time budget names the pass that was cut short. Shortening the poll interval does not change the window. A blank Last Error alone does not establish complete coverage.
:::

:::details Health is Poll overdue
Scheduled polls are not running on time. Check the worker queue, and run Test connection for the **Background workers** and **Scheduled polling** checks.
:::

:::details Status is Disabled
Scheduled polling skips the connection. Authorized users can still test, preview, run a poll with **Run now**, or import from Diagnostics.
:::

:::details Last Polled is `Never` and Last Error is empty
No poll has finished for this connection. Open **Diagnostics**: when its run history holds no poll, or only one stuck in queued, the background worker has not executed the poll job at all, so nothing has ever reached Chronicle. On self-hosted deployments the usual cause is `DISABLE_QUEUE_WORKERS=true` on the app container with no separate worker deployment draining the queues. Either set `DISABLE_QUEUE_WORKERS=false` (the `config.example.env` default that Docker Compose ships with), or run the dedicated worker deployment (Helm: `worker.enabled: true`, which is `false` by default). Test connection reports this as a failed **Background workers**, **Poll scheduler** or **Scheduled polling** check. A poll that ran but stopped before it reached the connection is a failed run in that history instead: `Another poll or import for this source is still running in this project` means another Google SecOps poll or import in this project held the source lock, and the connection is queued again on the next tick. A scheduler that could not even queue a poll stamps `Scheduler could not queue a poll:` and the reason on Last Error.
:::

:::details Last Error is populated
A poll was attempted and something in it failed, a poll could not read its whole window, or the scheduler could not queue a poll. For a failed poll the field stores the complete error message with credentials redacted. When a connection has an error, select **View Error** in its **Actions** column to open the full message, then **Copy Error** in the dialog to copy it for support. The field clears on the next complete poll, which also removes the **View Error** action; run history keeps it. Read the prefix first. A message beginning `More records were created in the one minute from` is that skipped minute rather than a failure; see **Health is Partial import** above. Only four prefixes carry an HTTP status, so a message without one is not evidence of a fault on OneUptime's side:

- `Google token exchange failed (HTTP ...)`: the service-account credential was rejected at Google's OAuth endpoint, before Chronicle was ever contacted. Usually a malformed, revoked, or wrong-project key.
- `Google token exchange returned ...`: that same OAuth endpoint answered, but with something unusable: no `access_token`, or a body that is not JSON. Still before Chronicle, and usually a proxy or gateway sitting in between rather than the key itself.
- `Google SecOps detections search failed (HTTP ...)`: Chronicle itself rejected the created-time search (`legacySearchDetections` or `legacySearchCuratedDetections`). A `403` usually means the service account is missing the **Chronicle API Viewer** role on the project the instance is bound to; on the curated pass a `400`, `403` or `404` is downgraded to a warning because the tenant may simply have no curated-rule access.
- `Google SecOps detections search returned ...`: Chronicle answered `200` to the search, but the body was not a readable detections page: empty, not JSON, or a shape the parser does not recognize. Reported rather than counted as a quiet window, so the cursor cannot advance past what was missed.
- `Google SecOps curated rule detection counts failed (HTTP ...)`: Chronicle rejected `countAllCuratedRuleSetDetections`, the call that names the curated rules the curated pass searches. A `400`, `403` or `404` is downgraded to a warning for the same reason as the curated search; anything else fails the poll.
- `Google SecOps curated rule detection counts returned ...`: Chronicle answered `200` to the curated rule counts, but the body was empty, not JSON, or a shape the parser does not recognize. Reported rather than read as "no curated rule fired", so curated detections are not silently skipped.
- `Google SecOps alerts fetch failed (HTTP ...)`: Chronicle itself rejected the alerts-view request. A `403` usually means the service account is missing the **Chronicle API Viewer** role on the project the instance is bound to; a `404` usually means the instance resource name points at a different instance, or the region prefix is not one Chronicle serves.
- `Google SecOps alerts fetch returned ...`: Chronicle answered `200`, but the body was not a readable detection-alerts stream: empty, not JSON, or a shape the parser does not recognize. It is reported rather than counted as an empty window on purpose: treating a body it could not read as "no alerts" would advance the cursor past whatever was missed.
- `Google SecOps alerts query was rejected by Chronicle on an HTTP 200`: Chronicle accepted the request, ran it, and rejected the query inside the body it returned (`validSnapshotQuery` or `validBaselineQuery` false, or `queryValidationErrors`). This is Google's rejection, and there is no HTTP status anywhere in it.
- `timed out after 60 seconds with no response`: neither Google's OAuth endpoint nor Chronicle answered before the client gave up (a connection test uses a 20 second deadline per request and reports the same wording with that number). Nothing came back, so the message assigns no side; check egress from the OneUptime worker as well as the tenant.
- `Google SecOps detections search did not complete: Could not reach data source: ...`, or the same with `token exchange` or another step: the request got no answer: a name that does not resolve, a certificate OneUptime does not trust, or a refused address. No detection arrived. Check that the OneUptime app and workers can reach `oauth2.googleapis.com` and your region's Chronicle host, such as `us-chronicle.googleapis.com`, over HTTPS, through any proxy you use.
- A message matching none of the above did not come from Google. One that begins with a field name, `Region`, `Instance resource name` or `Service account JSON`, means the saved settings do not pass validation: edit the connection, or replace the key with **Update credentials**. A connection carried over from the earlier Google SecOps connector whose saved settings no longer pass today's rules lands here until it is edited. Otherwise the failure was on OneUptime's side: usually the detections arrived and writing them to the telemetry store is what failed.
:::

:::details Last Error quotes `Unknown name "pageSize": Cannot bind query parameter`
The message reads `Google SecOps alerts fetch failed (HTTP 400)`, and identifies an unsupported request parameter on the alerts view. Upstream **13.0.0** already replaced `pageSize` with `alertListOptions.maxReturnedAlerts` on that endpoint. Inspect the actual app and worker images, including custom builds and separately deployed workers, if this error still appears. Rotating the service-account key does not correct an unsupported query parameter. A successful OAuth token exchange confirms credential acceptance; the parameter rejection alone does not establish authentication or authorization.
:::

### An alert request still returns `400 INVALID_ARGUMENT`

A successful OAuth token exchange confirms that Google accepted the service-account credential. It does not confirm the SecOps instance resource name or permission to read that instance. A generic `Request contains an invalid argument` response does not identify which argument failed.

The upstream **13.0.0** release already uses `alertListOptions.maxReturnedAlerts` on the alerts view. If a deployment reporting that version still sends `pageSize` there, check the actual images used by every polling worker, including separately deployed workers and custom builds.

1. Check the **running app and worker image versions**. Updating a local connector source file or re-uploading the service-account JSON does not update a deployed container. Deploy an image containing the connector correction to every app or dedicated worker that runs the poll job. If you build your own image, rebuild it with the corrected source and deploy a new, immutable tag; restarting a pod with the old image is insufficient.
2. Verify the alerts-view request against the [Google API reference](https://docs.cloud.google.com/chronicle/docs/reference/rest/v1alpha/projects.locations.instances.legacy/legacyFetchAlertsView). It uses `timeRange.startTime`, `timeRange.endTime`, `snapshotQuery=` (an empty value includes all alert statuses), `alertListOptions.maxReturnedAlerts`, and `includeNonAlertingDetections` set explicitly from the saved **Data to import** selection. It must not send `pageSize` or `pageToken` on that endpoint. The two created-time passes use [`legacySearchDetections`](https://docs.cloud.google.com/chronicle/docs/reference/rest/v1alpha/projects.locations.instances.legacy/legacySearchDetections) and `legacySearchCuratedDetections`, where `ruleId`, `listBasis`, `alertState`, `pageSize` and `pageToken` are the documented parameters, and their failures carry the detections-search prefix instead. `legacySearchCuratedDetections` always receives one curated rule id, never `-`. Do not substitute a filter excluding closed alerts, since that loses detections.
3. Compare the full `projects/{project}/locations/{location}/instances/{instance}` resource with the values in your Google SecOps tenant settings. The instance component must be the SecOps instance ID; a connection display name or service-account name is not a substitute. Confirm that the regional endpoint matches the instance location.
4. Wait for the next configured poll interval after the rollout completes. **Last Polled** should advance and **Last Error** should clear on a complete poll. If the window contains detections, they should appear under **Products → Security Events**; a quiet window can legitimately ingest zero events.

If the same error persists, open **View Error** from the connection's **Actions** column, use **Copy Error** in the dialog, and provide support with that message, the image tag or digest, region, and instance resource name. Credentials in the recorded message are redacted; do not send the service-account private key, JWT assertion, or access token separately. Errors recorded before upgrading may already be truncated; a subsequent failed poll records the complete message. A failed poll keeps its window for retry, and a partial poll narrows its next window or moves past a single minute it names in Last Error. Scheduled catch-up processes up to 24 hours per run.

## Upgrading from the earlier Google SecOps connector

Google SecOps used to have its own connections card, API and poller. It is now a provider of Security Event Connections, and upgrading moves existing connections for you.

- **Connections move automatically.** When the upgraded release runs its data migrations, every Google SecOps connection is copied into Security Event Connections with provider `google-secops`. It keeps its id, name, **Region**, **Instance resource name**, service account key, **Enabled** state, poll interval, **Data to import** selection, polling cursor, Last Polled, Last Successful Poll, Last Event Imported and Last Error, so polling resumes where it stopped. The connector keeps the `Google` / `Google SecOps` identity the earlier one imported under, so detections already imported count as **Already imported** rather than being stored twice.
- **Recent run history comes along.** The most recent 500 runs of each connection are copied into its run history in **Diagnostics**. A run that was still queued or running is copied as failed with `This operation was still in progress when Google SecOps moved to Security Event Connections, so its outcome was not recorded here. Check the imported security events before running it again.`
- **The earlier rows are disabled, not deleted.** An old worker still running during a rolling deploy therefore cannot poll the same instance a second time. Rolling back to a release with the earlier connector requires enabling those rows again.
- **A connection that cannot be moved stays where it was.** One with no stored key, or whose key cannot be decrypted with this server's `ENCRYPTION_SECRET`, is skipped and named in the worker log; add it again under **Products → Security Events → Connections**. One whose saved settings no longer pass today's validation is moved anyway, and its polls fail with a message naming the field until you edit it. One that a transient database error interrupted is moved when the migration runs again on the next worker start, and polling resumes from its copied cursor.
- **The API routes changed.** The `/google-secops-connection` and `/google-secops-connection-run` routes, including `/google-secops-connection/test` and `/google-secops-connection/:connectionId/run`, are replaced by `/security-event-connection` and `/security-event-connection-run` with provider `google-secops`; the operations are `/security-event-connection/test` and `/security-event-connection/:connectionId/run`. The earlier top-level fields move into `config` and `secrets`:

  ```json
  {
    "data": {
      "name": "Google SecOps production",
      "provider": "google-secops",
      "config": {
        "region": "us",
        "instanceResourceName": "projects/{project}/locations/{location}/instances/{instance}"
      },
      "secrets": {
        "serviceAccountJson": "<the service account key file, as a JSON string>"
      },
      "alertingOnly": true,
      "pollIntervalInMinutes": 5,
      "isEnabled": true
    }
  }
  ```

  `alertingOnly` is the inverse of the earlier `includeNonAlertingDetections`: set it to `false` to import **Detections** too. `secrets` is write-only, as `serviceAccountJson` was.

- **Events carry a new connection attribute.** Detections imported before the move keep the attribute `oneuptime.google_secops.connection_id`. Detections imported after it carry `oneuptime.security_connection.id` (with `oneuptime.security_connection.provider` set to `google-secops`), like every managed connector. Both hold the same connection id, so filter on both to search across the upgrade. **View events in this time range** on a carried-over run uses the attribute its events were written with.

## What you get

- **Search.** Filter events by severity, OCSF class, actor, target or any observable in the Security Events explorer.
- **Correlation.** Every event's users, hosts, IPs and domains are indexed as observables, so one search finds everything that mentions a host, next to that host's logs and metrics.
- **Detection rules.** Sigma rules that run on a schedule over your security events, open alerts that page on-call, and write Detection Finding events.
- **Monitors.** Security Events monitors count matching events, and open incidents or alerts past a threshold.
- **Dashboards and AI.** Security event widgets on dashboards, a Sankey flow view among them, and the AI tools `search_security_events` and `security_event_summary` for questions in plain language.

Security events are billed like the rest of your telemetry, per GB ingested. See [Pricing](https://oneuptime.com/pricing).

## Next steps

:::cards
- [Security Events](/docs/telemetry/security-events): Search, correlate and alert on what you import.
- [Microsoft Sentinel](/docs/integrations/microsoft-sentinel): Import the incidents of a Sentinel workspace too.
- [Roles](/docs/permissions/reference#roles): What the Security roles can see and change.
- [Integrations Overview](/docs/integrations/index): The other tools you can connect.
:::
