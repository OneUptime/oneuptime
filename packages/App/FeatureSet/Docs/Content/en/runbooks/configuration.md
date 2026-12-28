# Runbook Configuration & Safety

This is the reference for operators and security reviewers: where each kind of step runs, the limits and timeouts a step is held to, who may do what, and how runbooks are hardened.

:::cards
- [Where each step type runs](#where-each-step-type-runs): The Worker, a Runner or a person.
- [Output caps and timeouts](#output-caps-and-timeouts): Every limit a step is held to.
- [Permissions](#permissions): Granular permissions, the three runbook roles, and which runbooks a role reaches.
- [Hardening notes](#hardening-notes): Sandboxing, network access and Runner authentication.
:::

## Where each step type runs

```mermaid title="Which steps run where"
flowchart TB
    subgraph ou["OneUptime"]
        worker["Worker"]
        onworker["HTTP request steps<br/>AI steps"]
    end
    subgraph yours["Your infrastructure"]
        runner["Runner"]
        onrunner["JavaScript<br/>and Bash steps<br/>SSH and<br/>kubectl steps"]
    end
    person["A person"]
    worker --> onworker
    worker -->|"Manual<br/>steps and<br/>approvals"| person
    worker --->|"queues a<br/>job for<br/>the step's<br/>Runner"| runner
    runner --> onrunner
```

| Step type | Runs on | How |
| --- | --- | --- |
| Manual | A person | The run waits until someone completes or skips the step. |
| JavaScript | A Runner | In the Runner's own JavaScript sandbox. |
| HTTP request | The OneUptime Worker | An outbound HTTP call. |
| Bash | A Runner | `bash -c <script>`. |
| SSH | A Runner | An SSH connection that runs the script with bash on the machine, signed in with a secret [variable](/docs/runbooks/variables). |
| kubectl | A Runner | `bash -c <script>`, with `KUBECONFIG` pointing at the cluster. |
| AI | The OneUptime Worker | A call to the project's LLM provider. |

## How Runner steps are dispatched

JavaScript, Bash, SSH and kubectl steps **never execute on the OneUptime Worker**. They are dispatched as jobs to a specific [Runbook Agent](/docs/runbooks/agents): a small process you install on a host inside your own infrastructure. A step that picks none goes to the project's [default Runner](/docs/runbooks/agents#the-projects-default-runner), if it has one; a JavaScript step otherwise goes to the [global Runners](/docs/runbooks/agents#global-runners) OneUptime runs for every project.

The dispatch model:

1. The runbook step author picks a Runner from the dropdown when writing the step.
2. When the step runs, the Worker inserts a row in `RunnerJob` with `targetAgentId` set to that Runner's ID, or to the project's default Runner's for a step that picked none, and status `Pending`. A JavaScript step that picked none, in a project with no default Runner that uses global Runners, gets `runsOnGlobalRunner` instead.
3. That specific Runner (and only that Runner) atomically claims the job, runs it locally — Bash and kubectl via `bash -c <script>`, JavaScript inside its own JavaScript sandbox, SSH through a connection to the machine, each with the variables it names filled in — and posts the result back. Any global Runner may claim a job with `runsOnGlobalRunner`.
4. The Worker resumes the runbook with the result.

There is no `RUNBOOK_BASH_ENABLED` environment flag any more. Whether these steps work in a deployment depends entirely on whether the project has a connected Runner with **Runs Runbooks** on. A JavaScript step also works on a global Runner.

## Output caps and timeouts

| Limit | Value | Applies to |
| --- | --- | --- |
| Output per step | **50 KB**. Longer output is cut off with a marker. | Every automated step |
| Execution timeout | **30 seconds** by default | JavaScript, Bash, SSH and kubectl steps |
| Request timeout | **30 seconds** by default | HTTP request steps |
| Answer per request | **10 MB**. A larger answer is not read, and fails the step. | HTTP request steps |
| Claim timeout | **2 minutes** by default: how long the Worker waits for the selected Runner to pick up the job before failing it | JavaScript, Bash, SSH and kubectl steps |
| Timeout range | **1 second to 1 hour** | Every timeout |
| Waiting for a person | No limit | Manual steps and approvals |

Set the timeouts per step, under its **More fields** on the runbook's **Steps** page; leave a field blank to keep the default. A value outside the range is clamped when the step runs, so a mistyped config can neither disable the timeout nor pin a Worker slot open indefinitely.

## Permissions

Runbook permissions live in the `Runbook` permission group:

- `CreateRunbook`, `EditRunbook`, `DeleteRunbook`, `ReadRunbook` — manage runbook templates.
- `CreateRunbookExecution`, `EditRunbookExecution`, `DeleteRunbookExecution`, `ReadRunbookExecution` — start, tick off, delete and read executions.
- `CreateRunbookRule`, `EditRunbookRule`, `DeleteRunbookRule`, `ReadRunbookRule` — manage auto-trigger rules.
- `CreateRunner`, `EditRunner`, `DeleteRunner`, `ReadRunner` — manage Runners that execute steps in your own infrastructure. (These were named `*RunbookAgent` before the Runner rename; existing grants were migrated, so nothing needs reassigning.)
- `RunbookAdmin`, `RunbookMember`, `RunbookViewer` (roles) — `RunbookAdmin` builds runbooks, their rules and the Runners they run on, and runs them. `RunbookMember` opens runbooks and their runs and runs them — it starts a run, completes or skips its steps and cancels it — but creates, changes and deletes no runbook or Runner. `RunbookViewer` reads runbooks and their runs and runs nothing. `RunbookAdmin` bundles all of the granular permissions above.

A role runs the runbooks its scope reaches. A `RunbookMember`, `RunbookAdmin` or `ProjectMember` grant limited to some labels starts and moves along runs of the runbooks that carry those labels, and one scoped to **Owned** those of the runbooks its team owns. `CreateRunbookExecution` and `EditRunbookExecution` are about runs, which carry no labels, so they reach every runbook in the project or, scoped to **Owned**, those their team owns. Approving a remediation suggestion that starts a runbook is checked the same way.

A block with labels on any of these permissions takes the runbooks with those labels away, whichever permission runs them; one on `EditRunbookExecution` keeps their runs from being moved along, not from being started. Somebody a block keeps from running a runbook can't have a runbook rule, an AI rule, a workflow or a playbook start it either, nor approve a playbook's step that runs it. A rule, workflow or playbook that starts it already keeps it while they change the rest.

A runbook's schedule and webhook start runs with nobody there, so setting either up takes permission to edit the runbook and to run it, and so does seeing its webhook URL. Turning either off takes only permission to edit it. See [Runbook Triggers](/docs/runbooks/triggers#who-may-set-up-triggers).

Runbook variables sit outside `RunbookAdmin`, which only reads them, to pick them in the steps it writes. Managing them takes `ProjectOwner` or `ProjectAdmin`, or the `CreateRunbookSecret`, `EditRunbookSecret`, `DeleteRunbookSecret` and `ReadRunbookSecret` permissions: the runbook secret permissions, which kept their names when secrets became variables. See [Runbook Variables](/docs/runbooks/variables).

The owner rules and label rules under **Runbooks → Settings** sit outside `RunbookAdmin` too. Managing them takes `ProjectOwner` or `ProjectAdmin`, or the `CreateRunbookOwnerRule` and `CreateRunbookLabelRule` permissions and their edit, delete and read counterparts.

For how roles and granular permissions combine, see [Users, Teams & Permissions](/docs/permissions/index).

## Queue & worker

Runbook executions run on the `Runbook` queue in PostgreSQL. Each Worker process runs up to 25 executions at once by default; set `RUNBOOK_CONCURRENCY` to raise or lower it.

When a manual step is ticked off via the API, the execution is re-enqueued to continue from the next step. It waits as `Scheduled` until a Worker picks it up again, and a queued execution is never failed for waiting.

A queued execution's job can be lost before a Worker takes it, as when the job failed before the execution was marked Running. Every five minutes, OneUptime looks for the job of each execution that has waited five minutes or more. When the job is gone, the execution is queued again, so it starts within ten minutes, and its page says when. One whose job is lost again after it was queued again three times, or that had waited a day by then, is failed with the reason, so it no longer holds up its runbook's schedule. An execution whose job is still in the queue is left alone, however long it waits.

## Hardening notes

- **JavaScript, Bash, SSH and kubectl** run on a Runner host you control, not on the OneUptime Worker. JavaScript runs in the Runner's own JavaScript sandbox, a separate interpreter with 128 MB of memory and no access to the Runner's filesystem or processes; it can make HTTP requests with `axios`, but requests to private networks, loopback and link-local addresses are refused. Bash runs via `bash -c`, with its timeout enforced on the Runner. A JavaScript step that picks none runs on the project's default Runner or, with none set, on a global Runner.
- **SSH steps** sign in only when the machine presents one of the host keys the step names. A step that names none accepts any key, and its output names the one the machine presented, to name in the step.
- **HTTP steps** use a permissive status validator, so a 4xx or 5xx response is recorded as a failed step rather than thrown, and the captured output reflects what the upstream actually returned. Redirects are not followed. The Worker never calls loopback or link-local addresses, such as a cloud metadata endpoint; on OneUptime Cloud it also refuses private network addresses, and a self-hosted OneUptime refuses them with `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true`.
- **AI steps** never see private incident notes or Slack and Microsoft Teams messages, and earlier step output is scanned for secrets, which are redacted, before it reaches the model. Embedded images and long encoded data are left out of the prompt. See [AI](/docs/runbooks/authoring#ai).
- **Global Runners** run JavaScript steps only, each in a sandbox made for that step and thrown away after it, reaching public internet addresses only, for 5 minutes at most, and at most three of one project's steps at once. They are handed only the secret variables of the step's own project that are switched on for global Runners; the bundled one holds its own key and nothing else of the server's. See [Global Runners](/docs/runbooks/agents#global-runners).
- **Runner auth** is by ID and secret key, set on the Runner container as environment variables. Server-side, the authoritative Runner identity comes from the database row keyed by the presented ID and key: a client cannot impersonate a different Runner even with a compromised key.
- **Secret variables** are encrypted at rest, never returned by the API, and handed only to the Runners they list, when those claim a step that names them. A secret variable is also handed to a global Runner that claims a step of the variable's own project, when the variable lets global Runners use it. The Runner replaces each secret a step was handed with `[REDACTED]` in what the step prints, and OneUptime does again before it stores the output. An HTTP request step, which OneUptime sends itself, is given every secret of its own project that it names, and hides them in the response it records.

## Database tables

| Table | What it holds |
| --- | --- |
| `Runbook` | The template: name, slug, description, `isEnabled`, labels and the steps as JSON. |
| `RunbookExecution` | One row per run, with nullable `incidentId`, `alertId` and `scheduledMaintenanceId` foreign keys and a JSON `stepExecutions` array snapshotting the steps and each step's state. |
| `RunbookRule` | Auto-trigger rules, with a `triggerEntityType` discriminator (Incident, Alert, ScheduledMaintenance), a many-to-many relationship to runbooks to start, and what they match on: a JSON `criteria` column (the conditions) plus many-to-many links to monitors, incident severities, alert severities, labels and monitor labels, and title, description, monitor name and monitor description patterns. |
| `Runner` | One row per installed Runner: name, secret key, `lastAlive`, `connectionStatus`, host info and capabilities. A global Runner has `isGlobalRunner` set and no project; the project's default Runner has `isProjectDefault` set. |
| `RunnerJob` | One row per step dispatched to a Runner: `targetAgentId` (the Runner the step author picked), step type, script or payload, status (`Pending` → `Claimed` → `Running` → `Succeeded`, `Failed`, `TimedOut` or `Cancelled`), claim deadline, lease, output and exit code. `runsOnGlobalRunner` marks a step any global Runner may claim. |
| `RunbookVariable` | Runbook variables: the project's global ones, and a runbook's own, which name it in `runbookId`; a secret's value encrypted, and the Runners that may receive a secret. |

## Operational tips

- **Make sure the Runner you pick on a step is healthy.** If you need redundancy, run a second Runner and split your steps between them, or keep a backup runbook that targets the other Runner.
- **Capture URLs, not blobs.** If a step generates more than a few KB of output, write it to object storage or your logging stack and return the URL.
- **Idempotency matters.** An HTTP request or AI step runs again if the Worker restarts mid-step and the run resumes. A step on a Runner is dispatched at most once per execution, but a script may have partly run before a failure, and you may run the runbook again. Design steps to be safe to retry.

## Next steps

:::cards
- [Runbook Agents](/docs/runbooks/agents): Install, operate and troubleshoot Runners.
- [Runbook Variables](/docs/runbooks/variables): The values and secrets steps use, and the Runners that receive them.
- [Users, Teams & Permissions](/docs/permissions/index): How roles, labels and teams decide who runs what.
:::
