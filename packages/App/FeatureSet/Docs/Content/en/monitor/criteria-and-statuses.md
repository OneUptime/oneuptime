# Criteria & Statuses

A monitor's criteria decide what each check means: whether the monitor is up or down, and whether OneUptime declares an incident or creates an alert. Statuses are your project's list of what a monitor can be, from **Operational** to **Offline**. This page explains both for every monitor type; each type's own page lists the filters it offers.

:::cards
- [How criteria decide](#how-criteria-decide): Top to bottom: the first match acts, and the first that changes the status sets it.
- [What a criteria holds](#what-a-criteria-holds): Filters, a match condition, actions and settings.
- [Judging a window of checks](#judging-a-window-of-checks): Count failed checks, catch flapping, read a percentile.
- [Change a monitor's criteria](#change-a-monitors-criteria): Edit, add, reorder and test criteria.
- [Monitor statuses](#monitor-statuses): The built-in statuses, and statuses of your own.
:::

## How criteria decide

Each time a monitor is checked, its criteria judge the result from the top of the list down. The first criteria whose filters match decides what happens: it declares its incidents, creates its alerts and, when it is set to, changes the monitor's status. The criteria below it are looked at only when it changes no status, and then only for the status. When none matches, the monitor goes to its **Default Monitor Status**, unless a criteria that brings it back has yet to match: see [When a criteria recovers](#when-a-criteria-recovers).

```mermaid title="How each check is judged"
flowchart TB
    R["The result<br/>of a check"] --> C1{"First criteria:<br/>do its<br/>filters match?"}
    C1 -->|"Yes"| A["That criteria acts:<br/>it declares its incidents<br/>and creates its alerts"]
    C1 -->|"No"| C2{"Next criteria:<br/>do its<br/>filters match?"}
    C2 -->|"Yes"| A
    C2 -->|"None matched"| D["The monitor<br/>goes to its<br/>default status"]
    A --> Q{"Does it change<br/>the status?"}
    Q -->|"Yes"| S["It sets<br/>the status"]
    Q -->|"No"| N["The first criteria<br/>below it that matches<br/>and changes the status<br/>sets it, or the monitor<br/>goes to its default status"]
```

The order is part of the rule. A new monitor lists its criteria worst first: offline, then a warning where its type has one (a certificate or a domain that expires soon), then online. A broad healthy criteria, such as **Is Online** set to **True**, matches almost every check, so it goes last: above the others, it would match first every time and they would never act.

A criteria that matches but changes no status, such as a warning that only creates an alert, decides no status. Its alert opens and resolves as any criteria's does, and the criteria below it that change the status are judged for the status alone, in their order: the first of them that matches sets the status, and opens nothing on that check. When none of them matches, the monitor goes to its **Default Monitor Status**, as when no criteria matches. So a site that is back up but slow reads **Operational** with its slow alert open, whatever status an earlier check left it in. A new monitor's default is **Operational**; change it under **More fields**, below the criteria.

A monitor written through the API or Terraform can have several steps, each checked and judged by criteria of its own. It has the worst status that the last check of any of its steps leads to, so a step that is well does not hide one that is down. Once every step is well, it goes back to its **Default Monitor Status**.

> [!NOTE]
> A criteria that matched first and changed no status used to leave the monitor in the status it had, for as long as it kept matching: a switch the recommended alert pack watches missed one poll, came back with a port above 80%, and stayed **Offline**, its status page red, while the port stayed busy. Now only the criteria that change the status decide it. A monitor whose criteria all change the status is judged exactly as before. So is which criteria declares a check's incidents and creates its alerts: on a monitor that stops at the first match, it is still the first criteria that matches.

> [!NOTE]
> A monitor that raises one incident or alert per host, container, disk or interface judges every criteria on each check, so two hosts can match two different criteria at once. That is a monitor whose query has a **Group By**, such as a Metrics or Logs monitor, or a criteria that names `*` for every disk or interface. So is a Metrics monitor that watches a PromQL expression: each series the expression returns is judged on its own. An Incoming Request monitor that groups incidents by a payload field still stops at the first match.
>
> Such a monitor still has one status, set by the first criteria that matches among those that change the status. A criteria that only brings it back to its **Default Monitor Status**, opening no incident or alert, waits for the hosts that met a criteria setting another status: it matches once each of them meets it, whatever the other hosts do. Until then the monitor keeps its status, even when no criteria that changes the status matches, while each host's incidents and alerts still resolve on their own.
>
> Criteria that check the same thing are bands of one check: they read the same values, such as the same metric, disk, interface or table, and differ only in their thresholds, like a critical band above 95% and a warning band above 80%. A host in both bands gets one incident and one alert, from the first band that matches it, so list the most severe band first; the host's **Monitoring Logs** say which band the other left it to. Criteria that check different things each open their own for the host: a hot CPU and a full memory are two alerts, and so are a busy port and a port logging errors on a network device. They used to be one, the first criteria that matched taking the host whatever it checked, so the second alert opened only once the first stopped matching.

## What a criteria holds

Open a criteria and it has a name and three sections, each of which folds to a one-line summary.

| Part | What it holds |
| --- | --- |
| **Criteria Name** | The name in the criteria list, and in the root cause of every incident and alert the criteria opens. **Add Criteria** names a new criteria after its filters, and the name follows them until you type one of your own. |
| **Filters** | What the check must show, as one or more filters. Kubernetes and Metrics monitors call them **Alert Rules**. |
| **Actions** | What happens when the filters match: change the status, create an alert, declare an incident, or any of these. |
| **Settings** | **Enable this criteria**, an optional **Description**, when it recovers and when it is judged and, on Incoming Request monitors, **Group incidents and alerts by a payload field**. |

### Filters

A filter reads one thing from the check and compares it: a **Filter Type** (what to read, such as **Response Status Code**), a **Filter Condition** (how to compare, such as **Greater Than**) and a **Value**. Monitors that compare metrics, such as Kubernetes and Metrics monitors, ask for a **Condition** and a **Threshold** instead. Each monitor type offers its own filter types, listed on its page, such as [Website Monitor](/docs/monitor/website-monitor#criteria).

With two filters or more, **Match Condition** appears below them: **All** means every filter must match, **Any** means one is enough. When a filter names `*` for every disk or interface, **All** matches each one for which every filter matches. **Any** takes each filter for what it is about: each interface that is down gets an incident of its own, a device that loses packets gets a single one, and each resolves on its own. A new criteria starts on **All**.

Filters that measure every check, such as **Is Online**, **Response Status Code** and **Response Time (in ms)**, offer **Evaluate this criteria over a period of time**. It judges a window of recent checks instead of the latest one, and starts on the last 5 minutes with **All Values**, which matches only once every check in the window did. The window can be up to 24 hours long, and it can count the checks, as [Judging a window of checks](#judging-a-window-of-checks) explains. See [Evaluating over a period of time](/docs/monitor/website-monitor#evaluating-over-a-period-of-time).

A monitor can have up to 500 criteria with up to 1,000 filters between them, and the value of a filter can be up to 10,000 characters long. In a monitor with several steps, each step can have that many. Split a larger one into several monitors.

### Actions

Each action is a switch under **Actions**:

| Switch | What it does |
| --- | --- |
| **When filters match, change monitor status.** | Moves the monitor to the status picked in **Change monitor status to**. |
| **When filters match, create an alert.** | Creates the alerts set up under **Create Alert**. An alert tells your team and never shows on a status page. |
| **When filters match, declare an incident.** | Declares the incidents set up under **Create Incident**. Your status pages can show them. |

An incident or an alert asks for a title, a **Severity** and, folded away, a description, owners, labels and on-call policies. Titles and descriptions can hold values from the check, such as `{{monitorName}}`: see [Incident & Alert Templating](/docs/monitor/incident-alert-templating). To page someone when the criteria matches, pick a policy under **On-Call**: see [On-Call Policies](/docs/on-call/policies).

### Settings

**Enable this criteria** is on for every new criteria. Turn it off to keep a criteria without using it: it is skipped on every check, changes no status, opens nothing, and its header shows **Disabled**.

**Group incidents and alerts by a payload field** opens one incident per value found in an incoming request, so one webhook address can keep several incidents open. See [Turning on incident grouping](/docs/monitor/incoming-request-monitor#turning-on-incident-grouping).

**Recover only when a condition of its own is met** and **Judge this criteria only on certain days and times** are off for a new criteria. See [When a criteria recovers](#when-a-criteria-recovers) and [Only on certain days and times](#only-on-certain-days-and-times).

## Judging a window of checks

With **Evaluate this criteria over a period of time** ticked, **Evaluate** says how the checks of the window are judged, and **For the last** how long the window is, from 2 minutes to 24 hours. The filter's own condition, such as **Is Online** set to **False**, says what each check must show.

| Evaluate | Matches when |
| --- | --- |
| **All Values** | Every check of the window met the condition. |
| **Any Value** | At least one check of the window met the condition. |
| **Average**, **Sum**, **Maximum Value**, **Minimum Value** | That figure of the window's values meets the condition, such as an average response time above 300 ms. |
| **Percentile** | The percentile picked under **Percentile**, from p50 to p99, meets the condition: p95 above 300 ms is the slowest 5% of checks above 300 ms. |
| **Count** | The number of checks that met the condition compares as set under **Checks That Match**: **Greater Than** 30, say. |
| **Percentage** | Their share of the window's checks compares as set under **Share of Checks That Match**: **Greater Than** 10%, say. |
| **Status Changes** | The number of times the checks changed between meeting the condition and not compares as set under **Times It Changed**. A device that goes down and comes back up changes twice. |
| **Previous Check** | This check, compared with the previous check of the same probe: a response time more than 50% above it, say, or a site that is down now and was not before. See [Comparing a check with the previous one](#comparing-a-check-with-the-previous-one). |

A sentence under the window's settings reads the filter back as it is set: "Check if "Is Online" is false on more than 30 checks in the past 8 hours".

- **Each probe on its own.** **Count**, **Percentage** and **Status Changes** count the checks of the probe that made the check, so a monitor checked from three probes does not count three times as fast, and its probes then have to agree as for any criteria.
- **A window that is not full yet.** Until the checks reach back to the start of the window, a monitor that only just started has fewer checks than it will. **Count** and **Status Changes** match early when they are already past **Greater Than** or **Greater Than Or Equal To**, since more checks only add to them; anything else waits for a full window.
- **A window with no checks.** While the window has no checks, or is not full yet, **If No Data** decides: **Ignore** waits, **Trigger** matches, and **Treat As Zero** judges it as if the missing checks had not met the condition.

The averages and percentiles read the values of every probe's checks, as **Average** always has. **Count**, **Percentage** and **Status Changes** are offered for every filter that is offered a window: on Website, API, Ping, IP and Port monitors, a server's CPU, memory, disks and load, a network device's **SNMP Device Is Online** and response time, an SSL Certificate monitor's **Expires In Days**, and DNS, NTP, Database, External Status Page and Probe Status monitors. A Server monitor's **Is Online** is not counted: it is judged on the time since the server last reported. Metrics and other telemetry monitors judge the time range of their query instead, with the query's own aggregation, which reads percentiles too.

### Example: an access point that is down, and one that is unstable

A Ping monitor checks an office access point every minute. Before windows could count checks, an access point that kept dropping out looked like one that was down, or like nothing at all. These three criteria, in this order, tell the two apart:

| Criteria | Filter | Evaluate | Changes the status to |
| --- | --- | --- | --- |
| Access point is down | **Is Online** is **False** | **All Values**, **For the last** 5 minutes | **Offline**, and declares an outage incident |
| Access point is unstable | **Is Online** is **False** | **Status Changes**, **Greater Than** 5, **For the last** 1 hour | **Degraded**, and declares an instability incident |
| Access point is online | **Is Online** is **True** | Not over a period of time | **Operational** |

For the second, turn on **Recover only when a condition of its own is met** with **Status Changes**, **Less Than Or Equal To** 1, **For the last** 1 hour: the instability incident stays open until the access point has been steady for an hour, rather than closing the first minute it is up. To alert when it fails more than 30 pings in 8 hours, make the second criteria **Count**, **Greater Than** 30, **For the last** 8 hours instead.

### Comparing a check with the previous one

**Previous Check** compares each check with the previous check of the same probe, and of the same disk for a disk's usage. **For the last** is how long ago that check may be, so make it longer than the monitoring interval. It is offered for the same filters as **Count**, and for **DNS Record Value**, which compares the whole DNS answer with the previous check's, with **Not Equal To** or **Equal To**: see [When the DNS answer changes](/docs/monitor/dns-monitor#when-the-dns-answer-changes).

A measured value, such as a response time, matches when it is more than the change set under **Change From the Previous Check** above the previous check, with **Greater Than**, or below it, with **Less Than**. The change is an **Amount in the check's own unit**, such as 200 ms, or a **Percent of the previous check**, such as 50%, and 0 matches any rise or fall. **Equal To** and **Not Equal To** compare with the previous value itself.

A filter that is true or false, such as **Is Online**, and a body, header or expression filter match on the check that started to meet the condition: **Is Online** set to **False** matches on the check the site went down on, and not again until the next time it goes down.

Either way it matches on one check, and on the next one the criteria stops acting. To hold the status it sets, or keep its incident open, give it a recovery condition of its own: see [When a criteria recovers](#when-a-criteria-recovers).

With no previous check in the window, as on the monitor's first check, for a probe just added or after a gap, **If No Data** decides: **Ignore** does not match, **Trigger** matches, and **Treat As Zero** compares as if the previous check had read 0, or had not met the condition.

The sentence under the window's settings reads it back: "Check if "Response Time (in ms)" is more than 50% above the previous check", or "Check if "Is Online" is false now, but not on the previous check".

## When a criteria recovers

A criteria stops acting as soon as its filters stop matching: on that check its incident and alert resolve, when **Auto Resolve Incident** and **Auto Resolve Alert** are on, and the monitor's status follows the criteria that match then.

**Recover only when a condition of its own is met** keeps the criteria in effect after its filters stop matching, until the filters under **Recover When** match. They start as the opposite of the criteria's filters, over the last 10 minutes, and can use everything a filter offers, such as a window that counts checks. A criteria is in effect while the monitor has the status it sets or an incident or alert it declared is open. While it holds, it is a match in its place in the list: a criteria above it that matches still takes over.

When no criteria that changes the status matches, a monitor that a criteria moved off its **Default Monitor Status** keeps the status it has, as long as it also has a criteria that only brings it back to that status and opens nothing. That is the recovery margin: the templates fire above 90% and come back at or below 81%, so at 89% the monitor stays where it is. Its incidents and alerts still resolve when their own criteria stops matching. A monitor with no such criteria goes to its **Default Monitor Status**, as it always has.

## Only on certain days and times

**Judge this criteria only on certain days and times** sets the days, a **Start Time** and an **End Time**, and a **Timezone**, which starts as yours. Outside those hours the criteria is skipped as a disabled criteria is: it matches nothing, so what it opened resolves, and the evaluation log says it was outside its hours. The hours are read on that time zone's clock, so 08:00 stays 08:00 after the clocks change, and hours that end earlier than they start run into the next morning.

Active hours written through the API, Terraform or the MCP server are on the days they name: each weekly window's `startTime` and `endTime` must fall on its `startDay` and `endDay` in the criteria's `activeHoursTimezone`, or the write is refused with a `400` that names the criteria and the window and gives a time on the named day to send. A day left out is filled in from its time. Upgrading OneUptime moved each stored window whose times fell on another day than it named, and on that day in no time zone, onto the day it names at the same time of day, and said so on the monitor's feed. A window a time zone could explain was left as it is judged: the criteria shows **Active hours to check** beside its hours, and its settings say what the window was saved as. Pick the days you mean, then save the monitor.

## When incidents and alerts open and close

A criteria that declares incidents opens one when it matches. Once the monitor recovers, the incident closes on its own if the criteria says so.

```mermaid title="The life of an incident a criteria declares"
flowchart TB
    M["A check matches<br/>the criteria"] --> Q{"Is the incident it<br/>declared still open?"}
    Q -->|"Yes"| N["Nothing new opens"]
    Q -->|"No"| O["A new incident opens"]
    O --> K["A later check matches<br/>another criteria, or none"]
    N --> K
    K --> R{"Auto resolve<br/>turned on?"}
    R -->|"Yes"| X["The incident resolves"]
    R -->|"No"| H["It stays open until<br/>someone resolves it"]
```

- **One at a time.** While an incident a criteria declared is still open, the same criteria matching again declares no other. Alerts work the same way. A monitor that groups by host or by payload field keeps one open per host or value, and an Incoming Email criteria with **Open a new incident for every email** opens one per email.
- **Closing.** On a later check where another criteria matches, or none, an incident whose criteria has **Auto Resolve Incident** on is resolved, and so is an alert with **Auto Resolve Alert**. Both sit under **More fields** in the incident or alert, and the criteria a new monitor starts with have them on.
- **When earlier data cannot be read.** Some filters need data from before the check: one that looks at a window of checks, or one that compares with what is normal. While OneUptime cannot read that data, such a criteria is not judged, unless its other filters decide it: it opens nothing, what it opened stays open, and a status it set stays. The **Monitoring Logs** say which filter it was. When that lasts an hour, the monitor's owners are told once. The same holds for a [JavaScript expression](/docs/monitor/javascript-expression) that needs more time or memory than it may.
- **The criteria that acts.** On a monitor that stops at the first match, the first criteria that matches declares the check's incidents and creates its alerts, even when it changes no status and a criteria below it sets the status. That one opens nothing on the check: put the criteria that change the status above the ones that only alert, worst first, as a new monitor's are, and a check's status and its incident come from the same criteria.
- **Several probes.** A monitor checked by more than one probe changes only when its probes agree. See [How criteria are evaluated](/docs/monitor/create-monitor#how-criteria-are-evaluated).
- **A parent monitor that is down.** On a monitor's **Configuration → Dependencies** page, **Depends On Monitors** names the monitors it relies on. While one of them is in a status listed in **Suppress When Parent Status Is** (any offline status, when that is left empty), the monitor opens no incidents or alerts. Its status still changes, and what is open still resolves.
- **Scheduled maintenance.** A monitor on a maintenance event that is in progress is not checked, so its criteria do not run. See [Scheduled Maintenance Overview](/docs/scheduled-maintenance/index).

To see how a check was judged, open the monitor's **Overview**: the **Monitor Summary** card shows which criteria matched and what each one did, including an incident it skipped because one was already open. On a monitor that checks metrics (a Metrics monitor, or a Host, Kubernetes, Docker, Proxmox or other infrastructure monitor), the card at the top of its overview charts those metrics with each criteria's value drawn as a line, so you can see how close they are to matching.

## Who is told when it goes down

**When this goes down** says in a few sentences what happens when the monitor fails and who is told: the status it sets, the incident or alert it opens, who that emails and who it pages, by name. Each thing that would stop someone being told is a line of its own, with a link to the page that puts it right. It is on a monitor's **Overview**, under its criteria on its **Criteria** page, on the criteria step of **Create Monitor** for the monitor you are setting up, and in the website guided setup.

It works the chain out as a real incident or alert does: with the owner rules, privacy rules, label rules and on-call rules of your project, the alert incident rule that turns an alert into an incident, and who each on-call policy's first escalation rule reaches right now. An alert's on-call rule that asks who owns it (**Alert Owner**) is matched on the owners the alert will have: the people and teams its criteria names, the owners of the network device the monitor watches, and whom owner rules add. A title placeholder that only a check fills is shown as written. **Show the chain** opens it row by row:

| Row | What it says |
| --- | --- |
| **Status** | The status the criteria sets. |
| **Opens** | The incident or alert, its severity in brackets, and its title. |
| **Emails** | Who its Created email reaches: its owners, the owners owner rules add, or the Project Owners when it has none. Someone the on-call page reaches first is not emailed as an owner too. |
| **Owner Rules** | The owner rules that add its owners. |
| **Private** | Why it is private: a privacy rule, or the criteria. A private incident shows on no status page and tells no subscriber, and only its owners, the Project Owners and the Project Admins can see it. |
| **Label Rules** | The label rules whose labels change which on-call rules page it. |
| **On-call rules** | The on-call rules that match it. A rule that matches who owns an alert says which owner made it match. |
| **On-call policy** | Each policy those rules run: who its first and later escalation rules reach right now and by what, whether it repeats, and who it can't reach, and why. |
| **Status pages** | The status pages that show it, each with the monitor group it shows the monitor through. |
| **Chat channels** | Matching Slack, Microsoft Teams, Mattermost and Matrix notification rules that post on status changes, incidents or alerts. |
| **Grouping rule** | The alert or incident grouping rule that groups it into an episode, and whom that episode pages: the episode on-call rules that match it, the episode label rules whose labels make them match, and each policy it pages, with who that policy reaches right now. The row also says whom the episode's own Created email reaches, which episode owner rules add its owners, and which chat notification rules post about it. A rule that opens the episode only once several matching incidents or alerts are ongoing says how many. With **Notify on episode instead of each alert** on, the row of an alert grouping rule also says that the alerts in the episode don't page, email owners or post in chat themselves. With **Show Episodes on Status Page** on, the row of an incident grouping rule also says which status pages show the episode, or that none does because it's private. |
| **Incident Rule** | For an alert: the alert incident rule that declares an incident from it, right away or once the alert has stayed open, and that incident, told as any incident is. |
| **Workflows** | Enabled workflows triggered when this monitor updates its status or opens a public incident, alert or episode. |
| **Dependencies** | Upstream monitors this monitor depends on, noting when one is currently suppressing alerts. |
| **Maintenance** | Ongoing or upcoming scheduled maintenance windows covering this monitor. |

### What stops people being told

| What stops it | Link |
| --- | --- |
| No criteria changes the status or opens an incident or alert. | **Open Criteria** |
| Nobody is paged: no on-call rule matches, or the project has no on-call policy yet. | **Set Up Paging** |
| The monitor opens alerts, and only incidents have on-call rules. | **Set Up Paging** |
| An alert grouping rule notifies on the episode instead of each alert, and no on-call policy runs for the episode. | **Open Grouping Rules** |
| An on-call policy has no escalation rules. | **Open On-Call Policy** |
| An on-call policy reaches nobody right now. | **Open On-Call Policy** |
| An on-call policy reaches nobody in a later escalation level right now. | **Open On-Call Policy** |
| An on-call policy has repeat turned on with 0 repeats, so it stops after one pass. | **Open On-Call Policy** |
| Someone a policy pages can't be reached: they opted out, have no verified method, are paged only where their last pages were not delivered, or have no rule for the severity in a project that doesn't fall back. | **Open Readiness** |
| SMS, calls, WhatsApp or Telegram are off in the project. | **Open Notification Channels** |
| The project has no balance left for SMS and calls (OneUptime Cloud). | **Open Billing** |
| The server can't send email, SMS or calls yet, or push notifications are turned off on it. | **Open Admin Dashboard**, for the server's admins |

An alert that an alert incident rule turns into an incident that pages someone is not a break: the incident's own policies are checked instead. Nor is an incident or alert paged only through the episode its grouping rule opens: the episode's policies are checked instead.

Owners who aren't emailed are listed after the breaks, each with why and where they are named: someone who isn't a member of the project, a team with nobody in it who is (**Open Team**), or a team of another project, named in the criteria (**Open Criteria**), on the network device the monitor watches (**Open Network Device**) or by an owner rule (**Open Owner Rules**). An episode's owners are listed the same way, named in its grouping rule (**Open Grouping Rules**) or by an episode owner rule. The email still goes out, to the owners it reaches or to the Project Owners, so they are not breaks. Setup Health lists them too, as worth fixing.

### Recheck, and what you can see

The answer is at most a minute old, and **Recheck** works it out again. When a recheck fails, the card keeps the last answer and says why under it.

The card names only what you can read. An on-call policy, a rule, a status page or a monitor group you can't see keeps its place without its name. A private incident, alert or episode you won't be able to see says only that it opens, how severe it is and that it is private, and names the privacy rule that makes it so. When an owner comes from a network device, host, cluster or service you can't see, the card says that owners you can't see are emailed too, without their names.

## What an incident or alert keeps of the check

An incident or an alert a monitor opens keeps the check that opened it, so you can see why long after the monitor's own logs are gone. Under its root cause, **Evaluation details** names the criteria that matched and, for each filter that matched, what the check found. **Show details** adds the rest of the evidence, the filters that did not match, and the check itself: the request, when it ran, from which probe and what came back. What a filter found can be:

- **The field.** Where a **Response Body** filter matched in a JSON body, such as `checks[1].status`, or the header a **Response Header Value** filter matched.
- **The values.** What each value a **JavaScript Expression** reads held when it ran, such as `responseBody.status = "down"`.
- **An excerpt.** A short piece of the response around the match, with the match marked: never the whole body.

Secrets and personal data are masked before anything is kept: headers such as `Authorization`, `Cookie` and `Set-Cookie`, fields whose names say `password`, `token`, `key`, `session` or `email`, and text that looks like a bearer token, a JWT, a card number or an email address. The request's URL is the one the monitor was set up with, so `{{monitorSecrets.NAME}}` stays a name, and a secret query value is masked. The monitor's **Monitoring Logs**, and any value a root cause quotes, are masked the same way. An incident or alert opened by hand, or before evaluation details were kept, has none.

> [!TIP]
> When a Website or API monitor's responses are sensitive in themselves, turn off **Keep response content** in the **Response content** card on its **Advanced → Settings** page. Its monitoring logs, incidents and alerts then keep which filters matched, the status code and the response time, and no part of the response. An Incoming Request monitor has the same switch for the requests it receives: **Keep request content**, in the **Request content** card. The switch applies to the checks that run, and the incidents and alerts that open, after you change it. The latest request on an Incoming Request monitor's overview follows the switch at once. OneUptime's own database still holds each probe's latest check, and the latest request, whole until the next one arrives, because they are judged again; what the switch leaves out is shown to nobody.

## How long each check takes

Each check's evaluation summary, under **View Summary** in the monitor's **Monitoring Logs** and for the latest check on its **Overview**, says when the check was evaluated, how long its evaluation took and, on a monitor that judges each host, container or group on its own, how many series it judged. The time runs from when OneUptime began reading the data the check judges until it wrote the check's log: reading the data, judging the criteria, and opening incidents and alerts.

In **Monitoring Logs**, the **Check Duration** column shows how long each check took and marks slow checks. A dash means the check's duration was not recorded.

When an evaluation takes too long for its monitor, its summary warns you. Too long is more than a tenth of the time between the monitor's checks, never less than 5 seconds and never more than a minute:

| Monitor checked | Warns after |
| --- | --- |
| Every minute | 6 seconds |
| Every 5 minutes | 30 seconds |
| Every 10 minutes or less often | 1 minute |
| As its results arrive, such as incoming requests and emails | 5 seconds |

A tenth leaves a monitor room to grow tenfold before its checks run into each other and fall behind, so you hear of it early. Under 5 seconds, a check is fine however large it is: judging 16,000 series takes about 2.5 seconds. Over a minute, it holds a worker and the databases it reads that long, whatever its interval. To speed it up, narrow its queries' filters, group by fewer attributes, or check it less often.

## When probes check

A probe does not check all its monitors at the same moment. Each monitor has its own minute of its interval, worked out from the monitor's ID: one checked every 5 minutes may be checked at :01, :06 and :11, another at :03, :08 and :13. So a probe has about as many monitors to check in one minute as in the next, instead of all those checked every 15 minutes at once, four times an hour. The minute stays the same when OneUptime restarts and after an upgrade, and all the probes of a monitor check it in the same one, so that they can agree on its status.

Each monitor keeps its interval: its checks are exactly as far apart as before. What moves is when in its interval they run, by less than an hour: a monitor checked every day is checked in the first hour after midnight UTC. A monitor checked every minute has no other minute to move to, and nothing changes for it. The monitor's **Overview** shows when its next check is due.

To have a monitor checked at exact times, set its interval through the [API](/docs/api-reference/api-reference) or [Terraform](/docs/terraform/quick-start) to a cron expression that names them, in UTC. OneUptime keeps to it exactly as it is written:

| Cron expression | When the monitor is checked |
| --- | --- |
| `0,15,30,45 * * * *` | Every hour at :00, :15, :30 and :45 |
| `0 0-23 * * *` | Every hour, on the hour |
| `0 0 * * 0-6` | Every day at 00:00 |
| `0 9 * * 1-5` | Monday to Friday at 09:00 |

One that only says how often is spread out, as it is what the list of intervals in the dashboard sets: `*/15 * * * *`, `0 * * * *`, `0 */6 * * *` or `0 0 * * *`.

Right after you upgrade to a version of OneUptime that spreads these checks out, each monitor is checked once more at the time the old schedule had it due, and from then on at its own minute.

## When telemetry monitors check

Monitors that read telemetry, such as logs, metrics, traces, Kubernetes, host and Docker monitors, are not all checked at the same moment. Each one has its own moment in its interval, worked out from the monitor's ID: a monitor checked every minute runs at the same second of every minute, one checked every 5 minutes at the same moment of every 5 minutes, and one checked every hour or less often within the first 5 minutes of the hour or day its interval names. The moment stays the same when OneUptime restarts and on every server, so the telemetry store is read a little at a time through the minute instead of by every monitor at once.

Each monitor keeps its interval: its checks are exactly as far apart as before. Each check judges the window that ends at its moment, even when it runs later, for example while OneUptime is busy, or when a check that failed is tried again a few seconds later. So a window as long as the interval covers exactly the time since the check before: no data is judged twice, and none is left out. A window includes its start but not its end, so data stamped exactly at the moment one window ends and the next begins is judged once, by the later check. A check's evaluation summary, under **View Summary** in the monitor's **Monitoring Logs**, says which window it judged, and so does the root cause of an incident or an alert it opens. While OneUptime is more than a minute behind in reading the telemetry it has received, a check's window ends where it has read up to instead, so a check never judges data that is still waiting to be read. If OneUptime falls so far behind that a monitor's next check is due before its last one has started, that one check runs, for its own window, and the window after it is not checked.

Agents and collectors send telemetry in batches, so the last seconds of a window arrive after it has ended. A check waits for them when the next one does not read them again, such as with a window of 1 minute checked every minute: it judges its window 20 seconds after the end, or up to a minute after it while OneUptime is still storing what it has received. With a longer window, such as 5 minutes checked every minute, a check judges at once, and the next one counts what arrives late. Telemetry counts by the time it carries, not by when it arrives: if yours arrives more than 20 seconds late, choose a longer window. Security events count from when they arrive, and so does a mobile app's crash, ANR or hang, which is often sent only when the app is next opened. What arrives more than a day after it happened is not counted.

What moves is when in its interval a check runs: up to one interval later, and never more than 5 minutes later. An incident or an alert can open up to that much later than if every check ran at the start of its interval, and sometimes sooner. The monitor's **Overview** shows when its next check is due.

A new monitor is checked within seconds of being created, for the window that ends then, and then at its own moment. So is a monitor that missed checks while it was turned off or while OneUptime was stopped. When you change a monitor's interval, its next check moves to the new interval. Right after you upgrade to a version of OneUptime that spreads checks out, each monitor is checked once more at the time the old schedule had it due, and from then on at its own moment.

## Change a monitor's criteria

:::steps
### Open the criteria page

Go to **Monitors** and open the monitor. Expand **Configuration** in its side menu and click **Criteria**. The **Criteria** card shows each criteria, what it checks and what it does.

### Click Edit Criteria

The editor shows every criteria open. Click a criteria's header to fold it to one line: its name, how many filters it has and what it does.

### Add, change or reorder criteria

**Add Criteria** adds one at the bottom, open and named after its filter. Drag a criteria by the handle on its left to move it: the first match wins, so put the worst case first. **Delete Criteria** removes one; a monitor keeps at least one criteria.

### Save the criteria

Click **Save Changes**. The next check is judged by the new criteria. An open incident or alert whose criteria you deleted is resolved as you save, when it was set to resolve on its own, since nothing could resolve it after: its timeline says why.

### Test the monitor

On a monitor that probes check, click **Test Monitor** on the card: the test starts on a probe the monitor is checked from. Pick another under **Select Probe** if you like, then click **Run Test**. **Monitor Test Result** shows what the check found. It also says which criteria the answer matches and what would follow: the status, the incident or alert, and who is told.
:::

A Manual monitor has no criteria: you set its status yourself. See [Updating Status](/docs/monitor/manual-monitor#updating-status).

## Monitor statuses

A monitor is always in one of your project's statuses. A new project has three, from the healthiest to the worst:

| Status | Place | Color | What OneUptime does with it |
| --- | --- | --- | --- |
| **Operational** | 1 | Green | New monitors start in it, and it is a new monitor's **Default Monitor Status**. Built-in. |
| **Degraded** | 2 | Yellow | Nothing on its own: a criteria of yours moves a monitor here. |
| **Offline** | 3 | Red | A new monitor's offline criteria moves it here, and OneUptime treats a monitor in it as down. Built-in. |

The list is an order. Where monitors are shown together, the status lowest in the list wins: a monitor group, a status page group and a status page's overall status each show the worst status among their monitors.

### Where a status counts

| Where | What the status decides |
| --- | --- |
| The **Monitors** list | Every monitor's current status. **Not Operational** lists the monitors in any status but the operational one, with a red count beside it. Monitors with monitoring turned off are left out: nothing checks them, and **Disabled** lists them. **Disabled** sits under **All Monitors** in the side menu, with a grey count: turning monitoring off is a choice, not a fault. Beside **Not Operational**, under **Attention Required**, **Probes Disconnected** lists the monitors whose enabled probes are all disconnected, and **No Probe Enabled** the monitors no enabled probe checks: their probes are all disabled, or they have none. |
| Status pages | The color of each row, and its uptime: only the statuses in the page's **Counts as downtime** count against it. A new status page starts with every status but the operational one. See [Choosing what shows on the page](/docs/status-pages/index#choosing-what-shows-on-the-page). |
| Monitor groups | The group's status: the worst among its monitors. See [Monitor Groups](/docs/monitor/monitor-groups). |
| Network sites | The health of the site the monitor is at, where its status counts beside the network devices. See [Monitors at a Site](/docs/monitor/network-sites#monitors-at-a-site). |
| SLOs | The downtime an SLO counts, from its own list of statuses. See [Which statuses count as downtime](/docs/slo/introduction#which-statuses-count-as-downtime). |
| Dependencies | Whether a parent monitor holds back its children's incidents and alerts: by default, while it is in an offline status. |

A status you add later is not added to the **Counts as downtime** list of an existing status page: add it there yourself.

### Add a status of your own

:::steps
### Open Monitor Status

Go to **Monitors → Settings → Monitor Status**. **Settings** starts collapsed in the side menu: expand it first. The **Monitor Statuses** card lists the statuses from the healthiest to the worst.

### Create the status

Click **Create Monitor Status** and fill in **Name**, **Description** and **Color**. The new status goes in just above the offline status, so an outage still reads as the worst.

### Put it in its place

Drag the status by its handle. A status lower in the list reads as worse than every status above it.

### Use it in a criteria

A status does nothing until a criteria moves monitors into it. Pick it in **Change monitor status to** on the criteria that should set it.
:::

The operational and offline statuses are marked **Built-in**: you can rename them and change their color, but not delete them. Through the API and Terraform you can mark more statuses as operational or offline, and a project always keeps at least one of each. On OneUptime Cloud, creating a status or changing one needs the Growth plan. Managing statuses takes the Project Owner, Project Admin or Monitor Admin role, or a custom role with the matching monitor status permission.

### The status timeline

Every status change is kept on the monitor's **Status Timeline**: when it started, how long it lasted, and **View Cause** for the criteria that set it. **Create Monitor Status Event** adds a status by hand. One that was over already when it is added is part of the history only: the monitor's owners are not told that it has that status. On a monitor that probes check, the next check that matches a criteria with a status sets that status again.

Changing a monitor's status notifies its owners only when they have turned on **Monitor status changed** in their notification settings: it starts off. See [What is on for a new member](/docs/notifications/notification-settings#what-is-on-for-a-new-member).

## Archiving a monitor status

Archive a status that your team should stop using, instead of deleting it. Archiving changes no monitor: a monitor in the status stays in it until its status changes, and its status timeline still shows it.

- **Archive** is in the row's **⋯** menu. It asks first, and lists the monitor criteria, templates and status pages set up to use the status: they keep using it until you change them.
- **Nobody can pick it again.** A criteria, a monitor's status menu, an incident's or a maintenance event's monitor status and a status page's downtime statuses leave it out. The API, Terraform and MCP refuse it.
- **Archived statuses are listed apart**, in the folded **Archived Monitor Statuses** section under the table. **Unarchive** puts one back as it was.
- **The built-in statuses can't be archived.** New monitors start in the operational one, and OneUptime treats a monitor in the offline one as down. Their **Archive** is locked, with the reason.

## Troubleshooting

:::details The site is down, but the monitor stays Operational
A criteria higher in the list matched first. Open **Configuration → Criteria** and check the order: the healthy criteria goes last. Also check that the offline criteria has **Enable this criteria** on, and that its action **When filters match, change monitor status.** is on with a status picked.
:::

:::details No incident opened when the monitor went down
Check the criteria that matched: **When filters match, declare an incident.** must be on. An incident is not declared while the same criteria's incident is still open, while a parent monitor in **Depends On Monitors** is down, or while the monitor is in scheduled maintenance. The **Monitor Summary** card on the monitor's **Overview** says which one it was.

A criteria above it that changes no status, such as a slow-response alert, can match first: it creates its alert, the criteria below it sets the status, and that one declares its incident only on a check where it is the first match. Drag the criteria that change the status above the ones that only alert.
:::

:::details The monitor went back to its default status while an alert stayed open
The alert's criteria changes no status, so it does not hold the monitor in the status an earlier check set. The first criteria that matches and changes the status sets it, and when none does, the monitor goes to its **Default Monitor Status**. To keep a status while a problem lasts, give the criteria that sets it a recovery condition of its own: see [When a criteria recovers](#when-a-criteria-recovers).
:::

:::details The incident stays open after the monitor recovered
Open the incident's criteria and expand **More fields** in its incident: **Auto Resolve Incident** must be on. Deleting an incident's criteria, or syncing a template that no longer has it, resolves the incident when it was set to resolve on its own, and so does taking the incident out of a criteria you keep, through the API, Terraform or a template's sync. One left open by such a change in an earlier version of OneUptime, or set to be resolved by hand, you resolve yourself.
:::

:::details The Delete button of Offline is locked
**Operational** and **Offline** are built-in: OneUptime moves monitors into them, so they can be renamed but not deleted. Delete a status of your own instead, or rename the built-in one.
:::

## Next steps

:::cards
- [Creating a Monitor](/docs/monitor/create-monitor): The three steps of a new monitor.
- [Incident & Alert Templating](/docs/monitor/incident-alert-templating): Put values from the check into titles and descriptions.
- [Monitor Groups](/docs/monitor/monitor-groups): Roll several monitors up into one status.
- [Incidents Overview](/docs/incidents/index): What happens after a criteria declares an incident.
:::
