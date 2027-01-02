# Users, Teams & Permissions

Everything in OneUptime lives inside a **project**. Who can do what inside that project comes down to three things: the **users** in it, the **teams** those users belong to, and the **permissions** granted to those teams.

> [!IMPORTANT]
> **Users never hold permissions directly.** A user's access is the union of the permissions of every team they belong to in that project. If you want to change what somebody can do, you change their team membership or you change that team's permissions.

**Owners** are a separate idea. An owner is whoever is responsible for a specific resource — a monitor, an incident, a dashboard. Owners get notified about their resources, and permissions can optionally be narrowed to "only the things I own".

## How access works

```mermaid title="How a person and an API key get access"
flowchart TB
    User["A user<br/>(one account)"]
    subgraph Project["A project"]
        direction TB
        Key["An API key"]
        Team["Team"]
        Allow["Allow permissions,<br/>each with a scope:<br/>All, Owned<br/>or Labels"]
        Block["Block permissions,<br/>which always win"]
        KeyRules["The key's<br/>own allow<br/>and block<br/>permissions"]
        Resources["Monitors,<br/>incidents,<br/>status pages<br/>and more"]
    end
    User -->|"member of"| Team
    Team --> Allow
    Team --> Block
    Key --> KeyRules
    Allow -->|"reach"| Resources
    KeyRules -->|"reach"| Resources
    Block -.->|"take away"| Resources
    Allow ~~~ Block
```

| Concept | What it is |
| --- | --- |
| User | A single OneUptime account. One login, any number of projects. |
| Project | The tenant boundary. Monitors, incidents, teams and data all belong to exactly one project. |
| Team | A named group inside a project that carries permissions. |
| Team member | A user who has been invited to a team and accepted. |
| Permission | A single capability, e.g. `CreateProjectMonitor`, or a role that bundles many, e.g. `MonitorAdmin`. |
| Custom role | A set of permissions you name once and give to teams and API keys. |
| Scope | How wide an allow permission reaches: all resources, only owned ones, or only labelled ones. |
| Owner | A user or team marked as responsible for one specific resource. |
| Label | A tag you put on resources, used to restrict permissions and to organise. |

## Users

A user account is global to the OneUptime instance — the same login works across every project the user has been invited to.

A user is "in" a project when they are a member of **at least one team** in it. There is no separate "add user to project" step: inviting somebody to a project invites them to a team.

:::steps
1. Open **Users** from the **Products** menu, under **Settings**, and click **Invite User**. The list shows everyone in the project and their invitation status.
2. Type their **Email**. Someone who has no OneUptime account yet is also asked for a **Name**.
3. Pick their **Team**, which decides what they can do, and click **Invite**.
4. They accept from the bell at the top right, on **Project Invitations**, and are in the project from then on.
:::

