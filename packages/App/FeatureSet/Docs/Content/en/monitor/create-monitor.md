# Creating a Monitor

A monitor checks something you run, such as a website, an API, a host or a Kubernetes cluster, and tells you when it stops working. **Create Monitor** asks what to monitor first, then what to check, then how often. Everything but the type, the name and what to check starts with defaults that suit most monitors.

For a website or API, a guided setup walks you from its address to a test page instead: click **Guided setup** on the empty **Monitors** list, or under **How it works**. **Create Monitor** offers it too, once you pick **Website** or **API**. See [Know When Your Website or API Is Down](/docs/guides/website-down).

> [!NOTE]
> To create a monitor you need the Project Owner, Project Admin, Project Member, Monitor Admin or Monitor Member role, or a custom role with the Create Monitor permission.

## What to Monitor

The first step asks what to monitor, where it is, and what to call it.

:::steps
### Open Create Monitor

Go to **Monitors** and click **Create Monitor**. The form opens on its first step, **What to Monitor**.

### Pick the monitor type

The first question is the **Monitor Type**: what do you want to monitor?

- The six types most people create come first: **Website**, **API**, **Ping**, **Port**, **SSL Certificate** and **Incoming Request**, for heartbeats from cron jobs and webhooks.
- **More monitor types** lists every other type under its category, such as **Infrastructure** (Kubernetes, Docker, Host) and **Telemetry** (Logs, Metrics, Traces). **Manual**, a monitor whose status you set yourself, and **Probe Status**, which tells you when a probe disconnects, are under **Other**.
- Or type in the search box. It knows the words you already use, such as `k8s`, `postgres`, `heartbeat` or `tls`, and **Enter** picks the first match.

The type you pick shrinks to one line. Click **Change** to pick another; press **Escape** while choosing to keep the type you had.

### Enter where it is

A type whose check is of one address asks for it right after the type: the **Website URL** of a website or an SSL certificate, the **API URL** of an API, the host or IP address to ping, a host and its **Port**, or an NTP server. The box shows an example. Under a website's or an API's address, **Bypass caches on every check** shows how to put a value in it that changes on every check. Other types ask where to look on the next step, such as a DNS monitor's domain or a database's connection.

### Name the monitor

