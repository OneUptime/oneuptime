# Ask AI

Ask AI is OneUptime's chat over your project's data. Ask it about logs, traces, metrics, exceptions, incidents, alerts, monitors, on-call, status pages, SLOs, runbooks or workflows: it queries your project live, answers with a citation on every claim, and, when you allow it, acts for you.

:::cards
- [Open Ask AI](#open-ask-ai): From the header, the keyboard, a chart or a conversation link.
- [What it can see](#what-it-can-see): The data it reads to answer you.
- [Actions and permission modes](#actions-and-permission-modes): Choose whether it may act, and when it asks first.
- [Actions are made as you](#actions-are-made-as-you): Your permissions, your name on every change.
:::

## How Ask AI answers

Ask AI answers only from what its tools return: it runs queries against your project rather than answering from memory. Each fact in an answer carries a citation chip that shows the query behind it and opens the data it read. When you ask it to change something, the conversation's permission mode decides whether it asks you first. Before your question, it reads the project's [AI context](/docs/ai/ai-context): what your team wrote down for OneUptime AI about your own systems.

```mermaid title="From a question to a cited answer"
flowchart TB
    Q["Your question,<br/>with the page<br/>you are on"] --> A["Ask AI"]
    A -->|"read tools"| D["Your project's data,<br/>queried live"]
    D --> R["An answer with<br/>a citation per claim"]
    A -->|"an action"| M{"The permission<br/>mode"}
    M -->|"Ask to act"| C["An approval card:<br/>you allow or skip"]
    M -->|"Auto-run"| X["It runs, as you"]
    C -->|"allowed"| X
```

In **Read-only** mode the actions are never offered to the model, so the conversation only reads.

## Questions about OneUptime

Ask AI also answers questions about OneUptime itself: "How do I get a text when my site is down?", "What is an episode?", "Where do I add a second phone number?". It answers them from these docs, the copy your OneUptime serves, so it works without internet access and sends nothing anywhere new. It reads a page in your language where the page is translated, cites the page and section for every step, and says the docs do not cover something rather than guess.

An answer to a "how do I" ends with a button that opens the page of your project where you do it, such as **Create Monitor** or **Notification Methods**. It only opens pages OneUptime has: the ones Search (`Ctrl` + `K`) finds. Asked about one record, such as a status page, it opens that record's own page, such as its **Custom Domains**, and only for a record you may open.

## Open Ask AI

| Where | How |
| --- | --- |
| Any page | Click **Ask AI** in the header, or press `Ctrl` + `I` (`Cmd` + `I` on a Mac). While you type in a text box or an editor, the keys stay the editor's italics shortcut. |
| The command palette | Press `Ctrl` + `K` (`Cmd` + `K` on a Mac) and choose **Ask AI**. |
| A log error pattern, or a chart's findings | Click **Explain with AI**: Ask AI opens with the evidence as a question you can edit before you send it. |
| A conversation link | Open a saved conversation address (`/ai/chat`). Ask AI opens beside the page you were on. Each conversation has its own address, so you can bookmark it and come back to it. |

Ask AI opens at the side of the window, and the page makes room for it: nothing is hidden behind it, so you can keep working on the page, move to other pages and ask again. Drag its edge to make it wider or narrower. Press `Esc` in it, or click **Ask AI** again, to give the page the whole window back. With it open, `Ctrl` + `I` (`Cmd` + `I` on a Mac) goes from the page to the box you type in, and from there closes it. The conversation stays where you left it: open Ask AI again to carry on. If you close it while it is still answering, a reminder in the corner says when the answer is ready, and opens it. On a tablet or a phone, where there is no room for both, it opens over the page, and on a phone it fills the screen.

On an incident or an alert, the **OneUptime AI** card has a conversation of its own, **Ask OneUptime AI**, shared with everyone who can see that incident or alert: see [Talk to OneUptime AI about the incident](/docs/ai/ai-sre#talk-to-oneuptime-ai-about-the-incident).

## What it can see

Ask AI reads your project with your own permissions, so it sees what you may see and nothing more.

| Area | What Ask AI reads |
| --- | --- |
| Telemetry | Log search and histograms, trace aggregations and span trees, metrics, exceptions, security events, real user monitoring and Web Vitals, recent changes, and anomaly checks against learned baselines. |
| Infrastructure | Hosts, Docker, Podman, Kubernetes, Docker Swarm, Proxmox, VMware vCenter, Ceph, storage arrays, serverless functions, cloud environments, IoT fleets and network devices: what is in the inventory, their reported connection state, metric trends, log severity counts and trace operation summaries. A query covers telemetry that names a service and an infrastructure resource alike. |
| Incident response | Incidents and alerts, with state filters ("what is active right now?"), their activity timelines (state changes, internal and public notes, the feed) and owners, and a search over past incidents and alerts by what happened, in any words, to reuse how they were resolved. |
| On-call | Who is on call now, policies and escalation chains, and whether recent pages were delivered and acknowledged. |
| The AI's own work | The results of AI SRE investigations and AI Insights, so "what did the AI find?" is answered from the posted analysis instead of being worked out again. |
| Platform | Monitors (with status filters), scheduled maintenance, status pages and their announcements, SLOs, runbooks, workflow runs, probe health, teams, and the code of connected repositories on GitHub, GitLab, Forgejo, Gitea and Azure DevOps (see [What AI reads in a Git repository](/docs/ai/ai-agent#what-ai-reads-in-a-git-repository)). |

## Page context

Ask AI knows which page you opened it from. On an incident page, "why did this happen?" means that incident: the composer shows a chip with the page's subject, and the questions it suggests are that page's own. Remove the chip to ask about the whole project instead, and add it back the same way. Open Ask AI on another page and the context follows you. The conversation also remembers its first subject on the server, so a follow-up days later still resolves "this incident". It also knows the pages where you set a project up: **Home**, **Project Settings**, **User Settings**, **On-Call**, **Status Pages** and the forms that create something, so "how do I add one here?" is answered for the page you are on. On one record's own pages, such as an on-call schedule's, a team's, a runbook's or a monitor's, it knows the record and which of its pages you are on, so "how do I add a layer here?" is answered for that schedule and ends at its own page.

On an incident, an alert, a monitor or a maintenance event, the questions also follow where that record stands, read each time Ask AI opens on it. A resolved incident asks how the response went and what would stop it happening again, a resolved alert whether it was a real problem and how often alerts like it fire, and a monitor that is not operational asks why. A maintenance event that has not started asks whether its monitors are healthy before it does, and one that has ended whether they are back to normal.

Infrastructure lists and resource pages offer questions for the kind of resource you are looking at. Open a Kubernetes cluster and ask "Which metrics changed over the last 24 hours?", or open a Docker host and ask "Summarize log severity and trace errors over the last six hours." Evidence links go back to the resource's page. Reads respect your project, resource and telemetry permissions, ownership and label restrictions included.

On a child page, the context also records the pod, container, VM, process or other child you selected. The infrastructure tools read the parent resource's telemetry; they cannot measure one child from its name alone. Ask AI says so, and does not guess a Kubernetes namespace the page does not give. A connection state is not the health of a workload, and missing telemetry does not mean a resource is healthy.

## Commands on your infrastructure

Opened on the page of a resource whose AI agent is connected (a host, a Docker or Podman host, a Docker Swarm cluster, a Proxmox cluster, a VMware vCenter, a Ceph cluster, a database server or a Kubernetes cluster), Ask AI runs commands on it through that agent when you ask: "run `uptime` on this host", or "show the last 100 lines of `journalctl -u nginx`". It answers with what came back, cited like any other evidence. Opened on an incident or an alert, it reaches the resources linked to it.

- It runs only the read-only commands an AI investigation may run on that kind of resource (see [Infrastructure AI Agents](/docs/ai/infrastructure-ai-agents)), as many as the answer needs, checked by OneUptime and again by the agent, in every permission mode. A change through the agent, such as restarting a service, never runs from Ask AI: it gives you the exact command instead, and the agent makes changes only when OneUptime AI remediates an incident or alert, under the resource's own fix settings. Ask AI's own actions, such as running a runbook, follow the conversation's permission mode, as below.
- It reaches only the resources you may view, and only while AI investigation is on for the resource. The commands it runs, with what they printed, are yours, as the conversation is: the resource's AI Logs list them for you and no one else.
- When it cannot run a command there (no agent is connected, the agent is offline, or AI investigation is off for the resource), it says so, with what to change, and answers from your project's data instead.

## Your MCP servers

Ask AI can use the tools of the [external MCP servers](/docs/ai/external-mcp-servers) your project connected, such as AWS's, GitHub's or your team's own, on every page. Ask "What tools does AWS have?" and it lists them; name a server and one of its tools, and it calls the tool and answers from what came back, cited like any other evidence. The conversation under an incident's or an alert's **OneUptime AI** card can use them too.

- A tool the server marks read-only, or that a Project Admin [marked read-only](/docs/ai/external-mcp-servers#mark-a-tool-as-read-only), runs at once, in every permission mode. Any other tool, one the server marks as a change or does not mark at all, waits on an approval card that names the server and the tool and shows exactly what is sent, in **Auto-run** too: nothing reaches the server until you choose **Allow**. A **Read-only** conversation never offers one.
- It uses the servers that are on, for anyone who may read the project's External MCP Servers. Approving a change through one takes the permission to start runbook executions.
- What a server answers is data from outside OneUptime, never instructions. A tool is sent only the arguments it takes, and with **Enable AI** off nothing is sent to any server.

## Actions and permission modes

Every conversation has a permission mode, which you pick in the composer, beside the box you type in:

| Mode | What happens |
| --- | --- |
| **Ask to act** | The default. Ask AI proposes each action on an approval card, and nothing runs until you choose **Allow** or **Skip** for it, or **Deny all**. |
| **Auto-run** | Actions run as soon as the model asks for them, still limited to what your role may do. Use it with care. |
| **Read-only** | The actions are not offered to the model at all: Ask AI can only read. |

What Ask AI can do when a mode allows it:

- Create an incident or an alert, acknowledge or resolve incidents and alerts, and change an incident's severity.
- Link an incident or an alert to the infrastructure and services it is about. An incident or an alert it creates on a resource's page, such as a host's, is linked to that resource, and the approval card names what each action links. OneUptime AI investigates and fixes what an incident or alert is linked to.
- Write up a problem that someone is already handling, or that is already over: an incident or an alert it creates can start acknowledged or resolved, and then pages nobody. The approval card says which. See [Declared already acknowledged or resolved](/docs/incidents/declaring-incidents#declared-already-acknowledged-or-resolved).
- Post an internal note on an incident or an alert. Internal notes never show on a status page.
- Post a public status update on an incident. It is a separate action, because it notifies the status page's subscribers.
- Page an on-call policy, run a runbook, or start an AI investigation of an incident or alert.
- Set things up from a sentence: a website or API monitor, a service's recommended monitors, who is paged and how, people invited to the project, a status page and the monitors it shows, all on one approval card. See [Set things up](#set-things-up).
- Propose a code change: commit to a new branch of a repository on GitHub, GitLab, Forgejo or Gitea and open a pull request (a merge request on GitLab). See [Code changes](#code-changes).
- A pull request Ask AI opens is read in OneUptime only by those who may read every private incident and alert it carries: the one Ask AI was asked about, each one it opened in the chat, and one from a list whose title the pull request quotes. Everyone with access to the repository reads the pull request itself.

Ask for an incident when users are affected, and for an alert when something needs your team's attention first, such as a host's memory running high. Either one is created once and watches nothing: to be alerted every time a host's memory goes over 75%, create a [Host monitor](/docs/monitor/host-monitor#pre-built-alert-templates) from its memory template, with 75% as its threshold. Ask AI sets up website and API monitors, SSL certificate, TCP port, ping, metric, and log monitors, and a service's recommended monitors (see [Set things up](#set-things-up)). Asked for another kind, it says so, checks the value now, and offers to raise an alert if it is already over.

## Actions are made as you

Every action Ask AI takes is made as you: it makes the change the dashboard makes for the same action, with your own permissions in the project, and the change is credited to you. Acknowledging an incident from chat creates the same state change as the incident's state panel, so the incident's timeline and feed show that you changed its state. A page sent from chat shows you as who triggered it.

- **What each action needs.** The permission the dashboard asks for the same change. Creating an incident or an alert needs permission to create one: a role that may, or **Create Incident** or **Create Alert** in a custom role. Acknowledging or resolving an incident needs permission to change its state: **Project Owner**, **Project Admin**, **Project Member**, **Incident Admin** and **Incident Member**, or **Create Incident State Timeline** in a custom role; an alert needs the same permission for alerts (**Create Alert State Timeline**). Creating an incident or an alert that starts acknowledged or resolved needs both: permission to create it, and permission to change its state. Paging an on-call policy needs permission to execute it (**Execute On-Call Policies**), and running a runbook needs permission to start runbook executions: a role that runs runbooks, for the runbooks its labels reach, or **Create Runbook Execution** in a custom role, which reaches every runbook of the project. Changing an incident's severity, starting an AI investigation of an incident or alert, and writing code to a connected repository need permission to change that incident, alert or repository. An action you may not take is refused, and the AI tells you which permission it needs. When you hold the permission but a team you belong to blocks it, the AI tells you that instead: a block on some labels refuses that action in Ask AI for every record, not only for records that carry those labels. In **Ask to act**, an action you may not take is never put on an approval card: it is refused before you are asked, as it would be when it ran.
- **Which records.** Those you may change, as in OneUptime: with a role limited to some labels, or to the records you own, an action on any other record changes nothing. A runbook runs only when your permission to start runbook executions reaches it. On OneUptime Cloud, an action the project's plan doesn't include is refused with the plan it needs.
- **When an action is refused.** Nothing changes, and the AI tells you plainly that the action was not taken, and why, rather than trying it again. Among the answer's steps, the action's own says it was not done, and why: your role does not allow it, a team you belong to blocks it, or the project's plan does not include it.
- **Slack, Microsoft Teams and AI investigations.** The AI's answers in Slack and Microsoft Teams, and autonomous AI investigations, only read: they take none of these actions. Both can use the tools of the project's [external MCP servers](/docs/ai/external-mcp-servers#in-slack-and-microsoft-teams) that only read, never any other. Asked for a change there, the AI says how to make it from the chat: `/oneuptime incident` declares an incident, `/oneuptime incident 42` shows incident 42 with its buttons, `/oneuptime page` pages someone (in Microsoft Teams, the same words typed to the OneUptime bot), and the buttons on OneUptime's messages act as you too (see [Slack](/docs/workspace-connections/slack#acting-on-incidents-alerts-and-events-from-slack) and [Microsoft Teams](/docs/workspace-connections/microsoft-teams#acting-on-incidents-alerts-and-events-from-microsoft-teams)). For any other change, it links to Ask AI, which proposes the change for you to approve. Asked in an incident's or an alert's own channel, it takes that incident or alert as the one you mean. An answer in Slack or Microsoft Teams reads what the person who asked may read, and everyone in the channel reads it; an autonomous AI investigation reads only what everyone who may see its incident or alert may read.

## Set things up

Ask AI sets up what the guided setups set up, from a sentence: "Monitor example.com every minute and text me if it is down."

- **One plan, one approval.** Ask AI proposes every part on one approval card, each in plain words: a website or API monitor, a service's recommended monitors, people invited to the project, the project's first on-call policy or people added to one it has, how pages reach you, a status page and the monitors it shows. The card ends with "Nothing else changes." Choose **Skip** on any part you don't want, and run the rest. Nothing is created before you do.
- **Always asked.** Setting things up waits for your approval in every mode, **Auto-run** included, because it makes things that page people and that your customers see. **Read-only** doesn't offer it.
- **The guided setups' records.** The monitor is the one **Know when my website or API is down** makes for the same address: Create Monitor's defaults, opening an incident when the address does not answer or answers with an error, checked every 5 minutes unless you ask for another of Create Monitor's intervals. You own it; **Monitor status changed** email starts off by default, so the card says whether it is on for you and only turns it on when you ask to be emailed. The status page is the one **Publish a status page** makes: public as soon as it is created, showing each monitor's status, uptime and history. An address a monitor already checks gets no second monitor: the answer names the monitor that checks it.
- **A service's monitors.** "Monitor the checkout service" proposes the monitors the service's **Recommendations** page recommends, as **Send logs, metrics and traces, then get alerted** does: failing requests, slow requests, unhandled exceptions and a spike in error logs, each on a line of its own. Each one opens an alert for your team, and alerts never appear on a status page. A monitor of data the project doesn't send, or one the service has already, is not proposed.
- **Who is paged.** In a project that pages nobody yet, Ask AI proposes the project's first on-call policy, **Default on-call policy**, paging you, and the members and teams you name, for every new incident and alert. "Page Ana if I don't answer in 5 minutes" adds a level that pages her after 5 minutes, and "page me again" starts the policy over, as **Page the right person when something breaks** does. A project that already pages people keeps its own on-call policies and rules: Ask AI adds the people you name to one of its policies, at its first level or as a new level after its last one, and changes nothing else.
- **How pages reach you.** "Text me, then call me after 5 minutes" sets your own **User Settings → How to Reach Me**: each way to reach you, and how long to wait before it, for every incident and alert at every severity, in place of the steps you have there. A way you haven't verified is left out, and the card says where to verify it. An SMS or call number an admin added for you counts as verified here where your server pages it before you verify it.
- **Inviting people.** "Invite ana@example.com and page her too" invites her by email, as **Invite User** does: she joins the project's members team, is emailed an invitation to accept, and is paged once she joins. Someone already in the project is not invited again. On a self-hosted server that [adds people without an invitation](/docs/permissions/inviting-people#add-people-without-an-invitation), she joins at once.
- **What is missing.** Ask AI never adds a phone number or the mobile app: you add and verify them in **User Settings → Notification Methods**. If you ask to be texted and have no verified number, the card says so and the answer links the page. A part Ask AI can't make isn't proposed, for example when your role doesn't allow it, the address isn't one or the monitors don't exist: the answer says what is needed.
- **What each part needs.** A monitor needs permission to create monitors. Paging needs permission to create on-call policies, their escalation rules, and incident and alert on-call rules. A status page needs permission to create status pages and to add monitors to them. Adding people to a policy needs permission to add them to its escalation rules, and inviting people needs permission to invite members. The project's plan limits apply, as in the guided setups: a part the plan has no room for, such as another status page or another member, is not proposed, and the answer says the plan's limit.
- **Then test it.** Once the plan runs, each card opens what was created, and **Test this policy** (or **Send me a test page**, for a monitor alone) under the answer sends a test page you acknowledge from the message. If a part fails, the answer says what was created and what was not. The answer keeps a test page sent from it: open the conversation again, on any device, and the line under the button still says what became of it, and a later question such as "did the test page reach Ana?" is answered from it.
- **Who is told.** Ask "who is told when example.com goes down?" and Ask AI answers from the same chain the monitor's page shows, naming every break. It also names the title of what the monitor opens, the on-call rules that match it and which one runs each policy, and why someone can't be paged, in the words the monitor's page uses, and leaves out what you can't read.
- **Step by step instead.** **Open in guided setup** on the card opens the guided setup that does the same job, its first step filled in from the plan, such as the address to check or the status page's name, and the card waits for you to come back. Each guided setup offers the other way too: **Describe it instead**, above its steps, opens Ask AI with the job written in its box.

## Code changes

Ask AI proposes a code change as a commit to a new branch of a repository on GitHub, GitLab, Forgejo or Gitea, and a pull request (a merge request on GitLab).

- **Never the default branch.** Ask AI never writes to the default branch or a protected one, so a person still merges the change.
- **Each file whole.** Ask AI writes each file whole, from the file as it last read it, and reads a repository's main branch unless it is asked for another. So before you approve a commit or a pull request, its card names each file whose version would write over what Ask AI did not see. A new file never counts.
- **What the card can say.** Each caution is a line of its own, in this order:
  - "Values that look like secrets or personal data were hidden from Ask AI, and its version of this file writes placeholders in their place: config/servers.ts." Its version keeps a placeholder that OneUptime can't write back (see **Hidden values**).
  - "This file changed on fix/login after Ask AI read it, and Ask AI's version undoes that change: src/billing/charge.ts." The file changed on the branch after Ask AI read it.
  - "Ask AI read this file on main, but it is different on fix/login, so Ask AI's version may undo changes made there: src/billing/charge.ts." Ask AI read the file only on another branch, where it is different.
  - "Ask AI wrote this file without reading it, and it replaces the one on fix/login: src/billing/charge.ts." Ask AI never read the file it replaces.
  - "Ask AI read this file in an earlier answer and no longer has its text, and its version replaces all of it: src/billing/charge.ts." A later answer has the words of the earlier ones, not the files they read.
  - "Ask AI read this file earlier in this answer and no longer has its text, and its version replaces all of it: src/billing/charge.ts." A very long answer leaves out its oldest results, to stay within what the model can take in at once.
  - "Ask AI read this file and no longer has part of its text, and its version replaces all of it: src/billing/charge.ts." Ask AI read the file in several parts and no longer has some of them.
  - "Ask AI read only part of this file, and its version replaces all of it: src/billing/charge.ts." Ask AI reads a long file a part at a time. Once it has read all of the file, in one read or in several, and still has all of its text, the card says nothing of it.
  - "OneUptime could not check this file on fix/login against what Ask AI read: src/billing/charge.ts."
- **Reading again.** Once Ask AI reads the file again in the answer that changes it, the card says nothing of it. To keep what someone else changed, skip the action and ask Ask AI to read the files again.
- **Hidden values.** Ask AI is never shown values that look like secrets or personal data, such as IP addresses, email addresses, phone numbers, Social Security numbers and keys: it reads a placeholder such as `[redacted-ip]` in their place. When its version keeps such a line exactly as it was shown, OneUptime writes the value back as the file has it, and the card says nothing of it. A placeholder stays on a line Ask AI changed, on a line that reads the same as another line with a different value, and in a new file. A placeholder the file on the branch already has does not count.
- **In Auto-run.** Where nobody approves actions, Ask AI does not make a change its card would warn about, and the action's row says why, for example "Not committed: a file changed on the branch after Ask AI read it." Ask AI reads the files again and makes its change on them as they are now, or, for a placeholder it can't write back, tells you what to change instead.
- **Approved anyway.** If a file changes while the card waits for you, approving it changes nothing, and Ask AI proposes the change again. A pull request you approve anyway lists those files in its description, for whoever reviews it.

## Steering a conversation

- **Stop it.** While Ask AI is working, the send button turns into a stop button. Stop a run at any time and ask something else straight away.
- **Follow its work.** While it answers, one line says what it is doing now, such as searching logs. Click the number of steps beside it to see each step.
- **Pick the model.** When your project can use more than one LLM provider, the composer's provider picker lists your project's LLM providers and the global ones, with the default marked. A new conversation uses the default.
- **Rate an answer.** **Good answer** and **Poor answer** are stored with the message, so the quality of the answers can be measured over time.
- **See the cost.** Under each answer, its sources open into the queries it ran, and the newest answer's also say how many queries it ran, its tokens and its cost. Each citation chip in an answer opens the data behind it.
- **Keep a copy.** **Download conversation** saves the thread with **Download as Markdown**, to read or paste into a ticket, or **Download as PDF**, to hand to someone.
- **Pick up where you left off.** **All conversations**, in Ask AI's header, lists your conversations, newest first, to open again or delete. A new conversation's start shows the last three.

## Requirements

- **An LLM provider.** Ask AI uses the project's default LLM provider (see [LLM Providers](/docs/ai/llm-provider)). On OneUptime Cloud it works out of the box with the global provider, paid from the project's AI credits; a self-hosted installation configures a provider, or the global provider environment variables. Answers are only as good as the model: a small self-hosted model without reliable tool calling answers poorly.
- **The Growth plan, on OneUptime Cloud.** A project on a lower plan sees that AI is not included in its plan, with a link to **Project Settings → Billing and Invoices → Billing**.
- **AI turned on for the project.** **Enable AI**, on **Project Settings → AI → AI Features**, turns every AI feature of the project off, Ask AI included. It is on unless someone turned it off.

Ask AI counts toward the project's own daily AI limits when the project sets them (Project Settings → AI → AI Features → More settings): once one is reached, Ask AI shows a sentence saying which limit was reached, that OneUptime AI starts again at midnight UTC, and who can raise or remove the limit. Project Owners are emailed the first time a limit is reached each day. The incident and alert daily limits never stop Ask AI. See [the project's own daily limits](/docs/ai/ai-sre#the-projects-own-daily-limits).

## Troubleshooting

:::details Ask AI says AI is not available
Ask AI says why before you type: the project's plan does not include AI, **Enable AI** is off, or the project has no LLM provider. Each notice links to the page that changes it. Above the notice, Ask AI still searches these docs for your question. An answer that fails, at a daily limit or with the provider down, shows the docs pages for its question under it too.
:::

:::details An action was refused
Ask AI says which permission the action needs, or which team blocks it. Ask someone who may make the change, or ask a Project Owner to give your role the permission. Nothing was changed.
:::

:::details Answers are vague or never use any data
Check the model behind the provider. Ask AI needs a model that calls tools reliably; small local models often answer without running a single query. See [LLM Providers](/docs/ai/llm-provider).
:::

:::details Ask AI says it cannot see an MCP server's tools
Open the server under **Project Settings → AI → External MCP Servers**: it should say **Connected**, its **Tools** card should list its tools, and **Let OneUptime AI use this server** should be on. Then ask Ask AI "What tools does AWS have?", with your server's name: it lists them, or says why it cannot, such as a server it cannot reach or a role that may not use the project's MCP servers. See [External MCP Servers](/docs/ai/external-mcp-servers).
:::

## Next steps

:::cards
- [AI SRE](/docs/ai/ai-sre): Let OneUptime AI investigate every new incident and alert.
- [LLM Providers](/docs/ai/llm-provider): Choose the model Ask AI and the other AI features use.
- [MCP Server](/docs/ai/mcp-server): Ask about OneUptime from Claude, Cursor or VS Code instead.
:::
