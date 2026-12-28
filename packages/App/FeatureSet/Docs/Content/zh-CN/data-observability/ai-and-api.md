# OneUptime AI 与 API

OneUptime AI 了解你的数据：它从表的写入方、运行和血缘出发调查数据警报，无论在哪里被问到都能回答某个表是否新鲜、由什么构建，还能根据用一句话说出的规则编写检查。数据可观测性显示的一切，也都可以通过它的端点、指标和 MCP 服务器提供给你自己的工具。

## OneUptime AI

- **数据警报的调查。** 当 OneUptime AI 调查某个表、管道或数据库上的警报时，它会从与之相邻的内容入手：表的新鲜度和打开的警报、导致这个警报的那个警报、自前一天以来写入该表的管道的运行（带有错误的失败运行，或者从未到来的运行）、写入该表的服务及其失败的写入、部署和其他更改、该表的血缘（构建该表的表和由该表构建的表，有问题的排在前面，以及导致这个警报的那个警报在其中的位置、它引发的警报位于哪些表上），以及发生变化的列。对于来自针对单个列的检查的警报，它还会沿血缘追踪该列：上游构建该列的列，以及下游由该列构建的列，逐表列出，名称以血缘来源中的为准。它会指出警报背后的运行、部署或上游表。能看到该警报的每个人都会读到它的报告，因此它只读取他们所有人都能读取的内容：在某个角色只按 **所有者** 或 **标签** 读取表或管道时，不读取被它们划分出去的表和管道，警报自己的表或管道除外。无论是在它起步时读取的内容中，还是在途中查询的内容中，它都不会提及或计数其他任何表或管道。请参阅 [AI SRE](/docs/ai/ai-sre)。
- **这个表新鲜吗？** 在 [询问 AI](/docs/ai/ask-ai)、Slack 或 Microsoft Teams 中提问：“orders 表新鲜吗？”。答案会给出按表自身节奏判断的新鲜度、它最后一次更改的时间、打开的警报、写入方的最新运行，以及它所属的数据产品。多个数据库共用的名称会针对每个数据库分别回答，因此不会有人被告知错误的表是新鲜的。
- **这个表是由什么构建的？** 提问：“什么在给 revenue 表供数？”或“如果 raw.orders 停止加载，什么会坏掉？”。答案会沿着表的血缘每个方向走三步，按要求最多五步，并把有问题的放在前面：延迟、被删除、有打开的警报或其管道上次运行失败的上游和下游表，由近及远，每张表都附上相隔几步以及中间的表。然后是其余的表、从 OneUptime 监视范围之外加载其来源的管道，以及基于它构建的 BI 仪表板。打开的警报只计数、从不点名，并且只计入提问者可以看到的警报。 对所述内容之外更远处的表，无论与多少个已述的表相邻，每个只计一次。在表的页面上打开时，询问 AI 知道“此表”指的是哪个表，并会询问该表，即使多个数据库中都有同名的表。与每个血缘视图一样，它只告知提问者可以读取的表和管道。
- **用一句话编写检查。** 在表的 **检查** 标签页上，**用一句话编写检查** 会把一条规则转换成使用你的引擎 SQL 的自定义 SQL 检查。请参阅 [检查与对账](/docs/data-observability/checks)。

- **缓慢漂移。** 表的行数或检查的值在一周内变化了五分之一或更多，但变化太慢、不足以触发任何警报时，会作为一条值得留意的提示送到 AI 洞察。它不会呼叫任何人。
- **AI 应用背后的过时数据。** 既调用模型又读取某个表的服务，就是该表的 AI 使用方。当这样的表延迟时，AI 产品的 **对话** 页面会指出这一点：用旧数据作答的应用，在它自己的追踪中看不出任何问题。

这些功能都需要为项目开启 OneUptime AI，并以提问者的权限执行操作。

## AI 代理和 MCP 服务器

