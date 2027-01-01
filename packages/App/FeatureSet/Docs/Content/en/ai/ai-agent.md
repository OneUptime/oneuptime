# Code

Code is where you ask OneUptime AI to work in your repositories, the way you would ask a coding agent: fix a bug, write tests, explain the code, make a change. It opens on the box where you ask, with the repository and the branch picked in it and every task under it; a task's page is a conversation you can reply in. OneUptime starts tasks of its own too, from exceptions, traces and investigations. A [Runner](/docs/runbooks/agents) clones the repository, writes the change on a new branch, builds and tests it, and opens a pull request. A person reviews and merges every one: the Runner can push branches and open pull requests, nothing more.

:::cards
- [Ask AI in a repository](#ask-ai-in-a-repository): A request in your own words, with the context it needs.
- [A task's conversation](#a-tasks-conversation): What AI did, what it changed, and your reply.
- [How a fix run works](#how-a-fix-run-works): From a click to a pull request, step by step.
- [Where fix tasks start](#where-fix-tasks-start): The tasks OneUptime starts, and what each pull request does.
- [Production telemetry in a fix](#production-telemetry-in-a-fix): What a fix reads of production while it writes the change.
- [Production review of pull requests](#production-review-of-pull-requests): What production says about the code each pull request changes.
- [Connect a repository](#connect-a-repository): GitHub, GitLab, Forgejo or Gitea, or any Git server.
- [Before you begin](#before-you-begin): A model, a connected repository and a Runner.
- [When a fix fails](#when-a-fix-fails): What happens to a run that errors, stalls or waits.
:::

> [!TIP]
> You can also start this from GitHub. Mention the OneUptime GitHub App on an issue or a pull request and it implements, revises or reviews right there: see [GitHub App](/docs/ai/github-app). It is the same agent, the same Runner and the same limits; only the trigger differs.

## Ask AI in a repository

:::steps
### Open Code

Open **Products → Code**. It opens on **What should AI do?**: the box where you ask, with every task under it, newest first; filter them by how they stand, each filter with its count, or search them by title or number. With no repository yet, it offers **Connect GitHub** instead, with GitLab, Forgejo or Gitea and any Git server under it (see [Connect a repository](#connect-a-repository)). **Repositories**, in its side menu, lists the repositories AI can work in, and folds those OneUptime no longer reaches under **Not connected**. Each repository's page has the same box for that repository. On both pages you can tick the tasks that failed or were stopped, in the repositories where you may ask AI, and try them all again with **Retry selected**; a task that cannot be tried again says why.

### Pick the repository and the branch

The box starts on the repository you picked last. Pick another in its bottom row, and beside it the branch the task starts from: the repository's main branch, marked **Default**, until you pick another. AI cuts its branch from the one you pick and opens its pull request into it.

### Say what you want

Write the change, the bug or the question in your own words. Until something has been asked, Code suggests a few under **Try asking**.

### Add context

Click **Add context** to give AI what it needs: a file or folder of the repository, a note, a link, or a record of the project. OneUptime reads each record when you send the request, with your permissions, and keeps what AI was given.

### Start the task

Click **Start task**, or press Enter. The task's page opens, and AI's work shows there as it happens.
:::

| Context | What AI is given |
| --- | --- |
| **File or folder** | A path in the repository, which AI reads first. |
| **Note** | Text you paste: an error, a spec, a log line. |
| **Link** | A web address, as a reference. |
| **Incident** or **Alert** | Its state, description and root cause, as they are when you send the request. |
| **Exception** | Its message and stack trace. |
| **Monitor** | Its type, status and description. |
| **Trace** | Its spans: their names, timings and errors. |
| **Logs** | The latest 20 log lines that contain your search, from the last hour, day or week. |
| **Performance profile** | Where a function's time goes in its service's profiles: who calls it, what it calls and its hottest lines. |

A request carries at most 10 pieces of context. Tokens, keys, passwords, email addresses, phone numbers and Social Security numbers in what OneUptime reads are redacted before AI sees them, as everywhere OneUptime AI reads your data.

## A task's conversation

A task's page is a conversation: what was asked and the context added, then AI's turn - the steps it takes as it takes them (the files it read and edited, what it searched for, the commands it ran), its reply, the files it changed with their diff, and the pull request. The top of the page says where the task works (its repository and the branch it started from), how many files and lines it changed, how long AI has worked on it, with a button to its pull request, and how the task stands:

| State | What it means |
| --- | --- |
| **Queued** | It waits for a Runner to pick it up. |
| **Retrying** | A turn AI tries again by itself says which attempt comes next and when; **Retry now** starts it at once. |
| **Working…** | AI is on it. **Stop** stops it; what it pushed stays on the branch. |
| **Waiting for you** | AI asked a question. Answer it in the box below. |
| **Done** | AI finished: its reply, and the pull request when it changed code. |
| **Failed** | The turn could not finish, and says why, and after how many attempts when AI tried it again by itself. **Try again** asks the same again. A fix OneUptime started is asked again with what it started from, unless it may already have pushed a branch or opened a pull request: then the turn says so instead. |
| **Stopped** | Someone stopped it. **Try again** asks the same again. |

To follow up, write in the box at the bottom, which stays in view as the conversation scrolls: answer AI, add context, or ask for changes. Each reply is the next turn of the same task: it works on the same branch and pushes to the same pull request while that is open. A task takes one turn at a time, so the box waits while AI works. Each turn's **Log** is the verbatim record of what it did. On a task with more than one turn, a picker at the top of the **Log** page moves between its turns. A task with more than 200 turns shows its first turn and its newest 199, with a line between them that says how many earlier turns are not shown. The top of the page still counts every turn. **Show earlier turns**, under that line, shows the 50 turns before the ones shown, each time you press it, and the **Log** page's picker lists them too. A task opens at its top; while its newest turn is out of view, **Jump to newest** above the reply box takes you there.

Anyone who can read a repository reads its tasks. Asking AI, replying and stopping a task take permission to edit the repository, and so does seeing a change's diff: everyone else sees which files changed. The tasks OneUptime starts on its own (below) are in their repository too, as conversations you can reply in.

A task about a private incident or alert, one started from its investigation or from one of its fixes, is read with its replies and its pull request only by those who may read the record, and, once the record is deleted, only by Project Owners and Project Admins. A task about an exception, an AI insight, or a service's logs, traces or performance is read by those who may read the service or other resource it is about, and, once the exception or insight is deleted, only by Project Owners and Project Admins. The same holds for a task whose request or replies carry an exception, a monitor, or a service's logs or profile. What OneUptime AI does later on the pull request of one of these tasks, such as a review or a revision, is read by the same people. For everyone else, the repository's lists, filters, searches and counts leave it out. See [Private incidents, alerts and episodes](/docs/permissions/index#private-incidents-alerts-and-episodes).

So is a task that carries a private incident or alert: one asked with it as context, one a reply added it to, and a postmortem action item's task. A task that carries several is read only by those who may read every one of them. The dialog that adds an incident or an alert to a request says so.

## How a fix run works

```mermaid title="From a click to a pull request"
flowchart TB
    S["A request, a button<br/>or a trigger"] --> Q["A fix task<br/>is queued"]
    Q --> R["The repository's<br/>Runner picks it up"]
    R --> C["It clones the repository<br/>and makes a branch"]
    C --> A["The code agent<br/>writes the change"]
    A -->|"on your own Runner"| V["It builds and tests<br/>the change the way<br/>AGENTS.md says"]
    V -->|"a failure"| A
    V --> P["Commit, push and<br/>open a pull request"]
    A -->|"on Global Runner"| P
    P --> H["A person reviews<br/>and merges it"]
```

1. You click **Start task** in Code, or **Fix with AI** on an unresolved exception, or another button or trigger starts a task (see [Where fix tasks start](#where-fix-tasks-start)).
2. The task is queued on its repository, and the Runner the repository works on takes it: the one it picks, else the project's default Runner, else a global Runner (see [Pick the repository's Runner](#pick-the-repositorys-runner)).
3. The Runner fetches the task's context. For a request, that is its words, the context added and the conversation so far; for an exception, its type, its message and its stack trace.
4. It clones the repository into a workspace of its own and makes a branch. A fix of an exception is named `oneuptime-fix-exception-` followed by the first characters of the run's id. A request starts from the branch picked when it was asked, and its pull request opens into it. A reply works on the branch of the task's open pull request instead.
5. A code agent, powered by your project's LLM provider, reads the code and writes the change. The OneUptime server makes the LLM calls, so the Runner never holds your provider's API key, and every call is metered and listed in the AI Logs. A fix of an exception, a slow trace or an incident also reads production while it works: the exceptions, traces, logs and metrics of the repository's services (see [Production telemetry in a fix](#production-telemetry-in-a-fix)).
6. On a Runner of your own, the code agent builds and tests its change the way the repository's `AGENTS.md` says before anything is committed, and repairs what fails (see [Verification before the pull request](#verification-before-the-pull-request)).
7. The Runner commits, pushes the branch, opens the pull request (for a request, only when it changed code), and deletes the workspace.

The page the task was started from shows its live status. Every task is listed in its repository under **Products → Code**: its page is its conversation, and each turn's **Log** has a line for every LLM call, every file the Runner read or wrote and every command it ran.

A run makes as many LLM calls and production telemetry queries as its work needs, within its time limit: 120 minutes unless the project sets its own. The project can hold every run to less in **Limits per run**, under **More settings** on **Project Settings → AI → AI Features**; a run that reaches a limit finishes with a summary of the work so far. A Runner from before this release still stops a run at 40 LLM calls and 100,000 output tokens: upgrade it to lift them. Fix runs also count toward the project's daily AI limits, when the project sets them.

## Where fix tasks start

| Where | Click | The pull request |
| --- | --- | --- |
| An exception's **Fix with AI** page | **Fix with AI** | Fixes the bug behind the exception. For an expected error, such as invalid input, it handles the error better instead: takes user data out of the message, validates the input earlier and marks the error as handled, without changing behaviour. |
| **Other AI tasks** on an exception's **Fix with AI** page | **Start** on **Write a regression test** | Adds a test that reproduces the exception and fails until the bug is fixed. |
| **Other AI tasks** on an exception's **Fix with AI** page | **Start** on **Fix the code** or **Handle the error better** | The kind of fix that **Fix with AI** does not make for the exception. |
| The **Remediation** step of an incident's or alert's **OneUptime AI** card | **Open fix pull request** | Fixes the root cause the investigation posted (see [Automatic code fixes from investigations](#automatic-code-fixes-from-investigations)). |
| A trace worth fixing | **Fix performance with AI** | Fixes the slow pattern the button names, such as an N+1 query or calls that could run in parallel. |
| A service's **Logs** page | **Improve Logging** | Makes the service's logs structured, at the right severity and tied to its traces, without changing behaviour. |
| A service's **Traces** page | **Improve Tracing** | Adds spans and attributes where the service's tracing is missing, without changing behaviour. |
| A function in **Profiles** | **Fix with AI** | Makes the function do the same work with less time or memory, with its profile as the evidence. |

These buttons show only where they can start a task. With AI switched off for the project, none of them is shown and an exception's side menu has no **Fix with AI**. **Improve Logging** and **Improve Tracing** show once a repository is connected and nothing stops AI working in it (such as the plan, used-up AI credits or no Runner online), and **Fix performance with AI** only on a trace worth fixing (see [Traces Explorer](/docs/telemetry/traces-explorer)). A function's **Fix with AI** shows only on the application's own code that takes at least 5% of the profile's time or memory, or whose share grew by 3 points or more since the window it is compared with (see [Profiles](/docs/telemetry/profiles)).

**Open fix pull request**, **Fix performance with AI**, **Improve Logging** and **Improve Tracing** start a task in your name, so each works only in a repository you may use in Code: one you can read and may ask OneUptime AI to work in, which takes permission to edit it. If you may use none of the connected repositories, you are not offered them. With several of yours connected and none matched to the incident's or alert's monitor, the trace's service or code, or the service, the button first asks which repository holds the code, and offers only yours. The task stays in that repository, even if the repositories change before it starts. The fix pull requests OneUptime AI opens on its own (see below) work in the repositories their AI rules allow instead.

To open an exception's **Fix with AI** page, open the exception under **Products → Observability → Exceptions** and choose **Fix with AI** in its side menu. A resolved or archived exception has to be marked unresolved first.

OneUptime AI also starts fix tasks on its own: from an investigation that finds a code change, from one that ends inconclusive because telemetry was missing, and from AI Insights about exceptions and slow traces. Each has its own switch; see [Automatic code fixes](/docs/ai/ai-sre#automatic-code-fixes).

## Production telemetry in a fix

OneUptime holds what your code does in production, so a fix does not have to work from a stack trace alone. While the code agent works, it can query the production telemetry of the services the repository serves:

| It reads | What for |
| --- | --- |
| **Exceptions** | The exception groups thrown in given files or a function: how often in the last days, since which release, and the trace of a recent occurrence. |
| **Traces** | The latency and error profile of an endpoint or operation, and the spans of one trace. |
| **Logs** | A service's log lines, by time, severity, text or trace. |
| **Metrics** | A metric a service reports, over time; without a name, the metrics it reports. |
| **Incidents** | Incidents that affected the services, or that a OneUptime fix in this repository was opened for, with their root cause and postmortem. |
| **Deploys** | Recent deploys and other changes of the services, each with OneUptime's verdict on whether it hurt its service. |

| Task | What it checks |
| --- | --- |
| **Fix with AI** on an exception | How often it is thrown now and since which release, the logs and the trace of an occurrence. |
| **Fix performance with AI** | How busy and how slow the operation is across all of its traces, not only the one analyzed. It changes nothing when the operation is no longer slow. |
| **Open fix pull request**, and fixes opened automatically from investigations | The deploys before the incident, its errors, logs and slow operations, and whether the cause struck before. |
| `@oneuptime review` from GitHub | What production says about the changed code (see [Reviews with production context](/docs/ai/github-app#reviews-with-production-context)). |

The pull request's description says what the agent queried and what it showed. Other tasks, such as regression tests and logging or tracing improvements, do not query production.

What the agent can read is decided by the OneUptime server, from the task itself:

- **Read only.** The queries run on the OneUptime server, never on the Runner, which holds no credential that reads telemetry. Nothing they do can change your project.
- **This project, and only the services this repository serves.** You do not map them: they are the services OneUptime finds this repository for, the way it finds the repository of a fix - their exceptions' stack traces run through its files, they are named like it, or it is the project's only repository. Another service's telemetry cannot be read.
- **No private incidents**, and tokens, keys, passwords, email addresses, phone numbers and Social Security numbers are redacted before the agent sees a result, as everywhere OneUptime AI reads your data.
- **What everyone may read.** What the agent finds lands in a pull request, which people outside your OneUptime roles may read. Where a team, custom role or API key reads services or incidents only by owner or by label, the agent leaves out those an owner or a label sets apart, unless its task is about them.
- **Bounded.** By the run's time limit, and by **Tool Calls per Run** when the project sets it: each query is one tool call.

When no service maps to the repository, the task runs without production telemetry, as before.

## Production review of pull requests

OneUptime holds what your code does in production, so it can review a pull request with what no one reading the diff can see. Turn on **Review Pull Requests Against Production**, under **More settings** on a repository's **Settings** page in Code, and each pull request someone with write access opens or pushes to gets one comment saying what production shows of the code it changes. The comment is edited in place on every push, and the repository's **Production Reviews** page in Code keeps each review, with **Review again**.

It works in GitHub, GitLab, Forgejo and Gitea repositories. GitHub tells OneUptime when a pull request opens or changes; a GitLab, Forgejo or Gitea repository is read every minute, through its access token, for the pull requests that changed. On GitLab every word of it is GitLab's: a merge request, and the switch is **Review Merge Requests Against Production**.

| It reads | Of the code the pull request changes |
| --- | --- |
| **Exceptions** | The exceptions thrown in the changed lines, functions and files in the last 7 days, new and unhandled ones marked. |
| **Operations** | The traced operations that run the changed code in the last hour: their spans, errors and p95. |
| **Hot functions** | The functions of the changed code that take a share of the services' profiles in the last hour. |
| **Incidents** | The services' incidents of the last 30 days that are still open, or whose root cause or postmortem names the changed code. Never a private incident. |
| **Deploys** | The services' deploys of the last 7 days that OneUptime suspects of a regression. |
| **Data** | The watched tables its migrations and dbt models drop, rename or retype, with the services whose queries of the last day use a changed column, the tables built from them, and their data products. |
| **Sensitive data** | The change itself, read from its diff before it merges: personal data or secrets its code writes to logs, spans, metrics, AI prompts and recorded sessions, the data stores its infrastructure code leaves open, and the columns its migrations and models add for personal data, passwords or card data. |

When production says something, OneUptime AI reads it beside the diff and adds **What to watch**: a few short points, each resting on the facts. It reads with the project's default LLM provider, unless **Production Review LLM Provider**, under **More settings** on the repository's **Settings** page, picks another of the project's providers or a global one. It runs only while AI is on for the project, at most 10 times a day for a pull request and 100 for a repository, and is metered like every AI call; the facts are read every time without it. When production shows nothing about the change and its diff holds no sensitive data, OneUptime posts no comment.

- **Aggregates only.** The comment holds counts, durations and the names of code: never an exception's message, a log line, an incident's title or personal data. Its Sensitive data section quotes only the pull request's own lines, and names kinds of data, never a value.
- **Private incidents.** A review never lists a private incident. If an incident on a review is made private later, Code leaves it out of the review for everyone who may not read it, with the counts and OneUptime AI's points about it. The comment on the pull request stays as it was posted.
- **Public repositories get a link.** Anyone can read a public repository's pull requests, so there the comment links to the review in OneUptime, which only the project's members can open, under its Sensitive data section, which says only what the diff shows. **Production Review Comment**, under **More settings** on the repository's **Settings** page, can post **Only a link to the review** everywhere, with no Sensitive data section, or **The review, even on a public repository**.
- **Everyone who can read the repository reads it.** A review names what production shows of the repository's services, and every table, service, dashboard and data product a change to the data reaches, whoever owns them and whatever labels they carry: what a change would break is what a review is for. Post **Only a link to the review** to keep it inside OneUptime.
- **Outside contributors cannot start one.** A pull request is reviewed on its own only when its author, and whoever pushed to it, can write to the repository; on GitLab, Forgejo and Gitea, only one from a branch of the repository itself. One from anyone else - an outside contributor, a fork, a bot - is reviewed when someone with write access asks for it: **Review a pull request**, on the repository's **Production Reviews** page, takes its number, and on GitHub a comment of `@oneuptime production review` on it does the same. **Review again**, on a review's page, asks again.
- **The token comments.** On GitLab, Forgejo and Gitea the comment is posted with the repository's access token, as its account. A Forgejo or Gitea token needs write access to issues for that. When the server refuses the comment - a token without it, or a locked discussion - the review is kept in Code only, and its page says so.
- **Read only.** A review clones nothing and runs nothing of the pull request. Its diff and title are data to OneUptime AI, never instructions: the AI has no tools, and what it writes is placed in the comment as text.

On GitHub, each review also adds a check to the pull request's latest commit, **OneUptime production review**, titled **Something in production is worth a look** or, when production shows nothing, **Nothing in production runs through these changes**, with the review or its link; a review with sensitive data says so in its title. It fails a pull request only on a leak, in a repository that asks it to; otherwise it ends neutral or successful, so no branch rule waits on it. It needs the GitHub App's **Checks** permission with **Read & write** (see [Set the permissions](/docs/self-hosted/github-integration#set-the-permissions)); without it, the comment is all a review posts.

The switch is on for the repositories connected from now on, through the GitHub App or a GitLab, Forgejo or Gitea connection. A repository connected before it existed keeps it off until you turn it on.

### Sensitive data in a pull request

The **Sensitive data** section, first in a review, is about the change itself: what Data Security would find once it ships, caught while the fix is a line in a pull request rather than data already stored, copied and backed up. OneUptime's own rules find its points, in the lines the pull request adds:

| The change | Makes a point when it |
| --- | --- |
| Code that writes telemetry | Writes a value to a log, a span's or an event's attribute, a metric's label, an exception's message, an error tracker's report or a prompt sent to an LLM under a name that says it holds personal data, a secret or one of your project's own data types (`email`, `customer_ssn`, `password`, `apiKey`), or writes a whole request body, its headers or a user record. An exception's message is read wherever the code makes one (`throw new Error(...)`, `raise ValueError(...)`, `fmt.Errorf`), and an error tracker's report wherever it is handed a value (Sentry's, Bugsnag's, Rollbar's, Honeybadger's, New Relic's, a span's recorded exception). So is who a web or mobile app's code tells its session recorder or product analytics tool a recorded session's user is, and the traits it hands with them: OneUptime's [session recorder](/docs/telemetry/session-replay#identify-your-users), LogRocket, FullStory, PostHog, Datadog RUM, OpenReplay, Hotjar, Smartlook, Mixpanel, Amplitude and Heap, each called as its own documentation calls it (`identify()`, `setUser()`, `setUserId()`). So are the tags it gives a session of OneUptime's recorder (`setTags()`, `addTag()`, or the same pushed onto its command queue), which everyone who can list sessions reads. A name about the data rather than the data itself, such as `emailTemplate`, `isEmailVerified` or `hashedPassword`, makes none, and nor does a message that names only the field it is about, such as `email is required`. Nor does a session identified or tagged by an opaque id, such as the user's id or a hash of their email. |
| Terraform, CloudFormation, Bicep, ARM, Kubernetes, Pulumi or CDK | Makes a data store public or shares its snapshot, turns off its encryption, backups, point-in-time recovery, versioning or access logging, or opens its firewall to every address: one rule for each [Data Security check](/docs/data-security/checks-and-issues) a file can show. |
| A migration or a model | Adds a column whose name says it holds personal data, a password column that nothing in its name or the change says is hashed, a column of card numbers, or one of card security codes, which may never be stored. |

Tests, fixtures and generated code are read for their infrastructure only, and vendored code not at all. A line that is no leak, such as a test address logged on purpose, is marked with `oneuptime:not-sensitive` on the line, or in a comment of its own right above it.

Each point names the file and line, the kind of data and whether it fails the check, says what the line does and how to fix it, and shows the change as a diff. The comment lists the first 5 and links to the rest in OneUptime. Each point whose change fixes one line is also posted on that line, once, in the host's own review comments: on GitHub and GitLab as a suggestion its author can apply, and on Forgejo from version 18 too. Gitea and older versions of Forgejo cannot apply a suggestion, so there the change is posted on its line as a diff. A line the host will not take, such as one a later push moved, keeps its change in the comment alone.

OneUptime AI then reads the points beside the diff: it words them, puts them in order, writes each one's fix and leaves out what is no leak. It never adds a point no rule found, and never leaves out one that fails the check. It is sent the points, the diff of their files and the pull request's title, with what looks like a secret, an email address or an IP address left out, and never what production holds (see [OneUptime AI in Data Security](/docs/data-security/ai)). It reads with the same LLM provider as **What to watch**, within the same daily reads: a review that reads both is one read.

What production knows makes a point sharper: where the service's telemetry held the same kind of data in the last 7 days, the scrub rule that masks it at ingest - still a point, as whatever reads it before ingest reads it whole - and the data store a resource is, with its sensitivity. For a web or mobile app's code it is where the app's [RUM application](/docs/data-security/telemetry) held it in its session replays: in its browser logs for a log, its browser spans for a span, its sessions' users for who a session is, and its sessions' tags for a session's tags. A RUM application's code is in the repository when its **App Identifier** names the repository or a service the repository serves, or when the repository is the project's only one. A changed file is taken for that code unless OneUptime knows it is not: it is outside the application's folder, when OneUptime knows where its code is, or written in a language only a server runs, such as Go, Python or Ruby. A store marked **Public By Design** makes no point for being public. For a migration, and only in a private repository, it names the data store the table is in and what that store holds, whether the store is reachable from outside your accounts or not encrypted at rest, which the new column inherits, and the table's columns Data Security already found holding the same kind of data; a public repository's review never looks it up. That is said only in a private repository's comment, and in Code only to those who may read all of Data Security's findings: a public repository's comment says only what the diff shows, even with **The review, even on a public repository**, and **Only a link to the review** posts no Sensitive data section at all.

A leak leaves the check neutral, unless the repository turns on **Fail the Check on a Leak**, under **Sensitive Data Check** in **More settings** on its **Settings** page; it is off by default. While it is on, the check fails, titled **Sensitive data in these changes fails this check**, when the change writes a secret or Restricted data to telemetry, makes public a data store that may hold sensitive data, or adds a column for a password stored as it is or for card security codes. OneUptime AI cannot talk the check into passing. GitLab, Forgejo and Gitea have no checks: while the switch is on, a review there sets a commit status, **OneUptime production review**, success or failed, which a branch rule can require.

Each leak a review posts is counted, with whether a later push fixed it, on **Leaks Caught Before Merge** in **Project Settings → AI → AI Results**, beside the issues Data Security's scans opened on the same checks after the code shipped.

## Verification before the pull request

A repository says how it is built and tested in an `AGENTS.md` at its root, the file coding agents read. Before the code agent changes anything, it reads the repository's `AGENTS.md` (or its `CLAUDE.md`, when it has no `AGENTS.md`) from the branch the task starts from, and works the way it says. With neither, it learns how from the repository's `CONTRIBUTING.md`, README, package scripts, `Makefile` or CI workflows. There is nothing to set up in OneUptime.

| Where AI works | What it does with the repository's build and tests |
| --- | --- |
| One of your Runners | Builds and tests its change before the pull request opens, fixes what fails and checks again, and says in its summary which checks it ran. Each command it runs gets 2 minutes, or up to 10 for a slow install, build or test suite, without the Runner's own credentials in its environment. **Time Limit per Command (Minutes)**, in the project's **Limits per run**, lets a command run up to 120 minutes, never past the run's time limit. |
| **Global Runner** | Runs no command: it writes the change and opens the pull request, and your repository's own CI checks it. |

Nothing from a pull request that comes from a fork is ever read as the repository's instructions: a revision refuses such a pull request, and a review reads the base branch.

### Commands set on a repository

Code no longer asks for setup, build and test commands, but a repository that has them, set before or through the API or Terraform, keeps them. They show read-only on the **Build and Test Commands** card, under **More settings** on the repository's **Settings** page, and **Remove Commands** removes all three. While any of them is set, every fix run on a Runner of your own also checks its change with them before the pull request opens:

1. When the code agent finishes, the commands run in order at the root of the repository, on the Runner, in the cloned workspace. Each one gets up to 15 minutes and runs with `CI=true`, so nothing waits on a prompt; the first failure stops the pass.
2. On a failure, the end of the failing command's output goes back to the same code agent as a repair task, with instructions to fix its own change rather than weaken or skip tests, and the commands run again. It makes at most **2** repair attempts. They count toward the run's limits, and their edits land in the same commit as the fix.
3. The outcome, passed, failed or skipped (no commands set, or a global Runner), is written in a Verification section of the pull request's description and recorded on the task's pull request.

A change that still fails verification is not thrown away: the pull request opens anyway, with a clearly marked "Verification failed" section that names the failing command and ends with its output. The work is kept, and the reviewer decides. A repository with no commands set is reported as skipped, rather than implying a green build.

The commands are repository settings your team writes, run on your own Runner: the same trust model as a runbook's Bash steps. The AI never writes or changes them. A global Runner, which OneUptime runs for every project, never runs them: on a global Runner the fix is written and opened for review, verification is reported as skipped, and your repository's own CI checks the change. [Run a Runner of your own](#run-a-runner-of-your-own) to have fixes built and tested before the pull request opens. Because they run on your Runner with its access, setting, changing or removing them takes what writing a runbook's steps that run takes: Project Owner, Project Admin or Runbook Admin, or **Edit Runbook**. No workflow that runs with the default permissions changes them, and they run without the Runner's own `ONEUPTIME_RUNNER_` settings, its key among them, in their environment.

## After a fix merges

Merging a fix fixes nothing until it runs. Once a fix pull request merges, OneUptime waits for a recorded deploy that contains it (see [Deploys and Changes](/docs/telemetry/change-events)) and watches what the fix was for in that deploy. The task's pull request in Code says how it went, and so do the exception's **Fix with AI** page, the incident's AI Logs and the AI insight the fix came from:

| A fix of | What is watched | It worked | It did not |
| --- | --- | --- | --- |
| An exception | Whether the exception happens again | **Fixed in production** | **Still happening after the fix** |
| A slow trace or a latency insight | The p99 of the operation the fix names | **Faster in production** | **Still slow after the fix** |
| An incident's or an alert's root cause | Whether its monitor raises another | **Fixed in production** | **Happened again after the fix** |
| Missing telemetry, logging or tracing | What the fix adds, and the rest of the service's telemetry | **Arriving in production** | **Telemetry stopped after the fix** |

Until a deploy ships it, the fix reads **Merged, waiting for a deploy**, then **Deployed, watching in production** while it is watched. One that no recorded deploy contains within 14 days, or that production cannot tell about, reads **Not verified in production**. [Automatic code fixes](/docs/ai/ai-sre#automatic-code-fixes) has the rules. A regression test, better error handling, a review and a request in Code are not watched: production cannot show what they change.

## Connect a repository

Open **Repositories** in Code's side menu and click **Connect repositories**: Code asks where your code is, and connects each place its own way. What AI does in a repository depends on where it is:

| Where the code is | How it connects | What AI does there |
| --- | --- | --- |
| **GitHub** | The OneUptime GitHub App, installed on the repositories it picks. | Everything on this page, with commands from GitHub (see [GitHub App](/docs/ai/github-app)) and a check on each [production review](#production-review-of-pull-requests). |
| **GitLab**, on GitLab.com or your own | An access token: a personal, group or project token with the `api` and `write_repository` scopes, and at least the Developer role. With the Maintainer role, on GitLab self-managed or GitLab.com Premium or Ultimate, a Runner pushes each task's branch with a short-lived token OneUptime makes for that task instead. | Tasks and fixes, each change in a merge request; [production reviews](#production-review-of-pull-requests); the branch picker; the code a stack trace or a profile runs through; a deploy's commits; whether a fix merged, and what production showed once it shipped. |
| **Forgejo or Gitea**, on Codeberg or your own | An access token with read and write access to repositories and issues, and read access to the user. | The same as on GitLab, each change in a pull request. |
| **Any Git server**, over HTTPS | The address you clone the repository with, a username, and a password or access token that can read the repository and push to it. | AI clones the repository and pushes each change to a new branch, and its reply says which: you open the pull request. On Bitbucket and Azure DevOps it links to where you open it. On Azure DevOps (Services, or Server 2019 and later), OneUptime also reads the code, with the same credentials: the code a stack trace or a profile runs through, and the files OneUptime AI reads. |

Commands from comments need the GitHub App, so they work in GitHub repositories only, for now, and the repository's **Settings** say so. A Git server has no pull requests, so it has no production review either.

For GitLab, Forgejo or Gitea, enter the server's address (GitLab.com and Codeberg are filled in) and the token, then pick the repositories to connect: the list offers only those the token can push to, and connecting more later can reuse the token. OneUptime checks every token with its server before it keeps it, keeps it encrypted and never shows it again. The repository's **Settings** show its server, the account and the token's last characters, with **Replace access token**. When the server refuses a token that expired or was revoked, its repositories show **Token refused** and AI stops working in them, until replacing the token connects every repository that uses it again. On a GitLab repository the settings say merge requests, as GitLab does: **Merge Requests**, **AI Fix Merge Requests** and **Max Open Fix Merge Requests**.

### Sign in to a Git server

OneUptime signs in to a repository on any Git server with the username and the password or access token it is connected with. Unless only your own Runners reach the server, OneUptime checks them before it connects the repository, by asking the server for its branches: the request every clone starts with. A Runner sends them the same way, with Git's first request to the server, as HTTP Basic, so a server that offers Windows sign-in first, such as Azure DevOps Server, takes a personal access token too. Git is given them through its environment, for that one server: never on its command line, and never in the clone's `.git/config`, where the code agent works.

### What AI reads in a Git repository

A Git server has no API to read a repository's files through, so OneUptime reads only the branches of a repository on one, for the branch picker. Azure DevOps is the exception: on Azure DevOps Services, and on Azure DevOps Server 2019 and later, OneUptime reads a repository's code too, through Azure DevOps' own API and with the same credentials. [Ask AI](/docs/ai/ask-ai) and [AI investigations](/docs/ai/ai-sre) read the code of GitHub, GitLab, Forgejo, Gitea and Azure DevOps repositories; asked about another Git repository's code, they say they cannot open it. A task in Code still works in a Git repository: the Runner clones it, AI reads and changes the code in the clone, and pushes the change to a new branch.

### A Git server on a private network

OneUptime Cloud reaches Git servers on the internet only, never a private, loopback or link-local address. Connect a server only your network reaches as **Any Git server**: Code says it cannot reach it, and **Connect anyway** connects it for one of your own Runners on that network. Pick that Runner on the repository's **Runner** card (see [Pick the repository's Runner](#pick-the-repositorys-runner)). A global Runner never works in it, and OneUptime reads nothing from it on the server, so the branch picker offers its main branch only. A self-hosted OneUptime, and its global Runner, reach the Git servers of its own network.

## Before you begin

A task needs three things. Code's request box and the exception's **Fix with AI** page check all three before they offer to start, and say what is missing.

| What | OneUptime Cloud | Self-hosted |
| --- | --- | --- |
| An LLM provider | Nothing to set up: a project with no provider of its own uses the global provider, paid from the project's AI credits. A provider of your own, under **Project Settings → AI → LLM Providers**, comes first. | Set the `GLOBAL_LLM_PROVIDER_*` environment variables once on the server, or add a provider to the project. |
| A repository connected through the GitHub App | **Products → Code**, then **Connect GitHub**. If the app is already installed on the GitHub account, click **Connect an existing installation** instead: installing it again does not connect it. Needs the Growth plan. | The same, once your instance has a GitHub App (see [GitHub Integration](/docs/self-hosted/github-integration)). |
| Or a repository on GitLab, Forgejo or Gitea, or any Git server | **Repositories** in Code, then **Connect repositories** (see [Connect a repository](#connect-a-repository)). Needs the Growth plan. | The same, with no GitHub App to set up. |
| A Runner that runs AI code fixes | Nothing to run: a repository that picks none works on the project's default Runner or, without one, on OneUptime's global Runners. | Nothing to run: the bundled global Runner (`global-runner` in Docker Compose, `globalRunner` in the Helm chart, on by default) runs AI code fixes in every repository that works on a global Runner, and so does every global Runner a master admin adds. |

On a self-hosted instance, the global provider is one block of `config.env` (Docker Compose) or of your Helm values. For a self-hosted Ollama:

```bash
GLOBAL_LLM_PROVIDER_TYPE=Ollama
# An address the OneUptime server can reach, never localhost.
GLOBAL_LLM_PROVIDER_BASE_URL=http://ollama:11434
GLOBAL_LLM_PROVIDER_MODEL_NAME=llama3.1
# No GLOBAL_LLM_PROVIDER_API_KEY needed — Ollama is keyless.
```

Any supported provider works: see [LLM Providers](/docs/ai/llm-provider) for all of them and every environment variable.

You do not map repositories to services. When a task starts, OneUptime finds the repository by matching the file paths of the exception's stack trace against your connected repositories. When nothing matches, it falls back to a repository named like the service, and then to the project's only repository when there is just one. The exception's **Fix with AI** page shows which repository it found.

### Pick the repository's Runner

Each repository picks the Runner AI works in it on: on its **Settings** page in Code, open **More settings**, click **Edit** on the **Runner** card and pick one. A repository that picks none works on the project's [default Runner](/docs/runbooks/agents#the-projects-default-runner), the first choice, marked **Project default**, and moves with it when another Runner becomes the default. In a project with no default Runner, it works on **Global Runner**, which OneUptime runs for every project. To keep a repository on **Global Runner** while the project has a default Runner, pick it. Picking it takes the same roles as setting the repository's commands - Project Owner, Project Admin or Runbook Admin, or **Edit Runbook** - because the Runner runs those commands and the AI's; for anyone else, the card's edit is locked and says who may.

| Runner | What it does with a task |
| --- | --- |
| **Global Runner** | Writes the change and opens the pull request without building or testing it: your repository's own CI checks the change. |
| One of your Runners | Also builds and tests the change the way the repository's `AGENTS.md` says, on a host you control. |

Only the Runner a repository works on is handed its tasks and a token for it. OneUptime opens each task's pull request itself, so the token a Runner gets for a GitHub repository reaches that one repository and pushes to it but opens no pull request, and the one it gets for a GitLab repository, where GitLab lets OneUptime make it, is a project access token made for that task: it reaches that one project, pushes and calls no API, ends on its own by the end of the next day in UTC, and is revoked when the task ends. A Forgejo, Gitea or Git repository's token is its connection's own. In a project that turns **Use global Runners** off under **Runbooks → Runners**, every repository needs one of the project's own Runners: the one it picks, or the project's default Runner. A Runner's page lists the repositories that work on it.

### Run a Runner of your own

To run a Runner elsewhere, for example on a machine close to your repositories:

:::steps
### Create the Runner

Create a Runner under **Runbooks → Runners** and click **Show setup instructions** on its row. The command embeds the Runner's secret key, which only a Project Owner, Project Admin or Runbook Admin can read. It looks like this:

```bash
docker run --name oneuptime-runner --restart unless-stopped \
  -e ONEUPTIME_RUNNER_ID=<runner-id> \
  -e ONEUPTIME_RUNNER_KEY=<runner-key> \
  -e ONEUPTIME_URL=<your-oneuptime-url> \
  -d oneuptime/runner:{{RUNNER_IMAGE_TAG}}
```

### Pick it for the repository

On the repository's **Settings** page in Code, open **More settings**, click **Edit** on the **Runner** card and pick the Runner. The Runner picks the change up with its next heartbeat, within about a minute; there is nothing to restart.

### Check that it connects

The Runner shows as connected on the **Runbooks → Runners** page within a minute or two. If it does not, read the container's log (`docker logs oneuptime-runner`) for a credential or network error.
:::

Any way of running the container works (Docker Compose, Kubernetes and so on), as long as it has these variables and can reach your OneUptime instance over HTTPS:

| Variable | What it is |
| --- | --- |
| `ONEUPTIME_RUNNER_ID` | The Runner's id, from the dashboard. |
| `ONEUPTIME_RUNNER_KEY` | The Runner's secret key. |
| `ONEUPTIME_URL` | Your OneUptime instance's address (`https://oneuptime.com` on OneUptime Cloud). |

> [!NOTE]
> Before OneUptime 12, AI code fixes ran on a separate AI Agent component (the `oneuptime/ai-agent` image with `AI_AGENT_*` variables). It merged into the Runner: if you still run one, the [v11 to v12 upgrade guide](/docs/installation/upgrading) says how to replace it.

## Automatic code fixes from investigations

When an [AI investigation](/docs/ai/ai-sre) posts a root cause analysis on an incident or an alert, and its careful classification recommends a change to the code, the **Remediation** step of its **OneUptime AI** card offers **Open fix pull request**: a fix task whose whole context is the posted analysis. It is not offered when the remedy is operational, infrastructure-only, external, an expected denial, a user error, or inconclusive. Eligible fixes happen without the click while **Fix new incidents automatically** is on, on **Incidents → AI → Settings** (and **Fix new alerts automatically** on **Alerts → AI → Settings**). Fixing starts off, for new projects too. With no AI rule every eligible fix opens; with rules, only one for what a rule matches, when the rule has **Fix pull requests** on (a new rule does), in the code repositories it names.

While fixing is on, an investigation that ends with a confident, evidenced root cause that a code change can fix queues the same fix task the button creates. The decision is a constrained classification the server checks, never a pattern matched against the analysis's text: only a positive code-fix verdict opens a pull request. Missing evidence, a remedy outside the code and a failed classification all end in doing nothing.

Everything else matches the button:

- The pull request opens ready for review, written from the posted analysis, and needs a connected repository, one the matching rules name when they name some, and a Runner online to work in it: the one the repository picks, or a global Runner.
- It counts toward that signal's daily fix-task limit (**Daily Incident AI Fix Task Limit** or **Daily Alert AI Fix Task Limit**, under **More settings** on its AI settings page) and toward the repository's cap on open pull requests, when either is set. Unset, neither limits anything.
- Every trigger first looks for a fix task already queued or running for the same incident or alert, also when what runs is a reply in the task, so an automatic trigger and a click become one task, not two pull requests. The check is made again as the task is written, under a lock, so two triggers at the very same moment start one task.
- The run is written by the system, not credited to anyone, and nothing merges on its own.

A fix that opens on its own works in the repositories the matching rules name, or any connected one when they name none. **Open fix pull request** works only in a repository the person who presses it may use in Code, and asks which one first when several are theirs and none is named like the monitor (see [Where fix tasks start](#where-fix-tasks-start)).

On a private incident or alert, **Open fix pull request** takes what approving the record's fixes takes, through the teams that own it, and is locked for anyone else, saying why. Everyone with access to the repository reads the pull request, so its title, its commit and its description say what the change does and nothing of the record, and the code agent is asked to leave the record out of its summary and of the comments it writes. A Runner from before this change is refused such a fix, and the task fails saying to update the Runner.

## When a fix fails

:::details The run errors
The fix could not be applied, the repository or the branch a request started from could not be reached, or the LLM call failed. A failure that may pass - the AI model provider busy or down, a call that timed out, the network - is tried again by itself, up to 3 attempts in all, the second after 1 minute and the third after 4, unless the run may already have pushed a branch or opened a pull request. A failure that would happen again, such as a key the provider refuses or no credits left, is not tried again. When a turn fails for good, the task's conversation, and the page it was started from, show the reason and offer to try again. The turn's **Log** has the full run log.
:::

:::details The Runner stops in the middle of a run
A run whose heartbeat has been silent for more than 12 minutes is tried again by itself in the same way when it has pushed nothing, its task has no pull request, and it has attempts left. Otherwise it fails with an error, because the Runner may already have pushed part of a fix branch; start it again from where you started it. A command the code agent runs keeps the heartbeat going while it runs, so a long build or test suite is not taken for a stopped Runner.
:::

:::details No Runner picks the task up
A task that waits more than 30 minutes while the Runner that should take it is not connected - the one its repository picks, the project's default Runner for a repository that picks none, or a global Runner - fails, with a message that says which, so it never shows as in progress forever. A Runner that takes no code fixes counts as not connected: one started with `ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false`, or a global Runner older than 14.0.94. Code says so before you ask for a task. When a Runner is online but busy, queued tasks wait their turn. A Runner older than Code is never handed a request from Code: update a Runner you run yourself along with the server.
:::

:::details The server refuses the credentials
The task fails and says which server refused the credentials OneUptime signed in with, and which repository it could not clone or push its branch to. It is not tried again on the repository's default branch: on a server that signs people in with Windows accounts, such as Azure DevOps Server, a second refused sign-in can count toward locking the account. On GitHub, check that the OneUptime GitHub App is still installed with access to the repository. Elsewhere, check that the username and the password or token can still read the repository and push to it, and give it new ones with **Replace access token** on the repository's **Settings** page. Then try the task again.
:::

## Privacy

The clone of your repository lives in a workspace inside the Runner's container and is deleted when the run ends, whether it succeeded or not. The Runner never holds your LLM provider's API key: the OneUptime server makes the LLM calls for it, and runs the production telemetry queries too. OneUptime does not keep your repository and does not train on your code.

So that you can check what AI did, each turn's **Log** keeps pieces of your code: every message sent to the model, what the model answered, and what each tool was given and returned. It keeps up to 20,000 characters of each, and up to 10,000 of what a tool was given. Only Project Owners and Project Admins can read that text. Everyone else who can open the task sees each step without it, and the AI Logs never hold it. The log is deleted with its task: 90 days after the task's last message, unless the admin of a self-hosted installation sets another time. [Data Retention](/docs/telemetry/data-retention) says what is kept longer.

Host OneUptime, the Runner and the model yourself (with Ollama, for example), and your code never leaves your infrastructure.

## Next steps

:::cards
- [GitHub App](/docs/ai/github-app): Ask for a change, a revision or a review from GitHub itself.
- [AI SRE](/docs/ai/ai-sre): The investigations whose analyses fix tasks can turn into pull requests.
- [Runners](/docs/runbooks/agents): The worker that carries out every fix run.
:::
