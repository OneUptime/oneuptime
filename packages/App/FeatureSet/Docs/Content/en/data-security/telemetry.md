# Sensitive Data in Telemetry

Telemetry holds whatever your code writes: an email address in a log line, a card number in a span attribute, a token in a stack trace, a customer's question in a prompt, a user's IP address in a metric's label. Data Security treats each service's logs, traces, metrics, exceptions and AI conversations, and each RUM application's sessions, as data stores of their own. It samples them every hour, finds sensitive data in them as it does in a bucket, and **Scrub It** turns a finding into a rule that hides that data at ingest from then on, in the service it was found in.

There is nothing to set up: each service's telemetry is scanned every hour, unless **Scan Telemetry** is off in the project's settings. To leave one service's logs, traces or another of its signals out, turn **Scan Content** off in that store's **Settings**: from the next scan, none of it is read.

:::cards
- [What is read](#what-is-read): The attributes, bodies, messages and prompts of each signal.
- [How a scan samples](#how-a-scan-samples): The newest records of each service, every hour.
- [Scrub It](#scrub-it): Hide a finding at ingest, in the service it was found in.
- [Contained on its own](#contained-on-its-own): A secret hidden with nobody pressing anything, where that is proven safe.
- [Fix it in the code](#fix-it-in-the-code): One pull request that stops a service writing all of its leaks.
- [Drop This Metric](#drop-this-metric): Stop storing the metrics whose names hold sensitive data.
- [What counts as scrubbed](#what-counts-as-scrubbed): When a scrub rule already covers a finding.
:::

## How it works

```mermaid title="From a log line to a scrub rule"
flowchart TB
    code["Your code writes an<br/>email into a log line"] --> stored["OneUptime stores<br/>the log"]
    stored --> scan["The hourly scan<br/>samples the logs"]
    scan --> finding["A finding: Email address<br/>in attributes.user.email"]
    finding --> issue["An issue on the<br/>service's Logs store"]
    finding --> scrub["Scrub It makes<br/>a log scrub rule"]
    scrub --> ingest["New logs are masked<br/>before they are stored"]
```

A finding a scrub rule covers is marked scrubbed: what OneUptime stores of that data is old data waiting for its retention. The code still writes it, though, so the two telemetry checks count it as contained, not fixed: their issue resolves as **Contained at ingest** once every finding is scrubbed, and as **Fixed in code** only once a code fix's new version stops writing the data (see [What happens to an issue](/docs/data-security/checks-and-issues#what-happens-to-an-issue)).

## What is read

| Store | What is read | Where a finding points |
| --- | --- | --- |
| Logs | Every attribute, and the body | `attributes.<key>`, `body` |
| Traces | Every span attribute, and every span event's attributes | `attributes.<key>`, `events.<event>.<key>` |
| Exceptions | The message, the stack trace and the attributes | `message`, `stackTrace`, `attributes.<key>` |
| AI Conversations | The prompts and answers of every AI call, under the keys the GenAI conventions put them in, and every other attribute | The key they are in, such as `gen_ai.input.messages` or `gen_ai.prompt[].content` |
| Session Replays | The attributes of a RUM application's spans and logs, its sessions' attributes, the tags `setTags()` and `addTag()` gave its sessions, the traits `identify()` gave its users and the user reference it was told | `spans.attributes.<key>`, `logs.attributes.<key>`, `sessions.attributes.<key>`, `sessions.tags.<key>`, `sessions.identifiedUserTraits.<key>`, `sessions.identifiedUserLabel` |
| Metrics | Every attribute of a data point, its resource's among them, and the metrics' names | `attributes.<key>`, `attributes.resource.<key>`, `name` |

Numbered keys are folded into one location: `gen_ai.prompt.3.content` is `gen_ai.prompt[].content`, so the twenty messages of a chat are one finding, not twenty. Attributes OneUptime adds itself, which start with `oneuptime.`, are not read. A session's tags are read whatever their key, since the recorder adds none of its own. A tag is stored as it was sent, in every masking mode, and everyone who can list sessions reads it: more people than may read a session's user and traits.

### Metrics

A metric's attributes are its series' labels. They are the same on every data point of a series, so a metric that writes a thousand points a minute may hold three values, and a label that leaks a user's email adds a series, not a point. So a metric is sampled by its series, not by its points:

- **A point of each series.** Each metric is read at the newest minute it wrote in the last hour: one data point of each of up to 100 of that minute's series, however often the metric is sent, so a busy series never crowds out a quiet one. A value is classified once, however many series repeat it, so a finding counts the distinct values at its place.
- **New metrics first, then the rest in turn.** Which metrics a service wrote, and when each first wrote in the last day, comes from the per-minute rollup the metrics table keeps, never from its points. Each scan reads a service's busiest metrics, the likeliest to have many series. Then come the metrics it started writing in the last 2 hours, since new code is where a new leak usually comes from, and then the next of its other metrics, in a fixed order, from where the last scan stopped. New metrics take at most half of those turns, so the others always keep theirs.
- **Every metric within a set time.** A scan gives each service 10 of its reads, fewer when the project has more than 10 services. The reads a service leaves unused, because it has fewer metrics, go to the services that still have metrics waiting their turn, one at a time, so none is wasted and no service gets less than its share. A service's busiest 5 take 5 of its reads, and the rest read its other metrics in turn: a service of M metrics that gets r reads in turn has each of them read at least once every M ÷ r hours, rounded up. That is 60 hours for a service of 300 metrics that gets only its own 5, and 11 hours when two other services of 300 metrics share its project, as each then gets 28 or 29. While it keeps starting new metrics every hour, it is at most twice that.
- **Each metric's own range.** The metrics are read together, each by its own range of the table's primary key. A metric whose newest minute holds more than 16,384 points, such as one labeled with each user's email, is read on its own, and the read stops at its first points, so it costs no more than any other metric.

A finding names the attribute, such as `attributes.user.email`, or `name` for data in a metric's name. Its records are the data points it was found in: each shows its metric and the attribute's value, masked, and opens in **Metrics** on that metric, grouped by that attribute. Where a metric's name holds sensitive data, the name is masked too, and the record opens the service's metrics instead.

### Why a replay's recording is never read

A session replay's recording holds the text of the pages people saw. Watching it takes a permission of its own, and a finding read out of it would show masked page text to everyone who can read Data Security. So a replay is read by its attributes only: the spans, logs and session details beside the recording. The recorder already masks what it records in the browser, and log scrub rules run over recordings too (see [Session Replay](/docs/telemetry/session-replay)).

### AI conversations

An AI call's prompt carries the whole chat before the person's newest message, so up to 16,384 characters of each value of an AI call are read. When AI conversations hold sensitive data, two more things follow: the AI provider the calls went to is a flow of that data, and [Sensitive data is being sent to an AI provider](/docs/data-security/checks-and-issues#ai) fails on the store.

The conversations of a [company AI tool](/docs/telemetry/ai-company-tools) are left out. Only Project Owners and Project Admins may read them, and a finding lands where everyone who reads Data Security reads it, so those services' spans are never read, and their AI conversations are reported as not read.

## How a scan samples

Every hour, each signal's newest records of the last hour are read, and classified field by field as any other store's are (see [Fields and columns](/docs/data-security/data-types#fields-and-columns)):

| Limit | Value |
| --- | --- |
| Records of each service and signal | **Telemetry Sample Size**, 500 by default, never more than 1,000 |
| Services or RUM applications read per signal | The 200 busiest |
| Records in one read | 5,000, shared between the services; 500 for AI calls |
| Characters of a log body, an exception message or a stack trace | 8,192 |
| Characters of an attribute value | 4,096 |
| Characters of a value of an AI call | 16,384 |
| Attributes of one record | 128; 64 for an AI call |
| Events of one span, and attributes of one event | 16 and 32 |
| Locations of one store | 500 |
| Metrics read in one scan | 100 shared between the services, at least one of each; 10 of each service, half its busiest and half its new and other metrics in turn, and the reads a service leaves unused go to the others, in turn |
| A new metric | One whose first point of the last 24 hours came in the last 2 hours |
| Series of one metric | A data point of each, of its newest minute, at most 100 |

Every value is cut short in the database, so no long value leaves it, and each read stops after 30 seconds. A read that fails is a warning on the stores it was for; the scan goes on with the next one.

To leave something out, add it to the store's **Scan Exclusions**: a location named whole (`attributes.http.url`), everything under one (`attributes.http`), or an attribute key named bare (`http.url`).

## Scrub It

**Scrub It** on a finding makes the rule that hides that data type at that location from then on, or points at the enabled rule that already does:

:::steps
### Open the finding

Open the issue - **Where It Was Found** lists each finding behind it - or **Data Security > In Your Telemetry**, where **Show Records** opens the records a finding was found in beside the list.

### Press Scrub It

Click **Scrub It**. A dialog says what the rule would do before anything is made: whose records it changes, what it does with what it finds, and what reads the values it would hide. Click **Scrub It** in it to make the rule. OneUptime makes a log scrub rule for logs and a RUM application's logs, a trace scrub rule for spans, exceptions and AI calls, on the part of the record the finding is in, and a metric pipeline rule for a metric's attribute.

### Fix the code too

The rule hides new data before it is stored. Data already stored stays until its retention ends, so fix the code that writes it: the finding names the service and the attribute, and on the issue's page **Show the records it was seen in** shows the log lines, spans, exceptions, sessions or metric data points it was found in, the data highlighted in each (see [Where a telemetry issue's data was found](/docs/data-security/checks-and-issues#where-a-telemetry-issues-data-was-found)). **Fix with AI** on the issue opens one pull request for every leak of the service: see [Fix it in the code](#fix-it-in-the-code).
:::

The rule is named for what it hides, such as "Data Security: Email address in log attributes of checkout", or "Data Security: Password or secret in db.password of checkout" for a rule that names its attribute, and is listed with your other scrub rules (see [Drop Filters & Scrub Rules](/docs/telemetry/drop-filters-and-scrub-rules#scrub-sensitive-data)). It is the narrowest rule that hides the finding's data, the first of these that fits:

| Finding | Rule Scrub It makes |
| --- | --- |
| Email address, card number, US Social Security number, phone number, IP address, postal code or precise location | The built-in pattern of that type, masked. An IP address is redacted, or hashed where [Security Events](/docs/telemetry/security-events) reads those records, so it can still name the address to block. |
| Any other data type a pattern finds on its own, such as a GitHub token | A **Custom Regex** rule made from the data type's own patterns. A secret is redacted. Where some of the finding's values were found only beside the words that name its type, or under a key that names it, such as nine digits beside ITIN, those patterns keep them: the rule that names the attribute is made instead, and in a log body, where no rule can name them, the finding stays unscrubbed. |
| One of your own data types, with a pattern | That pattern, only in the attribute it was found in |
| A data type told apart by the words around it, such as a routing number | Its shape, only in the attribute it was found in |
| A data type found from the field's name, such as a person's name under `customer_name` or under a URL's `full_name` parameter, or a value under a key that names a secret | A **Named Attributes** rule, which hides the whole value of that attribute |
| A value under a key that looks sensitive, where nothing narrower hides it | A **Sensitive Attribute Keys** rule, which redacts the whole value of every such attribute |
| Any data type in a metric's attribute | A **Redact Attribute** metric pipeline rule for the service, which replaces the attribute's values that hold the data type with `[REDACTED]`. For an IP address, an email address, a card number, a phone number, a US Social Security number, a postal code or a precise location, its filter is **Matches Pattern Type** of that type, which finds what a log or trace rule of that **Pattern Type** finds, IPv6 addresses, values percent-encoded, in another script or typed in fullwidth, and a number beside the word that names it, or alone under an attribute whose key names it, among them. For another data type, it is the type's own pattern, and where no pattern finds the data type, or some of the finding's values were found only beside their words, the rule replaces every value of the attribute |

### Proven on the records it was seen in

Before the dialog says what the rule would do, OneUptime runs each rule it could make on the records the finding was seen in, and on the newest records of its service with a value at that place, through the very code ingest runs, and asks the scanner what is left. The first rule that hides the data in every value that held it, and changes at most 5 in 100 of the other values there, is the one. The dialog says how many records it was run on, how many values held the data and how many others it changed. A pattern that would change more is never offered: the rule that names the attribute is, saying what else it changes.

The proof is kept with the rule, and the scrub rules list shows **Proven** on its row until the rule is changed. An exception's rule is run on the exceptions the data was seen in, as ingest scrubs the exception a span records. A session replay's rule is run on the sessions, browser logs or browser spans the data was seen in, and on the newest of its RUM application with a value at that place: a session's tags as session replay ingest scrubs them, as a log's attributes. Where no record is left to run a rule on, such as records past their retention, the rule is made as it is planned, and the dialog says so. For a secret, that is the rule that hides its attribute's whole value, where there is one: no record proved that the type's pattern finds all of it.

A log or trace rule is for the service the finding was found in: it scrubs that service's logs or spans, and other services' stay as they are, so nothing that reads theirs changes. The scrub rules list's **Scope** column says which service a rule is for. A finding in a RUM application's session replays makes a rule for every service and app of the project, since log rules scrub replays and sessions' tags too, and the dialog says so. If the service no longer exists, **Scrub It** says so and makes no rule.

The dialog names, each as a link, the monitors, dashboards with their widgets, saved views, recording rules and SLOs that read the values the rule would hide, and what happens to them: a filter on a hidden value stops matching, and a group by one no longer shows the real values. It also says what [Security Events](/docs/telemetry/security-events) would lose when it reads those records: with IP addresses hidden, its events cannot name the address to block. What you cannot see is counted, never named. The dialog never stops the rule: it says, and you decide. The scrub rule forms show the same before a rule is saved or turned on.

Some findings cannot be scrubbed by a rule, and **Scrub It** says why. A metric's attribute always can be, since its rule can hide every value of the attribute:

- A data type found from field names alone in a log body, such as a person's name: no rule can tell it apart from the rest of the message. Send it as an attribute, which a **Named Attributes** rule hides, or stop sending it.
- Every rule tried hid far more than the data: each was run on the records it was seen in, and changed too much else. Stop sending it in the code that writes it.
- A document marking: hiding the word would not hide the document.
- A session's user, its traits and its attributes (`sessions.identifiedUserLabel`, `sessions.identifiedUserTraits.*`, `sessions.attributes.*`): session replay ingest runs no scrub rules over them. A session's tags (`sessions.tags.*`) can be scrubbed: ingest runs log scrub rules over them, as over a log's attributes.
- A metric's name (`name`): the code that creates the metric sets it, and a pipeline rule can only rename a metric whole. Rename the metric, and send what varies in its name as an attribute instead. Until then, **Drop This Metric** can stop storing those metrics.

**Scrub It** makes the rule as you, under your own permissions: Project Owners and Project Admins can press it, and so can a team that may create log scrub rules, trace scrub rules for spans, exceptions and AI calls, and metric pipeline rules for metrics.

## Contained on its own

While OneUptime AI works on Data Security issues (see [OneUptime AI in Data Security](/docs/data-security/ai)), a telemetry issue is contained with nobody pressing anything, where that is proven safe. For each place the issue counts, OneUptime AI plans the rule **Scrub It** would make, proven the same way, and makes it on its own only when all of these hold:

- **The data is a secret**, such as a password, a token or a key.
- **The rule is proven** on the records the data was seen in: it hid the data in every value that held it.
- **It changes nothing else there**: none of the other values at its place.
- **Nothing reads what it hides**: no monitor, dashboard, saved view, recording rule or SLO, and nothing Security Events needs.
- **It is for the service** the data was seen in. A rule can't be for one RUM application, so a session replay's rule is for every service and app of the project, and nothing anywhere in the project may read what it hides.

Everything else is proposed instead, on **Data Security → AI** and on the issue's page, saying how the rule was proven and what reads what it would hide: personal data, a rule something reads, one that changes other values, one no record was left to run on, one for every service where the data was seen in one service's telemetry, and any place whose earlier rule a person undid or dismissed. A Data Security AI rule that sets **Contain** to **Automatically** for an issue lets proven personal data be hidden on its own too. No rule lets a change that is not proven safe run on its own.

A metric's attribute is held to the same conditions. Its rule is run on the data points the finding was seen in, and on the newest of its service with a value in that attribute, through the metric pipeline ingest runs, and what reads it is every monitor, dashboard, recording rule and SLO that reads one of the service's metrics that carried the attribute in the last day.

Where none of **Scrub It**'s rules can hide the data, such as one of your own data types with no pattern, OneUptime AI writes one: a pattern for the data, or the attribute to hide whole. It is told the data type, where it is, the names of the attributes beside it and the shapes of the values, such as `AA-9999` for `AB-1234`, never a value, and what it writes is proven on the records like any other rule before it is proposed or made. It is asked once for each place: what it wrote, or that it could write nothing, is kept with the finding, so when the issue is worked on again, what it wrote is proven again on the newest records and no AI credits are spent. It is asked again when what it would be told changes: the data type, where the data is, the names beside it or the shapes of its values. A call that fails keeps nothing, so the place is asked the next time.

A change OneUptime AI made on its own:

- **Is on the issue's timeline**, with the rules it made, how each was proven, and **Undo**, which deletes them. **Data Security → AI** has the same **Undo**. A place whose rule you undo is never contained on its own again: OneUptime AI proposes it instead.
- **Is emailed** to the store's owners and the service's owners.
- **Says to rotate a secret.** Hiding a secret stops new copies only: the secret still works, and the records stored before the rule keep it until their retention ends. The timeline and the email say where it was seen.

New findings in a service whose issue is open already are contained the same way, once the hourly scan finds them.

## Fix it in the code

A scrub rule hides new data at ingest, but the code still writes it. **Fix with AI** on a telemetry issue asks OneUptime AI for one pull request that stops the service writing every leak OneUptime still sees in its telemetry: this issue's and the service's others, those contained at ingest included. A dialog shows what the pull request will do before anything starts, and **Open Pull Request** asks for exactly that.

:::steps
### Find where each leak is written

Before OneUptime AI starts, Data Security reads the records each leak was seen in again, inside OneUptime, and keeps only where the code wrote them:

- **A span or an AI call**: the file, line and function its `code.*` attributes name, and the span's name.
- **An exception**: its own top frames, those in the service's code.
- **A log line**: the file, line and function its attributes name, when it has them, its logger, and the line as a template, each value replaced by its type's name, such as `User <Email address> signed up`, and each word that isn't one code writes log lines with, such as a person's name or a username, as `<value>`, however many of its records share the word: `Payment declined for Maria Gonzalez` is `Payment declined for <value>`, and `Ticket assigned to jdoe`, read from every record of the line, is `Ticket assigned to <value>`. A line written in German, French, Spanish, Portuguese, Italian, Dutch or Japanese keeps the code's words of that language too: `Zahlung für Maria Gonzalez abgelehnt` is `Zahlung für <value> abgelehnt`, and `田中さんの注文が失敗しました`, its words written together, is `<value>の注文が失敗しました`. A line in another language keeps none of its words, and OneUptime AI finds where it is written by the rest: its file and line, its function or its logger. A span's name and a metric's name are read the same way.
- **A metric**: the metric's name.
- **Any leak**: its attribute key, such as `user.email`, which code usually writes as it is.

### Choose the repository

The pull request goes to the repository that holds the files the records name, matched as a stack trace's files are. A leak whose records name no file goes where the service's other leaks are, else to the repository named like the service, or to the project's only one. In a repository that holds several services, OneUptime AI works in the service's folder: the one those files share, else the one the service's production reviews use. When nothing decides, you pick, from the repositories you may ask OneUptime AI to work in.

### Open the pull request

The dialog says how the code will change, lists each leak with where it is written, and names the repository, why it is the one, and the files OneUptime AI starts from. **Open Pull Request** asks for that plan: when a leak was found or fixed since you opened it, nothing starts, and the plan is shown again.
:::

How the code changes depends on how many places write the data:

| Where the data is written | What the pull request does |
| --- | --- |
| In three places or fewer | Changes the code at each place: leaves the value out, or masks or hashes it before it is sent |
| In more than three places | Adds one redaction step where the service sets up its telemetry, with a test, instead of an edit at every place |
| Where your scrub rules already hide it at ingest | Adds that redaction step for those keys too, so the code does what ingest does |

One pull request fixes one service in one repository: a service whose leaks are written in two repositories gets one in each. While it is being written, **Fix with AI** on any of the service's issues points to it, and no second one is started.

OneUptime AI is sent the places, keys, data types and templates, never a value of your data, a masked sample or a record, and the coding agent reads none of your telemetry while it works. The pull request's description lists the leaks and links the issues it fixes, and never quotes a record.

Each issue the pull request fixes keeps it: its **How to Fix** card says whether it is being written, open, merged or closed, with links to the pull request and the task, and once it merged, what production showed. The issue's timeline says when it opened. The issue resolves as **Fixed in code** once the service's new version no longer writes the data (see [What happens to an issue](/docs/data-security/checks-and-issues#what-happens-to-an-issue)).

A secret needs more than a code fix: the code stops new copies only, and the secret still works. The pull request, the issue's timeline and its **How to Fix** card say to rotate it, and the card lists where it was seen.

With **Work on new issues** on, OneUptime AI also proposes each service's fix on its own, the riskiest service first, on **Data Security → AI** and on the service's riskiest issue. Out of the box it waits for you. A Data Security AI rule that sets **Fix** to **Automatically** for the service's riskiest issue opens the pull request without asking, in a repository something decided. The repository's **Max Open Fix Pull Requests** caps both: at the cap, a pull request a rule would open waits for you, and no new fix pull request opens until one is merged or closed.

### A RUM application's front end

**Fix with AI** on a session replay issue does the same for a RUM application: one pull request that stops its front-end code sending every leak OneUptime still sees in its browser logs, its browser spans and its sessions' details. Where each leak is written comes from the records it was seen in, read inside OneUptime:

- **A browser log or span**: the file, line and function its JavaScript stack resolves to through the source maps your builds uploaded (see [Source Maps](/docs/telemetry/source-maps)), else its `code.*` attributes; the log's line or the span's name as a template; and the page it was written on, by its path only, each ID and value in it masked.
- **A session's user details**: the session recorder's `identify()` call that gave them, and the page the session started on.
- **A session's tags**: the `setTags()` or `addTag()` call that gave them, and the page the session started on.

The pull request goes to the repository that holds those files, else to the one that holds the most of the files the newest release's source maps name, else to the repository named like the application's **App Identifier**, or to the project's only one; when nothing decides, you pick. It changes the browser code at each place, where a session's user is identified by an opaque ID and never an email, and a tag holds an opaque value or is left out, or adds one redaction step where the application sets up its browser telemetry. A session's recording is never read, and the coding agent reads none of your telemetry. Each issue resolves as **Fixed in code** once the application's new release no longer sends the data. OneUptime AI does not propose an application's fix on its own yet: ask for it with **Fix with AI**.

## Drop This Metric

No rule takes the data out of a metric's name, so until the code that names the metric is fixed, the data keeps arriving. **Drop This Metric** on a finding in a metric's name stops storing the metrics whose names hold it, at the cost of their data, so it only happens when you ask for it:

- **One service's metrics.** It makes a **Drop** metric pipeline rule for the finding's service: every new data point of a metric whose name holds that data type is dropped before it is stored. Its filter is the data type's own pattern on the metric's name, so a type no pattern can find, such as a person's name, or a finding found only beside the words that name its type, cannot be dropped, and the dialog says why.
- **Said before it is done.** The dialog says that those data points are lost for good, how many of the service's metrics written in the last day have such a name, what reads them and so gets no new data, that what is stored already stays until its retention ends, and how to undo it. Nothing is dropped until you tick that you understand.
- **What reads them, and what happens to it.** The dialog names, each as a link, every monitor, every dashboard with its widgets that read those metrics, every Metric SLO of the service and every metric recording rule that reads them. Monitors can no longer alert on their values, widgets show no new data, SLOs count no new events from them, and recording rules' output metrics no longer include them. Under each recording rule, it also names what reads the rule's output metric, and what reads theirs in turn, up to three output metrics down the chain. A widget's link opens its dashboard at that widget. What you cannot see is counted, never named.
- **As you, on the record.** The rule is made under your own permission to create metric pipeline rules: Project Owners and Project Admins can make it, and so can a team that may create metric pipeline rules. The audit log records who made it.
- **Undone by deleting the rule.** The rule is named for what it drops, such as "Data Security: drop metrics named with Email address", and listed with your other metric pipeline rules under **Metrics → Settings → Pipeline Rules**. Delete it or turn it off, and those metrics are stored again from then on. What was dropped meanwhile does not come back.

The finding is then marked **Dropped**, and counts as scrubbed: no more of that data is stored.

## What counts as scrubbed

A finding is marked scrubbed only when ingest would run an enabled rule over it and the rule would find its data type:

- **The right records.** Log rules cover logs, a RUM application's logs and its sessions' tags. Trace rules cover spans, exceptions and AI calls: an exception is a copy of its span's exception event, so the rules that scrub events scrub it.
- **The right part.** The rule's **Fields to Scrub** include the part of the record the finding is in, or the rule leaves them at their default.
- **The right service.** A log or trace rule for one service covers only that service's findings. A rule for no service covers every service's.
- **A pattern that finds the type.** A built-in **Pattern Type** finds its own data type: **Email Address** finds email addresses, **Credit Card Number** card numbers, **SSN (Social Security Number)** US Social Security numbers, **Phone Number** phone numbers, **IP Address** IP addresses, **Postal Code** postal codes and **Coordinates** precise locations. A **Phone Number**, **SSN (Social Security Number)**, **Postal Code** or **Coordinates** rule reads a value under an attribute's key as Data Security reads the field, so it also covers a national number, nine digits, a US ZIP code or one coordinate found alone under a key that names them, such as `user.phone`, `customer.ssn`, `address.zip` or `location.lat`. **Sensitive Attribute Keys** covers every value under a key that looks sensitive, whatever the value is.
- **A rule proven on the finding's records.** A rule OneUptime made and proved on the records a finding was seen in covers that finding, whatever its pattern, for as long as it is the rule that was proven: change its pattern, its attributes, its action, its fields or its service, and it no longer does.
- **A Named Attributes rule** covers a finding in an attribute it names, or one nested under it.
- **Your own custom patterns otherwise never count.** A **Custom Regex** you wrote covers a finding only when it is exactly the pattern **Scrub It** makes for its type, and only when that pattern found every value of the finding: one with values found only beside the words that name its type, or under a key that names it, such as nine digits beside ITIN or a `123` under `cvv`, or by the names-and-addresses model, holds values the pattern keeps. A finding found before OneUptime kept how it was found counts as found so, where its type can be, until its next scan. A **Custom Regex** rule **Scrub It** made for a postal code or a precise location is moved to the **Postal Code** or **Coordinates** pattern type when you upgrade, so it hides the ZIP codes and the lone coordinates beside their words or under their keys too, and covers its finding. A finding keeps only masked samples, which no pattern can be tried on, so OneUptime could not prove that your pattern hides the data, and a finding wrongly called scrubbed is a leak nobody looks at.
- **A metric's attribute.** A **Redact Attribute** or **Remove Attribute** metric pipeline rule of that attribute's key, for the finding's service or the whole project, covers it when it has no filter, or exactly the filter **Scrub It** makes. A filter you wrote never counts, for the same reason. A rule **Scrub It** made for an IP address, an email address, a card number, a phone number, a US Social Security number, a postal code or a precise location before its filter was **Matches Pattern Type** is moved to that filter when you upgrade, so it hides IPv6 addresses, numbers typed in fullwidth and numbers beside the word that names them too, and covers its finding.
- **A metric's name.** A **Drop** metric pipeline rule for the finding's service or the whole project covers it when it has exactly the filter **Drop This Metric** makes, or no filter at all, which stores none of the service's metrics. Such a rule with no filter covers every finding in those metrics.

A rule that is turned off, or that scrubs nothing, never counts. Coverage is worked out again after every scan, so a rule you add or remove by hand changes what is marked scrubbed within the hour.

## Next steps

:::cards
- [Drop Filters & Scrub Rules](/docs/telemetry/drop-filters-and-scrub-rules): Every scrub rule option, and the rules you write yourself.
- [Data Security Checks and Issues](/docs/data-security/checks-and-issues): The two telemetry checks and the AI checks.
- [Data Flows, Access and Residency](/docs/data-security/flows-access-residency): The AI providers and hosts your services send data to.
:::
