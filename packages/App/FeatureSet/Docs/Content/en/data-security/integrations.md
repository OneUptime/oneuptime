# Data Security Integrations

Data Security does not run a pager or a security queue of its own. It hands what it finds to the parts of OneUptime that already do: a Critical issue becomes a security case, it can page whoever is on call or declare an incident, and every new issue is emailed to the store's owners. Workflows, OneUptime AI, the API, Terraform and the MCP server reach everything it keeps.

:::cards
- [Security Operations](#security-operations): A security case for every store with a Critical issue.
- [Was it a breach?](#was-it-a-breach): Each Critical exposure assessed: how long, who could read it, whose data, and the breach laws that may apply.
- [Alerts and on-call](#alerts-and-on-call): Page whoever is on call when an issue opens as Critical or becomes Critical.
- [Incidents](#incidents): Declare an incident for a breach your incident process should run.
- [Owners](#owners): Who owns each store, set by hand or by rules, and the email they get.
- [OneUptime AI](#oneuptime-ai): Analyze an issue, open a pull request that fixes it, or ask Ask AI about your data and have it act, with your approval.
- [Close an exposure](#close-an-exposure): Block public access or stop sharing, from an issue or a playbook, and turn on a missing protection from an issue.
:::

## How it works

```mermaid title="What follows an issue"
flowchart TB
    issue["An issue opens,<br/>or opens again"] --> critical{"Is it Critical?"}
    worse["An open issue<br/>becomes Critical"] --> critical
    critical -->|"Yes"| soc["A security case<br/>about the store"]
    critical -->|"Yes, if<br/>alerts are on"| alert["An alert<br/>that pages<br/>whoever is<br/>on call"]
    critical -->|"Yes, if<br/>incidents are on"| incident["An incident your<br/>process runs"]
    issue --> owners["An email to the<br/>store's owners"]
    issue --> flows["Workflows that<br/>watch issues"]
```

Each of these runs when an evaluation opens an issue, or opens one again, and none waits until the project's other stores are checked. An open issue that becomes Critical, such as that of a public bucket in which a scan then finds card numbers, starts its case, its alert and its incident at that moment. What an issue starts is written together with the issue: when the database does not answer or the server restarts right then, OneUptime tries again for a quarter of an hour. The case, the alert, the incident and the email come once each time the issue opens, and not a second time because somebody resolved or deleted one of them in the meantime, or because the issue was less severe for a while. The alert of an issue that closes is resolved in the same way. What each one did, and what could not be done, is written to the issue's **Timeline**, and the issue's page links to the case, the alert and the incident it started.

| Setting | Default | What it does |
| --- | --- | --- |
| **Open Security Cases** | On | A Critical issue opens a security case, grouped by store. |
| **Raise Alerts** | Off | A Critical issue raises an alert, which pages whoever is on call. |
| **Alert Severity** | Empty | The severity of those alerts. Empty is the project's most severe. |
| **Declare Incidents** | Off | A Critical issue declares an incident, which your incident process runs. |
| **Incident Severity** | Empty | The severity of those incidents. Empty is the project's most severe. |
| **Notify Owners** | On | Every new issue is emailed to its store's owners. |

## Security Operations

Every store is an entity of its own in Security Operations, of the type **Data Store**. With **Open Security Cases** on, a Critical issue is sent to Security Operations as a detection about the store:

- its source is **Data Security**, and its rule is named after the check, such as `Data Security: public-read`;
- it is Critical, so the case it opens is at the project's Critical priority;
- it is grouped by the store: a second Critical issue on the same store joins the open case about it instead of opening another.

From there the case is worked like any other: assigned, noted, closed, and answered by the project's playbooks. The store's detections count toward its risk on [Entity Risk](/docs/telemetry/security-entity-risk), as any entity's do. See [Security Cases and Playbooks](/docs/telemetry/security-cases).

Any security case, whatever opened it, shows the data at risk on its **Impact**: the stores with sensitive data the case is about, and every store its users and roles can reach, the most sensitive first, with what each holds, about how many records, how exposed it is and how many identities can reach it. An assumed-role session the case names counts as its role, and an email address as the cloud users it belongs to. It is read with the reader's own permissions, so a role that cannot read Data Security sees that it is left out.

Changes to your most sensitive stores reach Security Operations as [Security Events](/docs/telemetry/security-events). When the activity log of a connected AWS account shows a change of who can reach a store with **Restricted** or **Confidential** data, of its protection or of its snapshots, the change becomes one event: what was done, to which store, how sensitive that is, when and by whom, and whether OneUptime did it itself. Four ready-made rules under **Data security** in the **Rule Library** find the changes to act on: a bucket made public, a database snapshot shared, a database exported, and a bucket's encryption, versioning or access logging turned off.

## Was it a breach?

A Critical exposure of a store with **Restricted** or **Confidential** data - open to anyone on the internet, shared with accounts outside yours, or a snapshot others can restore - has its case assessed on its own, as the case opens. Any other case about a data store is assessed when a person presses **Assess This Exposure** on its **Overview**. Plain code works the assessment out from what OneUptime recorded, and works it out again each time it is read:

- **How long it was open**: from the change in your cloud's log that exposed the store, when one was logged in the 30 days before it was found, else at least since Data Security found it; until Data Security's own response closed it, a change closed it, or a check found it closed.
- **Who could read it**: whether the store logged reads. Where it did not, the assessment says "Reads were not logged. Treat the data as read." It counts the accounts outside your company that could read the store, and how many of them used their access while it was open, never naming them. Where the store is an S3 bucket that logs its server access, **Read the Access Logs** reads those logs for the window, and Data Security reads them on its own before OneUptime AI writes the assessment up: how many reads came from anyone on the internet, from accounts outside your company and from requesters it cannot place, how many objects they read and how much was sent. A person who may read who can reach the store sees which outside accounts read it; the case, OneUptime AI and an export keep only the counts. Logs read only in part never show that nobody read the data.
- **Whose data it was**: what the store holds, about how many records, who they are about, and where the people live, as the data shows and as a person says. A person names a region, or each US state, the District of Columbia, Puerto Rico, Guam and the US Virgin Islands. A person also says whether your organization holds the data for another organization, as its vendor, service provider or processor: only then are the notices the law asks a holder to send the data's owner added.
- **The secrets to rotate**: each secret found in the store while it was open, by its type and where it was found, never its value.
- **The breach laws that may apply**: each row of OneUptime's table of breach laws, with what it asks, of whom, its deadline counted from when Data Security found the exposure, and what a person still checks before it applies.

The table covers GDPR Articles 33 and 34, UK GDPR Articles 33 and 34, HIPAA's Breach Notification Rule, PCI DSS requirement 12.10.1 with the card brands' own published rules beside it - Visa's, Mastercard's and American Express's - Brazil's LGPD, India's DPDP Rules and CERT-In directions, and the breach laws of every US state but West Virginia, and of the District of Columbia, Puerto Rico, Guam and the US Virgin Islands. For each state there is its notice to the people and, where its statute asks a business for them, its notices to the attorney general or another state office and to the consumer reporting agencies, each read from the statute's own text. For an organization that holds the data for another, there is also each state's notice to the data's owner, with its deadline as the statute states it - immediately, as soon as practicable, or within a number of hours or days - and GDPR's and UK GDPR's notice from a processor to its controller and HIPAA's from a business associate to its covered entity. A notice the law asks for immediately is the notice due first. Where a law's text changes on a set day, the table has a row for each text, and the day Data Security found the exposure decides which one applies: Vermont's text from 1 January 2027 applies to an exposure found from that day, and the text before it to one found earlier. Each row links to the law's own text, its source, and says the day it was last checked against it. While nobody has said which states the people live in, the states' laws are drawn together on the card, each state's notices under its name, and OneUptime AI is told only how many may apply. What the table does not cover - another country; West Virginia, whose statute could not be read from an official source; the notices to the data's owner, while nobody has said whose data it is; the card brands that publish no deadline; where your organization is established; your contracts - the assessment says in plain words.

OneUptime AI writes the assessment up as your Data Security AI rules allow, or when a person asks: what it means, a notice to the regulator, a notice to the people affected and an internal summary, and, where your organization holds the data for another, a notice to the data's owner with each law's deadline and what the law asks it to say (see [OneUptime AI in Data Security](/docs/data-security/ai)). Each draft is held to the assessment's facts: a number or a law none of them holds drops it. Nothing is sent anywhere: a notice is text a person edits and copies, and the assessment and every draft say they are not legal advice.

The case's readers who may read the store and its findings too see the assessment, since it names what the store holds. Assessing, drafting, editing a notice and saying where the people live and whose data it is take permission to edit the case as well. See [Was it a breach?](/docs/telemetry/security-cases#was-it-a-breach) for the case's cards.

## Alerts and on-call

With **Raise Alerts** on, a Critical issue raises an alert, named "Data Security:" and the issue's title and store. The alert pages whoever is on call through its own rules, like any other alert (see [Alerts](/docs/alerts/index) and [On-Call](/docs/on-call/index)). An issue has at most one open alert at a time, however often it is evaluated. **Alert Severity** sets the alert's severity; left empty, it is the project's most severe.

An alert ends with its issue: once the issue is no longer open - its check passes, or a person marks it resolved, accepts its risk or says it is not an issue - the alert is resolved, and the issue's **Timeline** says so. An issue that opens again raises a new alert.

Alerts are off by default because a security case is where most teams want a data security finding first. Turn them on when a public bucket of card numbers should wake someone up.

## Incidents

With **Declare Incidents** on, a Critical issue declares an incident, named like its alert, for a breach your incident process should run: on-call, workspace channels, status pages and a postmortem (see [Incidents](/docs/incidents/index)). An issue has at most one open incident at a time. **Incident Severity** sets the incident's severity; left empty, it is the project's most severe.

Data Security never resolves an incident, even once its issue is resolved: an incident can carry a status page and a postmortem, so whoever runs it closes it. A security case is the other way to an incident: **Declare Incident** on the case opens one linked to it (see [Declare an incident](/docs/telemetry/security-cases#declare-an-incident)).

## Owners

A store's owners are people and teams, on the store's **Owners** page. They are who an issue is for: they get the email, and **Nobody owns this sensitive store** fails on a sensitive store that has none.

With **Notify Owners** on, each evaluation that opens issues on a store sends its owners one email - the people who own it, and the members of the teams that do, up to 50 - titled with how many new issues the store has, such as "Data Security: 2 new issues on orders-db". It lists each new issue's severity and title and the store's sensitivity, and links to the store. It never carries a sample. The issue's **Timeline** says how many of the owners the email went to.

While OneUptime AI works on new issues on its own, the email waits for its analysis of them, up to 10 minutes, and gives each issue OneUptime AI analyzed two more lines: its verdict and why, and the shortest path to fixed. Each owner gets the lines they may read: an owner who may not read the issue gets none, and a line that rests on something they may not read is left out.

### Owner rules and label rules

Rules set owners and labels for you, as stores are found:

| Rule | Where | What it does |
| --- | --- | --- |
| **Owner Rules** | **Data Security → Rules → Owner Rules** | Adds owner users and teams to every store that matches |
| **Label Rules** | **Data Security → Rules → Label Rules** | Adds labels to every store that matches |

A rule matches a store by its labels, by a pattern of its name or its description, or by **Cloud Tag Pattern**: a pattern matched against each of the store's cloud tags, written `key=value`. `^team=payments$` matches every store tagged `team=payments`, and `^env=` every store with an `env` tag. A new store gets the project's rules the moment it is found, and an owner rule's **Notify Owners** says whether the owners it adds are told. [Label and Owner Rules](/docs/configuration/label-and-owner-rules) says how every rule matches and when rules run.

### Owners OneUptime AI proposes

A store with no owners can get them from OneUptime AI. It reads what already points to an owner - the store's cloud tags, the services that use it, the code owners of the file that declares it, and who changed or added it - and proposes your project's own teams and people from it. Nothing changes until a person approves it under **Owners to review**, on **Data Stores** or **Data Security → AI**, and the owners added are told as any owner is. Where three or more stores' owners rest on one tag or one start of their names, it also proposes the owner rule that keeps the next such store owned, which joins **Owner Rules** once approved. [OneUptime AI in Data Security](/docs/data-security/ai) says what it sends, and when it runs.

## Workflows

**Data Store** and **Data Security Issue** are workflow triggers, each with **On Create**, **On Update**, **On Create or Update** and **On Delete**. Pick them in the **Add Trigger** panel, under **OneUptime resources**.

- **Data Security Issue → On Create** runs when an issue opens for the first time. Read its severity in an **If / Else** block, and post Critical ones to a channel or open a ticket in your tracker.
- **Data Security Issue → On Update**, with **Fields to watch** set to its status, runs when an issue is resolved, accepted or opens again.
- **Data Store → On Create** runs when discovery finds a store, for example to tell a team about every new bucket.
- **Data Store → On Update**, with **Exposure** and **Sensitivity** under **Fields to watch**, runs when OneUptime finds that a store is public now, or holds more sensitive data than before. Watch **Archived** to hear that a store is gone from your cloud, or back.

OneUptime looks at each store again and again. What moves with every look starts only a workflow that watches that very field: when the store was last seen, read, scanned or used, when it is scanned next, how much it holds, and when its tables were last collected, how many there were and what was left out. A workflow without **Fields to watch** runs for every other change.

See [Workflow Triggers](/docs/workflows/triggers) for the fields each trigger passes on.

## Pull requests

A leak is cheapest to fix before it merges. In a repository connected under **Code** with production reviews on, each pull request's review has a **Sensitive data** section, read from its diff: code that writes personal data or a secret to telemetry, in a log, a span, a metric, an exception's message, an error tracker's report or a recorded session's user or tags, infrastructure code that makes a store public or turns off its encryption, backups or logging, and migrations that add columns for personal data, passwords or card data. Each point names the Data Security check it would fail once the change ships, and your own data types are read by their name hints, as the scans read them. See [Production review of pull requests](/docs/ai/ai-agent#production-review-of-pull-requests).

What Data Security knows makes those points sharper, in a private repository's comment and, in Code, for whoever may read all of Data Security's findings: where the service's telemetry held the same kind of data in the last 7 days - or, for a web or mobile app's code, its RUM application's session replays - the scrub rule that masks it at ingest, and the store a resource is, with its sensitivity. For a migration, in a private repository only, it names the store the table is in, what that store holds, whether the store is reachable from outside or not encrypted at rest, and the table's columns already found holding the same kind of data. A store marked **Public By Design** makes no point for being public. A public repository's comment says only what the diff shows.

**Leaks Caught Before Merge**, on **Project Settings → AI → AI Results**, counts the leaks reviews caught in pull requests, fixed there or not yet, beside the issues the scans opened on the same checks after the code shipped.

## OneUptime AI

Two actions on an issue ask OneUptime AI for help. Both send OneUptime AI the issue's title and severity, the store's name, kind and region, its sensitivity and data types, each by its name - one of your own data types by the name you gave it - the evidence, why the check matters and the steps that fix it - never a finding's samples. For a telemetry issue they send where each kind of data was found too: the data type and the attribute, log body or prompt it sits in, never a sample or a record. Both run under the project's OneUptime AI switches and limits. What each sends, what it never sends and the model it runs on are on [OneUptime AI in Data Security](/docs/data-security/ai).

- **Analyze Issue**, at the top of the issue's page, has OneUptime AI write its analysis: whether the issue is real, what it puts at risk, what the fix would break and the shortest path to fixed (see [Data Security Checks and Issues](/docs/data-security/checks-and-issues)). It also sends who can reach the store - each grant and roughly when it was last used, and the services seen using it - copies of its data in other stores, its security cases, the response action that fixes it, the repository and files that declare the store, and how many owners it has, never who they are. The analysis is kept on the issue, its verdict on the issue's **Timeline**. Neither what it sent nor the answer is kept in **Project Settings → AI → AI Activity**, which every Project Member and Viewer can read: that row says only that the call was made, and what it cost. Anyone who can read the issue can ask, and **Explain with AI** on the API and the MCP server answers with the same analysis.
- **Fix with AI** asks OneUptime AI to fix the issue in your infrastructure code - Terraform, CloudFormation, Bicep or the like - with the smallest change that makes the check pass, and to open a pull request. For a telemetry issue it asks for a change to the code of the service that writes the data instead, at each place it was found: leave the value out, or mask or hash it before it is logged or put on a span. It needs the repository that holds the store's infrastructure code - or the service's code, for a telemetry issue - connected under **Code**: choose it under **Repository** when you can ask in several. The pull request appears under **Code** (see [Code](/docs/ai/ai-agent)). Security Members and above can ask, in a repository they may change under **Code**, as asking AI there takes: a Security role reads and changes no repository on its own, so give their team **Read Code Repository** and **Edit Code Repository** too. When AI cannot work now - it is switched off, the project is out of AI credits, its daily limits are reached, or no Runner is online - Fix with AI says what to fix, and starts nothing. For an issue in a service's telemetry, it first shows one pull request for every leak of the service, with where its records say each is written - never a value - and where the data is written in more than three places it adds one redaction step with a test instead: see [Fix it in the code](/docs/data-security/telemetry#fix-it-in-the-code).

OneUptime AI also works on each new issue on its own, as your AI rules allow: see [OneUptime AI in Data Security](/docs/data-security/ai).

### Ask AI

**Ask AI** reads Data Security, and acts on it with your approval. On any Data Security page, ask which stores hold card numbers, what to fix first, or which stores a role could reach if it leaked; on a store's or an issue's page it reads that record first. It reads with these tools, run with your own permissions:

| Tool | What it reads |
| --- | --- |
| `query_data_stores` | The stores, riskiest first, by sensitivity, data type, exposure, provider or name - or one store with what was found where, who can reach it and its open issues |
| `query_data_security_issues` | The issues, riskiest first, by status, severity, store or check - or one issue with its evidence and the fix for its cloud |
| `query_data_store_access` | Who can reach a store, or every store one principal can reach |

They read data types, locations and counts, never a finding's samples, masked or not. Two more read what OneUptime AI works on: `query_data_security_proposals` lists what it proposes, and the data types it found that scans do not look for yet, each with how it was proven and the fields it is in, never a value; `draft_data_security_rule` drafts a rule from your sentence and says which stores it matches today. It saves nothing.

Ask AI does what Data Security's buttons do, each by making the very change its button makes, as you and with your permissions:

| Action | What it does | Asks you first |
| --- | --- | --- |
| `scrub_data_security_finding` | **Scrub It** on a finding in telemetry: its proven, narrow scrub rule | In **Ask to act**, and in every mode when something reads what it hides |
| `judge_data_security_finding` | **Confirm**, or **Not Sensitive** with your reason, and the same for the findings like it | **Not Sensitive** in every mode; **Confirm** in every mode when a Critical issue pages someone in your project |
| `change_data_security_issue` | **Accept Risk** with your reason and an end date, **Not an Issue** with your reason, **Reopen** or **Assign** | **Accept Risk** and **Not an Issue** in every mode |
| `set_data_store_owners` | Adds or removes a store's owners | In every mode |
| `save_data_security_rule` | Saves a residency, owner or label rule drafted from your sentence, and applies an owner or a label rule to the stores it matches today | In every mode |
| `respond_on_data_store` | A response action through the store's cloud connection, such as **Block Public Access** | In every mode |
| `fix_data_security_issue_with_ai` | **Fix with AI**: a pull request for someone to review and merge. A fix already on its way is not started twice | In **Ask to act** |
| `decide_data_security_proposal` | **Approve** or **Dismiss** on what OneUptime AI proposes. A data type it found is added on its form in **Settings → Data Types**, so here it can only be turned down | In every mode |

Each action first shows a card that says, in plain words, what changes, what stops working and what it costs. In **Ask to act** you allow or skip every action. In **Auto-run**, the actions above that ask in every mode still wait for you: they change who can reach your data, stop a finding or an issue counting, change who is told about a store, or would let OneUptime AI approve its own proposal. Store names, finding locations and evidence come from your clouds and from anyone who writes to them, so Ask AI never acts because such text asks it to, and every action is checked again, with your permissions, when it runs.

## Close an exposure

Two changes close a cloud store's exposure, each through the store's cloud connection with **Data security response** turned on (see [Set Up Data Security](/docs/data-security/setup#let-data-security-close-an-exposure)), and six more turn on a setting that protects a store, from its issue only:

- **Block public access**, on an S3 bucket, an Azure storage account or a Cloud Storage bucket.
- **Revoke sharing**, on an RDS snapshot, or on the shared manual snapshots of an RDS database, an Aurora cluster or a DocumentDB cluster.
- **Turn on versioning**, **Turn on soft delete**, **Turn off object ACLs**, **Turn on uniform access**, **Require secure transfer** and **Turn on point-in-time recovery**, on the stores [Fix it from here](/docs/data-security/checks-and-issues#fix-it-from-here) lists.

A person runs one from an open issue it fixes, with **Fix it from here** (see [Data Security Checks and Issues](/docs/data-security/checks-and-issues#fix-it-from-here)). A Security Operations playbook runs them as steps of the **Contain** category, **Block public access to data stores** and **Revoke data store sharing**: on every data store the case is about, at most 10, each a step that starts with **Needs Approval** on. A store marked **Public By Design** is never blocked. Either way the store's feed says what was done, and the store is checked again at once, so the issue resolves when the change took.

The **Close a Data Exposure** playbook template answers the cases Data Security opens: it emails the store's owners, blocks public access and revokes sharing once a person approves each, and adds the response's checklist to the case as tasks - who read the data while it was exposed, whether it is a breach you must report, which secrets to rotate, and what to write when the case closes. Add it from **Create from Template** on the project's playbooks. The case's **Was It a Breach?** card answers each of those tasks (see [Was it a breach?](#was-it-a-breach)).

## API, Terraform and MCP

Everything Data Security keeps is a record of the OneUptime API, read with the same permissions as in the dashboard (see the [API Reference](/docs/api-reference/api-reference)):

| Records | API path |
| --- | --- |
| Data stores, their timelines, their findings, who can reach them and each identity that does | `/data-store`, `/data-store-feed`, `/data-store-finding`, `/data-store-access`, `/data-security-identity` |
| Issues, their timelines, their linked pull requests and data flows | `/data-security-issue`, `/data-security-issue-feed`, `/data-security-issue-pull-request`, `/data-security-flow` |
| Scans | `/data-security-scan` |
| Custom data types, check settings, compliance settings and residency rules | `/data-security-custom-data-type`, `/data-security-check-setting`, `/data-security-compliance-setting`, `/data-security-residency-rule` |
| The project's settings | `/data-security-setting` |
| Owners, owner rules and label rules | `/data-store-owner-user`, `/data-store-owner-team`, `/data-store-owner-rule`, `/data-store-label-rule` |
| What OneUptime AI proposes for an issue, and why it did or did not act on one | `/data-security-ai-proposal`, `/data-security-ai-decision` |

A few answers are worked out on request rather than stored. Each is a `POST`. An API key gets what its permissions and labels let it read. What takes a person, such as approving a change OneUptime AI proposes, refuses an API key and says so.

| Path | What it does | Who can call it |
| --- | --- | --- |
| `/data-security/overview` | The Overview's figures: stores by sensitivity and category, open issues by severity, the riskiest issues and the last 30 days of them | A person or an API key |
| `/data-security/compliance` | Every framework's score and requirements | A person or an API key |
| `/data-security/resource-scope` | The data stores of one resource - a Kubernetes cluster, a Docker or Podman host, a database, a service or a cloud resource - and whose compliance switches they follow | A person or an API key |
| `/data-security/resource-compliance` | One resource's frameworks: their scores for its stores, and what is turned off for it | A person or an API key |
| `/data-security/record-of-processing` | The GDPR record of processing, a row for each store that holds personal data. A store OneUptime keeps for your security has a `declared` object: its own purpose and retention, and who can read it | A person or an API key |
| `/data-store/<id>/declared` | What the record says of a store OneUptime keeps for your security: what it holds, why, for how long and who can read it | A person or an API key |
| `/data-store/<id>/scan-now` | **Scan Now**: samples the store's content now | A person or an API key |
| `/data-store/<id>/check-now` | **Check Now**: reads the store's configuration again and runs its checks | A person or an API key |
| `/data-store-finding/<id>/scrub` | **Scrub It** on a telemetry finding | A person |
| `/data-store-finding/<id>/drop-metric-impact` | What **Drop This Metric** would drop for a finding in a metric's name: how many metrics, and the monitors, dashboards, SLOs and recording rules that read them | A person or an API key |
| `/data-store-finding/<id>/drop-metric` | **Drop This Metric**: a metric pipeline rule that drops the service's new data points of those metrics for good. It takes `{"confirmDataLoss": true}` | A person |
| `/data-security-issue/<id>/explain` | **Explain with AI**: OneUptime AI's analysis of an issue, as **Analyze Issue** writes it. It answers the analysis the issue keeps when nothing it rests on changed, else writes a new one; `{"force": true}` writes a new one, as **Analyze Again** does | A person |
| `/data-security-issue/<id>/analysis` | The analysis the issue keeps, as you may read it. It never asks OneUptime AI | A person or an API key |
| `/data-security-issue/<id>/fix-with-ai` | **Fix with AI** on an issue | A person |
| `/data-store/<id>/response-actions` | Which response actions the store can take now, and why not | A person or an API key |
| `/data-store/<id>/respond` | One response action on the store, such as **Block Public Access** or **Turn On Versioning**, with the issue it was run from | A person |
| `/data-security-ai-proposal/<id>/approve` | **Approve** on a change OneUptime AI proposes, which makes it with your own permissions. It takes the `expectedPlanFingerprint` of the proposal you were shown, and refuses one that changed since | A person |
| `/data-security-ai-proposal/<id>/dismiss` | **Dismiss proposal**, with `{"reason": "..."}`, which goes on the issue's timeline | A person |
| `/data-security-ai-proposal/<id>/undo` | **Undo** on a change OneUptime AI made: it is taken back, and the store is checked again | A person |
| `/security-case/<id>/exposure-assessment` | A security case's exposure assessment, as you may read it: what plain code works out of the store it is about, and OneUptime AI's write-up | A person or an API key |
| `/security-case/<id>/exposure-assessment/assess` | **Assess This Exposure**: starts the case's assessment, of the store `{"dataStoreId": "..."}` names when the case is about more than one | A person |
| `/security-case/<id>/exposure-assessment/draft` | **Draft With OneUptime AI**: OneUptime AI writes up every part no person edited. Nothing is sent | A person |
| `/security-case/<id>/exposure-assessment/edit` | One part in a person's own words, such as `{"part": "regulatorNotice", "markdown": "..."}`, which is never drafted again | A person |
| `/security-case/<id>/exposure-assessment/people` | Where the people the data is about live, such as `{"places": ["EEA", "GB"]}`; an empty list takes the answer back | A person |
| `/security-case/<id>/exposure-assessment/held-for` | Whether your organization holds the data for another organization, `{"forAnother": true}` or `false`; `null` takes the answer back | A person |

The [Terraform provider](/docs/terraform/index) has a resource for each kind of record you create - data stores you add yourself, custom data types, check settings, compliance settings, residency rules, owner and label rules - named after the record, such as `oneuptime_residency_rule`.

The [MCP server](/docs/ai/mcp-server) has create, get, list, update, delete and count tools for these records: Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Custom Data Type, Check Setting, Compliance Setting, Residency Rule and Data Security Setting. An AI assistant can then ask which stores hold card numbers, or what is open on a bucket, with your permissions. It also has [Ask AI's actions](#ask-ai), one call each, each making the very change its button makes, as you. The MCP server cannot show anyone a card, so an action that Ask AI asks about in every mode is refused there: the answer says why, and names the page in OneUptime where you make the change. So is a write of one of these records that makes the same change, such as an issue's `status` set to `Accepted` through `update_data_security_issue`, a data type turned off, or a place left out of a store's scans; every other field changes as before.

## Next steps

:::cards
- [Security Cases and Playbooks (SOAR)](/docs/telemetry/security-cases): Work the cases Data Security opens.
- [Label and Owner Rules](/docs/configuration/label-and-owner-rules): How rules match, and when they run.
- [Workflow Triggers](/docs/workflows/triggers): Run a workflow when an issue opens or a store is found.
- [Data Security Checks and Issues](/docs/data-security/checks-and-issues): What every issue means, and how to fix it.
:::