AI 代理应该在使用数据之前先检查数据是否新鲜，并在更改某个表之前先查看由它构建了什么。[MCP 服务器](/docs/ai/mcp-server) 为此提供了只读工具：

| 工具 | 它回答什么 |
| --- | --- |
| `get_data_table_freshness` | 受监视的表是否新鲜、它最后一次更改的时间、打开的警报、写入方的最新运行，以及它的数据产品。`table` 可以是 `schema.table`、单独的表名或表的 ID |
| `get_data_table_lineage` | 受监视的表由什么构建、由它构建了什么，每个方向三步，最多五步：先列出有问题的表，由近及远，然后是其余的表、从外部加载其来源的管道，以及基于它构建的 BI 仪表板。`table` 的写法与查询新鲜度相同，`depth` 为 1 到 5 |

两者都可以使用只读登录工作，并以登录的用户或 API 密钥的身份回答。

## 端点

| 端点 | 用途 | 签名方式 |
| --- | --- | --- |
| `POST /telemetry/openlineage/api/v1/lineage` | 来自 Airflow、Dagster、Spark、dbt 或 Flink 的 OpenLineage 事件 | 遥测摄取密钥 |
| `POST /telemetry/dbt/v1/artifacts` | dbt 构建的 `manifest` 和 `run_results` | 遥测摄取密钥 |
| `POST /telemetry/fivetran/v1/webhook/<ingestion key ID>` | Fivetran 的同步 webhook | 摄取密钥，作为 Fivetran 的签名密钥 |
| `POST /telemetry/airbyte/v1/webhook/<ingestion key>` | Airbyte 的同步 webhook | URL 中的摄取密钥 |
| `POST /api/data-observability/tables/freshness` | 表的新鲜度，与 MCP 工具的回答相同，请求体为 `{ "table": "public.orders" }` | API 密钥 |
| `POST /api/data-observability/tables/lineage` | 表在每个方向上几步的血缘，以及每张表的当前状态，与其 **血缘** 标签页所画的相同，请求体为 `{ "dataAssetId": "<table ID>", "depth": 3 }`，加上 `"withColumns": true` 还会返回每个箭头承载的列 | API 密钥 |
| `POST /api/data-observability/tables/lineage/answer` | 用文字讲述的表的血缘，有问题的表在前，与 MCP 工具的回答相同，请求体为 `{ "table": "public.orders", "depth": 3 }` | API 密钥 |
| `POST /api/data-observability/pipelines/lineage` | 管道读取和写入的表，以及每张表的当前状态，与其页面所画的相同，请求体为 `{ "dataPipelineId": "<pipeline ID>", "depth": 1 }`，如需其运行移动的列，加上 `"withColumns": true` | API 密钥 |
| `POST /api/data-observability/circuit-breaker` | 根据管道读取的表，判断它是否应该运行：`go`，或附带每个失败的检查和每张延迟的表的 `stop`，使用 `{ "pipeline": "airflow://prod/orders_daily" }` 或 `{ "tables": ["public.orders"] }`，加上 `"failWithStatusCode": true` 可让停止以 HTTP 412 应答 | API 密钥 |
| `POST /api/data-observability/pipelines/<pipeline ID>/circuit-breaker` | 管道熔断器的状态，与其 **熔断器** 页面显示的一致：上次被询问的时间，以及从何时起、为何停止了该管道 | API 密钥 |
| `POST /api/data-observability/alerts/<alert ID>/lineage` | 数据警报的血缘，以及通往导致它的警报和它导致的警报的路径，与其页面所画的相同；对于来自针对单个列的检查的警报，还有其 `column` 以及每个箭头携带的列 | API 密钥 |
| `POST /api/data-observability/lineage/expand` | 血缘图中某张卡片未绘制的下一批表，与选择其数字时画出的相同：用 `nodeId` 及其 `side` 指明卡片，用 `focusNodeId`、`tables` 和 `dataDashboardIds` 指明已画的内容 | API 密钥 |
| `POST /api/data-observability/lineage/map` | 项目的血缘地图，与 **血缘地图** 页面绘制的内容一致：写入和读取你的数据的服务、表、管道和仪表板，未基于任何受监视表的报表背后的 Power BI 数据集和数据源，以及它们之间的箭头，最近发现的排在前面；发送 `{ "dataStoreId": "<database ID>" }` 或 `{ "search": "orders" }` 可从一个数据库或整个项目的搜索开始；还包括仪表板未基于任何受监视表的每个 BI 工具及其原因（`biToolsOffTables`） | API 密钥 |
| `POST /api/data-observability/checks/apply` | 让项目的检查与一个文件一致，与 `oneuptime data-checks apply` 的作用相同，请求体为 `{ "manifest": "...", "isDryRun": true, "shouldPrune": false }` | API 密钥 |
| `GET /api/data-observability/data-products/<data product ID>/badge?token=<badge token>` | 数据产品的“data as of”徽章 | 徽章自己的令牌 |

