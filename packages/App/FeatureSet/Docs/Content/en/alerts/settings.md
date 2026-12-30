# Alert Rules & Settings

Alert configuration lives inside **Alerts**, not in **Project Settings**: the rules that act on every new alert, and the settings that shape every alert in the project. This page is the reference for each of them, and for what runs on its own when an alert is created.

:::cards
- [The rules a new alert passes through](#the-rules-a-new-alert-passes-through): In order, and what each one does.
- [On-call rules](#on-call-rules): Page the right people without picking a policy each time.
- [Reminder rules](#reminder-rules): Remind owners while an alert stays open.
- [Settings](#settings): Note templates, custom fields, measurements, episode membership, numbering and data retention.
:::

## Where alert settings live

Open **Alerts** from the **Products** menu in the top bar. The **Rules** and **Settings** sections of its side menu start folded, so expand them first. Every page here is project-wide, at addresses beginning `/dashboard/{projectId}/alerts/settings/`.

| Rules page          | What it does                                                                                   |
| ------------------- | ---------------------------------------------------------------------------------------------- |
| **Grouping Rules**  | Puts related alerts into episodes. See [Alert Episodes & Grouping Rules](/docs/alerts/episodes). |
| **On-Call Rules**   | Runs on-call policies for matching alerts and episodes.                                        |
| **Incident Rules**  | Declares an incident from matching alerts, right away or once an alert stays unresolved. |
| **Owner Rules**     | Adds owners to matching alerts and episodes.                                                   |
| **Runbook Rules**   | Starts runbooks for matching alerts.                                                           |
| **Privacy Rules**   | Makes matching alerts and episodes private.                                                    |
| **Label Rules**     | Adds labels to matching alerts and episodes.                                                   |
| **Reminder Rules**  | Reminds owners at an interval while an alert is open.                                          |

The **Settings** section holds **Alert State** and **Alert Severity**, covered on [Alert States & Severities](/docs/alerts/states-and-severities), then **Note Templates**, **Custom Fields**, **Measurements**, **Episode Membership**, **Numbering** and **Data Retention**, covered below.

Two more sections act on alerts. **Alerts → AI → Settings** decides what OneUptime AI does on its own: **Investigate new alerts**, on for new projects, and **Fix new alerts automatically**, off until you turn it on. See [AI SRE](/docs/ai/ai-sre). **Alerts → Workspace** holds the Slack and Microsoft Teams rules that post alerts and episodes to channels, and its **Summary** tab. See [Slack](/docs/workspace-connections/slack).

## The rules a new alert passes through

```mermaid title="The rules a new alert passes through, in order"
flowchart TB
    subgraph shape["Who sees and owns it"]
        direction LR
        privacy["Privacy rules"] --> owner["Owner rules"]
    end
    subgraph more["What it carries"]
        direction LR
        label["Label rules"] --> oncall["On-call rules"] --> grouping["Grouping rules"]
    end
    subgraph page["What it starts"]
        direction LR
        runbook["Runbook rules"] --> execute["Policies run"]
    end
    subgraph follow["Afterwards"]
        direction LR
        reminder["Reminder rules"]
    end
    shape --> more
    more --> page
    page --> follow
```

The rules differ in how several matches resolve:

- **Grouping Rules**, **Incident Rules** and **Reminder Rules** are checked from the top of their list down, and the first match wins. Drag a rule to change its place; a new rule goes to the end.
- **On-Call Rules**, **Owner Rules**, **Label Rules**, **Privacy Rules** and **Runbook Rules** all act when they match. On-call policies, owners and labels that several rules add are added once.

**On-Call Rules**, **Owner Rules**, **Label Rules** and **Privacy Rules** have two tabs: **Alert Rules**, for alerts, and **Episode Rules**, which act the same way on each new alert episode. A new rule starts enabled; switch **Enabled** off on its edit form to pause it, and the list shows a green **Enabled** or grey **Disabled** for each rule.

Most rules act on alerts and episodes created after you save them. To apply an owner, label or privacy rule to the ones you already have, use **Run Now**: see [Run Rules on Existing Resources](/docs/configuration/run-rules-now). Reminder rules are the exception: saving one matches every open alert again. Changing only its name or description leaves the next reminders as they are.

### Conditions

A rule's conditions decide which alerts it acts on, and read like sentences: "If **Alert Title** contains `database`", "And **Monitor Labels** has any of *Production*". A rule with no conditions matches every alert.

| Condition                                                     | Compares with                                                                                                  |
| ------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- |
| **Monitors**, **Alert Severities**, **Alert Labels**, **Monitor Labels** | **Has any of**, **Has all of** or **Has none of** the values you pick.                              |
| **Monitor Type**, in label, owner, privacy and grouping rules | **Equals** or **Does not equal** the type you pick. |
| **Alert Title**, **Alert Description**, **Monitor Name**, **Monitor Description** | **Contains**, **Does not contain**, **Equals**, **Does not equal**, **Starts with**, **Ends with**, ignoring case, or **Matches pattern** and **Does not match pattern**, for a regular expression or a `*` wildcard. |

With two or more conditions, choose **Match all**, where every one must hold, or **Match any**, where one is enough. Episode rules match an episode's severity, labels, title and description instead.

## On-call rules

**Alerts → Rules → On-Call Rules** makes paging automatic. Every matching rule adds its policies to the new alert, and the alert runs them with any policies it already had, each one once.

:::steps
### Choose the alerts

Click **Create Alert On-Call Rule**. On **Match**, **All alerts**, where a new rule starts, matches every new alert. To narrow it down, pick **Only alerts that match conditions** and add the conditions an alert must meet.

### Pick the policies

On **On-Call Policies**, pick the **On-Call Policies** the rule pages. Its **Name** follows them, such as "Page Platform on-call", until you type your own, and a **Description** waits under **More fields**. Then create the rule.
:::

A severity pages nobody on its own: an on-call rule that matches **Alert Severities** is how "page the database team for every High alert" is set up. To see what ran for one alert, open its **On-Call Executions** page. Each person is then reached the way they set up under **User Settings → How to Reach Me**, on the **Alerts** tab; see [Escalation Rules](/docs/on-call/escalation-rules).

An on-call rule can also match who owns the alert. **Alert Owner** with **Is any of** holds when one of the people and teams you pick is among the alert's owners, and with **Is none of** when none of them is. Only the people and teams added as owners count: being a member of an owning team does not. Owners are often added after an alert is created, by hand, by a workflow or from Slack. When an owner is added to or removed from an alert that is not resolved, the rules with an **Alert Owner** condition are checked again: a rule the alert now matches pages its policies, once, and the alert's feed says why. **When this goes down** matches these rules on the owners an alert a monitor opens will have: the people and teams its criteria names, the owners of the network device it watches, and whom owner rules add.

A rule pages as soon as an alert matches it. To make it wait for working hours instead, answer **When should this rule page?** under **More fields** with **Only during working hours**. The **Working Hours** start as Monday to Friday, 09:00 to 17:00, in your own time zone: pick other days, another **Start Time** or **End Time**, or another **Timezone**, and a sentence under the choice says what will happen. In the list, the rule shows its hours under its name. An alert that matches outside those hours gets a run that waits and pages nobody; when the hours begin, the policy pages its first escalation rule and escalates as usual. If the alert is acknowledged or resolved first, nobody is paged. If the alert changes while it waits and now matches a rule that pages right away, for example when its severity is raised, the run starts paging at once, and the alert's feed says why. Two rules that page the same policy page it as soon as either one lets it, so a rule for your top severities that pages right away, beside a rule for the rest that waits for working hours, keeps the nights quiet.

Working hours can leave a team's holidays out too: pick a holiday calendar under **Holidays**, below the hours (see [On-Call Schedules](/docs/on-call/schedules)), and an alert that matches on one of its holidays waits for the next working day. With working hours of Monday to Friday, 08:00 to 16:00, in Europe/Copenhagen and a calendar with 25 December in it, an alert at 17:00 on Thursday 24 December pages at 08:00 on Monday 28 December. In the list, the rule says under its name that it does not page on holidays. Through the API, the calendar is the rule's `workingHoursHolidayCalendarId`.

Working hours written through the API, Terraform or the MCP server are on the days they name: each weekly window's `startTime` and `endTime` must fall on its `startDay` and `endDay` in the rule's `workingHoursTimezone`, or the write is refused with a `400` that names the window and gives a time on the named day to send. A day left out is filled in from its time, and a new `workingHoursTimezone` written without the hours keeps them on its clock, as the form does. Upgrading OneUptime moved each stored window whose times fell on another day than it named, and on that day in no time zone, onto the day it names at the same time of day, and said so on the feed of each on-call policy the rule pages. A window a time zone could explain was left as it pages: the rule shows **Working hours to check** under its name, and its form says what the window was saved as. Pick the days you mean, then save the rule.

A rule pages its policies' people to respond: acknowledging the page acknowledges the alert. To keep a team informed while another one responds, answer **Page the people of these policies as** under **More fields** with **Observers**. Their page says they are observers, and acknowledging it only says they have seen it: the alert is not acknowledged and nobody else's page stops. Their page goes on until one of them answers it or the alert is resolved, and in the list, the rule says under its name that it pages as observers. A policy that one matching rule pages as responders and another as observers pages responders.

A rule can belong to teams. **Owning Teams**, under **More fields**, keeps it to the teams you pick: only their members and Project Admins can edit or delete it, and everyone else who can see rules sees it read-only. A rule no team owns can be changed by everyone who can edit on-call rules, and episode rules can belong to teams too. See [Rules owned by teams](/docs/permissions/index#rules-owned-by-teams).

## Incident rules

**Alerts → Rules → Incident Rules** turns alerts into incidents on their own. The first rule that matches a new alert, from the top of the list down, declares an incident from it, as **Declare Incident** on the alert's page would, and links the alert to it. The incident starts with the alert's owners as its owners, who are told of it once, by its **Incident Created** notification.

:::steps
### Pick the alerts

On **Match**, **All alerts**, where a new rule starts, matches every new alert. To narrow it down, pick **Only alerts that match conditions** and add the conditions an alert must meet.

### Describe the incident

On **Incident**, pick the **Incident Severity**, or leave it empty to give each incident the severity that matches its alert's. Set **Declare After (Minutes)** above 0 to declare the incident only if the alert is still unresolved by then. The rule's **Name** follows the severity, such as "Declare SEV1 incidents", until you type your own. Then create the rule.
:::

The incident takes the alert's title, description, monitor, affected resources and labels, and is private when the alert is. Its own rules then run on it as on any new incident, so its on-call rules decide who is paged. An alert that resolves before the wait is up never becomes an incident, and an alert already linked to an incident is left alone. **Show on Status Pages**, under **More fields**, decides whether the incident appears on the status pages that list its monitor.

## Owner and label rules

**Owner Rules** add owner users and teams to new alerts that match, and **Label Rules** add labels. Creating one takes two steps: **Match**, the conditions, then **Owners** or **Labels**, what the rule adds. The rule's **Name** follows what you pick until you type your own.

- **A rule can inherit.** Folded under **Inherit Owners** or **Inherit Labels**, six switches hand on the owners or labels of the alert's monitor, hosts, Kubernetes clusters, Docker hosts, Podman hosts and services. Episode rules have no such switches. An owner rule's **Inherit Owners** ends with **Creator's Team**: of the teams listed there, each one the person who creates the alert is in becomes an owner too.
- **A new rule has to add something**: pick at least one owner or label, or turn on a switch. On an incident or alert owner rule, a team under **Creator's Team** is enough too.
- **Notify Owners**, under **More fields** on an owner rule, decides whether the people added are told.

[Label and Owner Rules](/docs/configuration/label-and-owner-rules) covers the form step by step, for every kind of resource.

## Privacy and runbook rules

**Privacy Rules** make new alerts that match private, before anything else runs: only their owners, Project Admins and Project Owners can see them. A rule has two steps: **Match**, the alerts it makes private, then **Name**, filled in as "Make alerts private". See [Private alerts](/docs/alerts/index#private-alerts).

**Runbook Rules** start a runbook when a new alert matches, unless the alert was created resolved. See [Runbook Rules](/docs/runbooks/rules).

## Reminder rules

**Alerts → Rules → Reminder Rules** reminds an alert's owners while it stays open. Each new alert gets the first rule that matches it, from the top of the list down.

:::steps
### Choose which alerts to remind about

Click **Create Alert Reminder Rule**. On **Match**, leave **All alerts** picked to remind about every alert, or pick **Only alerts that match conditions** and choose the **Alert Severities** and **Labels** it applies to.

### Set the interval

On **Reminders**, set **Reminder Interval (minutes)**, how often owners are reminded, and **Stop Reminders When**: **Resolved**, the default, or **Acknowledged**. Its **Name** follows them, such as "Remind every 30 minutes until resolved", until you type your own. Then create the rule.
:::

Owners get each reminder as **Alert reminder**, which is on by email by default. An alert's rule is matched again when its severity or labels change. To stop the reminders for one alert, turn **Send reminders** off on its **Settings** page; it saves the moment you flip it.

## Settings

### Note templates

**Alerts → Settings → Templates & Fields → Note Templates** holds ready-made text for private notes. The **Private Note Templates for Alerts** card lists them; **Create Alert Note Template** asks for a **Template Name**, a **Template Description** and the **Note**. A template is offered when someone writes a private note on an alert or an episode, and when they acknowledge or resolve one, and its text can be edited before it is posted. Alert note templates are plain text: unlike incident note templates, they fill in no variables.

### Custom fields

**Alerts → Settings → Templates & Fields → Custom Fields** adds your own fields to every alert, such as a customer tier or a ticket reference. Fill them in on an alert's **Custom Fields** page, or through the API as `customFields`. A field can copy its value from a monitor custom field instead of being typed in: see [Fields copied from a monitor](/docs/incidents/settings#fields-copied-from-a-monitor), which works the same way for alerts.

### Measurements

**Alerts → Settings → Templates & Fields → Measurements** times how long things take on every alert. Pick **Time to acknowledge** or **Time to resolve**, or two moments of your own, such as when **The alert is created** and when it enters a state you pick. Each measurement is shown on the alert's page and charted as `oneuptime.alert.measurement.<key>`. See [Measurements](/docs/incidents/settings#measurements), which works the same way for alerts.

**Time to acknowledge after paging** counts from when **Someone is first paged**, the first time an on-call policy or a direct page notified someone about the alert, rather than from when it was created: an alert raised at night and paged in the morning is not charged for the night. An alert nobody was paged about has no value. See [Time to acknowledge after paging](/docs/incidents/settings#time-to-acknowledge-after-paging).

### Episode membership

**Alerts → Settings → Templates & Fields → Episode Membership** decides whether an alert can be in more than one episode. Turn on **An alert can be in only one episode**, and an alert that is in an episode is not added to another one, from the dashboard, the API, a workflow or a grouping rule, until it is removed from that episode. It is off until you turn it on, and only Project Owners and Project Admins can change it. Turning it on takes no alert out of an episode. See [One episode per incident](/docs/incidents/episodes#one-episode-per-incident), which works the same way for alerts.

### Numbering

**Alerts → Settings → Numbering** sets the text in front of alert and episode numbers: `ALT-` and `AE-` in a new project, or `#` with none. **Update** opens **Alert Number Prefix** and **Alert Episode Number Prefix**, with a preview as you type. Only alerts and episodes created afterwards get the new prefix. The rules for a prefix are on [Number prefixes](/docs/incidents/settings#number-prefixes).

The **Next Number** card under it sets the number the next alert and the next episode get, to carry on from another tool's numbers: **Update** opens **Next Alert Number** and **Next Alert Episode Number**, each higher than the highest used so far. See [Next numbers](/docs/incidents/settings#next-numbers).

### Data retention

**Alerts → Settings → Data Retention** deletes alerts once they have been resolved for long enough, as [Data retention](/docs/incidents/settings#data-retention) does for incidents. Its **Resolved Alerts** card asks **Delete after**, **Never** until you pick a length, and asks before deleting more, with **Delete old alerts**, saying how many alerts that deletes now. An alert goes with its timeline, notes and the files attached to them, unless something else still uses a file. An alert stays while it is not resolved, while it is in an episode that is still open or was resolved more recently, and as long as an incident it is linked to stays. Only Project Owners and Project Admins can change it; over the API it is the project's `alertRetentionInDays`. On a self-hosted server, a master admin can hold every project to a limit and choose where new projects start: see [A limit for the whole server](/docs/incidents/settings#a-limit-for-the-whole-server).

> [!NOTE]
> On OneUptime Cloud, note templates and custom fields take the **Growth** plan or above.

## Workflows

Every alert model has workflow triggers and actions, named after it: **On Create Alert**, **On Update Alert**, **On Create or Update Alert** and **On Delete Alert**, the same for **Alert Episode**, **Alert State Timeline** and the others, and actions such as **Create One Alert** and **Update One Alert**. Alert custom field definitions are the one exception: they have no workflow triggers. See [Workflows Overview](/docs/workflows/index).

## Who can change these

Rules, custom fields and measurements need a Project Owner or Project Admin, or a custom role with that rule's own permission. **Alert Member** works with alerts and episodes, their notes, owners and state timelines, and note templates, and **Alert Admin** also manages alert states and severities. See [Users, Teams & Permissions](/docs/permissions/index).

## Next steps

:::cards
- [Alert Episodes & Grouping Rules](/docs/alerts/episodes): The grouping rules, in depth.
- [Escalation Rules](/docs/on-call/escalation-rules): What happens once an on-call rule runs a policy.
- [Label and Owner Rules](/docs/configuration/label-and-owner-rules): The rule form, step by step.
- [AI SRE](/docs/ai/ai-sre): Investigate and fix new alerts on their own.
:::
