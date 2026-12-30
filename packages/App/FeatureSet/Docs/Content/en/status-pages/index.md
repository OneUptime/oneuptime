# Status Pages Overview

A status page is the public face of everything you monitor: one URL your customers can open instead of emailing you to ask whether it's just them. It shows the current state of the services you choose to expose, the incidents you're working on, the maintenance you have planned, and any announcement you want to pin to the top. To choose between a status page and a dashboard, see [Which One Do I Use?](/docs/introduction/which-one#dashboard-public-dashboard-or-status-page).

> [!TIP]
> New here? Follow the guide first: [Publish a Status Page](/docs/guides/status-page).

When something breaks at 2am, the status page is the first thing your support queue links to. It is also the thing your subscribers get notified from — so it is worth setting up before you need it, not during the outage.

:::cards
- [Create a status page](#creating-a-status-page): A name to start, everything else afterwards.
- [Choose what it shows](#choosing-what-shows-on-the-page): Incidents, episodes, announcements, maintenance and uptime, in one card.
- [Decide who can see it](#restricting-who-can-see-the-page): Anyone with the link, only people who sign in, or anyone with the password.
- [Archive a status page](#archiving-a-status-page): Take a page offline without deleting it.
:::

## How it works

```mermaid title="What a status page brings together"
flowchart TB
    subgraph project["Your project"]
        direction LR
        M["Monitors"]
        E["Incidents, maintenance<br/>and announcements"]
    end
    M --> R["Resources<br/>on the page"]
    R --> P["Status page"]
    E --> P
    P --> V["Visitors"]
    P --> S["Subscribers"]
```

Status pages live under **Status Pages** in the **Products** menu of the top bar, among the essentials. Everything on this page is per-status-page: a project can run as many of them as it likes — a public one for customers, a private one for an internal audience, a per-region one for a specific market.

The page shows the monitors you put on it as its resources, and incidents reach it through those monitors. [Maintenance events](/docs/scheduled-maintenance/index) and announcements reach it directly: each one names the status pages it is shown on. Visitors read the page, and subscribers are told about each change on the channels they picked.

## At a glance

- **Created with a name.** A new status page only asks for its **Name**; **Internal Description** and **Labels** wait under **More fields**. Resources, branding and domains are all configured afterwards.
- **Resources are what visitors see.** Each row on the page is a **Status Page Resource** — a monitor (or monitor group) with its own display name, tooltip and uptime options. Groups split a long page into sections and can be nested.
- **A preview URL from day one.** Every status page gets a preview link so you can look at it before a custom domain exists.
- **Visitor-facing routes are gated by settings.** Incidents, episodes, announcements and scheduled events each appear only while their switch in **What your status page shows** (on **Settings**) is on, and the subscribe page only while **Show Subscriber Page** is on.
- **Who can see it is one choice.** Anyone with the link, only people who sign in (private users, SAML SSO or OIDC), or anyone with the password — on the page's **Access** screen, with an optional IP allowlist under **More settings**.
- **Subscribers get told automatically.** Email, SMS, Slack, Microsoft Teams and webhook subscribers can all follow a page, each channel behind its own toggle.

## Key terms

The words used across OneUptime are in the [Glossary](/docs/introduction/glossary).

| Term | What it means |
| --- | --- |
| **Status page** | One public (or private) page, with its own branding, domains, resources and subscribers. The `StatusPage` model. |
| **Resource** | One row visitors see — a monitor or monitor group surfaced on the page with a display name and uptime options. |
| **Group** | A named section that holds resources. Groups nest inside other groups, and each level rolls up the status of everything beneath it. |
| **Announcement** | A message you post to one or more status pages, with a start time and an optional end time. |
| **Subscriber** | Someone (or something) following the page over email, SMS, Slack, Microsoft Teams or a webhook. |
| **Custom domain** | A domain of yours — `status.example.com` — pointed at the page with a CNAME record. OneUptime issues its SSL certificate for free and renews it. |
| **Private user** | An account that can sign in to a private status page. Separate from your OneUptime project users. |

## Creating a status page

:::steps
### Open the create form

Open **Status Pages → All Status Pages** and click **Create Status Page**.

### Name the page

In the **Create New Status Page** modal, fill in **Name** (required, at least two characters), then click **Create Status Page**. **Internal Description** and **Labels** are optional, under **More fields**. The internal description is for your team: visitors never see it.

That's the whole create form. The **Status Pages** list shows **Name**, **Description**, **Labels** and **Owners**, and can be filtered by **Status Page ID**, **Name** and **Description**.

### Open the new page

The new page opens on its **Overview** screen. Until the page has a resource, the screen starts with **Nothing on this status page yet** and **Add Monitors**, which opens a dialog right there to pick the monitors visitors see. Then come two cards: **Status Page Link**, with the link to the page itself and **Copy link**, and **Status Page Details**, where you can edit the name, description and labels you just set. Once the project has status page custom fields, a **Custom Fields** card follows them.
:::

To be walked through it instead, from the monitors the page shows to what your customers see, click **Guided setup**: on the empty **Status Pages** list, or under **How it works**. See [Publish a Status Page](/docs/guides/status-page).

A page created through the API or Terraform is held to the same plans as the settings described below. On OneUptime Cloud, creating a page with a setting your plan does not include switched on - for example private, a list hidden, custom HTML, CSS or JavaScript, email reports, SMS, Slack, Microsoft Teams or webhook subscribers, an IP allowlist - is refused with `402 Payment Required`, and the message names the plan. Each setting's plan is given with it below. Settings left at their defaults, as this form leaves them, work on every plan.

Next, in rough order of usefulness:

- Add resources so the page has something on it — see [Status Page Resources & Groups](/docs/status-pages/resources-and-groups).
- Set the page title, favicon, logo and cover, then attach a custom domain — see [Status Page Branding & Domains](/docs/status-pages/branding-and-domains).
- Decide which channels people can subscribe on — see [Subscribers & Announcements](/docs/status-pages/subscribers).
- Tune what appears on the page under **Settings**.

## Where everything lives

Once a status page is open, its own left side menu is grouped into seven sections. Use this as a map for the rest of this documentation group.

| Section | What's in it |
| --- | --- |
| **Overview** | **Overview**, **Announcements**, **Owners**. |
| **Resources** | A single **Resources** screen — groups on the left, the selected group's monitors on the right. |
| **Rules** | **Monitor Rules** — rules that add every monitor that matches to the page, now and later. **Monitor Group Rules** — the same for monitor groups, each added as one row, where the project has monitor groups turned on. |
| **Subscribers** | **Subscribers** (one page, with a tab for each channel: Email, SMS, Slack, Microsoft Teams and Webhook), **Subscriber Settings**, **Notification Logs** — what was sent to subscribers. |
| **Branding** | **Appearance** (logo, title, favicon, links, footer, colors, languages and custom HTML, CSS & JavaScript with a live preview), **Custom Domains**. |
| **Developer** | **Terraform**, **Crossplane**, **API**, **CLI**, **AI Assistants** — the page as code. |
| **Advanced** | **Access & Security** (who can see the page, private users, SAML and OIDC single sign-on, and SCIM), **Sharing & Reports** (email reports, embedded status badge and MCP), **Custom Fields**, **Settings**, **Audit Logs**, **Delete Status Page**. |

Only **Overview** and **Resources**, what the page shows, start open. Every other section starts collapsed, like the rarely used sections of every menu in OneUptime: click a section's title to show its pages. A section opens by itself whenever you are on one of its pages, such as **Settings** or **Subscribers**.

Two naming quirks worth knowing before you go looking:

- The **Resources** item is only labeled **Resources** when the project has monitor groups enabled. Otherwise it reads **Monitors**. It is the same screen either way.
- There is no separate Groups page. Groups and resources were merged, and the old `/groups` route now redirects to the resources screen.

Outside an individual page, the **Status Pages** section itself lists **All Status Pages** and **Announcements**. A collapsed **Rules** section holds **Owner Rules**, **Label Rules** and **Audit Logs**, and a collapsed **Settings** section holds **Announcement Templates**, **Subscriber Templates** and **Custom Fields**. All of them are project-wide and shared across every status page. A collapsed **Advanced** section holds **Archived**: the status pages you took offline (see [Archiving a status page](#archiving-a-status-page)).

**Label Rules** and **Owner Rules** label new status pages and give them owners. A rule takes two steps — **Match**, the conditions a status page must meet, then **Labels** (or **Owners**), what the rule adds — and its **Name** is filled in from what you pick. A new rule has to add at least one label or owner; editing one never insists, and the list marks an older rule that adds nothing **Adds nothing**. See [Label and Owner Rules](/docs/configuration/label-and-owner-rules).

## What visitors see

The public page is its own app, with a small set of routes:

- `/` — the **Overview**.
- `/incidents` and `/incidents/:id` — the incident list and a single incident.
- `/announcements` and `/announcements/:id`.
- `/scheduled-events` and `/scheduled-events/:id`.
- `/requests` — the **Requests** tab, where visitors fill in the forms the page attaches and follow up on the requests they sent. It shows only when the page attaches a form.
- `/subscribe/email`, `/subscribe/sms`, `/subscribe/slack`, `/subscribe/microsoft-teams`, `/subscribe/webhooks`.
- `/confirm-subscription/:id`, `/update-subscription/:token` and `/unsubscribe/:token` — the links in the messages subscribers get.
- `/rss` — the feed.
- `/login`, `/sso`, `/magic-link`, `/magic-link-login/:token` and `/master-password` — only relevant on a private page.

The top nav bar always shows **Overview**; the rest appear only when enabled. **Incidents**, **Announcements** and **Scheduled Maintenance** each need their toggle on; **Subscribe** needs both **Show Subscriber Page** and at least one subscriber channel enabled. A private page also gets a **Sign Out** item.

A single incident, episode, announcement or scheduled event opens only when the page would list it, whatever its history window: a private incident or episode, one hidden from status pages, a scheduled event hidden from status pages, or an announcement scheduled for later is not found by its link either.

### The overview page

The overview is the page most visitors ever see. Top to bottom it renders:

1. **Any live announcements** — announcements whose start time has passed and whose end time hasn't.
2. **An overall status banner** — a single line summarizing whether all or only some resources are affected.
3. **An overall uptime percent**, if you turned it on: at the end of the overall status banner, while every resource is operational. Off by default.
4. **The resource groups**, each with its resources, their current status, and their uptime history bars.
5. **Active Incidents**, with the active episodes: while **Show Incidents Grouped by Episode** is on, each episode is one card that holds its incidents.
6. **Scheduled Maintenance**.

A brand-new page with nothing on it shows an empty state telling you to add resources from the dashboard — which is your cue to head to the **Resources** screen.

The overview a visitor is shown is at most 15 seconds old, and anything you take off the page leaves it within a second: an incident, episode or scheduled event you hide from status pages, make private, limit to other pages or delete, an announcement you end, move to later or delete, a public note you delete, and a resource, group or monitor you remove from the page or delete. Other edits, such as a new title, show within those 15 seconds.

For what puts an incident on this page in the first place, and what takes it off again, see [Incident States & Severities](/docs/incidents/states-and-severities).

## Choosing what shows on the page

What visitors see is set in one card: **What your status page shows**, on **Status Pages → your page → Advanced → Settings**. It has a row for each list the page can show, then **Uptime History** (with the overall uptime percent and which statuses count as downtime). The "Powered by OneUptime" line has a card of its own, folded under **More settings** just under it. There is no Edit button: a switch saves the moment you flip it, a number of days when you leave its box or press Enter, and a pick from a list the moment you make it.

- **Show Incidents** (`showIncidentsOnStatusPage`) — on by default. Under it, **Show the last … days** (`showIncidentHistoryInDays`, default 14) is how far back the incident list reaches, and **Show Incident Labels** (`showIncidentLabelsOnStatusPage`) is off by default.
- **Only Show Incidents Scoped to This Page** (`onlyShowScopedIncidents`) — also in the incidents row, off by default. Turn it on and the page shows, and notifies its subscribers about, only the incidents limited to it with **Limit to these status pages**. Incidents that are not limited to any page, including the ones a monitor, Slack, Microsoft Teams, the API or AI opens on its own, never reach it until someone adds the page to them. It also decides which incidents bring their episodes onto the page, so it stays when **Show Incidents** is off. For pages that share monitors but serve different audiences, see [One Status Page per Audience](/docs/status-pages/one-status-page-per-audience).
- **Show Episodes** (`showEpisodesOnStatusPage`) — on by default, with **Show the last … days** (`showEpisodeHistoryInDays`, default 14) and **Show Episode Labels** (`showEpisodeLabelsOnStatusPage`, off by default). Episodes are their own model with their own endpoints, not a view of incidents.
- **Show Incidents Grouped by Episode** (`groupIncidentsByEpisode`) — under **Show Episodes**, on by default for a new status page, and offered while the page shows both incidents and episodes. Each episode then shows as one card: what happened, the resources its incidents affect by their names on the page, and its incidents folded under it until a visitor opens them, each with its state and opening its own page. Those incidents get no card of their own; an incident in no episode the page shows keeps its card. The card lists only the incidents the page would show on their own, never one hidden from status pages, private, limited to other pages or on a monitor the page does not list, and an episode with none of those is not listed. Off, every incident and every episode has a card of its own, so an incident in an episode shows twice. On or off, an episode's page lists those incidents, and an incident's page says which episode it is part of. A page made before this setting existed has it off, and keeps showing what it always did until you turn it on.
- **Show Related Incidents on Episodes** (`showRelatedIncidentsOnEpisodes`) — under **Show Episodes**, on by default, and offered while the page shows both incidents and episodes. On, each episode lists its individual incidents under **Related incidents** on its card, its own page and the RSS feed. Turn it off to show only the affected resources (by their status-page display names) on an episode, without listing its individual incidents; while **Show Incidents Grouped by Episode** is also on, the uptime history's day details show the episode in place of its grouped incidents too.
- **Show Announcements** (`showAnnouncementsOnStatusPage`) — on by default, with **Show the last … days** (`showAnnouncementHistoryInDays`, default 14).
- **Show Maintenance Events** (`showScheduledMaintenanceEventsOnStatusPage`) — on by default, with **Show the last … days** (`showScheduledEventHistoryInDays`, default 14) and **Show Maintenance Event Labels** (`showScheduledEventLabelsOnStatusPage`, off by default).
- **Uptime History** — everything about the page's uptime, in one row:
  - **Show the last … days** (`showUptimeHistoryInDays`) is the length of the uptime bar next to each resource. Defaults to 90 and must be between 1 and 90. Every **Show Uptime %** and **Show Status History Chart** option on a resource or group reads this number, and so does the overall uptime percent.
  - **Show Overall Uptime Percent** (`showOverallUptimePercentOnStatusPage`) — off by default. Turn it on and the overall status banner ends with one uptime percentage for the whole page, the average of its resources and groups, while everything is operational. While it is on, **Precision** (`overallUptimePercentPrecision`) picks how many decimals it shows: `99%`, `99.9%`, `99.99%` (the default) or `99.999%`. Each resource and group has its own precision.
  - **Counts as downtime** (`downtimeMonitorStatuses`) — the monitor statuses whose time counts against every uptime percentage on the page: each resource's, each group's and the overall one. Each status is a chip in its own color. Add one from the list or take one off with its **×**, and the change is saved at once. A new status page starts with every status of the project that is not operational. At least one status stays: the last one can't be taken off, because with none every uptime on the page would read 100%.

**A list that is off** is gone from the page, with its item in the nav bar if it has one; its public endpoint refuses, and the page's subscribers are not notified about that kind of event. Its row then shows only its switch: how far back a hidden list goes, and whether it shows labels, change nothing.

**Powered by OneUptime**, folded under **More settings** below this card, has one switch: **Show Powered By OneUptime Branding**, on by default, so the visitor footer reads "Powered by OneUptime". Turn it off to hide the line; it saves at once. The column stores it the other way round, as `hidePoweredByOneUptimeBranding`. On OneUptime Cloud, hiding the line needs **Scale**; below it, the card says when a page still hides the line, with a button that shows it again. Self-hosted, hiding the line is part of the Enterprise Edition: on the Community Edition every status page shows it.

**Service Hours**, folded under **More settings** too, sets which hours the page's uptime is measured in: around the clock, or only the hours you serve your customers. It can be changed on every plan. See [Uptime percentages and history charts](/docs/status-pages/resources-and-groups#uptime-percentages-and-history-charts).

**Plans.** On OneUptime Cloud, a setting your plan cannot change shows the plan it needs beside it. The four list switches, the three labels switches and the episodes' history need **Growth**; showing the overall uptime percent needs **Scale**. The other history windows, **Uptime History**, **Precision**, **Counts as downtime**, **Only Show Incidents Scoped to This Page**, **Show Incidents Grouped by Episode** and **Show Related Incidents on Episodes** can be changed on every plan, and each saves on its own: a page whose overall uptime percent is already on can change its precision on any plan. Putting a setting back the way a new page has it — showing a list again, hiding labels or the overall uptime percent, the episodes' history back to 14 days — works on every plan, so nothing a trial changed stays that way for want of a plan: the switch says it can still go back, and which plan it takes to change it again.

Whether the page shows a **Subscribe** item (**Show Subscriber Page**, `showSubscriberPageOnStatusPage`, on by default), and which channels visitors can subscribe by, are not set on this screen: both are in the **Channels** card on **Subscribers → Subscriber Settings** (see [Subscription channels](/docs/status-pages/subscribers#subscription-channels)).

Below the card are **Export Status Page as JSON**, which downloads the status page's own settings as a file you can import again, and **Archive status page** (see [Archiving a status page](#archiving-a-status-page)). The overall uptime percent and the downtime statuses used to be two cards of their own here, each behind an **Edit** button; they are rows of the card now.

**Where the colors are.** The uptime bar colors are not here — the **Default Bar Color** and the bar-color rules are under **More settings** on **Status Pages → your page → Branding → Appearance**. The page's **Theme** (light, dark, or as each visitor's device is set) is a card near the top of that same page. There is no brand-color setting; anything beyond those controls is done with **Custom CSS**.

## Previewing before you go live

The **Overview** screen of every status page carries a **Status Page Link** card with every address the page answers at: its custom domains first, then its address on OneUptime, each with **Copy link** beside it. A custom domain that is not live yet is marked **Not live yet**, with why, and with **DNS Setup** when something is left to do. When visitors have to sign in or enter a password, the card says so. Use the OneUptime address while you're still adding resources and before any custom domain is live.

Behind the scenes, every public route has a preview twin under `/status-page/{statusPageId}/...` — a preview overview, a preview incident list, a preview subscribe page, and so on. That means a URL or screenshot taken from the dashboard preview will not match what a customer sees once a custom domain is attached, so double-check any link you paste into a runbook or an email.

While a page has nothing on it, its visitors read **Nothing to show yet**. In the preview, a note under it says "Visitors see this until you add resources." with **Add resources in the Dashboard**, which opens the page's **Resources** in the Dashboard, in whichever of your projects the page is in.

## Restricting who can see the page

Not every status page is for the public. Who can see a page is one choice, the first card on **Status Pages → your page → Advanced → Access & Security** (on the **Access** tab), **Who can see this status page**:

- **Anyone with the link** — the page is public. Every new status page starts here.
- **Only people who sign in** — visitors land on `/login` and sign in as a private user, or with your SSO or OIDC provider (see below). Under the choice, the card lists the sign-in set up for the page — how many private users it has, and whether SSO and OIDC are on, each linking to its screen — and, while it is the choice, says so when nobody can sign in yet.
- **Anyone with the password** — visitors land on `/master-password` and unlock the page with one password you share with them. Nobody needs an account. Picking it asks for the password in the same dialog when the page has none; when it has one, you can keep it or type a new one. Afterwards **Change Password** under the choice replaces it. The password is stored as a hash and can't be shown again, and people who entered the old one can keep viewing the page for up to 7 days.

Picking a choice asks you to confirm, saying what changes for visitors, and saves at once. There is no Edit button.

**Images.** An image in what the page shows — a public note, an announcement, a description — is opened by its own long, unguessable address, which works without signing in, so that the emails your subscribers get can show it too. The page itself still asks for the sign-in or the password.

**What it stores.** The choice is three columns, which the API and Terraform read and write as before: `isPublicStatusPage`, `enableMasterPassword` and `masterPassword`. Visitors are asked for the password only on a page that is not public, with `enableMasterPassword` on and a password set; a private page with the switch on but no password is a sign-in page. Picking **Anyone with the link** also turns `enableMasterPassword` off, since a public page never asks for it. The **Access** screen writes only the columns a choice changes.

**Plans.** On OneUptime Cloud, making a page private needs the **Growth** plan: on a lower plan the two private choices show the plan they need and can't be picked. Making it public again — **Anyone with the link** — works on every plan, so a page left private when a trial ended, or after a move to a lower plan, can always be opened up; the dialog says that making it private again needs **Growth**. Moving between **Only people who sign in** and **Anyone with the password** works on every plan, and so does **Change Password**.

### Private users

Add the people who may sign in on **Status Pages → your page → Advanced → Access & Security** (on the **Private Users** tab). There's an **Add in Bulk** action — paste a list of email addresses and each one gets an invitation email. Private users have their own forgot-password and reset-password flow, separate from your OneUptime project accounts. A new password signs them out on every device, and any sign-in link or reset link already sent stops working.

**Private users, single sign-on and SCIM do nothing on a public page.** While **Anyone with the link** is the choice, every visitor sees the page without signing in. The **Private Users**, **Single Sign-On** and **SCIM** screens each say so at the top, "This status page is public, so these settings do nothing until you make it private.", with **Change access**, which opens **Access**. What they hold is folded under **Set Up Before Making It Private**: open it to add people or a provider before the page goes private, so nobody is locked out when it does.

**Private users and the password don't stack.** While **Anyone with the password** is the choice, private users can't sign in — they enter the password too — and the **Private Users** screen says so, with a link back to **Access**.

**Sign-in links.** On a page visitors sign in to, the sign-in page also offers **Email me a sign-in link**: a private user enters their email address and is sent a link that signs them in without their password. The link works once, for 15 minutes, and asking for another replaces it. It opens a page where they press **Sign In**, so mail filters that open every link to scan it can't use it up first. The page answers the same whether or not the address is one of its private users, so asking tells nobody who can sign in. Links are on for every page; to keep private users on their passwords, turn off **Sign-In Links** under **More settings** on **Private Users** (people already signed in with a link stay signed in). They are never offered while **Require SSO to Sign In** is on or **Anyone with the password** is the choice.

### SSO and OIDC

For a private page tied to your identity provider, open **Status Pages → your page → Advanced → Access & Security** (on the **Single Sign-On** tab, `{id}/sso`). It has a tab for each protocol. The **SAML** tab configures SAML: **Add SSO Provider** asks for the sign-on URL, issuer and x509 certificate, and the signature and digest methods are filled in under **More fields**. The **OIDC** tab (`{id}/sso?protocol=oidc`) configures OpenID Connect: **Add OIDC Provider** asks for the issuer, client ID and secret, and the discovery URL, scopes and claim names are filled in under **More fields**. Once a page has a provider, the **Test Sign-In** card under the list links to the page's sign-in, to try it. **SCIM** provisions private users from the IdP automatically. On OneUptime Cloud all three need the Scale plan or above. On a self-hosted installation, SSO and OIDC are part of every edition, and SCIM needs the [Enterprise Edition](/docs/self-hosted/enterprise).

Turning a status page's SSO or OIDC provider off, or deleting it, signs out the private users it signed in: their sessions end at their next request, and turning the provider on again does not bring them back - they sign in with it again. A new certificate or client secret, other URLs or a new name keep everyone signed in. On a page that requires SSO, turning off its last provider leaves nobody able to sign in until you turn one on again or turn **Require SSO to Sign In** off; to move to another provider, set up and test the new one before you turn the old one off.

Under the providers, the **SSO Settings** card holds the **Require SSO to Sign In** switch (`requireSsoForLogin`, off by default), which saves the moment you flip it. Turning it on asks first, because from then on private users can't sign in with an email and password: only people your SSO or OIDC provider lets in can see the page. Try the link on the **Test Sign-In** card above it before you turn it on. It matters only while **Only people who sign in** is the choice, and the **Access** screen lists it as **SSO required** under that choice. While it is on, a private user signed in with an email and password is signed out at their next request too: only sessions an SSO or OIDC provider signed in count. On OneUptime Cloud, turning it on needs the **Scale** plan, and turning it off works on every plan. A page that still requires SSO after a Scale trial ends, or after a move to a lower plan, keeps requiring it until someone turns it off: its **Single Sign-On** page shows the switch under the plan's upsell for that, on both tabs.

**SSO** and **OIDC** used to be two entries in the menu. The old OIDC address, `{id}/oidc`, opens the **OIDC** tab.

### Reader sessions

How long a private user stays signed in is the **Reader Sessions** card on **Access**, folded under **More settings**: **Sign readers out after**, one pick that saves the moment you make it. With **No limit**, where every page starts, a reader stays signed in for as long as they open the page at least once every 30 days. With a length, from 1 hour to 30 days, every reader signs in again that long after they signed in, however active they have been. With SSO or OIDC that takes them back to your identity provider, which decides afresh, so someone you removed or changed there is out within that time. A new length applies to the readers signed in now too.

The length is the `privateUserSessionLengthInHours` column, in hours from 1 to 8760, which the API and Terraform read and write; a length set there that the list does not offer shows as itself. On OneUptime Cloud, setting a length needs the **Scale** plan, and **No limit** works on every plan. Self-hosted, setting a length is part of the Enterprise Edition: on the Community Edition, a length already set keeps applying and can only be removed.

### IP allowlist

Under **More settings** on **Access**, the **IP Allowlist** section (the `ipWhitelist` column) limits a page to known networks. It applies whoever the page is open to: a visitor from any other address is refused, even with the password or a private user account. Enter one entry per line — an IPv4 or IPv6 address, or an IPv4 range such as `10.0.0.0/8`; a line that is neither is refused when you save. Leave it empty to let every address in. While the list is in force, the folded **More settings** header shows **IP Allowlist** with the number of entries it holds. On OneUptime Cloud, changing it needs the **Scale** plan; emptying it works on every plan. Self-hosted, changing it is part of the Enterprise Edition: on the Community Edition, a list already set keeps applying and can only be removed.

## The embeddable badge and the RSS feed

Three ways to surface status somewhere other than the page itself.

**Embedded status badge.** On **Status Pages → your page → Advanced → Sharing & Reports** (on the **Embedded Status** tab), turn on **Enable Embedded Status Badge** (`enableEmbeddedOverallStatus`, off by default). On OneUptime Cloud, the badge needs the **Growth** plan or above. The first time you turn it on, the badge gets its token (`embeddedOverallStatusToken`), and the **Embed the Badge** card shows the badge, served from `/api/status-page/badge/<status-page-id>?token=<token>`, with its **HTML** and **Markdown, linked to the status page** to copy, so you can drop the current overall status into your docs, your app's footer or a marketing page. The Markdown links to the page's first live custom domain, one with a certificate you uploaded included, or to its address on OneUptime while none is live. The token waits on the **Security Token** card under **More settings**, with **Regenerate Token** for when the link was shared too widely.

**RSS feed.** Every status page serves `/rss` — a feed titled "{page title} Updates", with the page's **Page Title** from **Branding → Appearance**, or its name when it has none, and whose items are prefixed `Incident: `, `Announcement: ` and `Scheduled Maintenance: `. Each item is dated as the page dates it: an incident by when it was declared, an announcement by when it went up, and a maintenance event by when it starts, its description opening with its window. Its incidents are laid out as the page lays them out: an episode is an item too, prefixed `Incident: ` like any incident; while the page shows incidents too, its description ends with the incidents it holds, and while it groups incidents by episode, those get no item of their own. Handy for people who would rather pipe your updates into a reader or a chat bot than subscribe by email.

**Maintenance calendar.** Every status page also serves `/maintenance.ics`: the scheduled maintenance it shows, as a calendar that Google Calendar, Apple Calendar or Outlook can subscribe to. Visitors add it with **Subscribe to calendar** on the page's **Scheduled Maintenance** page, and a single event with **Add to calendar** on the event's own page. A private page's calendar is empty, since a calendar app cannot sign in. See [Maintenance Calendar](/docs/scheduled-maintenance/calendar#a-status-pages-calendar).

If you'd rather pull the data yourself, the status page is backed by public read endpoints for the overview, incidents, maintenance events, announcements and episodes — see [Public API](/docs/status-pages/public-api).

## Archiving a status page

Archive a status page to take it offline without deleting it. An archived status page:

- **Is offline.** Its URL, its custom domains, its embedded badge, its public API and its MCP server all answer as if the page did not exist ("Status Page not found"), so a visitor cannot tell an archived page from one that was never there. The dashboard preview link stops working too.
- **Sends nothing to its subscribers.** No incident, episode, maintenance or announcement notifications, no reports, and no subscription confirmations. Nobody can subscribe to it.
- **Leaves the Status Pages list.** Find it under **Status Pages → Advanced → Archived**.
- **Keeps everything.** Its resources, groups, branding, domains, private users and subscribers are kept, so unarchiving puts the page back online exactly as it was.

To archive one status page, open it and go to **Advanced → Settings → Archive status page**. To archive several, select them in the **Status Pages** list and choose **Archive**. To bring one back, open **Status Pages → Advanced → Archived**, select it and choose **Unarchive**, or open it and click **Unarchive** on the banner at the top of its pages.

A status page's **Overview** has a **Showing now** card: the open incidents and the maintenance coming up or in progress that visitors see on it right now. Archiving or deleting the page, on its own pages or from the list, says first what visitors would stop seeing.

## Next steps

:::cards
- [Status Page Resources & Groups](/docs/status-pages/resources-and-groups): Put monitors on the page and organize them into sections.
- [Status Page Branding & Domains](/docs/status-pages/branding-and-domains): Your logo and colors, and the page on your own domain.
- [Subscribers & Announcements](/docs/status-pages/subscribers): The five subscriber channels, and posting announcements.
- [One Status Page per Audience](/docs/status-pages/one-status-page-per-audience): A page per client, site or region, and which of them hear about each incident.
:::