表、检查、对账、管道、数据产品、BI 连接和数据仓库作业也是 [API](/docs/api-reference/api-reference) 中的普通资源，可以使用拥有相应权限的 API 密钥读取和更改，也可以通过 MCP 服务器和工作流使用。在那里保存检查、对账或数据产品时，也会像在仪表板中保存一样创建与之配套的内容：监视器、对账的两个检查、数据产品的 SLO，并使用保存者的权限。开启了 **Alert on Failed Refreshes** 的 Power BI 连接也会以同样的方式获得其监视器。如果其中某项无法创建，记录仍会保存：响应在 `X-OneUptime-Write-Warning` 标头中说明原因，工作流则将其写入日志。

## 工作流

**数据检查**、**管道**、**数据产品** 和 **对账** 是工作流触发器，各自有 **创建时**、**更新时**、**创建或更新时** 和 **删除时**。在 **添加触发器** 面板的 **OneUptime 资源** 下选择它们。

- **数据检查 → 更新时**（在 **要关注的字段** 中选择 **健康状况**）会在某个检查开始失败、无法再运行或重新通过时运行。
- **管道 → 更新时**（在 **要关注的字段** 中选择 **最近运行的状态**）会在每次运行开始时和结束时运行。关注 **熔断器停止时间**，就能得知熔断器停止了管道，或让它重新运行。
- **数据产品 → 更新时**（在 **要关注的字段** 中选择 **状态**）会在某个数据产品延迟或恢复按时时运行。
- **对账 → 更新时**（在 **要关注的字段** 中选择 **状态**）会在两个表出现偏差或重新一致时运行。

OneUptime 会反复查看你的数据。每次运行都会变化的内容，只会启动关注该字段本身的工作流：检查上次运行的时间、读取到的值和结果，管道运行的状态、次数、时间和时长，数据产品的数据有多旧以及上次核对的时间，以及对账比较的值。没有设置 **要关注的字段** 的工作流会在任何其他更改时运行，也会在管道的运行在一次完成的运行之后失败，或在一次失败的运行之后完成时运行。

每个触发器传递的字段请参阅 [工作流触发器](/docs/workflows/triggers)。

## 指标

数据可观测性保存的每个数字都是一个指标，你可以为它绘制图表、放到仪表板上或据此发出警报：每个表的 `oneuptime.data.table.*`、每个检查的 `oneuptime.data.check.value`、每个对账的 `oneuptime.data.reconciliation.*`、每个管道的 `oneuptime.data.pipeline.*`，以及每个数据产品的 `oneuptime.data.product.*`。它们是 OneUptime 自身的运维数据，不按遥测计费。

## 后续步骤

:::cards
- [MCP 服务器](/docs/ai/mcp-server): 将 AI 代理连接到 OneUptime。
- [数据可观测性](/docs/data-observability/index): 返回概览。
:::
