# Metrics Monitor

A Metrics monitor queries the metrics your applications and infrastructure send to OneUptime, combines them with formulas when you need a ratio or a total, and checks the result over a rolling time range against your criteria. Use it for request rates, error ratios, queue depths, CPU, memory and disk — any numeric series — with one alert per host or container when you group it.

:::cards
- [Create the monitor](#create-a-metrics-monitor): Queries, formulas, a time range and criteria.
- [How it is evaluated](#how-it-is-evaluated): Data points, formulas and the criteria's aggregation.
- [Worked example](#worked-example-a-growing-queue): The same data under each aggregation.
- [Per-series alerting](#per-series-alerting-group-by): One alert per host, container or mountpoint.
:::

## How it works

```mermaid title="From metric queries to a status, every minute"
flowchart TB
    Src["Applications and hosts"] -->|OpenTelemetry| Store[("Metrics in OneUptime")]
    Store --> Query["Queries a, b<br/>one data point per bucket"]
    Query --> Formula["Formulas, such as a / b * 100"]
    Formula --> Reduce["Criteria aggregation<br/>Average, Maximum, Any Value"]
    Reduce --> Check{"Condition met?"}
    Check -->|Yes| Act["Change status,<br/>alert or incident"]
```

Every minute, OneUptime runs each of the monitor's metric queries over its time range. A query returns one data point per time bucket, and formulas combine the queries bucket by bucket. Each criteria then reduces the data points of the query or formula it checks — to their average, their maximum, or a test of every point — and compares the result with its threshold.

## Before you begin

- Your applications or infrastructure send metrics to OneUptime over OpenTelemetry. See [OpenTelemetry](/docs/telemetry/open-telemetry).
- Know the metric's name and the attributes you want to filter or group on. The **Metric** and **Group by** lists only offer names and attributes OneUptime has received.

## Create a metrics monitor

:::steps
### Start a new monitor

Go to **Monitors** and click **Create Monitor**. Or, in the metrics explorer, build the chart you want to watch and click **Create monitor from this view**: the new monitor starts out with its queries.

### Choose Metrics

Under **Monitor Type**, click **More monitor types** and pick **Metrics** under **Telemetry**, or type `metrics` in the search box. Enter a **Name**, then click **Next**.

### Add the metric queries

In **Metric to watch**, pick a **Metric** and how to **Aggregate by** it. Open **Filters & grouping** to filter by attributes or to **Group by** one. Click **Add Metric** for another query, or **Add Formula** to combine them. The chart under the queries shows the last hours, with the rule's value as a red line, so you can see the values the rule will check.

### Say when to alert

In **When to alert**, pick how the metric is **Measured as**, a **Time window**, a **Condition** and a **Value**. When the step has more than one query or formula, pick the **Metric** the rule reads too. The sentence under them says the rule back in plain words.

### Choose what happens

In **What happens**, pick **Create an alert**, **Declare an incident** or **Both**, and give it a title and a severity. While the rule matches, the monitor shows the status under **More fields**; when it stops matching, the monitor goes back to its default status and the alert or incident resolves itself.

### Create the monitor

Click **Create Monitor**. The monitor opens on its **Overview** page, and its first evaluation runs within a minute. The card at the top of the page charts what the monitor checks, as it reads it, over the past three hours: each criteria's value is a line across the query or formula it compares, the side that alerts shaded, and the monitor's status changes and the incidents and alerts it opens are marked on the timeline, so you can see how close the metric is to alerting. Pick another time range, drag across a chart to zoom in, or change and add metrics right there; a value on a sum or a count is drawn on ranges whose points are a minute long, as the monitor counts them.
:::

## What it queries

### Metric queries

| Field | What it does | Default |
| --- | --- | --- |
| **Metric** | The metric to query. | Required |
| **Aggregate by** | How the values in each time bucket are combined into one data point: Avg, Sum, Min, Max, Count, or a percentile — P50, P75, P90, P95 or P99. | Avg |
| **Filter by attributes** (under **Filters & grouping**) | Only series whose attributes match these conditions. | No filter |
| **Group by** (under **Filters & grouping**) | One series per unique value of these attributes — see [Per-Series Alerting](#per-series-alerting-group-by). | One series |

Each query and formula gets a variable — `a`, `b`, `c` and so on — in the order you add them. A criteria names the query or formula it compares by that variable, and is not saved when the monitor has none of that name. A monitor saved before OneUptime checked this can still hold one: it is judged by the first query instead, and the monitor's page and the log of its checks say so until you choose another one.

### Formulas

A formula combines query variables with `+`, `-`, `*`, `/`, `%`, `^` and parentheses, bucket by bucket. You can write the variables with or without a leading `$`:

- `a / b * 100` — the share of `b` that `a` is, as a percentage
- `a + b` — two metrics added together
- `a - b` — the difference between them

### Rolling Time Window

The **Time window** in **When to alert** sets how far back every evaluation looks: **Last 1 minute**, **Last 5 minutes**, **Last 10 minutes**, **Last 15 minutes**, **Last 30 minutes**, **Last 1 hour**, **Last 2 hours**, **Last 3 hours**, **Last 6 hours**, **Last 12 hours**, **Last 24 hours**, **Last 2 days**, **Last 3 days**, **Last 7 days**, **Last 14 days**, **Last 30 days**, **Last 60 days**, **Last 90 days**, **Last 180 days** or **Last 365 days**.

The longer the window, the wider each time bucket, so one data point stands for more time:

| Time window | One data point per |
| --- | --- |
| Last 1 minute to Last 3 hours | minute |
| Last 6 hours, Last 12 hours | 5 minutes |
| Last 24 hours | 15 minutes |
| Last 2 days, Last 3 days | 30 minutes |
| Last 7 days | hour |
| Last 14 days, Last 30 days | day |
| Last 60 days to Last 180 days | week |
| Last 365 days | month |

## How it is evaluated

- **Every minute.** A Metrics monitor is not checked by probes, so it has no interval to set and no **Probes & Interval** page.
- **Queries, then formulas.** Each query returns one data point per time bucket of the time range, using its **Aggregate by**. Formulas are worked out for each bucket from the queries' data points. A query that counts what happened, the sum or the count of a counter or a histogram, counts 0 in a bucket it has no data point in, once the bucket has been over for a minute, so a failure share reads 0% where nothing failed. A gauge, an average or a percentile with no data point is unknown, and the formula leaves that bucket out.
- **Then the rule's measure.** The rule reduces the data points of its metric to what it compares with its value, as **Measured as** says:

| Measured as | In the custom criteria | The condition is checked against… |
| --- | --- | --- |
| The average | Average | the average of the data points |
| The sum | Sum | the sum of the data points |
| The highest value | Maximum Value | the highest data point |
| The lowest value | Minimum Value | the lowest data point |
| Every value (the whole window) | All Values | every data point: all of them must meet the condition, and they must cover the whole time range |
| Any value (at any point) | Any Value | every data point: one of them meeting the condition is enough |

- **Criteria from top to bottom.** On a monitor without Group By, the first criteria that matches decides, so put the most severe one first. A grouped monitor checks every criteria for every series — see [Criteria evaluation differs](#criteria-evaluation-differs).
- **No data is not zero.** When the query returns no data points in the time range, the rule does what **If there is no data** says, under **More fields** in **When to alert**: **Nothing** (the default — the rule does not match), **Count it as zero**, or **Alert, as if it matched**. The average and the percentiles of a histogram have no data point while nothing is measured: a service without requests has no response time.
- **A series that ends is no data.** When a collector's Prometheus receiver can no longer read a series, because its scrape failed or the series is gone, it sends a stale marker: a data point with no value. The series ends there. A marker is never a value of 0: a time bucket that holds only markers has no data point, and a marker beside real values changes none of them. So a failed scrape never fires a rule that alerts below a threshold, and a rule that alerts on silence fires once the time range holds nothing else.
- **Every value needs the whole time range.** A series meets a rule measured as **Every value (the whole window)** only once its data points cover the time range, from its start to now, with no gap of more than one missing data point. Data that keeps arriving late — from CloudWatch, or from a collector whose clock runs behind — counts as far as it reaches, and the alert or incident says how late it arrives. A host, container or deployment that only just started reporting, or that went quiet for a while, waits until it has a whole time range of data, and the evaluation log says how far it has got: `Waiting for 15 minutes of data: 2 of 15 minutes so far`. A series whose alert or incident is already open is judged on its data points alone, so a short gap in its data does not resolve it. When the metric reports less often than the time range is long, a lone data point counts for the whole range once it is a few minutes old; to judge how long a value lasts, make the time range at least two reporting intervals long.
- **OneUptime's own downtime is not silence.** While the time range holds time OneUptime itself was not receiving data — it was restarting, being upgraded or catching up — the check waits: the status does not change, and no incident or alert is opened or resolved, whatever **If there is no data** says. See [When OneUptime Is Not Receiving Data](/docs/monitor/when-oneuptime-is-not-receiving).
- **A check has limits.** A monitor can have up to 50 queries and 50 formulas, a query up to 50 filters on attributes, and a filter can look for a text of up to 2,000 characters. The queries of one check have four and a half minutes together, and what they find can take up to 384 MB of memory: as a rule enough for two queries of 100,000 data points each with a formula of them. A monitor over one of these limits is not judged: it opens and resolves nothing, and its logs say which limit it is. When that lasts an hour, the monitor's owners are told once. Then filter the queries, group by fewer attributes, or split them across more monitors. On a self-hosted server, `TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK` in the [settings](/docs/self-hosted/settings-reference) allows a check more memory.

## Criteria

These monitors always evaluate the **Metric Value** — the aggregated value of the configured metric query or formula. **When to alert** sets up one criteria from **Measured as**, **Time window**, **Condition** and **Value**. When the metric has a unit, pick the value's unit next to it. Its **Condition** reads **Above**, **At or above**, **Below**, **At or below**, **Exactly**, **Anything but**, **Unusually high**, **Unusually low**, **Unusually high or low**, **Forecast to rise above** or **Forecast to fall below**. For several criteria, such as severity bands, click **Edit as custom criteria** under **More fields** in **What happens**: each criteria there has a **Metric**, an **Aggregation**, a **Condition** and a **Threshold**.

| Condition | Matches when the value is… |
| --- | --- |
| **Greater Than** | above the threshold |
| **Greater Than Or Equal To** | the threshold or above |
| **Less Than** | below the threshold |
| **Less Than Or Equal To** | the threshold or below |
| **Equal To** | exactly the threshold |
| **Not Equal To** | anything but the threshold |
| **Anomalously High** | above the range expected for this hour of the week |
| **Anomalously Low** | below that range |
| **Anomalous** | outside that range, either way |
| **Forecast To Rise Above** | headed above the threshold: its trend is past it by the end of **Within** |
| **Forecast To Fall Below** | headed below the threshold, by the end of **Within** |
| **Has No Data** | missing: the query sent nothing in the window |
| **Has Data** | present: the query sent something in the window |

The anomaly conditions have no threshold. **When to alert** shows **Sensitivity** — Low, Medium (the default) or High — instead, and the custom criteria a **Baseline Window** too — 14 days (the default), 28, 60 or 90 — and each data point is compared with the same hour of the week on earlier days, as far back as that window goes. What is happening now is never part of that comparison, so a change that lasts keeps alerting until, a week later, it has entered those earlier days. Until that hour of the week has two weeks of history, the criteria is still learning and produces no alerts.

The forecast conditions compare where the metric is headed with the threshold, so a disk that fills up a little every day alerts days before it is full. Every check draws a straight line through each series' data points in the **Time window** and follows it as far ahead as **Within** says, from 1 hour to 30 days: a week unless you change it. The criteria matches when that line is past the threshold at the end of that time, and its incident says where the metric is headed and when it crosses the threshold. Pick a long window, such as **Last 7 days**, so the line follows how the metric grows rather than its daily ups and downs. A series is forecast once its data covers half the window, and no longer once its data stops coming. To be warned before a filesystem fills up, watch `system.filesystem.utilization` with Max, grouped by host and mountpoint, and alert when it is forecast to rise above 90% within 7 days.

What a data point is compared with depends on the query:

- **Its services.** A monitor that names services is compared with those services alone. One that names none is compared with every service that reports the metric.
- **An average, minimum, maximum or percentile of a plain metric** is compared with the metric's samples, as far back as the **Baseline Window** goes.
- **A Sum or a Count, and any query on a histogram,** is compared with the query's own data points, and so is a percentile of the `_bucket` metric of a Prometheus histogram. Those are kept as long as your metrics are, so the comparison reaches back no further than that: 15 days unless you changed it.
- **A query filtered or grouped by an attribute** is compared with its own data points, each series with its own, so a host is judged by what that host does. Those reach back as far as your metrics are kept. If that is under two weeks, an average, minimum, maximum or percentile is compared with every series of its services instead, which only notices a change large enough to leave the range of them all, and a Sum, a Count or a query on a histogram stays learning. A percentile of a histogram, unless it is of a Prometheus `_bucket` metric, always stays learning. A monitor split into more than 5,000 series is treated as if your metrics were kept for under two weeks.

A Sum or a Count only counts as low on a complete data point with another complete one after it, because the newest are still filling. So a one-minute window can only find one that is high.

A Metrics monitor made in Create Monitor starts on one rule, on its first query: **The average** over **Last 5 minutes**, **Above** the **Value** you enter, and **Create an alert**.

A new Metrics monitor created through the API or Terraform has only the criteria you give it. Without any, it is never judged and stays in the status it started in. These two on its first query are a start, both with the **Any Value** aggregation:

| Criteria | Condition | Effect |
| --- | --- | --- |
| Check if … is offline | **Equal To** `0` | Marks the monitor offline and declares an incident, resolved automatically |
| Check if … is online | **Greater Than** `0` | Marks the monitor online |

> [!NOTE]
> The offline criteria fires on a reported value of 0, not on silence. To alert when a metric stops arriving, set its **If No Data** to **Trigger**.

## Worked example: a growing queue

You want an incident when the checkout queue stays deep. Query `a` is the gauge `checkout.queue.depth`, with **Aggregate by** Max, and the **Time window** is **Last 5 minutes**. One evaluation sees these five one-minute data points:

| Minute | 10:01 | 10:02 | 10:03 | 10:04 | 10:05 |
| --- | --- | --- | --- | --- | --- |
| `a` | 640 | 980 | 1,500 | 1,620 | 1,100 |

A rule **Above** `1000` gives a different answer for each way it is **Measured as**:

| Measured as | Compared with 1,000 | Matches? |
| --- | --- | --- |
| The average | 1,168 | Yes |
| The sum | 5,840 | Yes |
| The highest value | 1,620 | Yes |
| The lowest value | 640 | No |
| Every value (the whole window) | 640, 980, 1,500, 1,620, 1,100 | No — two points are not above 1,000 |
| Any value (at any point) | 640, 980, 1,500, 1,620, 1,100 | Yes — 1,500 is |

**The average** pages on a sustained backlog and ignores one deep minute; **Every value (the whole window)** waits until every minute in the range is deep; **Any value (at any point)** pages on the first deep minute.

## Per-Series Alerting (Group By)

**Group by** on a metric query splits that query into one series per unique attribute value — one per host, one per container, one per mountpoint — and a monitor with Group By set evaluates every series independently. That single setting is the difference between "the fleet is unhealthy" and "`prod-db-01` is unhealthy".

### One alert per group

With Group By set to `host.name`, a disk-usage monitor watching fifty hosts raises **one alert (or incident) per breaching host**. Host A filling up opens its own alert; host B filling up ten minutes later opens a second, separate alert alongside it.

Without Group By, the same monitor is a single scalar: the query collapses every host into one number and the monitor raises **one alert for the whole monitor**. While that alert is open, a second host breaching produces nothing — the monitor is already alerting, so there is nothing new to raise, and the on-call engineer never learns about host B. **Setting Group By is how you get per-host alerts.** If you want to be paged per host, per container, or per mountpoint, set it.

### Independent resolution

Each per-group alert tracks its own group. When host A drops back under the threshold its alert resolves on its own, and host B's alert stays open until host B recovers. One group recovering never closes another group's alert.

A group that sends nothing has not recovered. When its labels name a host, a cluster, a database or another resource that OneUptime lists, and nothing is heard of that resource while others report, its alert stays open and the monitor keeps a status it has from it. The evaluation in the monitor's logs names the resource and says since when it has been silent. The alert resolves once the resource reports again and is well, is archived, or has been silent for 24 hours. A group that ends while its resource still reports, such as a deleted pod or an unmounted disk, resolves on its own. With **If No Data** on **Treat As Zero** a silent group counts as 0, so its alert resolves unless 0 meets the criteria as well.

A monitor grouped by host, cluster or another listed resource also notices one that stops sending, when its criteria says what missing data means. It expects at most 10,000 resources to report, the first ones by name. When there are more, one of the others can go silent without an alert, and the evaluation says so.

### Many groups at once

A check opens a criteria's alert for at most 50 groups, and its incident for at most 50. When more groups start to breach at once, as when a node goes down with every pod on it, the first 50 get their own, and one more alert (or incident) opens for the rest: its title says how many groups it stands for, and its description names them. While it is open, those groups open nothing of their own, and it resolves once none of them breaches. A group that starts to breach later gets its own, as any group does.

### Each series on the Overview

The monitor's **Overview** lists each series its last check read in **Series**: the series' labels, as its alerts name them, its latest value, the criteria it meets and its open incident or alert. A series that keeps the monitor's status reads **Keeps the status**. A monitor with many series lists 50 of them, those that keep the status or meet a criteria first, and says how many there are.

### What each alert keeps

Each alert or incident opened for one group keeps the check that opened it for that group only: its series, its points and the evaluation summary. No kept check is larger than 256 KB, and the logs of one that had to be trimmed to fit say so.

Alerts and incidents opened before this kept every group of the evaluation, up to tens of megabytes each, on the record and again on each of its state changes. After the upgrade, a job that runs every hour trims them a little at a time, keeping each record's own group, until none are left.

> [!NOTE]
> On a self-hosted install, PostgreSQL reuses the space the trimmed checks leave, but does not give it back to the disk. To shrink the database once they are trimmed, run `VACUUM FULL` on the biggest tables in a maintenance window, as it locks each table while it rewrites it, or use `pg_repack`, which does not.

### Criteria evaluation differs

- **Grouped monitors evaluate every criteria.** Severity bands can therefore fire on different groups at the same time: with "Critical — greater than 95" above "Warning — greater than 80", a host at 96% opens a critical alert while a host at 85% opens a warning alert on the same check. A host that breaches both bands still gets exactly one alert — from the first matching criteria, so **order the criteria most severe first**. Bands are criteria on the same metric that differ only in their thresholds. Criteria on different metrics each open their own alert: a host past its CPU threshold and its memory threshold on one check gets two alerts.
- **Ungrouped monitors stop at the first matching criteria.** Only that one criteria fires, which is another reason to put the alerting criteria above the healthy one: a broad healthy criteria placed first matches on nearly every check and prevents the alerting criteria below it from ever being evaluated.
- **A grouped monitor's status comes back with the series that changed it.** The monitor has one status, set by the first criteria that matches among those that change the status: a warning that only alerts sets none. A criteria that only brings it back to its **Default Monitor Status**, opening no alert or incident, waits for the series that met a criteria setting another status, and matches once each of them meets it: a host that was never near the threshold does not bring the monitor back. Until then the monitor keeps its status, even when no criteria that changes the status matches, so a healthy criteria a little below the threshold keeps a series that hovers at it from flipping the status. Each series' alert still resolves on its own.

| Host | Disk used | Critical (> 95) | Warning (> 80) | Alert raised |
| --- | --- | --- | --- | --- |
| `prod-db-01` | 96% | Yes | Yes | Critical |
| `prod-db-02` | 85% | No | Yes | Warning |
| `prod-db-03` | 40% | No | No | None |

### Choosing an attribute to group by

Group by an attribute that genuinely identifies a distinct thing you would page someone about: the host attribute for a fleet-wide host metric, the container or pod attribute for a container metric, the mountpoint or device attribute for a filesystem or disk-I/O metric, the interface attribute for a network metric. The **Group by** dropdown is populated from the attributes your collector actually sends, so pick from the list rather than typing a key by hand.

Do not group a metric that is already a single scalar for the whole system — a cluster-wide leader flag, a scheduler backlog, or a single host's CPU on a single-host monitor. Grouping those produces exactly one series and changes nothing except the alert titles.

The grouping attribute values are also available as [template variables](/docs/monitor/incident-alert-templating) in the alert or incident title, description, and remediation notes — grouping by `host.name` lets the title read `Disk almost full on {{host.name}}`.

## Alert on a PromQL expression

A step can watch a PromQL expression instead of metric queries: the query language of Prometheus, over your project's metrics, as on the [PromQL](/docs/telemetry/promql) page. Each series the expression returns is judged on its own, as a grouped query's are: it opens its own alert or incident, which resolves when that series recovers or is no longer returned.

:::steps
### Switch to PromQL

In **Metric to watch**, click **PromQL**. **Query Builder** goes back to metric queries.

### Write the expression

Type it, such as `sum by (job) (rate(http_requests_total{status=~"5.."}[5m]))`, or start from **Add a metric name**. The chart under it draws each series over the time window, says what is wrong with an expression that does not run, and [why one finds nothing](/docs/telemetry/promql#when-a-query-finds-nothing).

### Set the rule

In **When to alert**, pick how each series is **Measured as**, a **Time window**, a **Condition** and a **Value**, as for metric queries. The expression is evaluated at every minute of the window, so **Every value (the whole window)** over **Last 5 minutes** asks a series to breach for five minutes, as `for: 5m` does in a Prometheus alert rule. A window longer than an hour is evaluated 30 to 60 times instead, at equal distances, a day's every 24 minutes: what happens between two of them is not seen.
:::

- **A comparison in the expression** keeps only the series it holds true for: `rate(errors_total[5m]) > 0.1` returns the series above 0.1, and no other. Click **Move to When to alert** to make it the rule's, so the chart shows every series and the rule judges each one. As long as the comparison is in the expression, **Every value (the whole window)** asks that it holds at every minute that is evaluated. A minute at which it does not, although the data is there, starts the wait again and resolves the alert, as in Prometheus, and the monitor's log names that minute. A minute without data does neither.
- **Every series is judged on every check.** One check keeps up to 60,000 data points, such as those of 1,000 series over an hour or of 12,000 over 5 minutes. When the expression returns more, it keeps the series with an alert or incident open first, then those that meet a criteria. Only when these alone are too many are some of them left out: nothing opens or resolves for them on that check, and the monitor's log says how many they are. Then aggregate the expression with `sum by (...)`, add label matchers, or shorten the time window.
- **The limits of every PromQL query hold**, over the metrics of the services the monitor names, or of the whole project when it names none.
- **Its charts draw the expression.** The card at the top of the monitor's **Overview** page charts every series the expression returns, and an incident or alert it opens charts the one series that opened it, with the criteria's value as a line and the side that alerts shaded. They read it as you may read it, with the same limits as the [PromQL](/docs/telemetry/promql) page.
- **Its status changes link to the series' logs and traces.** **View Cause** on the monitor's **Status Timeline**, and the notification of the change, end with links to the logs and the traces of the series that set the status. They filter by the attributes the series' labels came from, as logs and spans keep them: `resource_host_name` is `resource.host.name`, and `job` is its service's name. A label that no one attribute made is left out: one the expression made, as `label_replace` does, one only metrics have, such as `le` and `quantile`, and one that two differently named attributes made. Each link says what it filters by and what it leaves out.
- **The anomaly conditions are not offered**: an expression has no history of its own to compare with. The forecast conditions are.

## Troubleshooting

:::details The chart shows a breach, but the monitor did not alert
Check **Measured as** first: **Every value (the whole window)** only matches when every data point in the time range breaches, and **The average** smooths out a short spike. **Every value (the whole window)** also waits until a series has data for the whole time range, so a host or deployment that only just started reporting is not judged yet. Then check that the rule reads the query or formula you mean (`a` is not the formula `c`), and that the **Value** is in the unit you think.
:::

:::details The metric stopped arriving and nothing happened
A time range with no data points is not a value of 0. With **If there is no data** at its default, **Nothing**, the rule does not match. Set it to **Alert, as if it matched** under **More fields** in **When to alert** to alert on silence.
:::

:::details I get one alert for the whole fleet
The query has no **Group by**, so every host is collapsed into one number. Group the query by the host, container or mountpoint attribute — see [Per-Series Alerting](#per-series-alerting-group-by).
:::

:::details An anomaly criteria never fires
It is still learning: the hour of the week it compares against does not have two weeks of history yet. A query filtered or grouped by an attribute learns from its own series, so a new host or pod has to learn, however long the metric has been reporting. A percentile of a histogram, unless it is of a Prometheus `_bucket` metric, stays learning for good, and so does a Sum, a Count or a query on a histogram filtered or grouped by an attribute if your metrics are kept for under two weeks: there is no history to compare them with.
:::

## Next steps

:::cards
- [Incident & Alert Templating](/docs/monitor/incident-alert-templating): Put the host and the value in alert titles.
- [Logs Monitor](/docs/monitor/logs-monitor): Alert on log volume and content, per group.
- [Host Monitor](/docs/monitor/host-monitor): Ready-made CPU, memory and disk checks for your hosts.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Send metrics to OneUptime.
:::
