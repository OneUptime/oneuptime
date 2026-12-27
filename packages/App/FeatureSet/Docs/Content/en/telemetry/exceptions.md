# Exceptions

Exceptions collects the errors your code throws and groups every occurrence of the same error into one exception, with its stack trace, its trend and the requests it happened in. Triage them like a to-do list: fix, resolve, or archive the noise, and let AI open a pull request for the ones it can fix.

:::cards
- [Where exceptions come from](#where-exceptions-come-from): Spans and logs your services already send.
- [Triage the list](#triage-the-list): Unresolved first, noise hidden.
- [An exception's page](#an-exceptions-page): Stack trace, occurrences and context.
- [Fix it with AI](#fix-it-with-ai): A pull request with the fix, or a regression test.
- [Find and fix new and rising exceptions with AI](#find-and-fix-new-and-rising-exceptions-with-ai): Pull requests for the exceptions OneUptime finds.
:::

## Where exceptions come from

You do not send exceptions separately. OneUptime finds them in the telemetry your services already send:

- an exception event on a span, which is what OpenTelemetry's `recordException()` writes;
- a log with the `exception.type`, `exception.message` or `exception.stacktrace` attributes;
- a log at Error or Fatal severity whose message holds a stack trace, when the log was not written inside a span (the span reports it already).

Each occurrence is grouped with the earlier ones of the same error into one exception:

```mermaid title="How an occurrence joins its exception"
flowchart TB
    span["Exception event<br/>on a span"] --> fp["Fingerprint: service,<br/>type, message, stack"]
    log["Error log with<br/>a stack trace"] --> fp
    fp --> seen{"Seen before?"}
    seen -->|"No"| new["New exception,<br/>Unresolved"]
    seen -->|"Yes"| count["Counted again;<br/>reopened if Resolved"]
```

- **One exception per service and error.** The fingerprint is made from the service, the exception type, the message and the stack trace. Values that change from call to call are taken out first: UUIDs and other IDs, timestamps, IP and email addresses, and numbers of seven digits or more. So `Order id=1042 not found` and `Order id=2077 not found` are one exception. A new exception is grouped by its type and the functions and files of your own code in its stack trace instead: line numbers, library frames and the message are left out, so variants thrown from the same code are one exception. Without a stack trace, its message groups it, as above, with card numbers written in groups, Social Security numbers and phone numbers, international ones included, taken out too, so `Invalid SSN 123-45-6789 on file` and `Invalid SSN 987-65-4321 on file` are one exception, and so are `call +44 20 7946 0958 failed` and `call +49 30 123456 failed`. Exceptions recorded before this grouping keep theirs.
- **A new occurrence reopens a resolved exception.** If it happens again after you resolved it, the fix did not hold, and the exception is marked **Regressed**. An occurrence from before you resolved it that reaches OneUptime late does not reopen it.
- **An archived exception stays archived.** Its new occurrences are still counted, but they stop notifying.

> [!TIP]
> To keep an expected error out of Exceptions, such as invalid input your service rejected, set the `error.class` attribute to `user-error` or `expected-denial` on the span's exception event. OneUptime then records no exception for it.

## Before you begin

- **Spans or logs arriving.** Instrument your services with [OpenTelemetry](/docs/telemetry/open-telemetry). The **Setup Guide** tab shows the code for your language.
- **A role that reads telemetry.** Project Owner, Project Admin, Project Member, Viewer, Telemetry Admin, Telemetry Member or Telemetry Viewer, or a custom role with the Read Exceptions permission. Resolving and archiving takes Project Owner or Project Admin, or the Edit Exceptions permission.

## Triage the list

:::steps
### Open Exceptions

Go to **Products → Observability → Exceptions**. The badge on the **Exceptions** tab counts the unresolved issues, and the list opens on the **Unresolved** exceptions.

### Pick a status

Switch between **Unresolved**, **Resolved**, **Archived** and **All**. The chart above the list shows how many occurrences were **Unhandled** and how many **Handled** over time. A row marked **Regressed** came back after it was resolved, and one marked **New** was first seen in the last 24 hours.

Each row also shows how many users the exception affected in the time range you picked, and a small chart of its occurrences over that range. An occurrence names its user with the `user.id`, `enduser.id` or `enduser.pseudo.id` attribute, on the exception event, its span or log record, or its resource; occurrences that name no user are not counted. A user ID a scrub rule hid is never counted as a user. A hashed ID still counts once, as a hidden user; occurrences whose ID was redacted or masked count as events with a hidden user, since they can't be told apart.

### Choose what counts as an issue

**Issues**, the default, hides user errors and expected denials, so the list shows what needs a fix. **User errors** shows only those, and **All** shows every exception.

### Search and filter

Type a query such as `type:TypeError env:production`, see [Search Syntax](/docs/telemetry/search-syntax#exceptions), or click a value in the **Filters** sidebar: a service, a host or other resource, an **Exception Type**, an **Environment** or an **Error Class**. Click the minus beside a value to leave those exceptions out instead. **Assigned to me** shows only the exceptions assigned to you, and the sort menu orders the list by **Last seen**, **First seen** or **Most events**.

**Saved Views** keeps the list under a name, for everyone in the project: the search, filters, time range, status, what counts as an issue, **Assigned to me**, the sort and the page size. A view with **Assigned to me** shows each person the exceptions assigned to them, and **Clear view** puts the list back as it first opens. The page's address names the view you picked, so a link you share opens it. Saved views otherwise work as they do in the [Logs Explorer](/docs/telemetry/logs-explorer#save-a-view).

### Open an exception

Click a row to open the exception's page.
:::

## An exception's page

Every page of an exception opens under the same header: its type and message, its status, whether it was handled, its error class and environment, and its facts: how many times it happened, when it was first and last seen, its service and who it is assigned to. On every page but **Settings**, which has buttons of its own, **Resolve** and **Archive** sit beside them, and the ⋯ beside those holds **Resolve in next release** and **Create monitor**.

The page's side menu groups what you do with an exception:

| Page | What it shows |
| --- | --- |
| **Overview** | **Where it happened**: the line of your code it was raised from. Its trend over time, and its latest occurrence: the release, environment, fingerprint, span, trace and user session. At the top, OneUptime AI's explanation of what happened, when AI is on. |
| **Stack Trace** | The frames of the stack. For browser code, the original files and lines, once you upload [Source Maps](/docs/telemetry/source-maps) for the release. |
| **Occurrences** | Every occurrence, with its time, its message and the trace it happened in. |
| **Context** | The latest occurrence's attributes, its session replay when one was recorded, and the steps that led up to it. |
| **Logs** | The logs written around the latest occurrence. |
| **Fix with AI** | One AI task that fixes the exception with a pull request, and the others folded under it. |
| **Settings** | Resolve or archive the exception. It is under **Manage**, which starts collapsed. |
| **Audit Logs** | Who resolved, archived, assigned or merged the exception, and when. It is under **Manage** too. |

**Where it happened** shows the first frame of your own code, the most likely place the error was raised: its original file and line once a source map resolved it, the code around it when the map carried it, and up to three frames of your code that called it. With no frame in your own code, it shows the innermost frame of the stack trace. **View full stack trace** opens every frame on **Stack Trace**. When the latest occurrence recorded no structured frames, the card shows the first lines of the stack trace as they are (the last lines of a Python traceback, where the error is), and an exception without a stack trace has no card.

## Resolve, reopen and archive

The buttons at the top of the exception's page and the ⋯ beside them, its **Settings** page and the ⋯ menu on its row in the list change its status:

| Action | When to use it | What happens next |
| --- | --- | --- |
| **Resolve** | You deployed the fix. | It leaves the **Unresolved** list. A new occurrence reopens it. |
| **Resolve in next release** | The fix ships in your next release. | It leaves the **Unresolved** list. Occurrences from the release it was last seen in do not reopen it, and one from any other release does. |
| **Reopen** | The fix did not work. | It is unresolved again. |
| **Archive** | It is noise you do not plan to fix. | It leaves the list. New occurrences are counted but stop notifying. |
| **Unarchive** | You want to hear about it again. | It is back in the list it belongs to. |

**Resolve in next release** is in the ⋯ at the top of the exception's page, in the row's ⋯ menu, under **Bulk Actions** and on **Settings**, while the exception's occurrences name their release: the `service.version` resource attribute.

**Settings** shows who last resolved or archived the exception, and when. Its buttons read **Mark as Resolved** or **Mark as Unresolved**, and **Archive** or **Unarchive**.

To change several at once, tick their rows in the list, or the box above the rows for every exception on the page, and use the same actions under **Bulk Actions**. Once every exception on the page is ticked, the line above the rows offers to select every exception that matches the list's search and filters, on every page, up to 10,000 at a time; an action on them then asks before it changes them. It says which exceptions it changed, which it left as they were, and why.

**Assign**, under **Assignee** in the exception's header, gives it to one person or one team; click their name to give it to someone else, and the × beside it to unassign it. Each row shows who owns it, its ⋯ menu offers **Assign to me**, and **Assign to…** under **Bulk Actions** assigns several at once. The person it is assigned to, or each member of the team, gets a notification as the **Exception assigned to me** row of their [Notification Settings](/docs/notifications/notification-settings) says; whoever assigned it does not.

**Create monitor**, in the ⋯ at the top of the exception's page, opens a new [Exceptions monitor](/docs/monitor/exceptions-monitor) for this exception's type in its service, to alert you when it happens again. It is offered to those who may create monitors.

**Activity**, at the bottom of the exception's **Overview**, says who changed it and when, newest first: who resolved, reopened, archived or assigned it, merged another exception into it or unmerged one, and when it came back after it was resolved. Every change is there, made on the exception's page, in the list, under **Bulk Actions**, through the API or by OneUptime itself, and a change made with an API key carries the key's name.

## Error classes

Every exception has an error class, which says whose problem it is. OneUptime AI sets it when it triages an insight about the exception, such as a new or spiking exception: see [AI SRE](/docs/ai/ai-sre#insights-proactive-detection). An exception it has not triaged stays `unknown`.

| Class | What it means | In **Issues** |
| --- | --- | --- |
| `code-fault` | A defect in the code. The only class AI fixes on its own. | Yes |
| `infrastructure` | A timeout, a dropped connection or exhausted resources. | Yes |
| `unknown` | Not classified yet. | Yes |
| `user-error` | The result of invalid input from a user. | No |
| `expected-denial` | A check doing its job, such as a refused login. | No |

With **Archive exceptions that are expected** on, in the settings of AI Insights, exceptions the triage finds to be expected denials are archived for you.

## Explain it with AI

At the top of an exception's **Overview**, **Explain with OneUptime AI** asks OneUptime AI what went wrong. It reads the stack trace, the trace and logs of the latest occurrence, and the deploys of the service around the time the exception started, and answers in the **What happened** card:

| Part | What it says |
| --- | --- |
| **What happened** | A sentence or two, how sure OneUptime AI is, and where the fault lies: the code, a dependency, the infrastructure, bad input or the configuration. |
| **Likely root cause** | The cause, and the frame, span, log line or deploy that shows it. |
| **Suggested fix** | What to change. |
| **Where to look** | The frames of the stack trace to open first. |
| **Next steps** | At most three steps to confirm or fix it. |

The explanation is kept on the exception, so the next person who opens it reads it at once, and **Explain again** asks for a new one. **Fix with AI** opens the exception's **Fix with AI** page, and **Ask a follow-up** opens Ask AI on the exception.

IDs, email and IP addresses and tokens are taken out of everything that is sent, and of a span's attributes only a few, such as its route and status code, are sent. The explanation uses the project's LLM provider and AI credits, and is not offered while **Enable AI** is off. Anyone who can read the exception can ask for one.

Below the cards, **Similar exceptions** lists up to five other exceptions that look like this one: the **Same message** once the values are taken out, the **Same code location** in your code, or a **Similar message** with most of the same words. One root cause can land in several exceptions, so **Check with OneUptime AI** says of each whether it is **Likely the same bug**, **A related bug** or **A different bug**, and why. The check uses the project's AI credits and is not offered while **Enable AI** is off. Its answer is kept until a new occurrence arrives.

Merge one that OneUptime AI calls **Likely the same bug**, in the same service, into this exception with **Merge** beside it: its occurrences, those so far and every new one, count on this exception from then on and show on its page, and it leaves the list. **Merged into this exception** below lists what was merged in, and **Unmerge** beside each, or on a merged exception's own page, gives it back its own place in the list, its occurrences since included. Merging and unmerging take permission to edit exceptions. Who merged an exception, and who unmerged it, is on its **Audit Logs** page; the exception it was merged into gets no entry, as nothing anyone set on it changed.

## Fix it with AI

The **Fix with AI** page leads with one task, started with **Fix with AI**. It runs as an AI task that opens a pull request in your code repository, and what the pull request does depends on the exception's [error class](#error-classes):

| Error class | What the pull request does |
| --- | --- |
| `user-error` or `expected-denial` | Handles the error better, without changing what the code does: checks the input earlier with a clear message, keeps user data out of the message, and marks the error as handled. |
| Any other, or not classified yet | Finds the root cause in your code and fixes it. |

Three steps under it say how it works: it reads the stack trace and finds the code that threw it, changes that code in your repository on a branch of its own, and opens a pull request for you to review. Nothing changes until you merge it. Once it has run, its button reads **Fix again**, or **Try again** when the attempt failed or found no fix.

**Other AI tasks**, folded under it, opens the other pull requests with **Start**:

| Task | What the pull request does |
| --- | --- |
| **Fix the code** | Fixes the root cause. It is listed when **Fix with AI** handles an expected error. |
| **Handle the error better** | Handles an expected error better, as above. It is listed when **Fix with AI** fixes the code. |
| **Write a regression test** | Adds a test that reproduces the exception and fails until the bug is fixed. It does not fix the bug. |

AI needs three things first: an LLM provider, a connected repository (on GitHub, GitLab, Forgejo or Gitea, or any Git server), and an AI agent online to run the task. The page checks each one and links to what is missing. The tasks pause while the exception is resolved or archived. See [Code](/docs/ai/ai-agent). Starting a task takes permission to edit the repository it works in: someone who can only read the exception sees its tasks but cannot start one.

## Find and fix new and rising exceptions with AI

Every 15 minutes OneUptime looks through your exceptions for new ones, ones that suddenly happen far more often, and services whose exceptions carry no stack trace, and files what it finds as AI insights, with the evidence. OneUptime AI then looks into each one that lasts, and opens a pull request for the ones it can fix when fixing is on. Nothing is ever merged: your team reviews each pull request.

| Finding | When OneUptime files it | The pull request |
| --- | --- | --- |
| **New Exception** | An exception first seen in the last 48 hours that happened 3 or more times and still happens. In a service's first 24 hours, when nobody can tell yet which of its errors are new, it takes 50 or more. An exception that comes back after OneUptime closed its finding gets a new one. | Fixes the exception, or handles it better. |
| **Exception Spike** | An exception first seen more than 48 hours ago that happened 10 or more times in the last hour, at 5 or more times its hourly rate over the 24 hours before. | Fixes the exception, or handles it better. |
| **Missing Stack Trace** | The exceptions a service recorded in the last day carry no stack trace, and together happened 20 or more times. | Makes the service record a stack trace with each exception. |

A new or rising exception's pull request is the exception's own AI task, the one its **Fix with AI** page starts, and it waits for OneUptime AI to look into the finding. When it finds the code at fault (`code-fault`), the pull request fixes it, as **Fix the code** does. When it finds an expected error (`user-error` or `expected-denial`), the pull request handles the error better, as **Handle the error better** does. Any other verdict opens no pull request on its own. With **Archive exceptions that are expected** on, an expected denial is archived instead, and gets no pull request.

OneUptime AI opens one on its own only for an exception raised in your own code: one whose stack trace has a frame of your code, not only frames of libraries or the runtime. A pull request someone closed without merging pauses the automatic ones for that exception. Anyone can still ask for any of them with **Fix with AI** on the finding.

### Turn it on

**Exceptions → AI → Settings** holds two switches: **Find new and rising exceptions**, on by default for every project (read-only; changes no code), and **Fix new and rising exceptions with pull requests**, off until you turn it on. While **Find new and rising exceptions** is off, new and rising exceptions are AI Insights' as before: see [AI SRE](/docs/ai/ai-sre#insights-proactive-detection). With **Enable AI** off, they are still found, but OneUptime AI does nothing with them. To open pull requests, OneUptime AI needs a repository connected in [Code](/docs/ai/ai-agent): the page says what is missing first. Each repository's code is changed on the Runner the repository picks in Code.

OneUptime AI opens at most 5 pull requests on its own each day (UTC), for all the telemetry it fixes together, one for each finding, and never more than a repository's limit on open AI pull requests.

### AI rules

With no rule, OneUptime AI looks into every exception it finds, and opens a pull request for each one it can fix while fixing is on. The **AI rules** under **More settings** narrow that, in three steps:

| Step | What it decides |
| --- | --- |
| **Match** | Which services: the ones picked, the ones with certain labels, or the ones whose names match a pattern. |
| **Investigate** | **Right away**, or **Only if still found after a wait**: an exception that goes away during the wait is not looked into. |
| **Fix** | **Don't fix**, **Ask before fixing** or **Fix without asking**. Asking first leaves the pull request to a person: the finding offers **Fix with AI**. |

Under **More fields** a rule picks the code repositories, the MCP servers and the LLM provider OneUptime AI may use for it. With none picked, it may use any of them, and the project's default LLM provider. Its **AI context** holds [notes about what it matches](/docs/ai/ai-context#an-ai-rules-own-notes), which OneUptime AI reads after the project's.

### See what it did

- **Exceptions → AI → Insights** lists what OneUptime found, each finding with its evidence, the frames of your code in its stack trace included. **View Exception Group** opens the exception, and on a service's missing stack traces, **Open in Exceptions** opens its unresolved exceptions from the last day.
- **Exceptions → AI → Activity** lists every investigation and pull request, newest first, with how each one stands and what each investigation found. A pull request says how its task in Code stands now: a fix asked again with Try again after it failed no longer reads as failed, and names the pull request it opened.
- The pull request says why it was opened, with a link to its finding. A new or rising exception's also links the exception, and shows on the exception's **Fix with AI** page. In Code, its task names the exception it fixes, or the finding it came from.

## Exceptions Insights

The **Insights** tab counts your **Unresolved**, **Resolved** and **Archived** exceptions and your resolution rate, and lists the most frequent exceptions, the services they affect and the ones seen most recently.

**What's new** at the top of the tab asks OneUptime AI, with **Summarize with OneUptime AI**, to sum up the exceptions first seen in the last 24 hours and the ones that came back after they were resolved: a few sentences over all of them, then each in one line, the most urgent first, linked to the exception. It is written when you ask and kept until a new occurrence arrives, so asking again spends nothing; it uses the project's AI credits, and is not offered while **Enable AI** is off.

## Troubleshooting

:::details An exception I just threw is not in the list
Check the lens first: **Issues** hides user errors and expected denials, so pick **All**. Then widen the time range, and check that the exception was recorded on a span, or in a log with a stack trace.
:::

:::details One error shows up as several exceptions
The fingerprint includes the message and the stack trace. When they differ, for example when a message embeds a short number or a name that changes on every call, each variant is its own exception. New exceptions are grouped by the functions of your own code instead, or by a message without its card, Social Security and phone numbers, so this mostly concerns exceptions recorded before; merge two that are the same bug from **Similar exceptions**. A scrub rule doesn't split an exception: it is grouped by what it said before the rules ran. An exception found in logs that a rule split into two in an earlier version of OneUptime stays two. Once a new occurrence arrives, both are marked **Split** in the exceptions list, and each one's page names the other: **Merge Exceptions** there makes them one again, without OneUptime AI. The older of the two is kept, and **Unmerge** undoes it.

To list only those pairs, turn on **Split by a scrub rule** beside **Assigned to me**: it lists each pair once, by the exception the rule split off, and the chart and the sidebar's counts then cover only those exceptions. It appears while the project has a pair left to merge, with how many of them the list holds in its status, time range and filters, and saved views and links keep it.

When OneUptime can't read which exception an occurrence belongs to, it tries again and counts the occurrence once it can: it never makes a second exception for an error it already has. An exception an earlier version of OneUptime made twice that way, the second one alerting as a new exception, is merged back into the first by its next occurrence, or after an upgrade when its error never happens again: the older one is kept, nothing alerts, and **Unmerge** undoes it. A pair OneUptime can't prove is one error, such as one whose text a scrub rule changed, stays two: merge them from **Similar exceptions**.
:::

:::details An exception's fingerprint changed
When a scrub rule hides part of what an exception's fingerprint was made from, such as a card number in its message, anyone who reads the exception could hash guesses at the hidden value and compare them with the fingerprint. So on its next occurrence the rule changes, OneUptime moves the exception to a fingerprint keyed to your project. It stays the same exception, with its status, assignee, history and counts. The occurrences recorded before keep the old fingerprint until their retention ends, and the exception's page still shows them; then the old fingerprint is deleted. A value OneUptime takes out before it makes the fingerprint, such as an email address, changes nothing. An exception of a Java program that an earlier version of OneUptime grouped by a class the JVM makes while it runs, such as `$Proxy45`, moves the same way on its next occurrence: these names differ after every restart, so they no longer count.
:::

:::details A resolved exception keeps coming back
A new occurrence reopens a resolved exception on purpose: the error still happens. Check that the fix reached the release that reports it, or archive the exception if you no longer want to hear about it. If old pods of the release keep reporting it during a rollout, use **Resolve in next release** instead.
:::

## Next steps

:::cards
- [Exceptions Monitor](/docs/monitor/exceptions-monitor): Get alerted when exceptions spike.
- [Source Maps](/docs/telemetry/source-maps): Readable stack traces for browser code.
- [Code](/docs/ai/ai-agent): How AI fixes code and opens pull requests.
- [Traces Explorer](/docs/telemetry/traces-explorer): See the request an exception happened in.
:::
