# Exceptions Monitor

An Exceptions monitor counts the exceptions your services report to OneUptime that match your filters — message, exception type, environment, service — over a time window, and changes the monitor's status, creates an alert or declares an incident when the count meets your criteria. Use it to alert on any new crash in production, on one exception type, or on a sudden rise in errors.

:::cards
- [Create the monitor](#create-an-exceptions-monitor): Pick the exceptions to count and when to alert.
- [Environments](#environments): Scope the monitor to `production`.
- [How it is evaluated](#how-it-is-evaluated): What is counted, and what resolving an exception does.
- [Criteria](#criteria): The conditions and the defaults.
:::

## How it works

```mermaid title="Every minute, an Exceptions monitor counts and checks"
flowchart TB
    App["Your services"] -->|OpenTelemetry| Store[("Exceptions in OneUptime")]
    Store --> Skip["Leave out resolved and<br/>archived exceptions"]
    Skip --> Count["Count matching exceptions<br/>in the time window"]
    Count --> Check{"Criteria met?"}
    Check -->|"First match"| Act["Change status,<br/>alert or incident"]
    Check -->|None| Default["Default status"]
```

Every minute, OneUptime counts the exceptions that match the monitor's filters and occurred within its time window, leaving out exceptions you have marked resolved or archived. It checks that count against the monitor's criteria from top to bottom, and the first criteria that matches decides what happens. When none matches, the monitor goes back to its default status.

## Before you begin

- Your services send exceptions to OneUptime over OpenTelemetry. See [OpenTelemetry](/docs/telemetry/open-telemetry).
- To scope a monitor to an environment, your services must set the `deployment.environment` resource attribute.

## Create an exceptions monitor

:::steps
### Start a new monitor

Go to **Monitors** and click **Create Monitor**. Or, on an exception's page, click **Create monitor** beside **Resolve**: the new monitor starts out watching that exception's type in its service, and alerts when it happens again.

### Choose Exceptions

Under **Monitor Type**, click **More monitor types** and pick **Exceptions** under **Telemetry**, or type `exceptions` in the search box. Enter a **Name**, then click **Next**.

### Pick what the monitor tells you about

Under **What should this monitor tell you about?**, pick **Any exception** or **Too many exceptions**. Each fills in the rule, which you can change below. Pick **Something else** to set it up yourself. **A new exception**, **A resolved exception comes back** and **Exceptions spike** alert on an exception seen for the first time, on one that came back after you resolved it, and on a rise to well above what is normal for that hour of the week.

### Choose the exceptions to count

In **Exceptions to watch**, set **Message contains**, **Exception Types** and **Environments**. A filter you leave empty matches every exception. **Matching exceptions**, under the filters, shows the exceptions they match right now.

### Narrow them down (optional)

Open **More fields** to filter by telemetry service or infrastructure entity, to count only unhandled exceptions or leave some types out, or to count resolved and archived exceptions too.

### Say when to alert

In **When to alert**, pick a **Condition**, the **Number of exceptions** and a **Time window**. The sentence under them says the rule back in plain words. The chart under it counts the matching exceptions in each window over the last hours, draws the rule's number as a line, and says how often the rule would have alerted. Its button offers a number the rule would not have passed in that time. **Alert on** picks what the rule compares: **Exceptions**, **New exceptions**, **Exceptions that came back** or **A rise over the usual**. The chart is drawn for **Exceptions** only. With **Unusually high**, as **Exceptions spike** sets up, there is no number to enter: pick a **Sensitivity** instead.

### Choose what happens

In **What happens**, pick **Create an alert**, **Declare an incident** or **Both**, and give it a title and a severity. While the rule matches, the monitor shows the status under **More fields**; when it stops matching, the monitor goes back to its default status and the alert or incident resolves itself.

### Create the monitor

Click **Create Monitor**. The monitor opens on its **Overview** page, and its first evaluation runs within a minute.
:::

## What it queries

| Field | What it matches | Default |
| --- | --- | --- |
| **Message contains** | Exceptions whose message contains this text, ignoring case. | Empty: every exception |
| **Exception Types** | Exceptions of any of these types, separated by commas, such as `TypeError, NullReferenceException`. The type name must match exactly. | Empty: every type |
| **Environments** | Exceptions from any of these environments, separated by commas — see [Environments](#environments). | Empty: every environment |
| **Time window** (in **When to alert**) | Exceptions from the last 5 seconds up to the last 24 hours. | **Last 5 minutes** |
| **Filter by Service** (under **More fields**) | Exceptions from any of the chosen services. | Empty: every service |
| **Filter by Infrastructure Entity** (under **More fields**) | Exceptions from any of the chosen hosts, pods, containers and other entities. | Empty: every entity |
| **Only Unhandled Exceptions** (under **More fields**) | Only the exceptions nothing caught, such as a crash: the ones the Exceptions explorer marks **Unhandled**. An exception that does not say whether it was caught counts as handled. | Off |
| **Leave Out Exception Types** (under **More fields**) | Not the exceptions of these types, separated by commas, such as `ANR, Hang`. The type name must match exactly. A type listed here is left out even when **Exception Types** lists it too. | Empty: no type is left out |
| **Include Resolved Exceptions** (under **More fields**) | Also count exceptions marked as resolved. | Off |
| **Include Archived Exceptions** (under **More fields**) | Also count exceptions that are archived. | Off |

All the filters you set must match for an exception to be counted.

### Environments

Environments come from the `deployment.environment` OpenTelemetry resource attribute on each exception, the same value the Exceptions explorer filters with `env:production`. Enter one environment, or several separated by commas; an exception is counted when its environment matches any of them.

Matching is exact and case-sensitive: `production` does not match `Production` or `prod`. Exceptions with no environment are not counted when this filter is set. Leave it empty to count exceptions from every environment, including those with no environment.

The environment filter is combined with every other filter, so a monitor scoped to one telemetry service and `production` only counts that service's production exceptions.

When creating the monitor through the API, set `environments` on the step's `exceptionMonitor` to a list of environment names:

```json
{
  "exceptionMonitor": {
    "telemetryServiceIds": [],
    "environments": ["production"],
    "exceptionTypes": [],
    "message": "",
    "includeResolved": false,
    "includeArchived": false,
    "lastXSecondsOfExceptions": 300
  }
}
```

Through the API, **Only Unhandled Exceptions** is `unhandledOnly` and **Leave Out Exception Types** is `excludedExceptionTypes`, a list of type names. A mobile app's **App Crashes** recommendation sets both, to count its crashes and not its freezes:

```json
{
  "exceptionMonitor": {
    "unhandledOnly": true,
    "excludedExceptionTypes": ["ANR", "Hang"]
  }
}
```

## How it is evaluated

- **Every minute.** An Exceptions monitor is not checked by probes, so it has no interval to set and no **Probes & Interval** page.
- **Occurrences, not exception types.** The monitor counts every time a matching exception occurred within the **Time window**. One exception thrown 40 times counts 40.
- **A mobile app's crash counts when it arrives.** An app that crashes sends the crash when it is next opened, often hours later, with the time it happened. So its crashes, ANRs and hangs count in the window they arrive in, each once, for **New Exceptions** and the shares of sessions and installs too, and the alert says when they happened. What arrives more than a day after it happened is not counted, so a drawer of old devices that are switched on alerts nobody. It is the same for crashes that [Sentry's SDKs](/docs/telemetry/compatible-endpoints#sentry-sdks) report.
- **Resolved and archived exceptions are left out.** Unless you turn on **Include Resolved Exceptions** or **Include Archived Exceptions**, the occurrences of an exception you marked resolved or archived do not count. Marking an exception resolved can therefore close the incident it opened. When a resolved exception occurs again, it is un-resolved automatically and counted again.
- **No exceptions is a count of 0.**
- **OneUptime's own downtime is not silence.** While the time window holds time OneUptime itself was not receiving data — it was restarting, being upgraded or catching up — the check waits: the status does not change, and no incident or alert is opened or resolved. See [When OneUptime Is Not Receiving Data](/docs/monitor/when-oneuptime-is-not-receiving).
- **Criteria from top to bottom.** The first criteria that matches decides, so put the most severe one first.

Each status change, with the reason for it, is recorded on the monitor's **Status Timeline**.

## Criteria

An Exceptions monitor's criteria have eight kinds of **Filter Type**: **Exception Count**, the number of exceptions that matched in the window, and **New Exceptions**, **Regressed Exceptions**, **Exception Increase (in %)**, **Sessions With Exceptions (in %)**, **Sessions**, **Installs With Exceptions (in %)** and **Installs**, described below. **When to alert** sets up one criteria, its **Condition** reading **More than**, **At least**, **Fewer than**, **At most**, **Exactly**, **Unusually high**, **Unusually low** or **Unusually high or low**. For several criteria, or one with more than one filter, click **Edit as custom criteria** under **More fields** in **What happens**: each criteria there has a **Filter Condition** and a **Value**.

| Filter Condition | Matches when the exception count is… |
| --- | --- |
| **Greater Than** | above the value |
| **Greater Than Or Equal To** | the value or above |
| **Less Than** | below the value |
| **Less Than Or Equal To** | the value or below |
| **Equal To** | exactly the value |
| **Not Equal To** | anything but the value |
| **Anomalously High** | above the range expected for this hour of the week |
| **Anomalously Low** | below that range |
| **Anomalous** | outside that range, either way |

The anomaly conditions take no **Value**. Pick a **Sensitivity** — Low, Medium (the default) or High — and, in the custom criteria, a **Baseline Window** of 14 (the default), 28, 60 or 90 days. Only **Exception Count** has them: see [Spikes against what is normal](#spikes-against-what-is-normal).

An Exceptions monitor made in Create Monitor starts on the rule of what you picked under **What should this monitor tell you about?**:

| Pick | Rule | What happens |
| --- | --- | --- |
| **Any exception** | **More than** `0` in **Last 5 minutes** | Creates an alert, which resolves itself |
| **Too many exceptions** | **More than** `20` in **Last 5 minutes** | Creates an alert, which resolves itself |
| **A new exception** | **New exceptions**: **More than** `0` in **Last 10 minutes** | Creates an alert, which resolves itself |
| **A resolved exception comes back** | **Exceptions that came back**: **More than** `0` in **Last 10 minutes** | Creates an alert, which resolves itself |
| **Exceptions spike** | **Unusually high** in **Last 15 minutes** | Creates an alert, which resolves itself |

An Exceptions monitor created through the API or Terraform has only the criteria you give it. Without any, it is never judged and stays in the status it started in. These two are a start:

| Criteria | Filter | Effect |
| --- | --- | --- |
| Check if … has exceptions | **Exception Count** **Greater Than** `0` | Marks the monitor offline and declares an incident, resolved automatically |
| Check if … has no exceptions | **Exception Count** **Equal To** `0` | Marks the monitor online |

## New, regressed and spiking exceptions

Besides how many exceptions happened, an Exceptions monitor can alert on what an error tracker leads with. Each is read only when a criteria checks it.

| Filter Type | What it counts in the window |
| --- | --- |
| **New Exceptions** | Matching exceptions seen for the first time that are not resolved or archived. |
| **Regressed Exceptions** | Matching exceptions you resolved that came back, and are still open. |
| **Exception Increase (in %)** | How far the number of matching exceptions is above the usual one: the day before the window, per window of its length, taken as at least one. Ten exceptions after a quiet day read 900%. |

New and regressed exceptions are matched by service, exception type, environment and message, and by the infrastructure entity filter too: an exception counts when one of its occurrences in the window came from one of the chosen entities.

## A share of sessions

An app on thousands of phones always has some crashes, so what its team wants to hear is the rate going up. For an app whose spans carry `session.id`, such as a mobile app, an Exceptions monitor can alert on the share of sessions an exception happened in. Both are read only when a criteria checks them.

| Filter Type | What it reads in the window |
| --- | --- |
| **Sessions With Exceptions (in %)** | The share of the window's sessions in which a matching exception happened. With no session in the window there is no share, and no criteria on it matches. |
| **Sessions** | The window's sessions: the distinct `session.id` of the spans of the monitor's services. Pair it with the share, so that a share of a few sessions does not alert. |

With **Only Unhandled Exceptions** on and the types `ANR` and `Hang` left out, the share is a mobile app's crash rate. A mobile app's **App Crash Rate** recommendation alerts when more than 1.09% of an hour's sessions crash, the rate Android vitals calls bad behaviour, once the hour has at least 250 sessions. **App ANR Rate** counts `ANR` and `Hang` alone, above 0.47%. To write such a rule yourself, pick **A share of sessions** under **Alert on** in **When to alert**.

## A share of installs

Over a day, the rate Android vitals judges and the Play Console shows is the share of an app's installs that crashed: someone whose app crashes five times is one install that crashed. For a mobile app whose telemetry names its install, an Exceptions monitor can alert on that share, beside or instead of the share of sessions.

| Filter Type | What it reads in the window |
| --- | --- |
| **Installs With Exceptions (in %)** | The share of the window's installs on which a matching exception happened. With no install in the window there is no share, and no criteria on it matches. |
| **Installs** | The window's installs: the distinct installs the spans of the monitor's services name. Pair it with the share, so that a share of a few installs does not alert. |

An install is what the app's resource names: the `app.installation.id` OpenTelemetry Android 1.1 and later set, else an iOS app's `device.id`, its identifier for vendor. An Android install ends when the app is uninstalled, so a reinstall is a new install. An iOS one lasts while any of the vendor's apps stays on the device, so reinstalling the only one is a new install, and reinstalling one of two is not. An install is one of the window's when its app sent a span in it. A crash still counts when its install sent none, as an iOS crash MetricKit reports a day later does, and the share never passes 100%.

**Daily Crash Rate** alerts when more than 1.09% of at least 250 installs in a day crash, and **Daily ANR Rate** when more than 0.47% of them have an ANR or a hang. To write such a rule yourself, pick **A share of installs** under **Alert on** in **When to alert**.

## Spikes against what is normal

**Exceptions spike** compares the window with the same hours of the weeks before, not with a fixed number. A Monday-morning peak is normal on a Monday morning, the same count at 3am on a Sunday is not, and a slow climb over several days shows as soon as it leaves last week's range.

| Setting | What it does | Default |
| --- | --- | --- |
| **Sensitivity** | How far outside the usual range a window must be: 4 standard deviations at Low, 3 at Medium, 2 at High. | Medium |
| **Baseline Window** (under **More fields**) | How much history to learn from: 14, 28, 60 or 90 days. | 14 days |
| **Standard deviations** (under **More fields**) | A number of your own in place of what **Sensitivity** sets. | Empty |
| **Minimum exceptions** (under **More fields**) | The fewest exceptions in a window that can alert: 20 at Low, 10 at Medium, 5 at High. | Empty |

- **It uses your filters.** History is read with the monitor's own filters, so a monitor on one exception type is compared with that type's history, and resolved and archived exceptions are left out of both.
- **Quiet time counts.** A window with no exceptions is part of what is normal, so a quiet service's range stays small. Its first few exceptions do not alert, because of **Minimum exceptions**, and a real burst does.
- **A new service waits.** Until a service has two weeks of history, the criteria is still learning and does not fire, however many exceptions it throws. History only reaches as far back as OneUptime keeps exceptions: 15 days unless you changed it, and a service kept for less than two weeks never has enough.
- **The alert says why.** It names the range expected and how far outside it the window was. Every check writes the same on the **Status Timeline**, or that it is still learning.

## Worked example: production exceptions only

You want an incident whenever the API throws in production, and nothing for staging. You pick **Any exception**, set **Environments** to `production`, keep the **Time window** at **Last 5 minutes**, and pick **Declare an incident** under **What happens**. In the last five minutes:

| Exceptions | Environment | State | Counted? |
| --- | --- | --- | --- |
| `TypeError` × 3 | `production` | Active | Yes: 3 |
| `TypeError` × 40 | `staging` | Active | No: another environment |
| `TimeoutError` × 2 | none | Active | No: no environment |
| `NullReferenceException` × 4 | `production` | Resolved after they occurred | No: resolved |

The **Exception Count** is 3, so **More than** `0` matches: the monitor goes offline and an incident is declared. Once five minutes pass with no active production exception, the rule stops matching, the monitor goes back to its default status and the incident resolves itself.

## Troubleshooting

:::details Exceptions appear in the explorer, but the monitor counts 0
Check the **Environments** value against the explorer's `env:` filter: matching is exact and case-sensitive, and exceptions without an environment are left out when the filter is set. Then check whether those exceptions are resolved or archived. Open the monitor's **Criteria** page (under **Configuration**) and click **Edit Criteria**: **Matching exceptions** shows what the filters match.
:::

:::details The incident resolved when I resolved the exception
That is expected. Resolved exceptions are not counted, so the count dropped and the criteria stopped matching. If the exception occurs again, it is un-resolved and counted again. Turn on **Include Resolved Exceptions** to count them regardless.
:::

:::details An exception type filter matches nothing
**Exception Types** are matched exactly, against the type name the exception was reported with, such as `TypeError`. Copy the type from the Exceptions explorer.
:::

:::details An Exceptions spike rule never alerts
Check the **Status Timeline**: it says the range expected, the count it takes to alert, or that the rule is still learning. A service needs two weeks of history, so a retention under two weeks keeps it learning. If the count stays under **Minimum exceptions**, lower it under **More fields**, or pick a higher **Sensitivity**.
:::

## Next steps

:::cards
- [Traces Monitor](/docs/monitor/traces-monitor): Alert on failing spans and endpoints.
- [Logs Monitor](/docs/monitor/logs-monitor): Alert on log volume and content.
- [Incident & Alert Templating](/docs/monitor/incident-alert-templating): Write useful alert titles and descriptions.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Send exceptions to OneUptime.
:::
