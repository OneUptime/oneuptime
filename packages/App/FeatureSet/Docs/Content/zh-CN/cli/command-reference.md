# 命令参考

`oneuptime` CLI 的每条命令，以及它的参数、选项和默认值。在任何命令后加上 `--help`，即可在终端中看到相同的内容。

:::cards
- [全局选项](#全局选项): 每条命令都接受的选项。
- [登录与上下文](#登录与上下文): login 和 context 命令。
- [资源命令](#资源命令): 每个资源的操作、字段和动作。
- [其他命令](#其他命令): deploy、dbt upload、dsym upload、data-checks apply、whoami、resources、version 和 help。
:::

## 命令总览

```mermaid title="oneuptime CLI 的命令"
flowchart LR
    O["oneuptime"] --> L["login"]
    O --> C["context"]
    C --> C1["list<br/>use<br/>current<br/>delete"]
    O --> R["incident、monitor<br/>等每种资源"]
    R --> R1["list<br/>get<br/>create<br/>update<br/>delete<br/>count<br/>count-by-group<br/>fields"]
    R --> R2["acknowledge<br/>resolve<br/>start<br/>end<br/>add-note"]
    O --> D["dbt"]
    D --> D1["upload"]
    O --> S["dsym"]
    S --> S1["upload"]
    O --> U["deploy<br/>whoami<br/>resources<br/>version<br/>help"]
```

## 全局选项

| 选项 | 作用 | 默认值 |
| --- | --- | --- |
| `--api-key <key>` | 本条命令使用的 API 密钥 | `ONEUPTIME_API_KEY`，然后是上下文的密钥 |
| `--url <url>` | 本条命令使用的 OneUptime 地址 | `ONEUPTIME_URL`，然后是上下文的 URL |
| `--context <name>` | 本条命令使用的已保存上下文 | 当前上下文 |
| `-o, --output <format>` | `json`、`table`、`wide` 或 `yaml` | 终端中为 `table`，管道中为 `json` |
| `--json` | 等同于 `-o json` | |
| `-q, --quiet` | 仅输出资源 ID，每行一个 | |
| `--no-color` | 不带颜色地打印 | 带颜色，除非设置了 `NO_COLOR` |
| `-V, --version` | 打印 CLI 的版本 | |
| `-h, --help` | 显示命令的帮助 | |

选项可以写在命令前后：`oneuptime --context staging incident list` 和 `oneuptime incident list --context staging` 的效果相同。

每条命令都接受 `-o` 和 `--json`，因此下面的表格省略了它们。回答是一句话的命令（例如 `delete`）会打印这句话，除非 `-o json` 或 `--json` 要求 JSON：参见 [输出格式](/docs/cli/output-formats#json)。

## 登录与上下文

### `oneuptime login`

验证并将 API 密钥和地址保存为上下文，同时将其设为当前上下文。参见 [登录](/docs/cli/authentication#登录)。

```bash
oneuptime login [api-key] [instance-url] [--context-name <name>] [--api-key-stdin] [--skip-verify]
```

| 参数或选项 | 必需 | 说明 | 默认值 |
| --- | --- | --- | --- |
| `[api-key]` | 否 | 你项目的 API 密钥（省略时将提示输入） | |
| `[instance-url]` | 否 | 你的 OneUptime 地址，例如 `https://oneuptime.com` | |
| `--context-name <name>` | 否 | 保存上下文所用的名称 | `default` |
| `--api-key-stdin` | 否 | 从标准输入读取 API 密钥 | |
| `--skip-verify` | 否 | 不向 OneUptime 验证直接保存凭据 | |

### `oneuptime context list`

列出已保存的上下文；`*` 标出当前上下文。API 密钥从不列出：JSON 给出每个上下文的 `name`、`apiUrl` 和 `isCurrent`。

```bash
oneuptime context list
```

### `oneuptime context use`

将已保存的上下文设为当前上下文。

```bash
oneuptime context use <name>
```

| 参数 | 必需 | 说明 |
| --- | --- | --- |
| `<name>` | 是 | 已保存上下文的名称 |

### `oneuptime context current`

显示当前上下文的名称和 URL，以及除前四个和后四个字符外都被隐藏的 API 密钥。

```bash
oneuptime context current
```

### `oneuptime context delete`

删除已保存的上下文。如果它是当前上下文，剩下的第一个上下文成为当前上下文。

```bash
oneuptime context delete <name>
```

| 参数 | 必需 | 说明 |
| --- | --- | --- |
| `<name>` | 是 | 已保存上下文的名称 |

## 资源命令

`<resource>` 是某种记录的命令，来自 [资源](#资源) 表格，例如 `incident` 或 `monitor`。资源带有 API 为它接受的操作，大多数是全部七种，`oneuptime <resource> --help` 会列出它自己的操作。示例参见 [资源操作](/docs/cli/resource-operations)。

### `oneuptime <resource> list`

列出记录，最新的在前。标签则按名称排列，带编号的标签在前（`2. Team` 在 `10. Owner` 之前）。通过拖动排序的记录（例如事件状态）按该顺序列出。

```bash
oneuptime <resource> list [--query <json>] [--limit <n>] [--skip <n>] [--sort <json>] [--fields <names>] [--all]
```

| 选项 | 作用 | 默认值 |
| --- | --- | --- |
| `--query <json>` | JSON 形式的筛选 | 密钥可读取的所有记录 |
| `--limit <n>` | 最多返回的记录数，最多 10,000 | `10` |
| `--skip <n>` | 先跳过多少条记录 | `0` |
| `--sort <json>` | JSON 形式的顺序：`{"<field>":"ASC"}` 或 `{"<field>":"DESC"}` | 最新的在前 |
| `--fields <names>` | 要返回的字段，用逗号分隔；关联记录的字段写在点号后面，例如 `currentIncidentState.name` | 密钥可读取的所有字段 |
| `--all` | 每次 100 条、最多 100,000 条地返回所有匹配的记录，代替 `--limit` 和 `--skip`。仅限记录：遥测数据没有 `--all` | |

### `oneuptime <resource> get`

读取一条记录。

```bash
oneuptime <resource> get <id> [--fields <names>]
```

| 参数或选项 | 必需 | 说明 |
| --- | --- | --- |
| `<id>` | 是 | 记录的 ID，一个 UUID |
| `--fields <names>` | 否 | 要返回的字段，用逗号分隔。默认：密钥可读取的所有字段 |

### `oneuptime <resource> create`

创建一条记录并打印它。

```bash
oneuptime <resource> create [--<field> <value>]... [--data <json>] [--file <path>]
```

| 选项 | 必需 | 说明 |
| --- | --- | --- |
| `--<field> <value>` | 创建时必须提供的字段 | 字段的值：`--title <text>`、`--incident-severity-id <id>`、`--labels <ids>`。`oneuptime <resource> create --help` 会列出它们。仅限记录 |
| `--data <json>` | 否 | 以 JSON 表示的记录 |
| `--file <path>` | 否 | 包含该记录的 JSON 文件。与 `--data` 一起给出时使用文件 |

标志会叠加在 `--data` 或 `--file` 之上。用用户 ID 指定某人的字段还有一个用电子邮件地址指定此人的标志：`--user-email` 对应 `--user-id`。

### `oneuptime <resource> update`

更改你给出的字段。

```bash
oneuptime <resource> update <id> [--<field> <value>]... [--data <json>] [--file <path>]
```

| 参数或选项 | 必需 | 说明 |
| --- | --- | --- |
| `<id>` | 是 | 记录的 ID |
| `--<field> <value>` | 否 | 要更改的字段：`oneuptime <resource> update --help` 会列出它们。仅限记录 |
| `--data <json>` | 否 | 以 JSON 表示的要更改的字段 |
| `--file <path>` | 否 | 包含要更改字段的 JSON 文件。与 `--data` 一起给出时使用文件 |

### `oneuptime <resource> delete`

删除一条记录。在终端中会请求确认，在非交互模式下需要 `--force` 或 `-y`。

```bash
oneuptime <resource> delete <id> [--force] [-y, --yes] [--workflows-run-as <value>] [--workflows-run-as-custom-role-id <id>]
```

| 参数或选项 | 必需 | 说明 |
| --- | --- | --- |
| `<id>` | 是 | 记录的 ID |
| `--force` | 否 | 跳过确认（非交互模式下必需） |
| `-y, --yes` | 否 | 跳过确认（`--force` 的别名） |
| `--workflows-run-as <value>` | 否 | 仅限自定义角色：删除角色后，以该角色身份运行的工作流改以什么身份运行，`Default` 或 `CustomRole`。工作流以其身份运行的角色，只有加上它才会被删除 |
| `--workflows-run-as-custom-role-id <id>` | 否 | 仅限自定义角色：与 `--workflows-run-as CustomRole` 一起，给出它们改以其身份运行的另一个自定义角色 |

### `oneuptime <resource> count`

统计记录并打印数字。

```bash
oneuptime <resource> count [--query <json>]
```

| 选项 | 必需 | 说明 |
| --- | --- | --- |
| `--query <json>` | 否 | JSON 形式的筛选。不给出时为密钥可读取的所有记录 |

### `oneuptime <resource> count-by-group`

按一到三个字段的值统计记录，每个值打印一行及其数量，数量最多的在前，最多 1,000 行。

```bash
oneuptime <resource> count-by-group --group-by <fields> [--query <json>]
```

| 选项 | 必需 | 说明 |
| --- | --- | --- |
| `--group-by <fields>` | 是 | 一到三个字段，以逗号分隔，例如 `currentIncidentStateId`。`oneuptime <resource> count-by-group --help` 会列出资源可以分组的字段 |
| `--query <json>` | 否 | JSON 形式的筛选。不给出时为密钥可读取的所有记录 |

### `oneuptime <resource> fields`

列出资源的字段：每个字段的用途、类型、创建时是否必须提供，以及设置它的标志。它直接从 CLI 本身读取这些信息，不需要 API 密钥，也不发送请求。

```bash
oneuptime <resource> fields
```

### `oneuptime <resource> acknowledge`

像仪表盘按钮那样，把事件、警报或它们的片段移到项目的已确认状态。已确认或处于之后状态的记录保持不变。

```bash
oneuptime <resource> acknowledge <id>
```

| 参数 | 必需 | 说明 |
| --- | --- | --- |
| `<id>` | 是 | 记录的 ID |

### `oneuptime <resource> resolve`

把事件、警报或它们的片段移到项目的已解决状态。

```bash
oneuptime <resource> resolve <id>
```

| 参数 | 必需 | 说明 |
| --- | --- | --- |
| `<id>` | 是 | 记录的 ID |

### `oneuptime <resource> start`

把维护事件移到项目的进行中状态。

```bash
oneuptime <resource> start <id>
```

| 参数 | 必需 | 说明 |
| --- | --- | --- |
| `<id>` | 是 | 该事件的 ID |

### `oneuptime <resource> end`

把维护事件移到项目的已结束状态。

```bash
oneuptime <resource> end <id>
```

| 参数 | 必需 | 说明 |
| --- | --- | --- |
| `<id>` | 是 | 该事件的 ID |

### `oneuptime <resource> add-note`

为事件、警报、它们的片段或维护事件添加备注。

```bash
oneuptime <resource> add-note <id> --note <markdown> [--public]
```

| 参数或选项 | 必需 | 说明 |
| --- | --- | --- |
| `<id>` | 是 | 记录的 ID |
| `--note <markdown>` | 是 | 以 Markdown 编写的备注 |
| `--public` | 否 | 在记录的状态页面上发布备注，并通知其订阅者。仅限事件、它们的片段和计划维护 |

### `oneuptime <resource> breakdown`

仅限 `cloud-cost`。某个时段内各个云的成本，按 **云 → 支出 → 成本** 的方式拆分，每一行旁边并列上一时段：按服务、区域、账户、资源、应用平台环境、应用、标记的值或成本视图的组。它按密钥有权读取成本的方式读取。参见 [报告和导出](/docs/telemetry/cloud-costs#报告和导出)。

```bash
oneuptime <resource> breakdown [--by <dimension>] [--tag-key <key>] [--view <id>] [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--currency <code>] [--basis <basis>] [--no-compare] [--csv]
```

| 选项 | 必需 | 说明 | 默认值 |
| --- | --- | --- | --- |
| `--by <dimension>` | 否 | 按什么拆分支出：`service`、`region`、`account`、`resource`、`environment`、`app`、`tag` 或 `group` | `service` |
| `--tag-key <key>` | 与 `--by tag` 一起使用时 | 按其值拆分支出的标记，例如 `team` | |
| `--view <id>` | 与 `--by group` 一起使用时 | 按其组拆分支出的成本视图 | |
| `--period <period>` | 否 | 要读取的日期：`this-month`、`last-month`、`last-week` 或 `last-30-days`，按 UTC 日历 | `this-month` |
| `--start-date <date>` | 否 | 第一天，例如 `2026-11-01`，代替 `--period` | |
| `--end-date <date>` | 否 | 最后一天，例如 `2026-11-30`，与 `--start-date` 一起使用 | |
| `--account <id...>` | 否 | 仅此云账户的成本；可重复以指定多个 | 所有账户 |
| `--currency <code>` | 否 | 币种，例如 `USD` | 大多数账户的计费币种 |
| `--basis <basis>` | 否 | 成本基准：`billed`、`amortized` 或 `net` | 项目的基准 |
| `--no-compare` | 否 | 不显示上一时段 | |
| `--csv` | 否 | 输出“成本”页面上 **下载 CSV** 给出的 CSV | |

### `oneuptime <resource> export`

仅限 `cloud-cost`。某个时段的所有成本，作为 FOCUS 1.2 文件，供读取 FOCUS 的财务工具使用。一次最多 93 天。参见 [FOCUS](/docs/telemetry/cloud-costs#focus)。

```bash
oneuptime <resource> export [--period <period>] [--start-date <date>] [--end-date <date>] [--account <id...>] [--file <path>]
```

| 选项 | 必需 | 说明 | 默认值 |
| --- | --- | --- | --- |
| `--period <period>` | 否 | 要导出的日期：`this-month`、`last-month`、`last-week` 或 `last-30-days` | `last-month` |
| `--start-date <date>` | 否 | 第一天，例如 `2026-10-01`，代替 `--period` | |
| `--end-date <date>` | 否 | 最后一天，例如 `2026-12-31`，与 `--start-date` 一起使用 | |
| `--account <id...>` | 否 | 仅此云账户的成本；可重复以指定多个 | 所有账户 |
| `--file <path>` | 否 | 把文件写到这里 | 标准输出 |

### 资源

OneUptime API 的每个资源都是一条命令，带有 API 为它接受的操作、`fields`，以及具备动作的记录的那些动作：

{{CLI_RESOURCE_COMMANDS}}

CLI 与 OneUptime 一同发布，因此 `oneuptime resources` 列出的是你所安装版本的命令。

### API 请求

每个操作都是对 API 的一次请求，密钥放在 `APIKey` 请求头中。`<path>` 是资源的 API 路径，由 `oneuptime resources` 给出：`incident` 对应 `/incident`，`on-call-policy` 对应 `/on-call-duty-policy`。

| 操作 | 请求 | 请求体 |
| --- | --- | --- |
| `list` | `POST /api/<path>/get-list` | `query`、`select`、`skip`、`limit` 和 `sort` |
| `get` | `POST /api/<path>/<id>/get-item` | `select` |
| `create` | `POST /api/<path>` | `{"data": ...}` |
| `update` | `PUT /api/<path>/<id>/` | `{"data": ...}` |
| `delete` | `DELETE /api/<path>/<id>/` | 无，或在给出 `--workflows-run-as` 时为 `miscDataProps` |
| `count` | `POST /api/<path>/count` | `query` |
| `count-by-group` | `POST /api/<path>/count-by-group` | `query` 和 `groupBy` |

动作会读取项目的各个状态和该记录，然后像仪表盘按钮那样在记录的状态时间线上创建一行：对事件执行 `acknowledge` 会创建一个 `incident-state-timeline`。`add-note` 创建一个 `incident-internal-note`，加上 `--public` 时则创建一个 `incident-public-note`。电子邮件标志会先列出项目中使用该地址的团队成员。当 OneUptime 拒绝密钥无法读取的字段时，列表或读取会去掉该字段重新请求。

## 其他命令

### `oneuptime deploy`

从流水线记录一次部署或其他变更：它会绘制在服务的图表上，OneUptime AI 调查事件时也会读取它。它使用遥测摄取密钥写入，而不是 API 密钥。参见 [部署与变更](/docs/telemetry/change-events)。

```bash
oneuptime deploy [--service <name>] [--service-version <version>] [--previous-version <version>] [--commit <sha>] [--repository <url>] [--branch <name>] [--pull-request <number>] [--environment <name>] [--title <title>] [--description <text>] [--type <type>] [--time <time>] [--attribute <key=value...>] [--ingestion-key <key>]
```

| 选项 | 必需 | 说明 | 默认值 |
| --- | --- | --- | --- |
| `--service <name>` | 否 | 被部署的服务 | 作用于整个项目的变更 |
| `--service-version <version>` | 否 | 部署的版本 | |
| `--previous-version <version>` | 否 | 它所替换的版本 | |
| `--commit <sha>` | 否 | 部署的提交 | |
| `--repository <url>` | 否 | 该提交所在的仓库 | |
| `--branch <name>` | 否 | 部署的分支 | |
| `--pull-request <number>` | 否 | 部署的拉取请求 | |
| `--environment <name>` | 否 | 部署到的环境 | |
| `--title <title>` | 否 | 变更的标题；部署以外的其他类型需要提供 | `Deploy <version>` |
| `--description <text>` | 否 | 变更的详细信息 | |
| `--type <type>` | 否 | 变更的类型，例如 `config-change` 或 `rollback` | `deployment` |
| `--time <time>` | 否 | 变更发生的时间，例如 `2026-10-19T10:00:00Z` | 现在 |
| `--attribute <key=value...>` | 否 | 更多属性，形式为 `key=value`，一个或多个 | |
| `--ingestion-key <key>` | 否 | 项目的遥测摄取密钥 | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dbt upload`

在一次构建之后，从 CI 或 dbt Cloud 作业把 dbt 项目的产物发送到数据可观测性。它的模型显示在它们构建的表上，并带有血缘；它的测试显示在 OneUptime 的检查旁边，并且可以触发警报；每次构建都是该项目管道的一次运行。它从 dbt 的目标文件夹读取 `manifest.json` 和 `run_results.json`，只发送数据可观测性会读取的内容，并使用遥测摄取密钥写入，而不是 API 密钥。你的仪表盘中数据可观测性的文档页面展示了如何在 CI 作业中使用它。

```bash
oneuptime dbt upload [--target-path <dir>] [--manifest <file>] [--run-results <file>] [--project <name>] [--ingestion-key <key>]
```

| 选项 | 必需 | 说明 | 默认值 |
| --- | --- | --- | --- |
| `--target-path <dir>` | 否 | dbt 写入其产物的文件夹 | `target` |
| `--manifest <file>` | 否 | 要发送的清单 | 目标文件夹中的 `manifest.json` |
| `--run-results <file>` | 否 | 要发送的运行结果 | 目标文件夹中的 `run_results.json` |
| `--project <name>` | 否 | dbt 项目的名称，仅在不发送清单时需要 | 清单中的项目 |
| `--ingestion-key <key>` | 否 | 项目的遥测摄取密钥 | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime dsym upload`

在一次构建之后，从 CI 或 Xcode 构建阶段发送 iOS 应用的 dSYM，让 **异常** 中它的崩溃和卡顿的帧以其函数命名，并在不同版本之间按函数分组。它在你的机器上读取每个 dSYM：一个 `.dSYM` 包、包含它们的文件夹（例如归档的 `dSYMs` 文件夹）、App Store Connect 提供的包含它们的 zip，或 dSYM 的 DWARF 文件。它只发送每个二进制文件的 UUID、架构和函数名，并使用遥测摄取密钥写入，而不是 API 密钥。函数已被剥离的二进制文件会被跳过，并给出警告。当 OneUptime 繁忙并要求它等待时，它会按要求等待（最长 1 分钟）后重新发送；第 5 次尝试仍被拒绝时，它会失败。参见 [上传 dSYM](/docs/rum/mobile-setup#上传-dsym)。

```bash
oneuptime dsym upload <paths...> [--app <name>] [--ingestion-key <key>]
```

| 选项 | 必需 | 说明 | 默认值 |
| --- | --- | --- | --- |
| `--app <name>` | 否 | 这些 dSYM 所属的应用，以其 `service.name` 表示，与它们一起保存 | |
| `--ingestion-key <key>` | 否 | 项目的遥测摄取密钥 | `ONEUPTIME_TELEMETRY_INGESTION_KEY` |

### `oneuptime data-checks apply`

让项目的数据检查与一个 YAML 文件一致，这样它们就保存在仓库中，并像代码一样接受审查。文件中任何地方出错，都不会应用任何内容，并以错误退出。文件的格式见 [检查与对账](/docs/data-observability/checks)。

```bash
oneuptime data-checks apply <file> [--dry-run] [--prune]
```

| 选项 | 必需 | 说明 | 默认值 |
| --- | --- | --- | --- |
| `--dry-run` | 否 | 说明将会更改什么，但不做任何更改 | 关闭 |
| `--prune` | 否 | 删除之前某次应用创建、而文件中不再提到的检查 | 关闭 |

### `oneuptime whoami`

显示下一条命令将使用的 URL 和 API 密钥（密钥已遮盖），以及它们来自的上下文。不加 `--check` 时，它不调用 OneUptime。参见 [检查 CLI 将使用什么](/docs/cli/authentication#检查-cli-将使用什么)。

```bash
oneuptime whoami [--check]
```

| 选项 | 必需 | 说明 |
| --- | --- | --- |
| `--check` | 否 | 询问 OneUptime 是否接受该密钥，并显示密钥所属的项目、你的 OneUptime 的版本和 CLI 的版本 |

### `oneuptime resources`

列出 CLI 为之提供命令的每种记录：它的命令、单数和复数名称、类型和 API 路径，以及总数。JSON 给出每种记录的 `name`、`singularName`、`pluralName`、`modelType`、`apiPath`、`operations` 和 `actions`。

```bash
oneuptime resources [--type <type>] [--search <term>]
```

| 选项 | 必需 | 说明 | 默认值 |
| --- | --- | --- | --- |
| `--type <type>` | 否 | 记录用 `database`，遥测数据用 `analytics` | 两者都有 |
| `--search <term>` | 否 | 按命令名、单复数名称或 API 路径筛选资源 | |

### `oneuptime doctor`

检查 CLI 凭据、服务器可达性、CLI 与服务器版本一致性、身份认证，以及在使用主 API 密钥时，服务器自身的检查发现了什么：即 Admin Dashboard 中 OneUptime 健康状况列出的发现，来自 `/api/admin/health/doctor`。

```bash
oneuptime doctor [--json]
oneuptime doctor --compose [folder] [--logs] [--since <duration>] [--reference <reference>] [--all] [--fix] [--yes] [--bundle]
oneuptime doctor --kubernetes [-n <namespace>] [-r <release>] [--kube-context <context>] [--logs] [--since <duration>] [--component <component>] [--all]
```

当服务器列出需要修复的发现（例如 PostgreSQL 没有响应）时，`server-health` 检查会失败，命令随后以代码 1 退出。当某个发现只值得关注，或服务器的某项检查无法运行时，它会发出警告；只有服务器没有发现任何问题时，它才会通过。每个发现都会连同其修复方法打印在该检查下方。使用其他任何 API 密钥时，会跳过此检查。

使用 `--json` 时，`server-health` 检查带有一个 `findings` 列表，其中每一项都有服务器的稳定 `id`（例如 `postgres` 或 `setup-email`）、`level`（`fix` 或 `warn`）、`title`、`sentence`、`fix` 和 `link`（修复它的 Admin Dashboard 页面或指南），还有一个 `unchecked` 列表，列出无法运行的检查，每一项都有 `check`、`title` 和 `sentence`。

使用 `--compose` 或 `--kubernetes` 时，它会直接检查一个安装，无需 API 密钥。`--compose` 在用 Docker Compose 安装 OneUptime 的文件夹（给定的文件夹或当前文件夹）中运行 `npm run doctor` 的检查：也就是该文件夹自己的检查，因此始终是安装在那里的版本的检查。它使用你 `PATH` 中的 `node` 运行这些检查，与 `npm run doctor` 相同。`--kubernetes` 检查 `kubectl` 能访问到的 Helm release，可在任何装有 `kubectl` 的电脑上运行，包括 Windows，无需 bash、jq 或 curl：每个 Pod 以及某个 Pod 无法启动或不断重启的原因、它们运行所在的节点、升级时的 migrate Job、PersistentVolumeClaim、自动伸缩、chart 在你的 values 中发现的问题、在 app Pod 内询问到的 OneUptime 自己报告的问题，以及大家打开的地址能否从你的电脑以它信任的证书访问到这个 OneUptime。`--context` 在这里指定 kubectl 上下文，与 `--kube-context` 的作用相同。`diagnose.sh` 仍会从数据库的 Pod 内部检查数据库，检查资源使用情况和 ingress，并写入支持包。

两者都会先打印最严重的发现，每个发现都附有修复方法，使用 `npm run doctor` 和 `diagnose.sh` 给它们的 ID，OneUptime 自己报告的问题也用同样的措辞。使用 `--json` 时，两者都会把这次运行打印为同一种结构的 JSON 文档，即 `Scripts/Install/DoctorReport.schema.json` 所描述的结构，其 `tool` 对于 `--compose` 为 `npm-run-doctor`，对于 `--kubernetes` 为 `oneuptime-doctor`。使用 `-q` 时，一切正常则不打印任何内容，否则只打印需要关注的内容。两者在没有需要修复的问题时以 `0` 退出，有需要修复的问题时以 `1` 退出。`--compose` 与 `npm run doctor` 一样，只在 doctor 本身无法运行或无法完成时以 `2` 退出：它不接受的选项、没有安装任何 OneUptime 的文件夹、无法写入的支持包，或它自身的错误。OneUptime 自身无法运行的检查会列在那里，但不会改变退出码。`--kubernetes` 与 `diagnose.sh` 一样，在没有需要修复的问题、但某项检查无法运行或所有检查都无法运行时以 `2` 退出：收到了它不接受的选项、没有 `kubectl`、无法访问集群、无法确定 OneUptime 运行所在的命名空间、Kubernetes 没有授予某项检查所需的权限、`kubectl` 无法读取某项检查所需的内容、`--component` 指定了 OneUptime 没有运行的组件，或 OneUptime 自身的某项检查无法运行。

| 选项 | 必需 | 说明 | 默认值 |
| --- | --- | --- | --- |
| `--compose [folder]` | 否 | 用 `npm run doctor` 的检查，检查在此文件夹中用 Docker Compose 安装的 OneUptime | 当前文件夹 |
| `--kubernetes` | 否 | 检查 `kubectl` 能访问到的 OneUptime Helm release | |
| `-n, --namespace <namespace>` | 否 | 与 `--kubernetes` 一起使用时：OneUptime 运行所在的命名空间 | 带有 `appname=oneuptime` 标签的 Pod 所在的命名空间 |
| `-r, --release <release>` | 否 | 与 `--kubernetes` 一起使用时：Helm release | 从 app Pod 的标签中读取 |
| `--kube-context <context>` | 否 | 与 `--kubernetes` 一起使用时：要使用的 kubectl 上下文 | 当前上下文 |
| `--component <component>` | 否 | 与 `--kubernetes` 一起使用时：只读取此组件的日志，例如 `app` 或 `nginx` | 每个组件 |
| `--all` | 否 | 同时列出通过的检查 | |
| `--logs` | 否 | 显示每个组件记录的错误 | |
| `--since <duration>` | 否 | 与 `--logs` 一起使用时：往回读取多长时间，例如 `30m`、`6h` 或 `2d` | `1h` |
| `--reference <reference>` | 否 | 与 `--compose` 一起使用时：显示提到某条错误消息所给引用的日志行 | |
| `--fix` | 否 | 与 `--compose` 一起使用时：提出它能做的每项修复，你回答 yes 时执行 | |
| `--yes` | 否 | 与 `--fix` 一起使用时：不经询问执行它提出的每项修复 | |
| `--bundle` | 否 | 与 `--compose` 一起使用时：同时写入一个可附加到支持请求的归档文件。在 Kubernetes 上，由 `diagnose.sh --bundle` 写入 | |

### `oneuptime logs`

使用面向运维的服务、严重级别、时间范围和文本搜索筛选条件查询和跟踪应用日志。

```bash
oneuptime logs [--service <name>] [--severity <level>] [--since <duration>] [--search <text>] [--limit <n>] [-f, --follow] [--interval <seconds>]
```

| 选项 | 必需 | 说明 | 默认值 |
| --- | --- | --- | --- |
| `--service <name>` | 否 | 按服务名称或 UUID 筛选 | |
| `--severity <level>` | 否 | 按严重级别筛选：`Trace`、`Debug`、`Information`、`Warning`、`Error` 或 `Fatal` | |
| `--since <duration>` | 否 | 相对时长如 `15m`、`1h`、`24h`、`7d`，或 ISO 时间戳 | `1h` |
| `--search <text>` | 否 | 筛选包含此文本的日志正文 | |
| `--limit <n>` | 否 | 每次查询返回的最大日志条数 | `50` |
| `-f, --follow` | 否 | 持续轮询新日志直至中断 | |
| `--interval <seconds>` | 否 | 启用 `--follow` 时的轮询间隔（秒）。每次轮询没有新日志时，等待时间翻倍，最长 30 秒；有新日志到达时恢复为此间隔 | `2` |

### `oneuptime completion`

生成适用于 `bash`、`zsh`、`fish` 或 `powershell` 的 Shell 补全脚本。 The script completes the commands, a resource's subcommands, each command's flags, the formats `-o` takes and the shells. After `--context`, `context use` and `context delete` it offers the contexts saved in `~/.oneuptime/config.json`, read as you complete with `jq`, or with `node` where there is no `jq`, so a context saved after you loaded the script is offered too.

```bash
oneuptime completion <shell>
```

| 参数 | 必需 | 说明 |
| --- | --- | --- |
| `<shell>` | 是 | 目标 Shell：`bash`、`zsh`、`fish` 或 `powershell` |

Load the script in your shell's startup file:

| Shell | Line to add |
| --- | --- |
| bash (`~/.bashrc`) | `eval "$(oneuptime completion bash)"` |
| zsh (`~/.zshrc`) | `eval "$(oneuptime completion zsh)"` |
| fish (`~/.config/fish/config.fish`) | `oneuptime completion fish \| source` |
| PowerShell (`$PROFILE`) | `oneuptime completion powershell \| Out-String \| Invoke-Expression` |

### `oneuptime version`

打印 CLI 的版本，与 `oneuptime --version` 相同。

```bash
oneuptime version
```

### `oneuptime help`

显示 CLI 或某条命令的帮助。

```bash
oneuptime help [command]
```

## 环境变量

| 变量 | 作用 |
| --- | --- |
| `ONEUPTIME_API_KEY` | 没有 `--api-key` 标志提供密钥时使用的 API 密钥 |
| `ONEUPTIME_URL` | 没有 `--url` 标志提供地址时使用的 OneUptime 地址 |
| `ONEUPTIME_TELEMETRY_INGESTION_KEY` | 没有 `--ingestion-key` 标志提供密钥时，`oneuptime deploy`、`oneuptime dbt upload` 和 `oneuptime dsym upload` 写入所用的遥测摄取密钥 |
| `NO_COLOR` | 设为任意值即关闭颜色 |

## 文件

| 文件 | 保存的内容 |
| --- | --- |
| `~/.oneuptime/config.json` | 已保存的上下文、它们的 API 密钥和当前上下文 |

## 退出码

| 代码 | 含义 |
| --- | --- |
| `0` | 成功 |
| `1` | 失败：OneUptime 拒绝了请求，或命令有误 |
| `2` | 没有可用的 API 密钥：找不到、无效，或低于其套餐 |
| `3` | 未找到：OneUptime 返回 `404` |

示例参见 [退出码](/docs/cli/scripting#退出码)。

## 后续步骤

:::cards
- [CLI 概览](/docs/cli/index): 安装 CLI 并运行你的第一批命令。
- [资源操作](/docs/cli/resource-operations): 每个操作的示例。
- [脚本与 CI/CD](/docs/cli/scripting): 在脚本和流水线中使用 CLI。
:::