- Invitations create a pending team member. The user only counts as a project member — and only gains any permission — **after they accept the invitation.** On a self-hosted server that [adds people without an invitation](/docs/permissions/inviting-people#add-people-without-an-invitation), they count as one at once.
- **Invite User** starts on the project's members team: the team that holds `ProjectMember` for the whole project, which is **Members** unless you renamed it. Pick another team to give the person more or less access. Nothing is picked when you could not invite to that team yourself — inviting someone hands them the team's permissions, and you can only hand on permissions you hold — or when the project has no such team. The Admin Dashboard starts on the same team wherever an instance administrator adds someone to a project: **Invite User** on a project, **Add to Project** on a user and on several users at once, and the projects attached to a [global SSO provider](/docs/identity/global-sso).
- Removing a user from every team in a project removes their access to it, from their next request on — including while they are signed in. Their account and their other projects are not affected. They are taken off the project's on-call schedules, escalation rules and overrides, off the roles of its open incidents and episodes, and off the owners of its resources; resolved incidents keep the record of who owned and ran them.
- On a self-hosted installation, removing someone's master admin access in the Admin Dashboard takes it away from their next request on — including while they are signed in. They stay signed in, and keep the projects they are a member of.
- Someone who leaves a project stops getting its notifications. Their own notification methods, rules and settings for the project go with their last team — email, SMS, phone, WhatsApp, Telegram, push, webhook, Slack and Microsoft Teams, their email rollup and the rollup email not sent yet, their number for incoming calls and their shift reminders — so joining again starts from the defaults. Anything that still names them, such as the user an incoming call rule rings or an owner kept on a resolved incident, no longer notifies them: nothing is sent on a project's behalf to anyone who is not a member of it, and a pending invitation is not membership yet. Those places show **No longer a member** next to their name, so you can put someone else there. Someone invited who has not accepted yet shows **Invitation not accepted yet** instead. If an override routes someone's pages to a person who has left, the person it covers is paged instead. Leaving also disconnects the MCP clients they connected to the project, and their personal on-call calendar link shows an empty calendar from then on. On OneUptime Cloud, someone who comes back through the project's single sign-on confirms it from their mailbox again.
- If your project enforces SSO and a user has not authenticated through the identity provider yet, they are treated as an unauthorised SSO user and see nothing until they do. See [SSO](/docs/identity/sso).
- With SCIM configured, your identity provider can create, update and remove users and their team memberships automatically. See [SCIM](/docs/identity/scim).

## Teams

Teams are how permissions get to people. Every new project starts with three:

| Team | Permission it holds | Editable |
| --- | --- | --- |
| Owners | `ProjectOwner` | No. Always has at least one member. |
| Admin | `ProjectAdmin` | No |
| Members | `ProjectMember` | Yes — this one is a starting point, change it freely |

The **Owners** and **Admin** teams are deliberately locked: their permissions cannot be edited and the teams cannot be deleted or renamed. This is what stops a project from being accidentally locked out of itself. The Owners team must always keep at least one member.

`ProjectOwner` is the highest level of access: billing, deleting the project, and everything an admin can do. `ProjectAdmin` covers everything except billing and deleting the project.

Turning SMS, phone calls, WhatsApp or Telegram on or off for the project counts as billing, because every message costs money. Only `ProjectOwner`, the `BillingAdmin` role (**Billing Admin**) and the `ManageProjectBilling` permission (**Manage Billing**) can change those switches, on **Project Settings > Notifications > Notification Channels** — not `ProjectAdmin`.

Adding to the project's prepaid balances counts as billing too. On OneUptime Cloud, SMS, phone calls, WhatsApp and Telegram are paid from the balance on **Project Settings > Notifications > Notification Channels**, and AI from the AI credits on **Project Settings > AI > AI Credits**. Only a Project Owner or someone with **Manage Billing** can add to them or change their **Auto Recharge** — a Project Admin cannot. A message about a balance that has run low names who can add to it, and only those people get a working **Add to Balance** button or a link to the page.

Create as many additional teams as you like — "Frontend On-Call", "Support", "Read-Only Auditors" — and give each the permissions it needs. On OneUptime Cloud, creating a team and changing its permissions needs the Scale plan.

**Creating a team** asks for a name and its **Access**, what the team's members can do:

| Access | What the team's members can do |
| --- | --- |
| Project Admin | Create, change and delete anything in the project, its settings included. Not billing, and not deleting the project. |
| Project Member | Create, change and delete monitors, incidents, status pages and the project's other resources. |
| Viewer | Read everything in the project, and change nothing. |
| Choose permissions later | Nothing yet. Picked to start with. |

:::steps
1. Open **Teams** from the **Products** menu, under **Settings**, and click **Create Team**.
2. Type the team's **Name** and pick its **Access**. A name another team of the project has, in any case or spacing, is refused, so every team picker tells the teams apart. The description is under **More fields**.
3. Create the team. A team with a role opens on its **Members** page, ready for you to invite people; with **Choose permissions later** it opens on its **Permissions** page, where you add a narrower role such as `IncidentMember`, or single permissions.
:::

The role you pick becomes the team's first permission, for all resources in the project, as soon as the team exists — exactly as if you had added it with **Add Role** on the team's Permissions page. You are offered only the roles you hold yourself, because everyone you invite to the team gets its permissions, and someone who may create teams but not change what they can do is not asked. If the role cannot be added, the team is still created and a notice above the list links to it.

Where to find it: open a team from **Teams** to reach **Members** and **Permissions**; its custom roles and **Block Permissions** are under **More settings** at the bottom of the Permissions page, whose folded header shows how many of each the team has. The **Teams** list marks a team that has the same name as another team, from before names had to differ, with **Same name as another team**, and says how many there are: compare their members, then rename one with **Rename** on its row.

A team's page has a **Used by** card: the on-call policies whose escalation rules page the team, and everything the team owns, from monitors and status pages to SLOs, dashboards, infrastructure and incidents. Deleting a team, on its page or from the list, says these first: its policies stop paging its members, and it stops owning them. What you may not open is counted, not named.

## Permissions

A permission is one capability. There are two ways to hand them out, and both live on the team's **Permissions** tab.

### Roles

A role bundles a whole product area at one of three levels:

- **Admin** — what the Member does, and the area's own configuration, such as incident and alert severities and states, monitor statuses and maintenance states.
- **Member** — day-to-day work: create, change and delete the area's resources, with their notes, owners and templates. For status pages and on-call, the Member does everything the Admin does.
- **Viewer** — read-only.

`MonitorAdmin`, `IncidentMember`, `StatusPageViewer` and so on. Roles are what you want almost all of the time — they stay correct as OneUptime adds features, because a new monitor-related table is added to the existing monitor roles rather than needing a new grant from you.

**Add Role** asks first how far the role reaches. **Whole project** lists the four roles that reach all of it — Project Owner, Project Admin, Project Member and Viewer — each with a line on what it is for. **One area** lists the areas, each with its product's icon: pick one, then its level. **Search roles** finds any role by its name, its area or what it does.

Workflows and runbooks are the exception. Both run code in your project — a workflow its steps, a runbook its scripts on your Runners — so `WorkflowMember` opens workflows and their runs and runs them by hand, and `RunbookMember` opens runbooks and their runs and runs them: it starts a run, completes or skips its steps and cancels it. Neither creates, changes or deletes what it runs; `WorkflowAdmin` and `RunbookAdmin` build them. A role runs only the runbooks its scope reaches, so a `RunbookMember` limited to some labels runs the runbooks that carry them. See [Workflow permissions](/docs/workflows/configuration#permissions) and [Runbook permissions](/docs/runbooks/configuration#permissions).

An area's rules (label, owner, on-call, grouping and reminder rules), custom fields, SLAs and secrets are project configuration: they take `ProjectAdmin`, whatever area role someone holds. So do API keys, teams and their permissions, labels, SSO and domains — the Settings roles look after the project's services, probes, infrastructure and integrations, not who may do what.

Billing has three roles of its own. `BillingViewer` reads the project's billing — the plan and subscription, invoices, usage, balances, AI credits, payment methods and the billing contact details — and changes nothing. `BillingMember` also downloads invoices and changes the billing contact details. `BillingAdmin` does what `BillingMember` does and turns SMS, phone calls, WhatsApp and Telegram on and off. Changing the plan, payment methods or balances, and paying invoices, takes `ProjectOwner` or **Manage Billing**; on the billing pages those buttons are locked for everyone else, and say who may.

All {{PERMISSION_ROLE_COUNT}} roles are listed in the [Permission Reference](/docs/permissions/reference).

### Product levels

A product level gives a team one product, at one level, and nothing else of the project: `CloudAdmin`, `NetworkViewer`, `HostMember`. Each level does on the product's own records what a project-wide role does on every record:

- **Viewer** reads what Viewer reads there, and changes nothing.
- **Member** also creates, changes and deletes the product's records, as Project Member does.
- **Admin** also does what Project Admin does there: the product's settings, its connections and credentials, and its label and owner rules.

A level never reaches another product, nor the project's settings, teams, members, API keys, SSO or billing.

:::steps
1. Open the team's **Permissions** page.
2. Under **Product Access**, pick a level for each product the team works with. Clear a product's level to take the product away.
:::

- **Monitors, Incidents and the other areas with roles of their own** are given with **Add Role**, under **One area**. So are the Telemetry roles, for Logs, Metrics, Traces, Profiles and Exceptions, and the Security roles.
- **AI / LLM, Inventory and Forms** have a Viewer and an Admin level only, because Project Member changes nothing of them.
- **A level is a permission like any other.** You can limit it to some labels or to owned records in the permissions table, block it, put it into a custom role, or give it to an API key. You can give a level only if you hold it yourself, as with every permission, unless you are a Project Owner. If a block takes part of a level from you, you can't give that level either; a Project Owner still can, but not to an API key. A workflow acts as Project Admin unless its [Run As](/docs/workflows/configuration#run-as) says otherwise, so the same goes for whatever lets someone build workflows across the project, such as Project Member or `WorkflowAdmin`, if a block takes part of Project Admin from you.
- **A level reads the product's records, not its telemetry.** A team with `HostViewer` sees the project's hosts, and needs `TelemetryViewer` too for their charts.
- **Monitor statuses and probes are shared by the whole project.** Every member reads what a status is called, as they read labels. Whoever may set up something a probe works for, such as a network device, a vCenter or a database, picks one of the project's probes for it.

### Granular permissions

Every individual capability is also assignable on its own — `CreateProjectMonitor`, `ReadProjectIncident`, `DeleteProjectStatusPage`, and {{PERMISSION_TOTAL_COUNT}} others. Use these when a role is too broad and you need to hand out exactly one thing.

A permission to change or delete something reaches only what you may also read, so give the matching read permission with it: `EditProjectIncident` changes no incident without `ReadProjectIncident`. A record read through another one, such as an incident's note, also needs a permission to read that other record: `ReadIncidentInternalNote` reaches no note without one to read incidents, and `CreateIncidentInternalNote` adds a note only to an incident you may read. The roles hold both already.

These are also the keys you use when creating API keys, and the ones the API and the Terraform provider expect.

The full list is in the [Permission Reference](/docs/permissions/reference).

### Custom roles

A custom role is a set of permissions you name once and give to teams and API keys: an Incident Responder made of `IncidentMember`, `AlertMember` and `OnCallViewer`, say, or a Team Lead. Every team and key you give it to gets the same permissions, and you change them for all of them in one place. On OneUptime Cloud, custom roles need the Scale plan, as changing a team's permissions does. Self-hosted, they are part of the Enterprise Edition: on the Community Edition, the roles your teams and API keys already have keep applying, and can be taken from a team or key or deleted, but not created or changed.

:::steps
1. Open **Teams** from the **Products** menu, under **Settings**. Expand **Settings** in its side menu, choose **Roles**, and click **Create Custom Role**.
2. Type its **Name** and pick the built-in roles it bundles under **Permissions**, for every resource in the project. The description is under **More fields**.
3. Create the role. It opens on its page, where **Add Role** adds another built-in role and **Add Permission** (in the card's **⋯** menu) a single permission, each with a scope and labels, as on a team.
4. Click **Give to a Team** under **Teams with this Role**, or **Give to an API Key** under **API Keys with this Role**. A team's **Permissions** page and an API key's page have **Add Custom Role** too, under **More settings**, and **Create Team** and **Create API Key** offer the custom roles you could give under **Access**.
:::

- A team's members get every permission of its custom roles, at the same scope and with the same labels, exactly as if the team held them itself. A block on the team still wins.
- A role stays linked to the teams and API keys that have it: a change to it reaches all of them at once, and the role's page says how many teams, people and keys that is. It reaches the workflows that run as it too, which the role's page lists under **Workflows that Run as this Role**. **Remove** takes the role from one team or key. Deleting the role takes its permissions from every team and key that has it; they keep everything else they have. Workflows that run as the role would stop, so its delete lists them and asks what they run as from now on: the default permissions, or another role you could give a team. Someone who can't edit workflows can't delete it until they are changed.
- You can put into a role, and give a team or an API key a role, only what you could give it directly: a role holding a permission you do not hold at the same or a broader scope, or one that a block takes part of from you, is refused, and the refusal names the permission and the block. A role never holds `ProjectOwner`, and **Owners** and **Admin** are never given one.
- A team's **Permissions** page and an API key's page list their custom roles under **More settings**, after their own permissions; its folded header says how many they have. What a role gives is changed on the role's page, not on the team's or the key's.
- An API key gets every permission of its custom roles, with the same labels, as if the key held them itself, and a block on the key still wins. A permission the role limits to what someone owns gives a key nothing: a key owns nothing.
- The built-in roles are listed under **Built-in Roles**, at the bottom of the **Roles** page.

### Allow and block

Each team has two lists:

- **Permissions** (allow) — what this team can do.
- **Block Permissions** — what this team can never do, regardless of any allow entry.

Both are on the team's **Permissions** page. Few teams need a block, so block permissions are folded under **More settings** at the bottom of the page.

> [!WARNING]
> **Block always wins.** A block entry with no labels removes that capability outright for the team. A block entry with labels removes it only for resources carrying those labels — useful for "this team can edit monitors, except the ones labelled Production". A run of a runbook carries no labels, so for starting runs and moving them along, the runbook's labels count.

A permission cannot carry restriction labels in both lists at once; OneUptime rejects the second one with an explanation.

A user's allow entries add up across all their teams, but a block applies to everything the user does: a block with no labels on one team takes the capability away even where another team allows it, and a block entry never grants anything. If somebody has less access than you expect, check each of their teams for a block; if they have more, check each team for an allow.

### Changing a state

An incident, an alert, an alert or incident episode and a maintenance event change state, and a monitor changes status, by a new row on their state timeline. **Acknowledge**, **Resolve**, **Change State**, the **State Timeline** page, the API and workflows all add one. Adding it takes the timeline's own create permission, with a permission to read the record it changes:

| To change the state of | It takes |
| --- | --- |
| An incident | **Create Incident State Timeline** |
| An alert | **Create Alert State Timeline** |
| An alert episode | **Create Alert Episode State Timeline** |
| An incident episode | **Create Incident Episode State Timeline** |
| A maintenance event | **Create Scheduled Maintenance State Timeline** |
| A monitor (its status) | **Create Monitor Status Timeline** |

The record then takes the new state from OneUptime itself, with what goes with it, such as when an episode was resolved or when a maintenance event next reminds its subscribers. So a change does not also take a permission to edit the record: a custom role with **Create Incident State Timeline** but not **Edit Incident** changes an incident's state. To keep a team from changing states, block the timeline's create permission; a block on **Edit Incident** leaves state changes alone. Labels, owners and private records narrow the timeline's create permission as they narrow any other, through the record whose state it changes: see the scope rules below.

Only the state is written for you. A note posted with a change is posted as you and takes the note's own permission, as described in [Telling status page subscribers about a state change](/docs/incidents/states-and-severities#telling-status-page-subscribers-about-a-state-change). Acknowledging the alerts of an incident as you declare it takes the same as acknowledging each of them on its own page: **Create Alert State Timeline**, narrowed through each alert, and no **Edit Alert**. See [Acknowledging the alerts as you declare](/docs/incidents/linked-alerts#acknowledging-the-alerts-as-you-declare).

## Scope: how far an allow permission reaches

Every allow permission is granted with a scope: when you add it, **Scope** is under **More fields**, and starts on the first of these:

| Scope | Meaning |
| --- | --- |
| All resources in the project | The default, and what most teams want. The permission applies to every matching resource. |
| Only resources they own | The permission applies only to resources the person acting, or the team it is given to, owns — not to resources only another of their teams owns. |
| Only resources with certain labels | The permission applies only to resources carrying at least one of the labels you pick. |

A role is offered all three answers. A single permission, added with **Add Permission**, is offered a scope wherever one narrows it, with only the answers that do: **Create Workflow** can be limited to the workflows a team owns, or to some labels, just as **Edit Workflow** can, while a permission on something everyone shares, such as **Create Label**, offers no scope, because none would narrow it. An API key's single permission takes labels wherever labels narrow it. A block is never limited to owned resources: it takes a permission away everywhere, or, with labels, from the resources carrying them.

**Owned** is the simplest way to build a "you look after your own services" model: give a team `MonitorAdmin` scoped to Owned, then make that team the owner of the monitors it is responsible for. It narrows every resource that can have owners — monitors, incidents, dashboards, services, monitor groups, on-call schedules and the like — and what belongs to them, such as a schedule's layers. Probes, Runners, AI agents, on-call schedules, network sites and incident and maintenance templates are what other resources are set up with, so a permission scoped to Owned still reads all of them, and you can pick any of them; it changes and deletes only the ones you or your teams own. A Runner's key, which lets whoever holds it act as the Runner, shows only on the Runners you or your teams own. Project configuration (incident states, labels) has no owner, so an Owned-scoped role behaves normally there. Data Observability's own pages keep to your scope too: its **Overview**, **Issues** and the count beside **Overview** count and list only the tables, checks and pipelines you may read, and an action on one table or check, such as **Run Now**, reaches only one you may read or change.

Each team's Owned permission reaches what that team owns, not what the person's other teams own. Someone on two teams, one given `IncidentMember` scoped to Owned and one given `Viewer` scoped to Owned, changes the incidents the first team owns and the ones they own themselves, and only views the incidents the second team owns. An Owned permission also adds owners only to resources the person or the team it is given to owns, so the first team cannot be made an owner of the second team's incidents to get around this. A custom role's Owned permission reaches what each team given the role owns.

**Labels** is the more manual version of the same idea: tag resources, then grant permissions restricted to those tags.

A detail that only those who may change a resource read, such as a monitor's secret keys, a Runner's key, a workflow's webhook URL or a network device's SNMP credentials, follows the labels too. With `Viewer` across the project and `ProjectMember` restricted to the label Production, you open every monitor, and see the secret keys of the monitors labelled Production only. Filtering by such a detail reaches only the resources where you may see it, and sorting by it is refused: a list does not offer to sort by it, and the (i) beside its name says why. In an edit form, such a detail you may not see on this resource starts blank, and leaving it blank keeps what is stored. The same holds when OneUptime lists resources across all your projects, each project by your permissions there, and when a detail is read through another resource, such as the report a probe keeps of its SNMP trap receiver, which a network device's **Overview** shows: you see it only where your permission to read it reaches.

**A detail of one resource shown on another follows the first resource's permissions.** A data store's sensitivity, exposure and risk score, which its data assets, issues, findings, accesses and scans show, are read only where you may read them on the store itself: with a permission restricted to some labels, on the stores carrying one of them; scoped to Owned, on the stores you or your teams own; and never on a store carrying a label a block takes away. The same holds for every such detail, such as a scan's counts on the findings it checked, a cloud account's ID on its data stores, and a playbook run's status on the blocks it made, which you read only when you may read the security case it ran for. Elsewhere the detail is left empty, never shown as something it is not. Filtering a list by such a detail, such as data assets by their store's risk score, finds only the resources where you may read it, and sorting by it is refused while the list holds one where you may not.

**The Dashboard locks what your permission does not reach, and says why.** On a resource outside it, **Edit** and **Delete** are locked, saying which labels your permission is limited to, that it is limited to the resources you or your teams own, or both. So is what belongs to the resource, such as its owners: on a monitor outside your labels, or one neither you nor your teams own when your permission is scoped to Owned, **Add owner** is locked and owners cannot be removed. What belongs to a monitor but also names another resource with labels of its own, such as the probes that check it, or a status page's monitors, is locked by the labels of both: a permission restricted to labels reaches it through either one, and a block with labels takes it away through either one. So a probe's **Delete** is locked when neither the monitor nor the probe carries a label your permission is restricted to, saying so, and when either carries a label a block takes away, saying which. Adding one is decided when you save, because the probe is picked in the form, and so is a row that names a resource you may not read. To know whether you own a resource, its page asks OneUptime once who owns it, and offers the buttons the answer decides once it comes; a list asks once for the rows on screen. Lists lock each row the same way, and deleting several rows at once leaves out the ones you may not delete, saying why.

**Acting on the whole project takes a permission that reaches it.** A rule's **Run Now** applies the rule to every resource of the project, and a network's site assignment, device label and auto import rules to every network device or scan, so it takes permissions scoped to all resources in the project: a permission restricted to labels or to owned resources is not enough, and a block with labels on the resources a run changes refuses the run, because it would change the resources carrying those labels too. A global user override applies to every on-call policy, so adding or deleting one takes the override permission scoped to all resources in the project the same way; a team scoped to what it owns, or to some labels, adds overrides on those schedules and policies. See [Who can add overrides](/docs/on-call/user-overrides#who-can-add-overrides). A holiday calendar is shared by the whole project, so creating, editing or deleting one, or a holiday in it, takes the on-call schedule permission scoped to all resources in the project too; a team with a narrower scope still picks a calendar for the layers of its own schedules. See [Holidays](/docs/on-call/schedules#holidays).

Some roles are project-wide by definition and do not offer a scope at all, because scoping them would be meaningless — "Billing Admin, but only for the billing I own" does not describe anything:

{{PERMISSION_SCOPE_EXEMPT_ROLES}}

## Owners

An owner is a user or a team attached to one specific resource. Most resources that represent something you operate — monitors, incidents, alerts, maintenance events, on-call policies, dashboards, services, status pages, workflows, runbooks and SLOs — have an **Owners** tab.

Owners do two jobs:

1. **Notification.** Owners are who OneUptime tells when something happens to the resource — a monitor goes down, an incident is created, an SLO starts burning through its error budget.
2. **Access, when you ask for it.** Ownership is what the `Owned` permission scope resolves against. A user matches if they are personally an owner, or if any team they belong to is an owner.

Ownership on its own grants nothing. Being the owner of a monitor does not let you edit it unless a team you belong to also holds a monitor permission. Ownership narrows access; it never widens it.

Who owns a resource is read through the resource. The owners of a monitor or of any other resource are listed, read, added and removed only by someone who may read that resource, and a permission on owners alone reaches the owners of no resource you may not read. Adding and removing owners keeps to the scope of the permission that does it, too: scoped to `Owned`, it reaches only the resources you or one of your teams already own, however many more you may read, so reading a monitor does not let you make yourself its owner. An owner is added or removed, never moved to another resource.

### Team owners

A team has owners too: the people and teams who look after it. They are shown on the team's page and in the team list, and are added and removed with **Edit Team**. The **Owners** and **Admin** teams, which come with every project, have none. To add or remove owners of several teams at once, select them in the team list and choose **Add Owner** or **Remove Owner** under **Bulk Actions**; **Owners** and **Admin** are skipped.

Six team permissions can be scoped to Owned: **Create Team**, **Edit Team**, **Delete Team**, **Invite New Members**, **Remove Team Members** and **Edit Team Permissions**. Scoped to Owned, each reaches only the teams that you, or the team it is given to, own, with their members, permissions, custom roles and compliance settings. Whoever creates a team with **Create Team** scoped to Owned becomes its first owner. Reading teams is never narrowed: a team is picked as an owner, an on-call responder and a recipient everywhere, so everyone who may read teams sees every team, who is in it and what it may do.

There are two ways to let people look after their own teams. Make a team its own owner and give it **Invite New Members** and **Remove Team Members** scoped to Owned: its members then invite people to it and remove them. Or add people as owners of their teams and give the **Members** team the same two permissions scoped to Owned: each person then looks after the teams they own. Inviting someone hands them the team's permissions, and you can only hand on permissions you hold: a member of a team holds its permissions through it, so they can invite people to it, unless a block takes part of those permissions from them.

**Edit Team Permissions** scoped to Owned gives permissions and custom roles only to the teams it reaches, and takes them away only there; as everywhere, you can give only what you hold yourself and no block takes from you. It never changes a custom role itself: a custom role can be given to any team, so changing one takes **Edit Team Permissions** for the whole project.

## Labels

Labels are project-wide tags you attach to resources. They serve two purposes: filtering and grouping in the dashboard, and restricting permissions as described above.

A label restriction is satisfied if the resource carries **at least one** of the labels on the permission. A resource with no labels at all matches no label-restricted permission.

A record with no labels of its own, such as an incident's note, a status page announcement or an AI insight about a service or a host, carries the labels of the records it belongs to or is about. A permission restricted to labels reaches it when one of those records carries one of the permission's labels, and a block with labels takes it away when one of them carries a blocked label, for reading, changing and deleting alike. A record that is about none of them, such as an AI insight about the project as a whole, belongs to the project: a label restriction does not narrow it, and a block with labels does not take it away. The labels of a deleted status page stay with its announcements: a block with one of those labels still takes them away, even after they are put on other pages. An AI insight that does not say what it is about is read only by people who may read every insight.

Where to find it: **Project Settings > Basic > Labels**. A new label's color is already picked when its form opens, one the labels listed on the page don't use yet; pick another if you like. On OneUptime Cloud, creating and changing labels needs the Growth plan.

## Telemetry

Logs, traces, metrics, exceptions, profiles and session replays belong to the resource that sent them: a service, a host, a Kubernetes cluster, a monitor, a RUM application and the like. A telemetry permission reads as far as its scope reaches:

- **All resources** reads the telemetry of every resource in the project.
- **Owned** reads the telemetry of the resources you or one of your teams own, and telemetry that names no resource.
- **Labels** reads the telemetry of the resources carrying one of the permission's labels.

A block with labels on a telemetry permission leaves out the telemetry of the resources carrying those labels, whatever else you hold. This holds wherever telemetry is read: the explorers and their charts, filters and attribute lists, exports, session replays, and what the AI assistant reads for you. It also holds after a resource is deleted, for as long as its telemetry is kept. Owned and Labels no longer read the telemetry of a deleted resource. The list of metric names shows the metrics a service you may read reports, and the metrics no service reports, such as host and cluster metrics. If you may also read the telemetry of other kinds of resources, such as hosts or clusters, it shows every metric name.

Deleting telemetry keeps to the same resources: a delete reaches the rows of the resources that both your permission to read the signal and your permission to delete it reach, less those a block with labels on either takes away, and it is made in one project at a time.

Monitor logs, SLO history, network flows and Kubernetes cost allocations are read the same way, through the monitor, SLO, network device or cluster they belong to: Owned and Labels reach the rows of the records you may read, and a block with labels leaves out the rows of the records carrying those labels. The audit log and threat intelligence indicators are read across the project by whoever may read them.

## API keys

API keys are granted permissions directly, on the key itself, or through the custom roles they are given — they do not belong to teams and are not affected by team membership.

- Assign the same granular permissions, roles and custom roles you would give a team.
- Keys support **block permissions** and **label restrictions**, the same way teams do.
- Keys do **not** support the Owned scope. Ownership resolves against a user, and a key is not a user, so grant keys the access they need explicitly. A custom role's permission scoped to Owned gives a key nothing.

**Creating a key** asks for a name and its **Access**:

| Access | What the key can do |
| --- | --- |
| Project Admin | Create, change and delete anything in the project, its settings included. Not billing, and not deleting the project. |
| Project Member | Create, change and delete monitors, incidents, status pages and the project's other resources, as a project member can. |
| Viewer | Read everything in the project, and change nothing. |
| A custom role | Everything the role allows, but what it limits to resources someone owns. Listed when your project has one you could give. |
| Choose permissions later | Nothing yet. Picked to start with. |

:::steps
1. Open **Project Settings > Advanced > API Keys** and click **Create API Key**. On OneUptime Cloud, API keys need the Growth plan.
2. Type the key's **Name** and pick its **Access**. The description and the expiry date are under **More fields**; a key expires a year from the day it is created unless you pick another date, and the folded section says so.
3. Create the key. OneUptime shows it once, in a dialog: copy it there. Then its page opens.
:::

The role you pick becomes the key's first permission as soon as the key exists, exactly as if you had added it on the key's page. You are offered only the roles you hold yourself — a key can never be given more than the person giving it has — and someone who may create keys but not change what they can do is not asked.

On a key's page, **Custom Roles**, under **More settings**, lists the key's custom roles once your project has one, and **Add Custom Role** gives it another. **Add Role** adds a role from the same list a team's Permissions tab offers, and **Add Permission** (in the card's **⋯** menu) adds one granular permission. **Block Permissions** are under **More settings** at the bottom of the page, whose folded header shows how many the key has.

> [!TIP]
> Give each integration its own key with the narrowest set of permissions that works, so you can revoke one without disturbing the others.

## How OneUptime decides whether a request is allowed

For a signed-in user, in order:

```mermaid title="How a request is decided"
flowchart TB
    Request["A request"]
    Teams["Your teams in this project<br/>(accepted invitations only)"]
    Block{"A block with no labels<br/>on this operation?"}
    Allow{"A permission that<br/>allows it?"}
    Scope["Narrow to its scope:<br/>All, Owned or Labels"]
    LabelBlocks["Leave out the records<br/>a block with labels takes away"]
    Read["Keep changes and deletes<br/>to what you may read"]
    Refused["Refused"]
    Allowed["Allowed, on the<br/>records left"]
    Request --> Teams --> Block
    Block -->|"yes"| Refused
    Block -->|"no"| Allow
    Allow -->|"no"| Refused
    Allow -->|"yes"| Scope --> LabelBlocks --> Read --> Allowed
```

1. Find the teams the user belongs to in this project, counting only accepted invitations. A request reaches the records of this project only: a record of another project, named by its id or in a filter, is answered as if it did not exist.
2. Collect every permission row on those teams — allow and block, each with its labels and scope.
3. Check the block list first. A block with no labels on any permission the target table accepts for this operation rejects the request outright, whichever team it is on.
4. Check the allow list. The request needs at least one permission that the target table accepts for this operation. On an operational resource — a monitor, an incident, a dashboard and the like — the matching **All Operational Resources** permission (Create, Read, Edit or Delete) counts too, unless it is blocked itself.
5. Apply scope. Owned-scoped grants narrow the query to owned resources; label-scoped grants narrow it to matching labels. If any other grant for the same operation is broader, the broader one wins. An Owned-scoped grant and a label-scoped grant for the same operation, on two teams say, reach their resources together: the resources carrying one of the labels and the resources you or the Owned grant's team own. A record with no labels of its own, such as an incident note, matches a label-scoped grant when one of the records it belongs to carries one of the grant's labels. Records read through such a record follow it: the notes of a security case are reached when the incident the case names carries one of the grant's labels. An **All Operational Resources** permission restricted to labels narrows the same way: it reaches the operational resources carrying one of its labels, as the resource's own permission restricted to those labels would. A create is scoped the same way: a permission to create status pages restricted to labels creates only status pages carrying one of its labels, and a permission to create incident notes restricted to labels adds notes only to incidents carrying one, unless another permission for the create reaches the whole project; a create outside them is refused with a message naming the labels it allows. A permission to create scoped to Owned creates a resource with owners of its own, such as a monitor or a status page, only for a person, who becomes its owner, and a note only on an incident you or one of your teams own. A change of the labels a record carries is scoped the same way: with a permission to change it restricted to labels, the record keeps at least one of them, unless another permission to change it reaches the whole project, and a change that takes the last of them away is refused with a message naming the labels. When your permission to create a kind of record reaches only what you own, you are made the owner of what you create before anything else happens to it, and the create is refused, with nothing left behind, if you cannot be. A private incident, alert or episode is narrowed further: only the grants of the teams that own it reach it, beside every grant of a person named as its owner. See [Private incidents, alerts and episodes](/docs/permissions/index#private-incidents-alerts-and-episodes).
6. Apply label blocks. A block with labels rejects the request if the target resource carries one of them. A block with labels on an **All Operational Resources** permission takes the resources carrying those labels away from what that permission grants. When a record has no labels of its own, such as an incident note or a status page announcement, a block with labels leaves it out of reads, changes and deletes if a record it belongs to carries one of those labels. A list of records from all of your projects at once, such as the incidents on your home page, narrows each project's records by your blocks and grants in that project. A block with labels on a permission to create keeps you from creating a record that carries one of its labels or, for a record with no labels of its own, that belongs to a record carrying one. A block with labels on a permission to change keeps you from giving a record one of its labels or, for a record with no labels of its own, from pointing it at a record that carries one.
7. Keep changes and deletes to what you may read. A change or a delete is narrowed by your read permissions as well as by the permission for the change: a record you may not read — outside your labels or owners, or carrying a label a block on reading takes away — is not one you may change or delete, and a block with no labels on reading a kind of record takes changing and deleting it away too. A record read through another one, such as an incident's note or a status page announcement, is reached only through a record you may read: with no permission to read incidents, a permission on notes reaches no note, a block with labels on reading incidents leaves out the notes of the incidents carrying them, and when your permission to read incidents is scoped to Owned, a permission on notes reaches only the notes of the incidents you or one of your teams own. Such a record is also created only under one you may read: a note goes only on an incident you may read, and an announcement only on status pages you may read, each of them; naming one you may not read is refused as if it did not exist. With a permission scoped to Owned, an announcement goes only on status pages you or one of your teams own, each of them. With such a permission, a link between two network devices or two network sites needs one end that you or one of your teams own. A change keeps to the same rule: a record moved under another one, such as an announcement put on another status page, goes only under one you may read, and what it is under already stays as it is. The records a create or a change lists, such as the monitors of an incident or the services of an alert, keep to your permission to read them when you have one, and to a block with labels on reading them either way: one outside them is refused as if it did not exist, while one the record lists already stays. The one record a create or a change names in a field of its own, such as the monitor of an alert or the monitor a status page shows, keeps to the same rule, and so do the records a template fills in, such as the monitors and status pages an incident template adds to an incident declared from it; OneUptime's global probes and AI agents stay open to every project. A change or a delete of one record, named by its ID, that reaches nothing is answered as if the record did not exist (`404`) when you may not read it, and refused when you may read it but not change it. A read of one record by its ID answers `404` the same way when the record does not exist or you may not read it.

Every field of a record is read with the record's own read permission: a permission for another kind of record never opens it. Some fields are narrower on purpose. Secrets are read only by people who may edit or administer the record they belong to, such as a monitor's incoming request and incoming email keys and its server agent key, or a workflow's webhook and incoming email keys. Watching a session replay's recording takes **Watch Session Replays**, not just **List Session Replays**. Telemetry is read signal by signal: **Read Logs** reads logs, **Read Traces** reads traces, and **Read Metrics** reads metrics, metric charts included.

Fields follow the same rule. A block with no labels on a field's permission takes the field away, and on an operational resource the matching **All Operational Resources** permission opens every field that everyone who may read or change the record may open — but not a field that is narrower on purpose, such as a secret key.

A setting that holds credentials is named only by someone who may read it. A create or a change names an SMTP server, a call and SMS provider, SNMP credentials, a video call connection, an API key or an external MCP server — such as the SMTP server a status page sends email with — only when you may read that kind of setting; one you may not read is refused as if it did not exist, while a record keeps the one it names already. Searching a call and SMS provider for numbers to buy, or listing the numbers it owns, takes the same read. A workflow's step acts as a Project Admin but is never lent the read of a setting that holds credentials: it names none of them, and a person who may read them has to.

The same rule decides everything else that asks whether you hold a permission: actions that are not a plain read or write, such as adding SMS, call or AI credit, paying an invoice or testing a notification rule, and the buttons OneUptime shows you. A button you may not use is shown locked and says why; when a block on one of your teams is the reason, it names the blocked permission.

Live updates follow the same rule. When a record is created, changed or deleted, OneUptime tells the open pages of the people who may read that record, and nobody else. Whatever limits what you read limits your live updates too: labels, owners, a block with labels, a private incident or someone else's AI conversation. When a change takes a record away from you, such as making it private, your open pages are told too, so they stop showing it. A change to your permissions, a block, or no longer being a master admin reaches your open pages at once.

Live updates also end with the sign-in that opened them. Signing out, changing your password or being blocked stops the live updates of your open pages at once. An open page renews its sign-in every 15 minutes and picks its live updates back up; when the sign-in cannot be renewed, it takes you to the sign-in page. A project that requires SSO gives live updates only to pages signed in with SSO, as it does with everything else.

Every logged-in user additionally holds a small set of automatic permissions that cover things like reading their own profile and their own notification rules. These are not admin permissions and do not unlock anyone else's data.

Resolved permissions are cached per user and project, and refreshed when team membership or team permissions change. If you change permissions and a user does not see the change immediately, have them reload.

### Private incidents, alerts and episodes

An incident, an alert or an episode marked private is seen only by its owners — the people named as its owners and the members of its owner teams who have accepted their invitation — and by Project Owners and Project Admins.

It is changed only with the permissions of the teams that own it and of the people named as its owners. Someone named as an owner acts on it with every permission they hold. Anyone else acts on it only with the permissions of their teams that own it, each with its own scope and labels: another team's permission reaches no private record that team does not own. That holds for everything done to the record and to what belongs to it — editing it, changing its state, its notes, owners, roles, labels, linked alerts, episode members and calls, and deleting it — from the dashboard, the API, bulk actions, Slack, Microsoft Teams and OneUptime AI alike. Project Owners and Project Admins change every private record, and an API key does only with `ProjectOwner` or `ProjectAdmin`.

| Someone on Team 1 and Team 2 | A private incident Team 2 owns | A public incident Team 2 owns |
| --- | --- | --- |
| Team 1 holds `ProjectMember`, Team 2 holds `Viewer` | Views it and changes nothing | Changes it through Team 1 |
| Team 1 holds `IncidentMember` scoped to Owned, Team 2 holds `Viewer` | Views it and changes nothing | Views it and changes nothing |
| Team 2 holds `IncidentMember` as well | Changes it through Team 2 | Changes it through either team |

A team that owns private records but holds no permissions, one used only to group people, lets its members see them and change none of them. On a private record's page, a change the person's teams that own it may not make is locked, saying why. To let them make it, give a team that owns it the permission, make a team that holds the permission an owner, or make the person an owner.

What is done about a private record follows the same rule: paging about it (**Execute On-Call Policy**, **Page now**, and paging from Slack, Microsoft Teams, Mattermost or OneUptime AI), starting a runbook for it or moving that run along, and approving, dry-running or dismissing a fix OneUptime AI proposed for it. Each takes its own permission, such as paging on-call policies or starting runbook executions, and on a private record only the teams that own it lend it, besides the people named as its owners. Anyone else is refused with the reason, and nothing is paged, run or changed.

What is done and sent about a private record is read only by those who may read the record: its on-call policy runs, its runbook runs, the fixes proposed for it, and the logs of the email, SMS, calls, push notifications, chat messages, webhooks and AI requests OneUptime sent about it. The people paged about it still see their page.

Deleting a private record deletes all of this with it, however it is deleted: one at a time or many at once, from the dashboard, the API, Terraform or MCP, by the retention of resolved records, or with its project. Runbook runs and fixes go with the incident or alert they are linked to, private or not.

The commands a Runner ran for a runbook run or a fix, with what they printed, are read only by those who may read the run or the fix. They are deleted with the run. The commands of a deleted fix stay, as a record of what ran on your infrastructure, and only Project Owners and Project Admins read them. The commands OneUptime AI ran for its own work follow that work. Those of a chat, in Ask AI or in an incident's or alert's AI conversation, are read only by the person who asked, not by Project Owners or Project Admins, and by no one once the chat is deleted. Those of an investigation are read by those who may read the incident or alert it investigated, and, once that record is deleted, only by Project Owners and Project Admins. An API key reads no chat's commands.

OneUptime AI's work in your code follows a private incident or alert too. The Code tasks started from its investigation or from one of its fixes, their replies and the pull requests they opened are read only by those who may read the record, in Code's lists, filters, searches and counts as on a task's own page, and, once the record is deleted, only by Project Owners and Project Admins. Opening a pull request from a private record, with **Open fix pull request**, with **Open a pull request to the code** under one of its fixes, or for one of its postmortem's action items, takes what approving its fixes takes, through the teams that own it, besides the people named as its owners. Anyone else is refused with the reason, and on the record's page those buttons are locked, saying why. Everyone with access to the repository reads the pull request, so one about a private record says what the change does and nothing of the record, neither its title nor the investigation's analysis. A Runner from before this change is refused such a fix, and the task fails saying to update the Runner.

The work that only carries a private incident or alert follows it too: a Code task someone asked with the record as context or added it to in a reply, a postmortem action item's task, and a pull request OneUptime AI opened from the record's AI conversation or from Ask AI asked about it. Each is read only by those who may read every record it carries, and, once one of those is deleted, only by Project Owners and Project Admins. The request for a private incident's action item names the incident only by its number, and asks OneUptime AI to leave it out of the pull request.

Work OneUptime AI stored, or that a reply added a private record to later, follows the record as it is now:

- A pull request's production review lists, counts and names only the incidents you may read now. OneUptime AI's points about the others are left out. The comment already posted on the pull request stays as it was.
- A pull request OneUptime AI opens from a chat also carries the incidents and alerts the chat opened one by one, and those from a list whose title the pull request quotes.
- An exception's fix, an investigation's fix pull request, a trace's performance fix, a fix's pull request to the code, and the fix under way for an AI insight or for a function in Profiles say a task is hidden when it carries a private incident or alert you can't open. They show neither its progress nor its pull request.

A record that names a private one without being part of it, such as a Data Security issue, a security case, a form submission, a session replay, or a public alert or incident in a private episode, is read as before. Only those who may read the private record see its title and other fields there: for anyone else, a filter by them doesn't find it, and a list naming it can't be sorted by them.

Workflows don't act on private records. A workflow's steps act as a Project Admin but are never lent its sight of private incidents, alerts and episodes: they find none, change none and add nothing to one, and a workflow doesn't start on one or on anything that belongs to one. See [What workflow steps can do](/docs/workflows/configuration#what-workflow-steps-can-do).

### Rules owned by teams

An incident or alert on-call rule, an episode on-call rule, an incident owner rule and a Slack or Microsoft Teams notification rule can belong to teams. A rule no team owns is the project's: everyone whose permissions let them change rules of its kind changes it. A rule some teams own is changed and deleted only with the permissions of the teams that own it, and by Project Owners and Project Admins. Everyone who may read rules still reads it, and sees which teams own it.

Pick the teams on the rule's form, in **Owning Teams** under **More fields**. Picking them takes the owning-team permission of the rule's kind, such as `CreateIncidentOnCallRuleOwningTeam`, which Project Owners and Project Admins hold. Adding or removing a rule's owning teams changes the rule, so once teams own a rule, only they and Project Owners and Project Admins change who owns it. In a list of rules, a rule only other teams own is read-only to you: its edit and delete actions are locked and name the teams that own it.

Each team's permission reaches the rules that team owns. Someone on two teams, one allowed to edit on-call rules and one allowed only to read them, edits every rule no team owns and the rules the first team owns, and only reads the rules only the second team owns. An API key changes a rule teams own only with `ProjectOwner` or `ProjectAdmin`; a workflow step acts as a Project Admin. Through the API and Terraform, a rule's owning teams are records of their own, such as `oneuptime_incident_on_call_rule_owning_team`.

## Recipes

**A team that only watches.** Create the team with **Viewer** under **Access**. For just some areas, pick **Choose permissions later** and add the per-area `*Viewer` roles they should see.

**On-call engineers who manage their own services.** Give the team `MonitorAdmin`, `IncidentMember` and `OnCallMember` scoped to **Owned**, then add the team as owner of the monitors, on-call policies and schedules it runs. Whatever its people create with these permissions, they own already.

**Contractors kept away from production.** Give the team the roles it needs at **All** scope, then add a **block permission** (under **More settings** on the team's Permissions page) for the sensitive capabilities, restricted to the `Production` label.

**A CI pipeline that only reports deployments.** Create an API key with **Choose permissions later**, then add just the granular permissions it needs on its page — no roles.

**Someone who should not change billing or see invoices.** Give them `ProjectMember`, not `ProjectAdmin`: a Project Admin cannot change the plan, payment methods or balances, but reads and downloads invoices. To let someone read the billing pages without changing anything, give them `BillingViewer`.

When access is not what you expect:

:::details Someone cannot see or change something they should
Check that they accepted the invitation: a pending team member has no permissions. Then open each of their teams: a block with no labels on any team takes the capability away, and a scope of **Owned** or labels reaches only owned or labelled resources. A locked button names the permission it needs, or the block that refuses it. On a private incident, alert or episode, only the permissions of the teams that own it count, and those of the people named as its owners: see [Private incidents, alerts and episodes](/docs/permissions/index#private-incidents-alerts-and-episodes).
:::

:::details Someone can do more than you expect
Their access is the union of every team they are in, so look for an allow on each team, including **Admin** and **Owners**. To take one capability away whatever their teams allow, add a block permission on one of their teams.
:::

## Next steps

:::cards
- [Permission Reference](/docs/permissions/reference): Every role and every granular permission, generated from the OneUptime source.
- [SSO](/docs/identity/sso): Let people sign in with your identity provider.
- [SCIM](/docs/identity/scim): Create users and team memberships from your identity provider.
- [API Reference](/docs/api-reference/api-reference): Call the API with an API key and its permissions.
:::