Fill in the **Name**. After an address it fills in by itself, such as `example.com`, until you write one of your own. It is used in alerts and incident titles. **Description** and **Labels** are optional and wait under **More fields**. In a project that uses Network, **Network Site** is there too: it says where the monitor is, and [the site's health counts it](/docs/monitor/network-sites#monitors-at-a-site).

A **Manual** monitor needs nothing more, so **Create Monitor** is on this step. For any other type, click **Next**.
:::

## Criteria

The second step asks what to check, and decides what counts as a problem.

:::steps
### Enter what to check

This step opens on the rest of what the check reads. A monitor of one address shows it under **Monitor Target**, with what else it takes, such as an API's request method; other types ask for a domain, a query, a cluster or a log filter here. Settings most monitors never change, such as timeouts and retries, are folded under **More fields**.

For a monitor that probes check, **Test Monitor** runs the check once before you save it, on a probe the monitor is checked from: click **Run Test**, or pick another probe under **Select Probe** first. **Monitor Test Result** says which criteria the answer matches and what would follow (the status, the incident or alert and who is told), then shows what the probe found.

### Review the criteria

Below it, **Criteria** decide when the monitor changes status, declares an incident or creates an alert. A new monitor starts with criteria that suit most monitors, each folded to one line that says what it checks and what it does. A new website monitor, for example, is marked offline and declares an incident when the site does not answer or answers with an error status code.

Click a criteria to open and change it. **Add Criteria** adds one, open and ready to fill in. To change the order, drag a criteria by the handle on its left.

A Logs, Traces, Exceptions or Metrics monitor asks instead what it should tell you about, and sets up one rule in plain words: what to watch, **When to alert** and **What happens**, over a chart of what the rule would have caught. See [Logs Monitor](/docs/monitor/logs-monitor#create-a-logs-monitor).

### Go to the next step

Click **Next**. Nothing on this step is marked as missing until you click **Next**.
:::

### How criteria are evaluated

Each check's result goes through the criteria from top to bottom, and the first one that matches decides what happens. That criteria can change the monitor's status, declare an incident, create an alert, or any mix of the three. One that changes no status decides none: the first criteria below it that matches and changes the status sets it. When none matches, the monitor shows its **Default Monitor Status**, set under **More fields** below the criteria (**Operational** unless you pick another).

```mermaid title="From a check to a status, an incident or an alert"
flowchart TB
    check["A check's result"] --> criteria{"First criteria<br/>that matches"}
    criteria -->|"None matches"| fallback["Default Monitor Status"]
    criteria -->|"One matches"| actions
    subgraph actions["What that criteria does"]
        direction LR
        status["Change the status"]
        incident["Declare an incident"]
        alert["Create an alert"]
    end
```

Incidents and alerts set to resolve automatically, as the default criteria's are, resolve themselves once their criteria stops matching. A monitor checked by more than one probe changes only when its probes agree: by default, every probe that is turned on and connected must reach the same result. To require fewer, set **Probe Agreement** on the monitor's **Configuration → Probes & Interval** page. For everything a criteria can hold, and the statuses a monitor can show, see [Criteria & Statuses](/docs/monitor/criteria-and-statuses).

## Probes & Interval

Monitors that probes check end with this step: Website, API, Ping, IP, Port, SSL Certificate, DNS, DNSSEC, NTP, Domain, SQL Query, Database Health, Synthetic Monitor, Custom JavaScript Code and External Status Page. **Probes** are the machines that run the checks, and your project's default probes start selected. The **Monitoring Interval** starts at **Every 5 Minutes**.

:::steps
### Choose the probes

Keep the selected **Probes**, or pick others. A monitor with no probes is never checked. To check something on a private network, run a [custom probe](/docs/probe/custom-probe) inside that network and pick it here.

### Choose how often to check

Pick a **Monitoring Interval**, from **Every Minute** to **Every Week**. Synthetic Monitor, Custom JavaScript Code and SSL Certificate monitors are offered intervals of 5 minutes or longer. A probe gives each check 90% of the interval: a failed attempt is retried only when there is time left for another as long, and an attempt of a Website, API, Ping, IP, Port or SSL Certificate check gets only the time left when its timeout is longer. A probe never checks a monitor twice at once: when a check runs past the interval, the next starts as soon as it ends. Each monitor is checked at its own minute of its interval, so that a probe does not have them all to check at once: see [When probes check](/docs/monitor/criteria-and-statuses#when-probes-check).

### Create the monitor

Click **Create Monitor**. The new monitor's page opens. Slack and Microsoft Teams hear of it once its owners and labels are in, so a notification rule that asks who owns a monitor, or how it is labelled, posts its created message, and its first status follows that message. To change its probes or its interval later, open **Configuration → Probes & Interval** on that page.
:::

Every other type except Manual is created from the **Criteria** step.

## Starting from a template or a link

A monitor template, and the links that create a monitor elsewhere in OneUptime (on a metric chart, a network device or a detection rule), open **Create Monitor** with the type picked and the rest filled in. Click **Change** to pick a different type. A template's own form uses the same type picker: see [Monitor Templates](/docs/monitor/monitor-templates).

To make another monitor like one you have, click **Duplicate** in the menu of its row on **Monitors**, or **Duplicate Monitor** on its **Settings** page. The copy has the original's settings, its dependencies and its probes, each on or off as there. It starts with monitoring off, so it doesn't alert twice for the same problem. Owners and the link to a template stay with the original, and so does its access to [monitor secrets](/docs/monitor/monitor-secrets): choose the copy too on each secret its checks use.

Each monitor type has its own page with its settings, its default criteria and examples. Good places to go next:

:::cards
- [Website Monitor](/docs/monitor/website-monitor): Check that a page loads, and what it answers.
- [API Monitor](/docs/monitor/api-monitor): Call an endpoint with a method, headers and a body.
- [Criteria & Statuses](/docs/monitor/criteria-and-statuses): What sets each monitor's status.
- [Monitor Templates](/docs/monitor/monitor-templates): Create many monitors from one configuration and keep them in step.
- [Monitor Groups](/docs/monitor/monitor-groups): Roll several monitors up into one status.
- [Incidents](/docs/incidents/index): What happens after a monitor declares an incident.
:::
