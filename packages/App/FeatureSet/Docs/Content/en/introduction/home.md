# Home Page & Shortcuts

Home is the first page you see in a project. It tells you at a glance whether anything needs you right now, and walks a new project through its first setup. This page explains what Home shows, how to find any product, page or action in the dashboard, and the keyboard shortcuts that save you trips through menus.

:::cards
- [What Home shows](#what-home-shows): Whether anything is wrong, what needs you, what the project holds and every product.
- [Finding your way around](#finding-your-way-around): The Products menu and the bars at the top of every page.
- [Searching](#searching-for-a-page-a-setting-or-an-action): Find any page, setting or action by typing its name.
- [Keyboard shortcuts](#keyboard-shortcuts): Go to Home, Monitors or Incidents with two keys.
:::

## What Home shows

Open **Home** in the bar at the top, or press `g` then `h` from anywhere. Home is the overview of your project, one page with no side menu. From top to bottom, it shows:

1. A search box, with **Declare Incident** and **Create** beside it.
2. One strip that says whether anything is wrong, with five numbers that count what needs attention.
3. **Welcome to OneUptime 👋**, a checklist for a new project, until it is done, then **More to set up** while anything is left.
4. **Needs attention**, every problem that is open right now, by name.
5. **Your project**, what the project is made of, and **Upcoming maintenance** when any is scheduled.
6. **Explore OneUptime**, every product, one category at a time.

While a new project's **Welcome to OneUptime 👋** checklist shows, it is all of Home, so the first thing you meet is what to do first. An open incident, or anything else that needs someone, still shows above it. Hide the checklist, or finish it, and the rest of Home comes back.

### Search and create

The search box opens Search, the same as `Mod` + `K`: type the name of any page, monitor, incident, alert, status page or on-call policy. See [Searching](#searching-for-a-page-a-setting-or-an-action). **Declare Incident** opens the form that declares an incident. **Create** offers **Create Monitor**, **Schedule Maintenance** and **Create Announcement**. Each one is shown only to people who are allowed to use it.

### The headline

The strip at the top says in words how things are. The most urgent thing that is open decides, and gives the strip its color:

| When | Home says |
| --- | --- |
| An incident is open | **Your users are affected**, in red |
| No incident is open, but there are open alerts, monitors that are not operational or SLOs at risk | **Something needs attention**, in amber |
| Nothing is wrong and maintenance is in progress | **Maintenance is in progress** |
| Monitors are running and nothing is open | **All systems operational** |
| The project has no monitors yet | **Nothing is being monitored yet** |

Beside it, Home says when it last read the project, and **Refresh** reads it again. Home also follows what it counts as it changes: when an incident, alert, monitor, maintenance event or SLO is created, changed or deleted, the line, the numbers, **Needs attention** and **Upcoming maintenance** catch up without a refresh, within seconds of a change and no more than half a minute behind while changes keep coming. How many monitors and SLOs the project has catches up within five minutes, and at once for the first one. When you come back to a Home tab after a minute or more, it refreshes by itself.

While nothing is monitored yet, the line ends on **Create your first monitor**, which opens the guided setup **Know when my website or API is down**, unless the welcome checklist under it offers that step already. Only people who are allowed to create monitors see it.

### The five numbers

Beside the headline, each number counts something and opens the list behind it, in the product it belongs to. A number above zero is in color, and a zero is gray.

| Number | What it counts | Opens |
| --- | --- | --- |
| **Active incidents** | Incidents that are not resolved | **Incidents → Active Incidents** |
| **Active alerts** | Alerts that are not resolved | **Alerts → Active Alerts** |
| **Not operational monitors** | Monitors whose status is not an operational one. Archived monitors, and monitors with monitoring turned off, are left out. | **Monitors → Not Operational** |
| **Ongoing maintenance** | Maintenance events in progress | **Scheduled Maintenance → Ongoing Maintenance Events** |
| **SLOs at risk** | Turned-on SLOs that are at risk or have used up their error budget | **SLOs** |

While any SLO is at risk, **SLOs at risk** opens the **SLOs** list filtered to those SLOs. A project with no monitors yet sees **No monitors yet**, and one with no SLOs sees **No SLOs yet**: an empty project is not the same as a healthy one. Those two then open the **Monitors** and **SLOs** lists, where you create one.

### Filtering Home by owner

When several teams share a project, the **Owner** chip above the headline narrows Home to the work of the people and teams you pick. It is the same chip as on the lists of incidents, alerts, monitors, scheduled maintenance and SLOs, and it matches the same way: what any of them owns, what none of them owns, what nobody owns, or what anyone owns. Ownership is direct: a team's records are the ones the team owns, not the ones only its members own. **Me** and **My teams** come first in it, as on every list: pick **My teams** to see what the teams you are a member of own. A link keeps them as they are, so whoever opens it sees their own.

While Home is filtered, the headline, the five numbers, **Needs attention** and **Upcoming maintenance** count only what matches, and the line under the headline says so. They still update as things change, including when someone adds an owner to an incident or alert, or removes one. Each number and **View all** opens its list with the same **Owner** chip set, so the list shows what Home counted. When nothing open matches, the headline says **Nothing open matches the owner filter**. **Your project** and **Explore OneUptime** stay the whole project's, and so do the counts of monitors and SLOs that tell an empty project from a healthy one. Security cases, playbook runs, data issues, exceptions and AI insights have no owners, so **Needs attention** leaves them out while Home is filtered, and **Setup** too. The filter never shows you more than you could see before: a private incident still shows only to the people who may see it.

The filter is kept in the page's address: bookmark or share a filtered Home, or open a list from it and go back, and Home is still filtered. Home also remembers it for you, so it is still set the next time you open Home. **Clear all** shows the whole project again. The chip is offered to people who may see who owns incidents, alerts, monitors, scheduled maintenance and SLOs. For anyone else, Home has no chip, and a link to a filtered Home shows the whole project.

### The welcome checklist

The first time a Project Owner or Project Admin opens Home in a new project, the card greets them by their first name and asks **What do you want to do first?** Pick one or more goals, such as **Know when my website or API is down**, and click **Continue**: the checklist then holds the steps those goals need. While you pick, it says how many steps that is and about how long they take. **Just looking around** takes you straight to the rest of Home instead, and leaves a line to show the checklist again. To answer again later, click **Change** on the checklist. A project that already has monitors, telemetry or on-call in use is not asked.

Each step ticks itself off when the thing works, not when a record exists, and everyone setting up the project sees the same list, on every device:

| Step | Done when | Opens |
| --- | --- | --- |
| **Import from your current tool** | An import from another tool finishes. | **Import from another tool** |
| **Create your first monitor** | Its first check comes in. | The guided setup **Know when my website or API is down**, or the **Monitors** list for someone who may not create monitors. |
| **Connect a server or cluster** | Its first metrics arrive. | The guided setup **Connect your servers, Kubernetes or cloud** |
| **Send your first logs, metrics or traces** | The project's first logs, metrics, traces, exceptions or profiles arrive. | The guided setup **Send logs, metrics and traces, then get alerted** |
| **Set up an on-call policy** | A test page is acknowledged, a page reaches someone, or an on-call rule or a monitor runs a policy that can reach someone. | The guided setup **Page the right person when something breaks** |
| **Publish a status page** | A status page shows a monitor. | The guided setup **Publish a status page**, or the **Status Pages** list for someone who may not create status pages. |
| **Invite your team** | Someone accepts your invitation. | **Users** |

The step to do first is marked **Next step**. On OneUptime Cloud's Free plan, which has one person, **Invite your team** says it needs the Growth plan, and opens **Billing**. On a self-hosted server that is not set up yet, its admins see the server's own card above the checklist instead, with **Finish setup**, which opens the Admin Dashboard.

Each step says about how long it takes, the checklist says about how long is left, and the next step has a **Start** button of its own.

A step whose record exists but does not work yet says why under it, in the words of **Setup Health**: a status page that shows no monitor, a monitor nothing checks, an on-call policy that nothing runs or that reaches nobody, an invitation nobody accepted. The step then opens the page that fixes it, and when it is next, its button names the fix, such as **Add Monitors**.

Once **Set up an on-call policy** is ticked, and while only email can page you, **Get paged by SMS or phone call** stays under it: it opens the guided setup **Page the right person when something breaks**, to add your phone or the mobile app. Only people who may create on-call policies see it.

A guided setup does the whole job on one page, a step at a time, and ends with what it set up and what to do next. To open one again later, search for its name.

Beside its steps, a guided setup lists what it sets up, ticked off as you go, and says about how long it takes.

Under the steps, a line opens **How OneUptime works**: everything OneUptime does, and how it fits together.

```mermaid title="When the welcome checklist shows"
flowchart TB
    open["Home opens"] --> answered{"Goals chosen<br/>or skipped?"}
    answered -->|No| question["What do you want<br/>to do first?"]
    answered -->|Yes| hidden{"Hidden<br/>by you?"}
    hidden -->|Yes| line["A line to<br/>show it again"]
    hidden -->|No| done{"Every step<br/>done?"}
    done -->|Yes| gone["More to set up,<br/>while anything is left"]
    done -->|No| shown["The checklist, with<br/>the steps left to do"]
```

The checklist goes away for everyone once every step is done. To hide it sooner, click **Hide**: it is hidden for you alone, on every device, and a line stays with **Show it** and **How OneUptime works**. People invited to the project as members do not see the checklist. **How OneUptime works** stays one click away, in any project: open it from **Help**, or with the button beside **Explore OneUptime**.

Once the checklist is done, **More to set up** takes its place under the headline, as a card among the others: the core steps your goals did not bring, such as a status page and your team, each until it works, with **Get paged by SMS or phone call** first while only email can page you. Its **Hide** takes it away for you, with no line left behind.

**How OneUptime works** opens on **How it fits together**: the four steps a problem moves through, **Detect**, **Respond**, **Communicate** and **Improve**, each with the products that do it. Then come the categories of the **Products** menu, each listing its products and what each is for: pick one, or move on with the arrow keys or **Next**. Click a product to open it. Products your project hides are left out.

### Needs attention

**Needs attention** lists, by name, what the numbers count: the open incidents, the open alerts, the monitors that are not operational, the SLOs at risk and the maintenance in progress, the most urgent first. For the products your project uses, it also lists the open security cases, the playbook runs waiting for approval, the open data security and data observability issues, the unresolved exceptions and the new AI insights. Each row shows its severity or status, says when an incident or alert started and when maintenance ends, and opens the record. Each kind shows up to five, with **View all** for the rest, which opens the same list as its number. When nothing is open, it says **Nothing needs your attention**.

What nobody has acknowledged yet comes first among the incidents and the alerts, in bold, like mail nobody has read. Once somebody picks it up, its row turns quiet. The rows of incidents, alerts, monitors, SLOs and maintenance also say who owns them, or **No owner**. **Yours** marks what is yours to look at: you or one of your teams owns it, you hold a role on it, or you are on duty for an on-call policy it pages.

### Setup health

When something in the project's setup would stop people from being told, **Needs attention** ends with **Setup**: how many things need a look. It opens **Setup Health**, which starts with one line in the colour of the worst finding: how many problems would stop people from being told, how many things are worth fixing, or **Nothing to fix**. Under it, the page lists what is misconfigured, worst first, under **Pages Will Not Arrive**, **Worth Fixing** and **Suggestions**: a monitor that pages nobody, an on-call policy nothing runs, a responder who can't be paged, SMS switched off, a schedule with nobody on call, a status page that shows no monitor, a custom domain whose SSL certificate couldn't be issued, an ingestion key no data has arrived with. Each finding says what is wrong in one sentence, with your monitors', policies' and people's names in bold, the monitors or policies it **Affects**, and right under it the button that opens its fix. Two can be fixed right there, once a dialog has said exactly what will change: **Turn On SMS** (or phone calls, WhatsApp or Telegram), for whoever may switch it on, and **Create On-Call Rule**, which pages the on-call policy you pick for a monitor that paged nobody. A monitor's findings are the breaks its **When this goes down** card names, and an on-call policy that nothing runs, or a custom domain that doesn't open its status page, says so at the top of the policy's or the status page's own page too. Each owner the card says no Created email reaches is a finding too, worth fixing, with the same page to put it right. A project's own Twilio configuration or mail server whose messages fail is a finding that pages will not arrive, with since when it fails and, for Project Owners and Project Admins, what Twilio or the mail server said under **Details**: **Open Twilio Config** or **Open Custom SMTP Configs** opens its table. A Slack or Microsoft Teams connection that refuses OneUptime's posts, such as an app uninstalled from Slack, is a finding that pages will not arrive, and a notification rule whose channel refuses its posts, such as an archived channel, is worth fixing: each says since when and, for whoever may read the connection or the rule, what Slack or Microsoft Teams said under **Details**. **Connect Again** opens the workspace's page, and **Open Notification Rules** the project's notification rules. A host, Kubernetes cluster or Docker host that reports to OneUptime while no monitor alerts on it is a suggestion of its own: **Add Monitors** opens its **Recommendations**, where its recommended monitors are made for it, or for every one of its kind at once. A finding your team leaves as it is on purpose can be dismissed with a reason, for everyone, and restored from **Dismissed**. Search finds the page as **Setup Health**, and Ask AI answers "is my setup OK?" from it.

### Your project

**Your project** counts the project's **Monitors**, **Status Pages**, **On-Call Policies**, **SLOs**, **Services**, **Dashboards** and **Workflows**, leaving archived ones out. Each row opens its list. A kind the project has none of says **Set up** instead of a number.

**Upcoming maintenance** lists the next three scheduled maintenance windows, the soonest first. It is left out when nothing is scheduled.

### Explore OneUptime

**Explore OneUptime** shows the products of the **Products** menu one category at a time, starting with the essentials. Each product says what it is for and opens it when you click it. The products your project hides are under its last tab, **More products**, with a note that they still work.

## Finding your way around

Everything in OneUptime is under **Products** in the top bar. The menu lists its groups as the rows of one list, and always opens with the first of them, the essentials, open: Monitors, Incidents, Alerts, On-Call, Status Pages, Scheduled Maintenance and SLOs. Every other group (Observability, Security, AI & Code, Resources, Infrastructure, Cloud, Dashboards & Automation and Settings) is folded into a row of the same list. Each row names the products the group holds and says how many. Click a row to open it or fold it, or move to it with the arrow keys and press **Enter**.

- **Search finds everything.** Type in the menu's search box to find any product by its name, by what it does, or by a familiar word such as `k8s` or `RUM`. Search looks inside the folded groups too.
- **You start where you are.** The group of the page you are on opens by itself, and the products you opened recently are listed at the top.
- **Your choices stay.** The menu remembers, on your browser, which of the other groups you opened or folded. The essentials are open again each time you open the menu, even if you folded them.
- **On a phone**, the menu button lists the products the same way: the essentials open at the top, and every other group as one row that opens on a tap.
- **Products the project does not use.** A Project Owner or Project Admin can hide them on **Project Settings → Basic → Products**. A hidden product moves under **More products**, the last row of the menu: Search still finds it, its pages keep working and its data keeps arriving. When one starts receiving data, Home says so to the people who can show it again.
- **Pins.** Keep a product in the top bar, beside **Home** and **Products**: press the pin on its card in the menu, or **Pin** beside its page's title. You can pin five, and they follow you to every browser. On a phone, your pins come first in the menu.
- **What is in use.** In each group but the essentials and Settings, the products your project uses come first, and one you have not set up yet says **Not set up**. On OneUptime Cloud, a product your plan does not include names the plan that does.

### The bars at the top

Two bars run across the top of every page.

| Where | What is there |
| --- | --- |
| Top left | The project picker: switch to another of your projects, or create a new one. |
| Top right | **Search** and **Ask AI**, **On duty** while you are on call, the notification bell with [what waits for you](#what-the-bell-counts), **Help**, and your picture, which opens your [account](/docs/introduction/your-account) menu. |
| Below them | **Home** and **Products** on the left, **User Settings** on the right: how OneUptime reaches you in this project. |

**Help** starts with what helps you learn: the **Quickstart**, **How OneUptime works**, the **Glossary** and these docs (**Documentation**). Under them are the **Keyboard shortcuts** list and support by email and on Slack. On a tablet or in a narrow window, **Ask AI** is left out to save room: it is among the actions in **Search**. On a phone, **Search** and **Help** move to the top of the menu button's list, **Help** right under **Search**; the bell and your picture stay.

A word with a dotted line under it, such as **Probes** on a new monitor's form, says what it means when you point at it, tab to it or tap it. Its **Read more** opens the word in the [Glossary](/docs/introduction/glossary).

### What the bell counts

The bell counts the incidents, alerts and episodes nobody has acknowledged yet, in every project you belong to, and tells yours from everybody else's.

| On the bell | What it means |
| --- | --- |
| A red number | This many wait for you: you or one of your teams owns them or the episode they are in, you hold an [incident role](/docs/incidents/settings#incident-roles) on them, or you are on duty for an on-call policy they page. One that nobody owns and that pages nobody waits for everyone, so it is in your number too. |
| A dot | Nothing waits for you, but others have something to acknowledge, or a product you use has open work. |
| Nothing | Nothing is left to acknowledge. |

Press the bell for what is behind the number: **Waiting for you**, then **Waiting for others**. Each line opens the list of exactly what it counted, across your projects: **Active Incidents**, **Active Alerts** or the list of their episodes. There, **All**, **Not acknowledged**, **Waiting for you** and **Waiting for others** are one click apart. What somebody acknowledges leaves the bell within seconds, and stays on its list until it is resolved.

The bell also holds your pending invitations and, under **In this project**, the open work of the products you use, such as unresolved exceptions. None of these is in the red number.

### Pages and lists

Over every page's title, a trail such as *Project › Docker › Settings › Owner Rules* says where the page is. Each step before the last opens its page.

- **Lists keep themselves current.** When an incident, alert, monitor or maintenance event is created, changed or deleted anywhere, the lists of incidents, alerts, episodes, monitors and maintenance events show it within seconds, without a refresh, and so do the counts beside them in the side menus. The bell's counts, and the **Active Incidents**, **Active Alerts**, **Active Incident Episodes** and **Active Alert Episodes** lists, follow every project you belong to, not only the one that is open. While you are in the middle of something on a list, such as rows ticked or a dialog open, it waits, and catches up when you are done.
- **On a phone, the filter chips fold away** behind **Filter**, so the list starts higher up. The chips you set stay in sight, with **Clear all**. Press **Filter** to see every chip, and again to fold them.
- **Lists remember your filters.** Home, and the lists of incidents, alerts, their episodes, monitors, on-call policies, on-call schedules and incoming call policies, open with the filters you last set on them, in each project its own. The chips show what is set, and **Clear all** clears it for the next time too. A link that sets filters of its own shows those, and leaves yours as they were. They are kept in this browser until you sign out. A search is not remembered.
- **Me** and **My teams** come first in the **Owner** filter of every list with owners, such as incidents, alerts, monitors and on-call policies: **Me** finds what you own, and **My teams** what the teams you are a member of own. A link or a saved view keeps them as they are, so whoever opens it sees their own, and **My teams** follows you as you join and leave teams. While you are in no team, **My teams** is not offered.
- **Columns**, in a list's **⋯** menu, picks the columns the list shows and their order, and keeps them for you in this browser. A Project Owner or a Project Admin can tick **Show these columns to everyone in this project** there too: anyone who hasn't picked their own columns for that list sees them, and **Reset to project default** takes your own back to them.
- **Compact rows**, in the same menu, draws every list's rows shorter, so a long list shows about a fifth more of them. It is kept in this browser.
- **Created By** and **Created** say who created each record of a list, and when. They are two more columns under **Columns**, off until you switch them on, in every list of things people create, such as monitors, status pages and workflows. **Created By** names the person, the API key or the workflow, or **OneUptime** for what it added by itself. A list with a **Filter** button filters by **Created By** too, even for someone who has left the project.
- **On a phone, or in a card too narrow for its rows, a list is drawn as cards, one per row.** The band over them says the order they are in, such as **Sorted by Name**: press it to pick the column to sort by, and **Ascending** or **Descending**.
- **An incident's pages lead with its number.** Its heading, its step in the trail and the browser tab read `INC-42 Checkout is down`, and so do the dialogs that name it, so incidents that share a title are told apart. Alerts, maintenance events and episodes do the same.

## Searching for a page, a setting or an action

Press **Cmd+K** (Mac) or **Ctrl+K** (Windows and Linux), or click the search icon in the top bar, and start typing. Search finds:

- **Every page in the menus**, by the name the menu gives it: API Keys, Delete Project, On-Call Schedules, Incident Severity, your own Notification Methods. Each result says where it lives, such as *Project Settings › Advanced*, so pages that share a name (Custom Fields in Incidents, Alerts and Monitors) are easy to tell apart.
- **The settings on a page**, by the name their card or switch shows: *Require SSO to Sign In* finds SSO, and *Custom SMTP Configs* finds Notification Channels. Type the name in English or in your language.
- **Actions**, by what you want to do: Declare Incident, Create Monitor, or Delete Project, which opens the Danger Zone. Create Status Page, Create On-Call Policy, Create On-Call Schedule, Create Dashboard, Create Workflow and Invite User open the form on their list. An action that changes something is offered only to people allowed to do it.
- **Your monitors, incidents, alerts, status pages and on-call policies**, by name, and incidents and alerts by number too, such as `INC-42`. Each incident and alert result starts with its number, so two of one title are told apart.
- **The people in your project**, by name or email, listed under Users: each opens that person's page. You find the people the Users page shows you.
- **A record's own pages**: on a status page, typing *sso* opens that status page's Single Sign-On. Anywhere else, add the record's name or what it is: *status page sso*, or *acme subscribers* for the Subscribers of a status page named Acme. Only records you can see are offered, and a renamed page is still found by its old name, such as *advanced settings*.
- **The docs**, in a *Documentation* group under everything else: the pages and sections whose words match what you typed, in your language, even with a typo. Each opens in a new tab, so you keep your place.

Search reads what you type the way you mean it:

- Case, accents, spaces and hyphens do not matter: *on-call*, *on call* and *oncall* find the same pages, and words can come in any order.
- It knows other words for many pages: *pager* or *escalation* for On-Call Policies, *rota* for On-Call Schedules, *2fa* for two-factor authentication, *remove project* for Delete Project.
- Add the product's name to narrow a search down: *incident custom fields* finds the Custom Fields page of Incidents.
- A small typo, such as *incidnet*, still finds what you meant when nothing matches as typed.

With the search box empty, Search lists the pages you opened recently, the actions, and the products.

## Keyboard shortcuts

Press `?` anywhere in the dashboard to see every shortcut, or open **Help** and choose **Keyboard shortcuts**. On a Mac, `Mod` is the Command key; on Windows and Linux, it is Ctrl.

| Keys | What it does |
| --- | --- |
| `Mod` + `K` | Open the command palette: search for any page, setting or action. |
| `Mod` + `I` | Ask AI about what you are looking at. |
| `/` | Search the list on this page. |
| `?` | Show the keyboard shortcuts. |
| `Esc` | Close a dialog or panel. |

### Go to a product

Press `g`, then a letter, to go straight to a product. Press the letter within 1.5 seconds of `g`.

| Keys | Goes to |
| --- | --- |
| `g` then `h` | Home |
| `g` then `m` | Monitors |
| `g` then `i` | Incidents |
| `g` then `a` | Alerts |
| `g` then `o` | On-Call |
| `g` then `s` | Status Pages |
| `g` then `e` | Scheduled Maintenance |
| `g` then `d` | Dashboards |
| `g` then `l` | Logs |
| `g` then `t` | Traces |
| `g` then `p` | Project Settings |

The shortcuts stay out of your way. `?`, `/` and `g` do nothing while you type in a field, and nothing navigates away while a dialog is open, so a stray key cannot lose a half-filled form. Every other product is a search away with `Mod` + `K`.

### On an incident, an alert or an episode

These keys work on the page of an incident, an alert or one of their episodes. They do what the buttons in its header do, and ask before they change anything.

| Keys | What it does |
| --- | --- |
| `a` | Acknowledge it. |
| `n` | Move it to the next state. |
| `r` | Resolve it. |
| `u` | Post an update. |

## Next steps

:::cards
- [Quickstart](/docs/introduction/quickstart): Work through the welcome checklist, step by step.
- [Your Account](/docs/introduction/your-account): Your profile, sign-in security, language and theme.
- [Ask AI](/docs/ai/ask-ai): What Ask AI can answer and do for you.
- [Core Concepts](/docs/introduction/core-concepts): What monitors, incidents, alerts and on-call are.
:::
