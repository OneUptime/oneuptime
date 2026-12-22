# Command Reference

Every command of the `oneuptime` CLI, with its arguments, options and defaults. Add `--help` to any command to see the same in your terminal.

:::cards
- [Global options](#global-options): The options every command takes.
- [Login and contexts](#login-and-contexts): login and the context commands.
- [Resource commands](#resource-commands): The operations, fields and actions of every resource.
- [Other commands](#other-commands): deploy, dbt upload, dsym upload, data-checks apply, whoami, resources, version and help.
:::

## The commands

```mermaid title="The commands of the oneuptime CLI"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident, monitor<br/>and every resource"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## Global options

| Option | What it does | Default |
| --- | --- | --- |
| `--api-key <key>` | The API key for this command | `ONEUPTIME_API_KEY`, then the context's key |
| `--url <url>` | Your OneUptime's address for this command | `ONEUPTIME_URL`, then the context's URL |
| `--context <name>` | The saved context to use for this command | The current context |
| `-o, --output <format>` | `json`, `table`, `wide` or `yaml` | `table` in a terminal, `json` in a pipe |
| `--json` | The same as `-o json` | |
| `-q, --quiet` | Prints only resource IDs, one per line | |
| `--no-color` | Prints without colors | Colors, unless `NO_COLOR` is set |
| `-V, --version` | Prints the CLI's version | |
| `-h, --help` | Shows the help of a command | |

The options go before or after the command: `oneuptime --context staging incident list` and `oneuptime incident list --context staging` do the same.

Every command takes `-o` and `--json`, so the tables below leave them out. A command whose answer is a sentence, such as `delete`, prints the sentence unless `-o json` or `--json` asks for JSON: see [Output Formats](/docs/cli/output-formats#json).

## Login and contexts

### `oneuptime login`

Verifies and saves an API key and an address as a context, and makes it the current one. See [Log in](/docs/cli/authentication#log-in).

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| Argument or option | Required | What it is | Default |
| --- | --- | --- | --- |
| `[api-key]` | No | An API key of your project (prompted if omitted) | |
| `[instance-url]` | No | Your OneUptime's address, such as `https://oneuptime.com` | |
| `--context-name <name>` | No | The name to save the context under | `default` |
| `--api-key-stdin` | No | Read the API key from standard input | |
| `--skip-verify` | No | Save credentials without validating them against OneUptime | |

### `oneuptime context list`

Lists the saved contexts; `*` marks the current one. API keys are never listed: JSON gives each context's `name`, `apiUrl` and `isCurrent`.

```bash
oneuptime context list
```

### `oneuptime context use`

Makes a saved context the current one.

```bash
oneuptime context use <name>
```

| Argument | Required | What it is |
| --- | --- | --- |
| `<name>` | Yes | The name of a saved context |

### `oneuptime context current`

Shows the current context's name and URL, and its API key with all but the first four and last four characters hidden.

```bash
oneuptime context current
```

### `oneuptime context delete`

Deletes a saved context. If it was the current one, the first context left becomes current.

```bash
oneuptime context delete <name>
```

| Argument | Required | What it is |
| --- | --- | --- |
| `<name>` | Yes | The name of a saved context |

## Resource commands

`<resource>` is the command of a kind of record, from the [Resources](#resources) table, such as `incident` or `monitor`. A resource has the operations the API takes for it, most of them all seven, and `oneuptime <resource> --help` lists its own. See [Resource Operations](/docs/cli/resource-operations) for examples.

### `oneuptime <resource> list`

Lists records, newest first. Labels are listed by name instead, numbered labels first (`2. Team` before `10. Owner`). Records you put in order by dragging, such as incident states, are listed in that order.

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| Option | What it does | Default |
| --- | --- | --- |
| `--query <json>` | A filter, as JSON | Every record the key may read |
| `--limit <n>` | The most records to return, up to 10,000 | `10` |
| `--skip <n>` | How many records to pass over first | `0` |
| `--sort <json>` | The order, as JSON: `{"<field>":"ASC"}` or `{"<field>":"DESC"}` | Newest first |
| `--fields <names>` | The fields to return, separated by commas; a field of a related record after a dot, as in `currentIncidentState.name` | Every field the key may read |
| `--all` | Every record that matches, 100 at a time, up to 100,000, in place of `--limit` and `--skip`. Records only: telemetry has no `--all` | |

### `oneuptime <resource> get`

Reads one record.

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| Argument or option | Required | What it is |
| --- | --- | --- |
| `<id>` | Yes | The record's ID, a UUID |
| `--fields <names>` | No | The fields to return, separated by commas. Default: every field the key may read |

### `oneuptime <resource> create`

Creates a record and prints it.

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| Option | Required | What it is |
| --- | --- | --- |
| `--<field> <value>` | The fields a create must give | A field's value: `--title <text>`, `--incident-severity-id <id>`, `--labels <ids>`. `oneuptime <resource> create --help` lists them. Records only |
| `--data <json>` | No | The record, as JSON |
| `--file <path>` | No | A JSON file holding the record. Given with `--data`, the file is used |

The flags go on top of `--data` or `--file`. A field that names a person by user ID has a flag that names them by email address too: `--user-email` beside `--user-id`.

### `oneuptime <resource> update`

Changes the fields you give.

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| Argument or option | Required | What it is |
| --- | --- | --- |
| `<id>` | Yes | The record's ID |
| `--<field> <value>` | No | A field to change: `oneuptime <resource> update --help` lists them. Records only |
| `--data <json>` | No | The fields to change, as JSON |
| `--file <path>` | No | A JSON file holding the fields to change. Given with `--data`, the file is used |

### `oneuptime <resource> delete`

Deletes a record. Asks to confirm in a terminal, and requires `--force` or `-y` in non-interactive mode.

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| Argument or option | Required | What it is |
| --- | --- | --- |
| `<id>` | Yes | The record's ID |
| `--force` | No | Skip confirmation (required in non-interactive mode) |
| `-y, --yes` | No | Skip confirmation (alias for `--force`) |
| `--workflows-run-as <value>` | No | Custom roles only: what the workflows that run as the role run as once it is deleted, `Default` or `CustomRole`. A role that workflows run as is deleted only with it |
| `--workflows-run-as-custom-role-id <id>` | No | Custom roles only: with `--workflows-run-as CustomRole`, the other custom role they run as |

### `oneuptime <resource> count`

Counts records, and prints the number.

```bash
oneuptime <resource> count [--query <json>]
```

| Option | Required | What it is |
| --- | --- | --- |
| `--query <json>` | No | A filter, as JSON. Without one, every record the key may read |

### `oneuptime <resource> count-by-group`

Counts records by the values of one to three fields, and prints a row for each value with its count, the largest first, up to 1,000 rows.

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| Option | Required | What it is |
| --- | --- | --- |
| `--group-by <fields>` | Yes | One to three fields, separated by commas, such as `currentIncidentStateId`. `oneuptime <resource> count-by-group --help` lists the fields a resource groups by |
| `--query <json>` | No | A filter, as JSON. Without one, every record the key may read |

### `oneuptime <resource> fields`

Lists the resource's fields: what each is for, its type, whether a create must give it, and the flag that sets it. It reads them from the CLI itself, with no API key and no request.

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

Moves an incident, an alert or an episode of either to your project's acknowledged state, as the dashboard's button does. A record that is acknowledged already, or past it, is left as it is.

```bash
oneuptime <resource> acknowledge <id>
```

| Argument | Required | What it is |
| --- | --- | --- |
| `<id>` | Yes | The record's ID |

### `oneuptime <resource> resolve`

Moves an incident, an alert or an episode of either to your project's resolved state.

```bash
oneuptime <resource> resolve <id>
```

| Argument | Required | What it is |
| --- | --- | --- |
| `<id>` | Yes | The record's ID |

### `oneuptime <resource> start`

Moves a maintenance event to your project's ongoing state.

```bash
oneuptime <resource> start <id>
```

| Argument | Required | What it is |
| --- | --- | --- |
| `<id>` | Yes | The event's ID |

### `oneuptime <resource> end`

Moves a maintenance event to your project's ended state.

```bash
oneuptime <resource> end <id>
```

| Argument | Required | What it is |
| --- | --- | --- |
| `<id>` | Yes | The event's ID |

### `oneuptime <resource> add-note`

Adds a note to an incident, an alert, an episode of either or a maintenance event.

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| Argument or option | Required | What it is |
| --- | --- | --- |
| `<id>` | Yes | The record's ID |
| `--note <markdown>` | Yes | The note, in Markdown |
| `--public` | No | Posts it on the record's status pages, where its subscribers are told. Incidents, their episodes and scheduled maintenance only |

### `oneuptime <resource> breakdown`

`cloud-cost` only. What the clouds cost in a period, broken down as **Cloud → Spend → Costs** breaks it down, with the period before beside each line: by service, Region, account, resource, App Platforms environment, app, a tag's value or a cost view's groups. It reads as the key may read the costs. See [Reports and exports](/docs/telemetry/cloud-costs#reports-and-exports).

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| Option | Required | What it is | Default |
| --- | --- | --- | --- |
| `--by <dimension>` | No | What to break the spend down by: `service`, `region`, `account`, `resource`, `environment`, `app`, `tag` or `group` | `service` |
| `--tag-key <key>` | With `--by tag` | The tag whose values the spend is broken down by, such as `team` | |
| `--view <id>` | With `--by group` | The cost view whose groups the spend is broken down by | |
| `--period <period>` | No | The days to read: `this-month`, `last-month`, `last-week` or `last-30-days`, on the UTC calendar | `this-month` |
| `--start-date <date>` | No | The first day, such as `2026-11-01`, in place of `--period` | |
| `--end-date <date>` | No | The last day, such as `2026-11-30`, with `--start-date` | |
| `--account <id...>` | No | Only this cloud account's costs; repeat it for more | Every account |
| `--currency <code>` | No | The currency, such as `USD` | The one most of your accounts are billed in |
| `--basis <basis>` | No | The cost basis: `billed`, `amortized` or `net` | The project's |
| `--no-compare` | No | Leaves out the period before | |
| `--csv` | No | Prints the CSV that the Costs page's **Download CSV** gives | |

### `oneuptime <resource> export`

`cloud-cost` only. Every cost of a period as a FOCUS 1.2 file, for finance tools that read FOCUS. At most 93 days at a time. See [FOCUS](/docs/telemetry/cloud-costs#focus).

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| Option | Required | What it is | Default |
| --- | --- | --- | --- |
| `--period <period>` | No | The days to export: `this-month`, `last-month`, `last-week` or `last-30-days` | `last-month` |
| `--start-date <date>` | No | The first day, such as `2026-10-01`, in place of `--period` | |
| `--end-date <date>` | No | The last day, such as `2026-12-31`, with `--start-date` | |
| `--account <id...>` | No | Only this cloud account's costs; repeat it for more | Every account |
| `--file <path>` | No | Writes the file here | Standard output |

### Resources

Every resource of the OneUptime API is a command, with the operations the API takes for it, `fields`, and the actions of the records that have them:

{{CLI_RESOURCE_COMMANDS}}

The CLI is released with OneUptime, so `oneuptime resources` lists the commands of the version you installed.

### API requests

Each operation is one request to the API, with the key in the `APIKey` header. `<path>` is the resource's API path, from `oneuptime resources`: `/incident` for `incident`, `/on-call-duty-policy` for `on-call-policy`.

| Operation | Request | Body |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`, `select`, `skip`, `limit` and `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | None, or `miscDataProps` with `--workflows-run-as` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` and `groupBy` |

An action reads your project's states and the record, then creates a row of the record's state timeline, as the dashboard's button does: `acknowledge` on an incident creates an `incident-state-timeline`. `add-note` creates an `incident-internal-note`, or with `--public` an `incident-public-note`. An email flag first lists the project's team members with that address. When OneUptime refuses a field the key may not read, a list or a get asks again without it.

## Other commands

### `oneuptime deploy`

Records a deploy, or another change, from a pipeline: it is drawn on the service's charts and read by OneUptime AI when it investigates an incident. It writes with a telemetry ingestion key, not an API key. See [Deploys and changes](/docs/telemetry/change-events).

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| Option | Required | What it is | Default |
| --- | --- | --- | --- |
| `--service <name>` | No | The service that was deployed | A project-wide change |
| `--service-version <version>` | No | The version deployed | |
| `--previous-version <version>` | No | The version it replaced | |
| `--commit <sha>` | No | The commit deployed | |
| `--repository <url>` | No | The repository the commit is in | |
| `--branch <name>` | No | The branch deployed | |
| `--pull-request <number>` | No | The pull request deployed | |
| `--environment <name>` | No | The environment deployed to | |
| `--title <title>` | No | The change's title; another kind than a deploy needs one | `Deploy <version>` |
| `--description <text>` | No | Details of the change | |
| `--type <type>` | No | The kind of change, such as `config-change` or `rollback` | `deployment` |
| `--time <time>` | No | When it happened, such as `2026-10-19T10:00:00Z` | Now |
| `--attribute <key=value...>` | No | More attributes, as `key=value`, one or more | |
| `--ingestion-key <key>` | No | A telemetry ingestion key of the project | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

Sends a dbt project's artifacts after a build, from CI or a dbt Cloud job, to Data Observability. Its models show on the tables they build, with their lineage, its tests show beside OneUptime's checks and can alert, and each build is a run of the project's pipeline. It reads `manifest.json` and `run_results.json` from dbt's target folder, sends only what Data Observability reads of them, and writes with a telemetry ingestion key, not an API key. The Documentation page of Data Observability, in your dashboard, shows it in a CI job.

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| Option | Required | What it is | Default |
| --- | --- | --- | --- |
| `--target-path <dir>` | No | The folder dbt wrote its artifacts to | `target` |
| `--manifest <file>` | No | The manifest to send | `manifest.json` in the target folder |
| `--run-results <file>` | No | The run results to send | `run_results.json` in the target folder |
| `--project <name>` | No | The dbt project's name, needed only when no manifest is sent | The manifest's project |
| `--ingestion-key <key>` | No | A telemetry ingestion key of the project | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

Sends an iOS app's dSYMs after a build, from CI or an Xcode build phase, so the frames of its crashes and hangs in **Exceptions** are named by their functions and grouped by them from one release to the next. It reads each dSYM on your machine: a `.dSYM` bundle, a folder of them such as an archive's `dSYMs` folder, a zip of them as App Store Connect gives them, or a dSYM's DWARF file. It sends only each binary's UUID, architecture and function names, and writes with a telemetry ingestion key, not an API key. A binary stripped of its functions is left out with a warning. When OneUptime is busy and asks it to wait, it waits as long as asked, a minute at most, and sends them again; after the fifth try, it fails. See [Upload your dSYMs](/docs/rum/mobile-setup#upload-your-dsyms).

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| Option | Required | What it is | Default |
| --- | --- | --- | --- |
| `--app <name>` | No | The app they are for, as its `service.name`, kept beside them | |
| `--ingestion-key <key>` | No | A telemetry ingestion key of the project | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

Makes the project's data checks match a YAML file, so they are kept in a repository and reviewed like code. A mistake anywhere in the file applies nothing and exits with an error. The file's format is in [Checks and Reconciliations](/docs/data-observability/checks).

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| Option | Required | What it is | Default |
| --- | --- | --- | --- |
| `--dry-run` | No | Says what would change, and changes nothing | Off |
| `--prune` | No | Deletes checks an earlier apply made that the file no longer names | Off |

### `oneuptime whoami`

Shows the URL and the API key the next command will use, with the key masked, and the context they come from. Without `--check`, it does not call OneUptime. See [Check what the CLI will use](/docs/cli/authentication#check-what-the-cli-will-use).

```bash
oneuptime whoami [--check]
```

| Option | Required | What it is |
| --- | --- | --- |
| `--check` | No | Asks OneUptime whether it takes the key, and shows the key's project, your OneUptime's version and the CLI's |

### `oneuptime resources`

Lists every kind of record the CLI has a command for: its command, singular and plural names, type and API path, and the total. JSON gives each one's `name`, `singularName`, `pluralName`, `modelType`, `apiPath`, `operations` and `actions`.

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| Option | Required | What it is | Default |
| --- | --- | --- | --- |
| `--type <type>` | No | `database` for records, `analytics` for telemetry | Both |
| `--search <term>` | No | Filters resources by command name, singular or plural name, or API path | |

### `oneuptime doctor`

Checks CLI credentials, server reachability, CLI and server version alignment, authentication, and, with a master API key, what the server's own checks found: the findings OneUptime Health lists in the Admin Dashboard, from `/api/admin/health/doctor`.

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

The `server-health` check fails when the server lists a finding to fix, such as PostgreSQL not answering, and the command then exits with code 1. It warns when a finding is only worth a look, or when one of the server's checks could not run, and it passes only when the server found nothing wrong. Each finding is printed under the check with its fix. With any other API key the check is skipped.

With `--json`, the `server-health` check has a `findings` list, each with the server's stable `id` (such as `postgres` or `setup-email`), `level` (`fix` or `warn`), `title`, `sentence`, `fix` and `link` (the Admin Dashboard page or guide where it is fixed), and an `unchecked` list of the checks that could not run, each with `check`, `title` and `sentence`.

With `--compose` or `--kubernetes`, it checks an installation itself, with no API key. `--compose` runs the checks of `npm run doctor` in the folder OneUptime was installed in with Docker Compose, the one given or the current one: that folder's own checks, so always those of the release installed there. It runs them with the `node` on your `PATH`, as `npm run doctor` does. `--kubernetes` checks the Helm release that `kubectl` reaches, on any computer with `kubectl`, Windows included, with no bash, jq or curl: each pod and why one does not start or keeps restarting, the nodes they run on, the migrate Job of an upgrade, the PersistentVolumeClaims, autoscaling, what the chart found in your values, what OneUptime says is wrong with itself, asked inside the app pod, and whether the address people open reaches this OneUptime from your computer with a certificate it trusts. `--context` names the kubectl context there, as `--kube-context` does. `diagnose.sh` still checks the databases from inside their pods, resource use and the ingress, and writes the support bundle.

Both print what they found worst first, each finding with its fix, under the ids `npm run doctor` and `diagnose.sh` give them, and what OneUptime says is wrong with itself in the same words. With `--json` both print the run as one JSON document of one shape, the one `Scripts/Install/DoctorReport.schema.json` describes, whose `tool` is `npm-run-doctor` for `--compose` and `oneuptime-doctor` for `--kubernetes`. With `-q` they print nothing when all is well, and otherwise only what needs attention. Both exit with `0` when nothing needs fixing and `1` when something does. `--compose` exits with `2` only when the doctor itself could not run or finish, as `npm run doctor` does: an option it does not take, a folder with no OneUptime installed in it, a support bundle it could not write, or an error of its own. A check of OneUptime's own that could not run is listed there, and does not change the code. `--kubernetes` exits with `2` when nothing needs fixing but a check could not run, or none could, as `diagnose.sh` does: it was given an option it does not take, there is no `kubectl`, the cluster cannot be reached, it cannot tell which namespace OneUptime runs in, Kubernetes did not give a permission a check needs, `kubectl` could not read what a check needs, `--component` names a component OneUptime does not run, or one of OneUptime's own checks could not run.

| Option | Required | What it is | Default |
| --- | --- | --- | --- |
| `--compose [folder]` | No | Check the OneUptime installed with Docker Compose in this folder, with the checks of `npm run doctor` | The current folder |
| `--kubernetes` | No | Check the OneUptime Helm release that `kubectl` reaches | |
| `-n, --namespace <namespace>` | No | With `--kubernetes`: the namespace OneUptime runs in | The namespace of the pods labelled `appname=oneuptime` |
| `-r, --release <release>` | No | With `--kubernetes`: the Helm release | Read from the app pod's labels |
| `--kube-context <context>` | No | With `--kubernetes`: the kubectl context to use | The current context |
| `--component <component>` | No | With `--kubernetes`: read the logs of this component only, such as `app` or `nginx` | Every component |
| `--all` | No | List the checks that passed too | |
| `--logs` | No | Show the errors each component logged | |
| `--since <duration>` | No | With `--logs`: how far back to read, such as `30m`, `6h` or `2d` | `1h` |
| `--reference <reference>` | No | With `--compose`: show the log lines that name the reference an error message gave | |
| `--fix` | No | With `--compose`: offer each fix it can make, and make it when you answer yes | |
| `--yes` | No | With `--fix`: make every fix it offers without asking | |
| `--bundle` | No | With `--compose`: also write one archive to attach to a support request. On Kubernetes, `diagnose.sh --bundle` writes it | |

### `oneuptime logs`

Queries and tails application logs with operator-friendly filters for service, severity, time window and text search.

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| Option | Required | What it is | Default |
| --- | --- | --- | --- |
| `--service <name>` | No | Filter by service name or UUID | |
| `--severity <level>` | No | Filter by severity: `Trace`, `Debug`, `Information`, `Warning`, `Error` or `Fatal` | |
| `--since <duration>` | No | Relative duration such as `15m`, `1h`, `24h`, `7d`, or an ISO timestamp | `1h` |
| `--search <text>` | No | Filter log bodies matching this text | |
| `--limit <n>` | No | Maximum number of log entries per query | `50` |
| `-f, --follow` | No | Keep polling for new logs until interrupted | |
| `--interval <seconds>` | No | Poll interval in seconds when `--follow` is enabled. The wait doubles after each poll that finds no new logs, up to 30 seconds, and goes back to this interval when new logs arrive | `2` |

### `oneuptime completion`

Generates a shell completion script for `bash`, `zsh`, `fish` or `powershell`. The script completes the commands, a resource's subcommands, each command's flags, the formats `-o` takes and the shells. After `--context`, `context use` and `context delete` it offers the contexts saved in `~/.oneuptime/config.json`, read as you complete with `jq`, or with `node` where there is no `jq`, so a context saved after you loaded the script is offered too.

```bash
oneuptime completion <shell>
```

| Argument | Required | What it is |
| --- | --- | --- |
| `<shell>` | Yes | Target shell: `bash`, `zsh`, `fish` or `powershell` |

Load the script in your shell's startup file:

| Shell | Line to add |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

Prints the CLI's version, as `oneuptime --version` does.

```bash
oneuptime version
```

### `oneuptime help`

Shows the help of the CLI, or of a command.

```bash
oneuptime help [command]
```

## Environment variables

| Variable | What it does |
| --- | --- |
| `ONEUPTIME_API_KEY` | The API key, when no `--api-key` flag gives one |
| `ONEUPTIME_URL` | Your OneUptime's address, when no `--url` flag gives one |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | The telemetry ingestion key `oneuptime deploy`, `oneuptime dbt upload` and `oneuptime dsym upload` write with, when no `--ingestion-key` flag gives one |
| `NO_COLOR` | Set to any value, turns colors off |

## Files

| File | What it holds |
| --- | --- |
| `~/.oneuptime/config.json` | The saved contexts, their API keys, and the current context |

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | It worked |
| `1` | It failed: OneUptime refused the request, or the command was wrong |
| `2` | No usable API key: none found, invalid, or below its plan |
| `3` | Not found: OneUptime answered `404` |

See [Exit codes](/docs/cli/scripting#exit-codes) for examples.

## Next steps

:::cards
- [CLI Overview](/docs/cli/index): Install the CLI and run your first commands.
- [Resource Operations](/docs/cli/resource-operations): Examples of every operation.
- [Scripting & CI/CD](/docs/cli/scripting): The CLI in scripts and pipelines.
:::
