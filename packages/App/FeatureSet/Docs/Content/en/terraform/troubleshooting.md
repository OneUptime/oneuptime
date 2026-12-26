# Troubleshooting

Look up the message Terraform printed, or what you saw happen, in the table below: each row leads to its fix. The sections after the table explain each error, grouped by where it comes from.

:::cards
- [Find your error](#find-your-error): Every message and symptom on this page, and its fix.
- [API keys, permissions and plans](#api-keys-permissions-and-plans): When OneUptime refuses the provider's key.
- [Plans that do not settle](#plans-that-do-not-settle): Changes that come back, and resources that leave the state.
- [Connecting to a self-hosted OneUptime](#connecting-to-a-self-hosted-oneuptime): The address, certificates and proxies.
:::

## Find your error

| Message or symptom | What to do |
| --- | --- |
| `Missing API Key` | Give the provider its key: see [`Missing API Key` or `Invalid API Key`](#missing-api-key-or-invalid-api-key) |
| `Invalid API Key` | Check the key, or reset it for a new one: see [`Missing API Key` or `Invalid API Key`](#missing-api-key-or-invalid-api-key) |
| `ProjectId required` | Use an API key of the project, not a master key: see [`ProjectId required`](#projectid-required) |
| `You do not have permission to create monitors` | Give the key the permission the message names: see [The key lacks a permission](#the-key-lacks-a-permission) |
| `API keys need the Growth plan` | Move the project back to the Growth plan: see [Payment required](#payment-required) |
| `402` for one resource or one setting | Upgrade the plan, or leave the setting at its default: see [Payment required](#payment-required) |
| `This project has been blocked` | Ask a master admin to unblock the project: see [A blocked project](#a-blocked-project) |
| `references records that are not in this project` | Use an ID of your project's own record: see [IDs from another project](#ids-from-another-project) |
| `Not Found` or `Ambiguous Match` from a data source | Fix the lookup's arguments: see [Lookups that find none or several](#lookups-that-find-none-or-several) |
| `and the project requires unique names` | Give it a name no other one of its kind has, rename the other first, or import the record that has it: see [Names another record has](#names-another-record-has) |
| `There is already a team called` (a label, an on-call policy, an on-call schedule) | Give it a name no other one of its kind has, or rename the other first: see [Names another record has](#names-another-record-has) |
| `with the same name already exists` | Give it a name no other one of its kind has, or import the record that has it: see [Names another record has](#names-another-record-has) |
| `already exists` for a domain or a host name | Give it a value no other record has, or import the record that has it: see [Domains and identifiers another record has](#domains-and-identifiers-another-record-has) |
| `Cannot import non-existent remote object` | Check the ID and the key's permissions: see [Importing Resources](/docs/terraform/importing-resources#troubleshooting) |
| `Provider produced inconsistent result after apply` | Upgrade the provider, or write the value as OneUptime keeps it: see [Inconsistent result after apply](#inconsistent-result-after-apply) |
| A plan creates a resource you did not add | The key can no longer read it, and OneUptime answered `404`: give the key read access back, then `terraform import` the resource: see [A resource leaves the state, and the next apply creates it again](#a-resource-leaves-the-state-and-the-next-apply-creates-it-again) |
| A `priority` or `order` changes after apply | Give each one a number nobody else holds: see [A priority or order that moves](#a-priority-or-order-that-moves) |
| `Invalid Configuration for Read-Only Attribute` | Remove the attribute from the configuration: see [Read-only attributes](#read-only-attributes) |
| `has been renamed to` | Rename the resource type, with a `moved` block: see [A renamed resource type](#a-renamed-resource-type) |
| A monitor made with Terraform never shows its checks | Upgrade OneUptime: see [Monitors made before step IDs](#monitors-made-before-step-ids) |
| `must contain at least 1 elements` | Leave the attribute out instead of empty: see [Empty values](#empty-values) |
| `Not an ID` | Refer to the record instead of naming it: see [A name where an ID goes](#a-name-where-an-id-goes) |
| JSON from the dashboard in a `.tf` file | Write it as HCL: see [JSON from the dashboard](#json-from-the-dashboard) |
| `no available releases match the given constraints` | Use a version range, not one exact version: see [A version that was never published](#a-version-that-was-never-published) |
| `checksum list has unexpected SHA-256 hash` | Use another version of the provider: see [A version whose checksums do not match](#a-version-whose-checksums-do-not-match) |
| `x509: certificate signed by unknown authority` | Trust your certificate authority: see [Certificates](#certificates) |
| `invalid character '<' looking for beginning of value` | Point `oneuptime_url` at your OneUptime itself: see [A web page instead of the API](#a-web-page-instead-of-the-api) |
| `connection refused` or `Client.Timeout exceeded` | Check the address, the network and any proxy: see [Connections that fail](#connections-that-fail) |

## How to read an error

An error names the step that failed, and its message says where it came from:

```mermaid title="Where an error comes from"
flowchart TB
    T["Your configuration<br/>is checked:<br/>Invalid Attribute Value"] --> P["The provider starts:<br/>Missing API Key"]
    P --> N["The request travels:<br/>failed to execute request"]
    N --> O["OneUptime answers:<br/>the OneUptime API<br/>returned status"]
```

- An error that comes before any request, such as `Invalid Attribute Value`, is about your configuration: the provider checks it before it talks to OneUptime.
- `failed to execute request` means the request never got an answer: see [Connecting to a self-hosted OneUptime](#connecting-to-a-self-hosted-oneuptime).
- `the OneUptime API returned status` is OneUptime's answer: the status and the message after it say what OneUptime refused.

The provider names what it was doing: `Unable to create monitor` and `Unable to update monitor` for a change, and `Unable to parse label response` when it reads a resource. A read that OneUptime refuses is reported with the summary `Parse Error`, but the message after it is OneUptime's answer, not a parsing problem.

## API keys, permissions and plans

### `Missing API Key` or `Invalid API Key`

`Missing API Key` stops the provider before it makes any request: neither `api_key` in the provider block nor the `ONEUPTIME_API_KEY` environment variable is set. Export the variable in the shell you run Terraform in, or pass the key in a variable marked `sensitive`.

`Invalid API Key` is OneUptime's answer to a key it does not know: one that is mistyped, expired or deleted, or one of another OneUptime than the one `oneuptime_url` points at. Check it against how the key ends on its page under **Project Settings → Advanced → API Keys**, or reset it there for a new one.

### `ProjectId required`

The provider needs an API key of the project it manages: that is where the project comes from. A self-hosted OneUptime's master API key belongs to no project, so every create made with it fails with `ProjectId required`. Create an API key of the project, as in [Create a project API key](/docs/terraform/quick-start#create-a-project-api-key), and use it instead.

### The key lacks a permission

`You do not have permission to create monitors` and messages like it come with status `422`: the key may not do that with that kind of record. They name the permissions that would allow it. Open the key's page under **Project Settings → Advanced → API Keys** and give it one of them, or **Project Admin**. An import needs only the permission to read.

### Payment required

- **402 Payment Required on every request** — `API keys need the Growth plan...`: on OneUptime Cloud, the project is below **Growth**, and a project's API keys - the provider's included - stop working below it. Every call the provider makes is refused, `terraform plan` too, until the project is back on Growth; then the same key works again, with nothing to change in your configuration. Upgrade in **Project Settings → Billing and Invoices → Billing**, or manage the project in the dashboard meanwhile. See [API keys and SCIM below their plan](/docs/api-reference/api-reference#api-keys-and-scim-below-their-plan).
- **402 Payment Required** — you reached a limit of your OneUptime plan, or the configuration switches on a setting your plan does not include (a private status page, email reports, a public dashboard, an IP allowlist...), whether `terraform apply` creates the resource with it or changes it later. Terraform shows OneUptime's message as it is. Upgrade the plan, or trim the configuration.

Putting such a setting back to its default, which switches the feature off, works on every plan, so a configuration that turns paid features off applies after a trial ends or the plan goes down.

The same holds for the resources your plan sells that a project keeps after it goes down - SSO providers, SCIM connections, API keys, on-call schedules, and Slack and Microsoft Teams rules and summaries: below the plan (while the project is still on Growth, which the provider's own API key needs), the ones the project already has can still be read (so `terraform plan` and `import` work), deleted (so removing them from the configuration, or `terraform destroy`, applies), and switched off where they have an `is_enabled` attribute. Creating them, changing them or switching them on again still answers 402.

Other resources your plan sells, such as templates, custom fields and monitor groups, still need the plan to be read, so a plan that refreshes them answers 402; they can still be deleted, for example with `terraform destroy -refresh=false`.

An API key's permissions are not deleted one by one below Growth, since deleting a block permission would give the key more access: run `terraform state rm` on the permission resources, then destroy the key, and its permissions go with it.

### A blocked project

`This project has been blocked. Please contact your administrator.` comes with status `403`: a master admin blocked the project, and until they unblock it, nothing but a master admin acts in it, the project's API keys included.

## Records and lookups

### IDs from another project

Every ID a resource names - a monitor's labels, a status page group's status page, a network device's site, an escalation rule's teams - must be a record of the project your API key belongs to. An ID of another project's record, an ID that does not exist and an ID of a record the key may not read all get the same answer, which names the field and the ID:

```text
This network device references records that are not in this project: Network Site "…". Please pick values from this project and try again.
```

It usually means an ID was copied from another project's configuration or state, or the record was deleted outside Terraform. Refer to the record through its resource or a data source in the same configuration (`oneuptime_label.critical.id`) instead of a literal ID, and apply again. Someone named as a user must be a member of the project.

### Lookups that find none or several

A data source finds exactly one record, or stops the plan. `Not Found` says no record has the `id`, or none matches the arguments you set; `Ambiguous Match` says several do. Fix the arguments, set more of them to narrow the lookup down to one, or look the record up by `id`. [Read what already exists](/docs/terraform/complete-guide#read-what-already-exists) has the rules.

### Names another record has

Teams, labels, on-call policies and on-call schedules each have a name of their own in a project, whatever its case or spacing, and so do many other kinds, such as incident severities, monitor statuses and status pages. A create, or a rename, onto a name another one of its kind has answers `400`, such as `There is already an on-call policy called Primary in this project. Pick another name.` or `Incident Severity with the same name already exists.` Records that shared a name before keep it, and the dashboard's lists of teams, labels, on-call policies and on-call schedules mark them.

A project that requires unique names, as a new project does, under **Project Settings → Basic → Project → Unique Names**, holds monitors, templates, API keys and most other kinds you name to the same rule: `Another monitor in this project is already called API Health Check, and the project requires unique names. Pick another name.` Records that shared a name before the project required it keep it until they are renamed: that card lists them, and their own lists mark them.

Terraform makes the changes of one apply side by side, so a create or a rename onto a name another resource gives up in the same apply, by a rename or a delete, can be refused while that one still has it. The provider then asks again for up to 30 seconds, so a chain of renames, such as A to B while B goes to C, goes through in one apply, and so does a resource that takes the name of one the apply deletes. A swap, A to B and B to A, or any chain of renames that ends where it started, never does, and neither does a name a record outside the configuration has, such as a severity OneUptime made with the project: after 30 seconds the apply fails with `The name was still taken after asking again for 30 seconds.` Give the resource a name nobody has, or `terraform import` the record that has the name. When your API key may read that record, the error names it and gives the line to run, such as `terraform import oneuptime_monitor.<name> <id>`: into the resource the apply was creating, or into a resource of its own when the apply was renaming one. For a swap, rename one of them to a name nobody has, apply, then make the rest of the change.

An archived record keeps its name, and nothing an apply does to the records in service gives it up. A create or a rename onto it fails at once, with where to unarchive it: unarchive it, or pick another name.

With an older provider or an older OneUptime, the first refusal fails the apply: apply again, or add a `depends_on` from the resource that takes the name to the one that gives it up.

### Domains and identifiers another record has

A status page's, a dashboard's or a form's domain, a project domain and a host's or a Kubernetes cluster's identifier belong to one record each too, whatever their case. A create, or a change, onto one another record has answers `400`, such as `Status Page Domain with the same fullDomain already exists.`

The provider asks again for up to 30 seconds here as well, so moving a domain from one resource to another in one apply, which deletes the one and creates the other side by side, goes through in one apply. A swap of two values never does, and neither does a value a record outside the configuration has: after 30 seconds the apply fails with `The value was still taken after asking again for 30 seconds.` Give the resource a value nobody has, or `terraform import` the record that has it. For a swap, give one of them a temporary value, apply, then make the rest of the change.

A value only an archived record has, such as an archived host's host name, fails at once, with what to do: unarchive that record, or choose another value.

## Plans that do not settle

### Inconsistent result after apply

`Provider produced inconsistent result after apply` means the provider returned other values than it planned. Older providers did this with values the server works out: defaults the server adds inside `monitor_steps`, timestamps the server wrote another way, wrapped values like `probe_version`, and attributes the server keeps up to date, such as when an incoming request monitor last received its heartbeat. They also read a decimal number as null when the API sent it as text, so every apply of a status page bar color rule failed on `uptime_percent_greater_than_or_equal_to`. Current providers handle all of these: timestamps are compared as instants, label lists are sets, numbers read back as you wrote them, and an attribute you did not set keeps its planned value until the next refresh reads the server's.

OneUptime also keeps some values in a spelling of its own, such as a link with a `/` after its host. Older providers took that for another value too. A current provider keeps such a value in the state as your configuration writes it, and plans a change only once OneUptime holds another one.

:::steps
1. Upgrade the provider: keep `version = "{{TERRAFORM_PROVIDER_VERSION}}"` in the provider requirement, and run `terraform init -upgrade`.
2. Apply again. A resource the failed apply left tainted is replaced once, and plans are empty after that. To keep the resource as it is instead, untaint it by its address first: `terraform untaint oneuptime_status_page_history_chart_bar_color.operational`.
:::

If you cannot upgrade yet, write the value as OneUptime keeps it. The error shows it after `but now`:

| Resource | Attribute | Instead of | Write |
| --- | --- | --- | --- |
| `oneuptime_openstack_cloud` | `auth_url` | `"https://keystone.example.com:5000/v3"` | `"https://keystone.example.com:5000"` |
| `oneuptime_vcenter` | `vcenter_url` | `"https://vcsa.example.com/ui"` | `"https://vcsa.example.com"` |
| `oneuptime_status_page_domain`, `oneuptime_dashboard_domain`, `oneuptime_form_domain` | `subdomain` | `"@"` | `""` |
| `oneuptime_status_page_header_link`, `oneuptime_status_page_footer_link` | `link` | `"https://www.example.com"` | `"https://www.example.com/"` |
| `oneuptime_service` | `runbook_url`, `repository_url` | `"https://www.example.com"` | `"https://www.example.com/"` |
| `oneuptime_status_page_subscriber` | `subscriber_email` | `"Jane@Example.com"` | `"jane@example.com"` |
| `oneuptime_status_page_subscriber` | `subscriber_phone` | `"0044 20 7946 0958"` | `"+442079460958"` |
| `oneuptime_service_ai_note` | `note` | `<<-EOT ... EOT` | `chomp(<<-EOT ... EOT)` |

Every other link and email address is kept the same way.

If a current provider still fails this way, report it at [github.com/OneUptime/oneuptime/issues](https://github.com/OneUptime/oneuptime/issues), with the provider version, the resource type, the smallest `resource` block that fails, and the whole error. The error names the attribute whose value changed, which is the most useful thing to send.

### A resource leaves the state, and the next apply creates it again

A read by ID answers `404` both for a record that does not exist and for one the API key may not read: the API says nothing about a record it does not show you. Terraform takes a `404` at refresh for a resource deleted outside Terraform. It drops the resource from the state, and the next `terraform apply` creates it again, beside the one that is still there.

That happens when the key that manages a resource can no longer read it: its read permission was limited to labels the resource does not carry, or to the resources its teams own, or a block takes the resource away - or the resource's labels or owners changed.

**Before you plan:**

- Give the key a read permission for every resource type it manages that reaches every resource it manages: at **All** scope, or limited to labels those resources carry. A key's update and delete permissions reach only what it may read.
- Read the plan before you apply it: a resource planned for creation that you did not add is one the key can no longer read.

**When the state has lost a resource already:** give the key its read access back, then [import](/docs/terraform/importing-resources) the resource instead of applying, so Terraform adopts the one that exists rather than creating a second one. If a copy was created already, delete the one you do not want.

### A priority or order that moves

Every list you put in order in the dashboard keeps the number each resource is given: monitor statuses (`priority`), incident and alert states and severities, custom fields, log pipelines and drop filters (`sort_order`), status page groups and resources, escalation rules, schedule layers and the rest. Setting a number places that resource and moves no other, so a configuration that numbers a whole list, such as `order = index(local.severities, each.key) + 1` over a `for_each` of `local.severities`, is applied exactly as written, whatever order the provider's writes land in, and the next plan is empty.

- Give each resource a number of its own: two at one number both keep it, side by side, in an order you do not choose.
- A resource created without a number goes to the end of its list. A new incident or alert state goes just above the resolved state instead, and a new monitor status just above the offline status.
- Deleting a resource leaves a gap in the numbers, which changes nothing: a list goes by its numbers, not by counting.
- Dragging a resource in the OneUptime dashboard numbers its whole list again from the top, and the next plan shows that as changes. Put the resources Terraform manages in order in Terraform.
- The built-in states keep their order: a change that would put two of them at one number, or out of order, is refused, with why. When an apply moves built-in states past each other's old numbers, one of its writes can land first and meet that refusal; apply again and it finishes.

### Read-only attributes

`Invalid Configuration for Read-Only Attribute` stops the plan when a configuration sets an attribute only OneUptime writes. Who created a record, and who archived, resolved or acknowledged it, is recorded from the request: the person signed in, and nobody for a request made with an API key, which is how Terraform signs in. So `created_by_user_id`, and every other attribute ending in `_by_user_id`, can be read from a resource or a data source, but not set. The same goes for `archived_at`: setting `is_archived` records when the resource was archived, and applying it again unchanged keeps that time. Remove the attribute from the resource block; nothing else about the resource changes.

### A renamed resource type

`has been renamed to` warns that a resource type has a new name. Resource types keep words like IoT and vCenter whole now: `oneuptime_iot_fleet` and `oneuptime_vcenter`, where older providers split them (`oneuptime_io_t_fleet`, `oneuptime_v_center`). The old names keep working as deprecated aliases. To switch without replacing anything, rename the resource in your configuration and tell Terraform it moved:

```hcl
resource "oneuptime_iot_fleet" "factory" {
  name = "Factory floor"
}

moved {
  from = oneuptime_io_t_fleet.factory
  to   = oneuptime_iot_fleet.factory
}
```

`terraform plan` then shows the move and no other change. Moving between resource types needs Terraform 1.8 or later, or OpenTofu 1.12 or later; on an older version, keep the old name, which keeps working. Data sources were renamed the same way: change the name, and nothing else.

### Monitors made before step IDs

The IDs inside a monitor's steps - of each step, criteria, and incident and alert template - are the server's to give. Older OneUptime versions gave criteria IDs only, and a new set of them on every write, so a monitor written through the API, as every monitor the provider made was, was stored with a step that had no ID. Its probes still checked it and its status still changed, but the monitor's page could not find its checks, its incidents could not resolve themselves, and every `terraform apply` that changed `monitor_steps` cut open incidents loose from their criteria.

Current OneUptime gives every one of these an ID on create, keeps them across every apply, and fills in the missing ones of existing monitors when it is upgraded. Nothing changes in your configuration: there are still no IDs to write. An incident the old behaviour left open closes on the monitor's next recovery, as long as the criteria that opened it is still there; one whose criteria an earlier apply replaced needs resolving once by hand.

## Configuration the provider refuses

### Empty values

The provider refuses an empty list, map or text in `monitor_steps` and its parts, such as `monitor_steps = []`, `request_headers = {}` or `request_body = ""`:

```text
Attribute monitor_steps list must contain at least 1 elements, got: 0
```

Leave the attribute out instead: an attribute that is not there is unset. [Monitor Steps](/docs/terraform/monitor-steps) lists what each part takes.

### A name where an ID goes

An attribute that holds the ID of another record, such as `team_id` or a monitor's `labels`, takes that record's ID: a UUID. A name or a slug there stops the plan:

```text
"sre" is not the ID of a oneuptime_team: OneUptime IDs are UUIDs, such as 550e8400-e29b-41d4-a716-446655440000. Refer to the resource instead (oneuptime_team.<name>.id), or read the ID with the oneuptime_team data source.
```

Refer to the record's resource, as in `team_id = oneuptime_team.sre.id`, or read the record with a [data source](/docs/terraform/complete-guide#read-what-already-exists). Where the attribute names a person, give their email address in the attribute beside it, such as `user_email`.

### JSON from the dashboard

The JSON the dashboard and the API show for a resource is what the API sends, not Terraform configuration: attribute names are snake_case in Terraform, values are written differently, and many fields are the server's. Pasted into a `.tf` file, it does not work.

- To adopt the resource, [import it](/docs/terraform/importing-resources): the dashboard's **Terraform** page writes the configuration for you.
- To write a new one, start from the [Examples](/docs/terraform/examples).
- For a monitor's steps, write the typed `monitor_steps` attribute that [Monitor Steps](/docs/terraform/monitor-steps) describes: drop the `{_type, value}` wrappers, write the camelCase keys in snake_case, and leave out every `id`.

## Versions and the registry

### A version that was never published

`no available releases match the given constraints` means no published version fits the version constraint. Not every OneUptime release publishes a provider: a release whose provider did not change publishes none, so a constraint that names one exact version can name a version that does not exist. Use a range instead:

```hcl
terraform {
  required_providers {
    oneuptime = {
      source  = "oneuptime/oneuptime"
      version = "{{TERRAFORM_PROVIDER_VERSION}}"
    }
  }
}
```

On a self-hosted OneUptime, cap the range at your OneUptime's version, as [Self-Hosted Setup](/docs/terraform/self-hosted#pick-the-provider-version) shows. [Registry Usage](/docs/terraform/registry#how-versions-are-numbered) explains how versions are numbered.

### A version whose checksums do not match

`checksum list has unexpected SHA-256 hash` means the files the release serves for that version are not the ones the registry read when the version was published. The registry keeps the checksums it read then, and `init` checks every download against them. The files of 14.3.0, 16.0.0, 17.0.0, 17.1.0 and 17.2.0, and of some older 11.x to 14.0.x versions, were built and uploaded a second time after the registries read them, so `init` refuses those versions on every platform, under Terraform and OpenTofu alike. A lock file does not get past it: `init` compares the registry's checksum with the release's before it reads the lock file.

Use another version: 17.3.0 or newer, or 15.0.0. A range that allows a newer version takes it with `terraform init -upgrade`. When such a version is published again, it is as the next patch version, such as 17.2.1 for 17.2.0, with the same provider in it, and a range that allows that patch takes it.

To check a version before you use it, see [Verify a version's checksums](/docs/terraform/registry#verify-a-versions-checksums).

## Connecting to a self-hosted OneUptime

### Certificates

`x509: certificate signed by unknown authority` means the machine running Terraform does not trust the certificate your OneUptime presents, usually one from a private certificate authority. The provider checks it against that machine's trust store. Add your certificate authority there, on every machine and CI runner that runs Terraform: see [TLS and certificates](/docs/terraform/self-hosted#tls-and-certificates). There is no setting to skip the check.

### A web page instead of the API

`invalid character '<' looking for beginning of value` means a web page answered where the provider expected the API: `oneuptime_url` has a path after the host, such as `/dashboard`, or a proxy in front of OneUptime answered instead. Set `oneuptime_url` to your OneUptime's address alone, such as `https://oneuptime.example.com`: the provider adds `/api` itself.

### Connections that fail

`failed to execute request` with `connection refused`, `no such host` or `Client.Timeout exceeded` means no answer came back. Check that the address and port are right and reachable from where Terraform runs, and set `HTTPS_PROXY` if the machine reaches the internet through a proxy. The provider waits up to 60 seconds for each answer. It tries a read or a delete up to three times when no answer comes, or the answer is `429`, `502`, `503` or `504`, but never a create or a change: after a create fails this way, look in the dashboard before you apply again, in case it was made.

## Get more detail

The provider writes its warnings to Terraform's log. Run the command with `TF_LOG_PROVIDER=WARN` to see them, and `TF_LOG_PATH` to keep them in a file:

```bash
TF_LOG_PROVIDER=WARN TF_LOG_PATH=terraform.log terraform plan
```

`OneUptime rejected a column in the select; dropping it and retrying` names a column OneUptime would not send to the provider's key, usually for want of a permission. That attribute stays empty in the state, so it can show as a change on every plan.

## Still stuck?

Open an issue at [github.com/OneUptime/oneuptime/issues](https://github.com/OneUptime/oneuptime/issues) with the provider version (`terraform version` prints it after `init`), the resource block, and the whole error. The provider is generated from the OneUptime code, so its issues are kept in the main repository.

## Next steps

:::cards
- [Importing Resources](/docs/terraform/importing-resources): Adopt what you made in the dashboard, and fix import errors.
- [Self-Hosted Setup](/docs/terraform/self-hosted): The address, the version and certificates of your own OneUptime.
- [Complete Guide](/docs/terraform/complete-guide): Authentication, data sources, state and upgrades.
- [Monitor Steps](/docs/terraform/monitor-steps): Every attribute of a monitor's checks.
:::
