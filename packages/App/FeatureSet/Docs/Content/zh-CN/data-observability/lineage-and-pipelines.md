# 血缘与管道

血缘说明每个表由哪些表构建而成，以及哪些管道写入它。数据可观测性会同时从六个地方收集血缘——OpenLineage 事件、dbt、Fivetran 和 Airbyte 同步、追踪中的作业、视图，以及每个数据库自身的查询历史——并用它把每个延迟或损坏的表关联到其背后的运行，让一个问题只打开一个警报。

## 血缘的来源

| 来源 | 提供的内容 |
| --- | --- |
| **OpenLineage** | Airflow、Dagster、Spark、dbt 或 Flink 作业的每次运行，以及它读取和写入的表 |
| **dbt** | 每个模型由什么构建而成、作为一次运行的每次构建，以及每个测试的结果 |
| **Fivetran 和 Airbyte** | 作为其连接器一次运行的每次同步，以及它加载的原始表 |
| **追踪中的作业** | Kubernetes CronJob 或定时函数、它的运行，以及它的数据库调用所读取和写入的表 |
| **视图** | 视图由其定义所基于的表构建而成（PostgreSQL、Redshift、MySQL 8、SQL Server、Oracle、Snowflake、BigQuery、Athena、ClickHouse 视图和物化视图、Databricks、MongoDB） |
| **查询历史** | 读取一个表并写入另一个表的查询（Snowflake 的访问历史、BigQuery 的作业、Redshift 的查询日志、ClickHouse 的查询日志、Databricks 的血缘表） |

表的 **血缘** 标签页显示构建它的表、写入它的管道及其最新运行，以及由它构建的表。每条边都会说明它是在哪里观察到的。

标签页顶部有一张图，在每个方向上画出几步血缘（默认三步，也可以选 1、2 或 5 步）：左边是构建该表的来源，右边是由它构建的表和仪表板，从外部加载数据的管道画在数据进入的位置。每张卡片都会显示当前状态——延迟、打开的警报、失败的运行——当箭头所属管道的最新运行失败时，箭头会变成红色，这样就能从一张延迟的表一路追溯到导致它的那次运行。打开任意一张表，图就会以它为中心。

每张卡片在每个方向上最多画出十个表，其余的以数字显示，例如 **+14**。选择这个数字，即可在原处再画出其中最多十个，有问题的排在前面，并画出它们与已画内容之间的每个箭头。**重置图** 会回到最初画出的图。当一侧的表已达到一张图能容纳的数量时，打开某个表即可让图以它为中心。

如果来源指明了列，表的 **列** 标签页会说明每一列来自哪里、又提供给了什么：Snowflake 的访问历史（企业版，需要对 `SNOWFLAKE` 数据库拥有 `IMPORTED PRIVILEGES`），以及 OpenLineage 的 `columnLineage` facet。

在 **血缘** 标签页上，在 **追踪列** 中选择该表的一列，即可高亮它的来源和去向：沿图向上到构建它的列，向下到由它构建的列，每个表上都会标出该列在那里的名称，即使它在途中被重命名。如果某个箭头的来源没有指明列，该列可能会沿它延伸得比高亮部分更远，图中会说明这一点。

每个血缘视图 —— 表的 **血缘** 选项卡、管道的、警报的、**血缘地图**，以及 OneUptime AI 和 API 给出的内容 —— 只显示你的角色可以读取的表和管道。仅限其成员拥有的内容或某些标签的角色，永远看不到其他表或管道：它们不会被绘制，不会在任何箭头上被命名，也不会被计入更远处的表。

## 血缘地图

**数据可观测性 > 血缘地图** 将你的项目已发现的每条数据流绘制在同一页上，让你无需先选择某个表，就能看到谁在使用哪些数据以及数据流向哪里。它显示：

- 写入和读取表的 **服务**，来自追踪中的数据库跨度：这些跨度指明了它的表（`db.collection.name`，或较旧的 `db.sql.table`）和它的语句（`db.operation.name`），例如 `INSERT` 或 `SELECT`。
- 由其他表构建而成的 **表**，来自上述所有来源。
- 从 OneUptime 未监控的数据中加载表的 **管道**，例如 Fivetran 同步。在两个受监控的表之间移动数据的管道，其名称会显示在两者之间的箭头上。
- BI 工具中的 **仪表板** 和反向 ETL 同步，它们读取所基于的表，即使没有其他任何东西接触这些表。不基于任何受 OneUptime 监控的表的 Power BI 报表，会连同它所展示的数据集以及这些数据集加载数据的数据源一起绘制；当某个 BI 工具的仪表板都不在受监控的表上时，地图会说明原因（[Power BI 血缘](#power-bi-血缘)）。

每个箭头都是 OneUptime 记录下来的，绝非猜测。卡片按数据流动的方向从左到右排列，并像表的图一样显示它们的状态：延迟的表、未关闭的警报或失败的运行显示为红色。服务的追踪发现过的箭头显示为青色。

搜索表、服务、管道或仪表板，即可保留匹配的内容及其所有上游和下游。选择一张卡片，可高亮其完整血缘，查看它来自哪里、流向哪里，并打开它的页面；**仅显示其血缘** 会让地图上只留下这些内容。搜索框旁的开关可以关闭服务、管道或仪表板的显示。**列表** 将每个箭头显示为一行，手机上默认打开的就是它。

一张地图最多绘制 400 张卡片，优先绘制最近发现的数据流；当你的项目超出时，地图会说明这一点。同一张地图也可通过 `POST /api/data-observability/lineage/map` 获取，适用于有权读取数据资产的用户及其 API 密钥。 超出时，地图会说明它略去了多少个表（每个只计一次），还可以从别处开始：选择一个数据库，绘制其表的数据流；选择一个 BI 工具，绘制其仪表板和数据源；或者输入名称并选择 **搜索整个项目**，绘制名称中包含它的每个表、管道、服务、仪表板、数据集和数据源的数据流，无论多旧。**显示整张地图** 可返回。要让 API 的地图从别处开始，请发送 `{ "dataStoreId": "<database ID>" }`、`{ "dataBiConnectionId": "<BI tool ID>" }` 或 `{ "search": "orders" }`。

## OpenLineage

使用遥测 [摄取密钥](/docs/telemetry/ingestion-keys)，将 OpenLineage 事件原样发送到 OneUptime：

- **URL：** `https://oneuptime.com/telemetry/openlineage`（在自托管的 OneUptime 上，使用你自己的地址）
- **端点：** `api/v1/lineage`，即 OpenLineage 的默认值
- **API 密钥：** 摄取密钥，以 `Authorization: Bearer` 发送，或设置 `x-oneuptime-token`

对于 Airflow 的 OpenLineage 提供程序：

```bash
AIRFLOW__OPENLINEAGE__TRANSPORT='{"type": "http", "url": "https://oneuptime.com/telemetry/openlineage", "endpoint": "api/v1/lineage", "auth": {"type": "api_key", "apiKey": "YOUR_INGESTION_KEY"}}'
```

对于任何其他 OpenLineage 客户端，请设置 `OPENLINEAGE_URL` 和 `OPENLINEAGE_API_KEY`。数据集按 OpenLineage 命名规范与表对应，例如 `postgres://host:5432` 加 `database.schema.table`、`snowflake://account` 加 `database.schema.table`、`clickhouse://host:8443` 加 `database.table`，以及 `databricks://workspace-host` 加 `catalog.schema.table`。

## dbt

在 `dbt build`（或 run、test、seed、snapshot）之后，使用 [OneUptime CLI](/docs/cli/index) 发送项目的构建产物：

```bash
npm install -g @oneuptime/cli
export ONEUPTIME_URL=https://oneuptime.com
export ONEUPTIME_TELEMETRY_INGESTION_KEY=<ingestion key>
dbt build
oneuptime dbt upload
```

在 CI 中，把 `oneuptime dbt upload` 作为构建之后的步骤运行，即使构建失败也要运行，这样失败的测试才会被记录下来。dbt 构建的每个表都会在其概览上获得一张 **dbt** 卡片，获得其模型的血缘，并在 **检查** 标签页上显示其测试；每次构建都是该项目管道的一次运行。

## Fivetran 和 Airbyte

它们的 webhook 会说明每次同步何时开始和结束。**管道 > 连接 Fivetran 或 Airbyte** 会用你的一个摄取密钥填好 URL：

- **Fivetran：** 使用 Fivetran 的 REST API 创建的 webhook，针对 `sync_start` 和 `sync_end` 事件，发送到 `https://oneuptime.com/telemetry/fivetran/v1/webhook/<ingestion key ID>`，并把摄取密钥用作它的签名密钥。Fivetran 用它为每次投递签名，因此密钥永远不会出现在 URL 中。
- **Airbyte：** 将工作区的 webhook 设为 `https://oneuptime.com/telemetry/airbyte/v1/webhook/<ingestion key>`，并为失败和成功的同步开启。请给 Airbyte 一个专用的密钥。

因 API 速率限制而被重新安排的 Fivetran 同步会以 **已重新安排** 结束：这不是失败，因此不会呼叫任何人。

## 追踪中的作业

很多管道是 Kubernetes CronJob，或是按定时器运行的函数，没有调度器来发送血缘。它们的追踪照样能说明一切，无需安装任何东西。每十五分钟，带有资源属性 `k8s.cronjob.name` 或 `k8s.job.name` 的 Span，或者带有 `faas.name` 且 `faas.trigger` 为 `timer` 或 `datasource` 的 Span，会成为 **管道** 下的一个管道：

- CronJob 的一次运行就是它的 Kubernetes Job，函数的一次运行就是它的 `faas.invocation_id`。
- 当其追踪顶部的 Span 失败时，该次运行即为失败。在其中失败后又被重试的调用不会使它失败。
- 它写入和读取的表来自它的数据库 Span。

每次运行都链接到它的追踪及日志。同样的三个监视器也适用，因此停止运行的 CronJob 会被视为延迟。

## BI 工具中的仪表板

坏数据的真正影响是有人打开的仪表板。在 **BI 仪表板** 下，用可以读取其仪表板的凭据添加你的 BI 工具。数据可观测性每小时读取每个仪表板及其背后的表，将每张表与受监控的表匹配，并在表的 **血缘** 标签页、警报和 Production Review 中列出基于该表以及由它构建的表的仪表板。

| 工具 | 凭据 |
| --- | --- |
| **Metabase** | `{ "apiKey": "mb_..." }` |
| **Superset** | `{ "username": "...", "password": "..." }` |
| **Tableau** | `{ "tokenName": "...", "tokenSecret": "...", "site": "acme" }` |
| **Looker** | `{ "clientId": "...", "clientSecret": "..." }` |
| **Power BI** | `{ "tenantId": "...", "clientId": "...", "clientSecret": "..." }`, 允许使用 Power BI 只读管理 API 的服务主体，并为每个报表背后的表开启 [Power BI 血缘](#power-bi-血缘) 中的两项元数据租户设置。报表和仪表板都会读取，连同它们的查看和刷新（见下文） |
| **Hightouch** | `{ "apiKey": "..." }` |
| **Census** | `{ "apiKey": "...", "region": "us" }`（或 `eu`） |

Hightouch 和 Census 是反向 ETL 工具：把表复制到 CRM 的同步，与仪表板一样依赖该表，因此以同样的方式读取，并在表的警报中列出。

只读取仪表板的名称和链接、它们查询的表，以及 Power BI 中谁打开了它们和刷新的结果，绝不读取其数据。已保存的凭据只会发送到输入它时所针对的地址：更改地址时会要求再次输入。

### Power BI 中的查看与刷新

对于每个 Power BI 报表和仪表板，**BI 仪表板** 首先显示它在过去 28 天内被打开的次数、最后一次被打开的时间，以及其数据最近一次刷新的结果；刷新失败时还显示错误。打开过它的人数、打开最多的人以及它最近的刷新，是可以开启的列。表的 **血缘** 选项卡对建立在该表之上的每个仪表板显示同样的内容，其所有者和查看者在 **更多** 下。

- **查看** 来自 Power BI 的活动日志，通过其管理活动事件 API 读取。Power BI 保留 28 天的日志，每小时响应 200 个请求，并把每个请求拆分为小时，因此 OneUptime 一次读取一小时：每次按小时读取都会补上自上次以来的小时，然后从最新的开始回溯 28 天，每次最多 100 个请求。新的 Power BI 工具会立即显示最近几天，并在一天内补齐全部 28 天；在此之前，查看数会说明从何时开始计数。事件最多可能需要一小时才会进入日志，因此查看数最多滞后两小时。查看者按 Power BI 的方式标识，即其电子邮件地址。
- 容量（Premium、Premium Per User 或 Fabric）上的数据集的 **刷新** 来自 Power BI 的可刷新项管理列表：每个数据集最近一次刷新及其错误，以及在 Power BI 保留的七天内运行和失败的刷新次数。
- **共享容量上的数据集的刷新** 不在该列表中。Power BI 只向可以更改数据集的人显示其刷新历史记录，因此请将服务主体以 **参与者**、**成员** 或 **管理员** 身份添加到其工作区，并在 Fabric 管理门户的开发人员设置中为它开启 **Service principals can call Fabric public APIs**。之后 OneUptime 会读取每次刷新及其错误。在此之前，BI 工具会说明有多少个数据集的刷新无法读取。
- 磁贴来自多个数据集的 Power BI 仪表板会显示最近一次失败的刷新；如果没有失败，则显示最早的一次：其数据的新鲜程度仅止于此。

查看以及容量上的刷新，除上述管理 API 访问权限外不需要任何其他内容：服务主体位于 **Service principals can access read-only admin APIs** 允许的安全组中，且应用上没有需要管理员同意的 Power BI 权限。无法读取查看或刷新时，仍会读取并保留仪表板，BI 工具会说明跳过了什么以及原因，下一次读取会重试。

### 刷新失败的警报

在添加或编辑 Power BI 工具时开启 **Alert on Failed Refreshes**（新工具默认开启），OneUptime 就会在 **监视器** 下为该工具保留一个以其命名的监视器。该监视器会为每个最近一次刷新失败或被取消的数据集打开一个警报，在警报标题中注明数据集及其工作区，并在之后的某次刷新完成时解决该警报。之后发布的数据集一经读取就会受到监视。关闭开关或移除该工具会一并移除监视器；在此之前，它是一个普通的监视器，有自己的所有者、值班策略和维护窗口。监视器会按保存该工具的人的权限创建，通过 API 保存时也是如此，不过在 API 中新工具的开关默认关闭。如果无法创建，BI 工具列表会说明尚无人会收到通知，**设置警报** 会创建它。

刷新失败不使用管道的监视器。刷新失败的数据集会一直显示其最近一次完成的刷新的数据，直到之后的某次刷新完成，因此它的警报会保持打开直到那时；而失败运行的警报会在运行一小时后清除。此外，刷新每小时读取一次：在结束后最多一小时才读到的刷新，常常会落在 **Pipeline Run Failed** 所看的那一小时之外；每半小时刷新一次的数据集会反复变成 **Pipeline Is Late**；已经结束但尚未读到的刷新会看起来像 **Pipeline Run Unusually Long**。

- 每小时的读取会保留最近一次结束的刷新失败或被取消的数据集。每五分钟，每个这样的数据集写入 `oneuptime.data.bi.refresh_failed`：失败期间为 1，之后的某次刷新完成后的一小时内为 0。监视器读取该值，因此无论有多少次每小时读取看到同一次失败，它都只会打开一个警报。
- 失败会在下一次每小时读取时被发现：警报会在刷新失败后最多一小时打开，并在之后的某次刷新完成后最多一小时解决。
- 仍在运行的刷新不会改变任何东西：刷新失败的数据集的警报在其下一次刷新运行期间保持打开，只有在某次刷新完成后才会解决。
- 在容量上，Power BI 的可刷新项列表只给出每个数据集最近一次刷新，因此如果一次刷新失败后同一小时内又有一次刷新完成，这次失败永远不会被看到：那时数据已经重新变新。
- 共享容量上的数据集只有在其刷新可以读取时才会发出警报（见上文），而刷新无法读取的数据集会保持其警报原样，直到可以读取为止。

## 管道

每个作业、dbt 项目和同步都会连同其运行显示在 **管道** 下：每次运行何时开始和结束、耗时多久、在调度器给出的情况下它是第几次尝试（Airflow 的尝试次数），以及失败运行的错误。积累五次运行后，每个管道都会从自己的运行中学习一次运行通常需要多久，以及按其计划两次运行之间通常间隔多久。管道的页面会推荐四个监视器：

- **Pipeline Run Failed**：某次运行失败或被中止。
- **Pipeline Run Unusually Long**：某次运行的耗时已达到其典型时间的两倍或更多；运行期间每五分钟检查一次，因此挂起的运行在结束之前就会被发现。
- **Pipeline Is Late**：超过其计划所允许的时间仍没有任何运行开始。
- **Pipeline Stopped by Circuit Breaker**：熔断器回答了 stop，停止会一直持续到它回答 go 或有运行开始。

管道的 **所有者** 标签页列出负责它的人员和团队，它的警报会发给他们。**概览** 和 **问题** 会列出失败或延迟的管道的所有者，或显示 **无所有者**，并提供添加所有者的方式。

**所有者规则** 可以替你指定管道的所有者。在其 **管道规则** 选项卡中，规则用正则表达式按管道的名称（例如 `orders_daily.load_orders`）或命名空间（即它运行的位置，例如 `airflow://prod`）匹配管道，并在 OneUptime 首次看到该管道时，把规则中的人员和团队添加为管道的所有者。要把他们添加到已有的管道，请打开该规则并选择 **立即运行**。

管道的页面有一张 **血缘** 卡片，是运行失败或延迟时首先要看的地方：左边是它读取的表，右边是它写入的表，管道位于两者之间，每张卡片都会显示当前状态。选择更多步数，可以看到这些表由什么构建，以及由它们构建了什么；打开任意一张表，即可查看它自己的 **血缘** 标签页。管道卡片或表卡片上未绘制表的数量，在这里同样可以在原处画出更多。 选择它写入的某一列，即可跨管道追踪该列：向上追踪到它读取的每个表中构建该列的列，向下追踪到它写入该列的每个表。

## 熔断器

检查失败或表延迟会通知其所有者，但读取该表的管道仍会照常运行，把错误的数据复制到下游。熔断器会抢先拦住它们：管道的第一步询问 OneUptime 它读取的表是否健康，只有答案为 go 时其余步骤才会运行。

- 管道读取的表有检查失败时，总会停止该管道：警报处于打开状态的检查，或失败的 dbt 测试。
- 在管道的 **熔断器** 页面打开 **它读取的表延迟时停止** 后，延迟的表也会停止它。每个管道默认都关闭此项，因为表延迟可能只说明今天比较清闲。
- 无法运行或尚未运行的检查，以及没有任何检查的表，都不会停止任何东西。

该步骤使用可读取数据可观测性的项目 API 密钥发起询问，并以 `namespace/name`、仅名称或 ID 指定管道。熔断器从管道的血缘中读取它所读取的表。请求也可以指定 `tables`，或只指定这些表，每张表以 `schema.table`、仅名称或 ID 表示；没有匹配任何表的名称会在 `notFound` 中返回，绝不会被算作通过的表。如果管道最后一次读取某张表是在其最新运行的 30 天之前，就不再评判该表；如果管道仍会偶尔读取它，请在 `tables` 中指定它。只评判 API 密钥可以读取的表。

```bash
curl -sSf https://oneuptime.com/api/data-observability/circuit-breaker \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"pipeline": "airflow://prod/orders_daily.load_orders", "failWithStatusCode": true}'
```

应答中的 `verdict` 为 `go` 或 `stop`。`reasons` 列出每个失败的检查及其表，以及每张延迟的表及其延迟时长；`tables` 列出评判过的每张表；`answer` 用几句话说明同样的内容，供步骤的日志使用。使用 `failWithStatusCode` 时，停止会以 HTTP 412 应答，因此 `curl -f` 会让该步骤失败。将 `stopsOnLateTables` 设为 `true` 或 `false` 可只为一次请求做决定，将 `dryRun` 设为 `true` 可在不保留应答的情况下询问。

在 Airflow 中，把 `ShortCircuitOperator` 放在读取这些表的任务之前：当它的函数返回 false 时，其后的所有任务都会被跳过。

```python title="orders_daily.py"
import os

import requests
from airflow.operators.python import ShortCircuitOperator


def inputs_are_healthy() -> bool:
    response = requests.post(
        "https://oneuptime.com/api/data-observability/circuit-breaker",
        headers={"ApiKey": os.environ["ONEUPTIME_API_KEY"]},
        json={"pipeline": "airflow://prod/orders_daily.load_orders"},
        timeout=30,
    )
    response.raise_for_status()
    answer = response.json()
    print(answer["answer"])
    return answer["verdict"] == "go"


check_inputs = ShortCircuitOperator(
    task_id="check_inputs",
    python_callable=inputs_are_healthy,
)

check_inputs >> load_orders
```

dbt 的 `on-run-start` 钩子在你的数据仓库中运行 SQL，而不是发出网络请求，所以请在启动 dbt 的步骤中询问：CI 作业、cron 行或运行它的任务。dbt 项目的管道名称是 `dbt/` 后接项目名称。

```bash
curl -sSf https://oneuptime.com/api/data-observability/circuit-breaker \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"pipeline": "dbt/analytics", "failWithStatusCode": true}' \
  && dbt build
```

指定了管道的请求会保留在该管道上，除非它是试运行。在熔断器停止某个管道期间，该管道的 **熔断器** 页面会说明从何时起以及为何停止，其 **概览** 会以停止开头，**需要处理** 和 **问题** 会将它列为已停止，取代其失败或延迟的运行。当熔断器下一次回答 go，或在停止之后有运行开始时，停止就会结束。同一页面还有 **立即测试**，它会询问熔断器但不保留应答，以及已填好管道名称的 curl、Airflow 和 dbt 步骤。

要获知停止，请从管道的 **建议** 中添加 **Pipeline Stopped by Circuit Breaker**。当熔断器回答 stop 时，它的警报会打开并发给管道的所有者，在停止被保留期间保持打开，并在停止结束后解决。它读取管道的 `oneuptime.data.pipeline.circuit_breaker_stopped` 指标：熔断器停止管道期间为 1，否则为 0，在熔断器回答时写入，此后每五分钟写入一次。

当服务器上关闭了数据可观测性时，熔断器会回答 go 并且不保留任何内容：关闭产品绝不会停止管道。

## 一个原因，一个警报

当一个表变得陈旧时，由它构建的每个表也会变得陈旧。在数据警报打开之前，OneUptime 会查找血缘，看该表或管道的上游是否已有打开的警报：上游的表、写入这些表的管道，以及这些表所在的数据库，最多向上追溯五步。如果找到，新警报就会成为该警报的后果：

- 它一开始就处于 **已确认** 状态，因此不会有人因同一个问题被呼叫两次；一旦其数据恢复，它也会自行恢复。
- 它的动态和 **数据** 卡片会说明是哪个警报导致了它，并且它会加入原因所在的片段。

如果没有人因原因警报被呼叫，新警报会像其他警报一样呼叫。针对整个数据库的警报，只有在说明该数据库已不再被读取时才算作原因，例如 **Table Health Stopped Reporting**。

原因的 **数据** 卡片会列出它的 **下游影响**：它导致的每个警报。表警报的卡片还会显示写入该表的服务，以及这些服务失败的写入、它们在警报前一天内的部署和其他更改。

警报的页面在 **数据** 卡片下方有一张 **血缘** 卡片：围绕其表的血缘（与该表的 **血缘** 标签页画法相同），或围绕其管道的血缘。向上通往导致它的警报、向下通往它导致的每个警报的路径会被突出显示——原因所在的表或管道标为 **原因**，它导致的每个警报所在的表标为 **后果**——其余部分则会变淡，这样打开它的人就能看出问题从链条的哪里开始。如果原因在画在箭头上的管道上，该箭头会在管道名称下方标出 **原因**。如果原因针对的是整个数据库，或者位于图所能到达的范围之外的更上游，卡片会用文字说明。来自针对单个列的检查（例如针对 `customer_id` 的 NULL 占比检查）的警报，打开时会在这些路径旁边追踪该列，与该表的 **血缘** 标签页相同：它的来源和去向，以及它在每个表上的名称。可以在那里选择该表的另一列，或清除选择以只查看路径。**探索血缘** 会打开该表的 **血缘** 标签页或该管道的页面。 它引起的、位于箭头上所绘管道的警报，同样会在那里显示 **后果**；列选择器会先列出检查的列，再按表自身的顺序列出表的其他列。

无权查看导致它的那个警报的人，既看不到 **数据** 卡片，也看不到血缘；它导致的警报中此人无权查看的那些，既不会突出显示，也不会计入数量。

## Power BI 血缘

每个 BI 工具上的 **匹配的表** 显示其仪表板基于多少张受监控的表，下方显示阻止其余表匹配的第一个原因。**See Why** 列出上次读取发现了什么以及该怎么做：你的仪表板读取但未连接到 OneUptime 的数据库，每个都只需点一下 **Connect Database**，类型和地址已经填好；已连接的数据库未监控的表，它们可能被排除在扫描之外，或尚未收集；以及不是数据库的来源，例如文件和网页。对于 Power BI，它还会指出已关闭的租户设置、Power BI 不予导出其定义或仍在读取中的数据流，以及 Power BI 无法描述的数据集。每个仪表板的 **基于** 按 Power BI 的说法列出它展示的数据集及其数据的来源。

OneUptime 从 Power BI 的元数据扫描中读取每个 Power BI 数据集，以及其每张表背后的 Power Query：

- **连接器指定的数据库**：SQL Server 和 Azure SQL（`Sql.Database`）、PostgreSQL、MySQL、Oracle、Amazon Redshift、Snowflake、Google BigQuery、Databricks、Amazon Athena 和 Microsoft Dataverse，以及其导航选择的架构和表。
- **查询运行的 SQL**：连接器的 **SQL statement** 选项、`Value.NativeQuery` 和 `Odbc.Query`，以及每个 `FROM` 和 `JOIN` 之后的表。
- **参数和共享查询**：参数在其被引用的任何位置都会代入，读取暂存查询的表会读取该查询所读取的内容。
- **复合模型** 展示其所基于的数据集中的表。
- **数据流**：基于数据流的数据集会读取该数据流的实体所读取的内容。OneUptime 通过 Power BI 的管理 API 导出每个数据流的定义（除上述管理 API 访问权限外不需要任何其他内容），并像读取数据集的查询一样读取其中实体的查询，包括链接实体。数据流会导出一次，之后在它发生更改时或导出失败一天后再次导出：每次读取最多导出 60 个，在 Power BI 每小时 200 个的限制之内，因此数据流很多的租户需要几个小时才能全部读完。
- **Dataverse 的 OData 连接器**：旧版 Common Data Service 连接器的 `Cds.Entities` 和 `Cds.Contents`，以及 `Dataverse.Contents`，按实体集（`accounts`）指定表，而 OneUptime 按逻辑名称（`account`）保存 Dataverse 表。每次收集 Dataverse 环境时，无论由 OneUptime 还是探测器收集，都会随表保存每个表的实体集名称，报表的表通过这些名称进行匹配。旧版探测器不发送这些名称：在更新探测器之前，**See Why** 会列出因此未能匹配的表。

报表展示其数据集中的表，仪表板展示其磁贴所用数据集中的表。数据来自哪里（数据库的服务器和名称、文件的路径、网址）取自扫描的数据源，除上述管理 API 访问权限外不需要任何其他内容。

只有在 Fabric 管理员于管理门户的 **Tenant settings > Admin API settings** 下，为包含该服务主体的安全组开启两项租户设置之后，Power BI 才会返回数据集的表：

- **Enhance admin APIs responses with detailed metadata**：每个数据集的表。
- **Enhance admin APIs responses with DAX and mashup expressions**：加载这些表的查询，它们说明读取了哪些数据库表。

之后，数据集经过刷新或重新发布后，Power BI 才会描述它；仅使用 DirectQuery 的数据集，要等有人打开基于它的报表之后。它从不描述实时数据集、实时连接到 Analysis Services 的数据集、Excel 工作簿，或共享容量上超过 1 GB 的数据集。

每张表按名称、架构和数据库与受监控的表匹配，服务器则按短名称或完整名称匹配。其他引擎的表从不匹配，其他数据库中的表也不匹配：如果只监控 `Archive`，基于 `Sales.dbo.Orders` 的报表不会与 `Archive.dbo.Orders` 关联。

第一次读取会扫描整个租户。此后，每小时的读取只扫描自上次读取以来有变化的工作区。每天一次，读取还会获取整个租户的列表，从而移除已不存在的报表和工作区，并扫描数据集返回时缺少表或加载这些表的查询的工作区，以便 Power BI 描述这些数据集后就能获得它们，以及上次扫描最早的工作区，使每个工作区至少每周扫描一次；**立即读取** 只扫描有变化的内容。OneUptime 按 Power BI 允许的上限，同时最多运行 16 个扫描，每个扫描最多包含 100 个工作区，大型租户的扫描可能需要几分钟：每小时的读取最多等待 20 分钟，**立即读取** 最多等待 4 分钟。扫描失败或未完成的工作区会保留已从中读取的内容，BI 工具的警告会说明这一点。如果扫描失败，下一次读取会再次扫描它；未完成的扫描不会从头开始，而是继续跟进：在 Power BI 保留扫描结果的 24 小时内，一旦 Power BI 完成该扫描，就会读取其结果。在租户过大、无法完整保留每个工作区的扫描时，OneUptime 会完整保留其仪表板所需工作区的扫描，并照样继续跟进未完成的扫描。

[刷新](#power-bi-中的查看与刷新) 与表分开读取：提示某些数据集的刷新无法读取的警告，并不说明它们的表的任何情况。

## 更改合并之前

当拉取请求更改了受监视的表时，[Production Review](/docs/ai/ai-agent) 会在该拉取请求上说明有哪些内容依赖于它：读取它的服务、由它构建的表、基于它的仪表板，以及它的数据产品。如果表在标记为预发布的数据库上有副本，它还会说明副本有何不同：行数、列，以及该表的检查在那里读取到的内容（当场运行）。对于只有探测器才能访问的数据库，检查会被省略，并会说明这一点。

## 后续步骤

:::cards
- [数据产品](/docs/data-observability/data-products): 针对人们使用的表的新鲜度 SLA。
- [OneUptime AI 与 API](/docs/data-observability/ai-and-api): 从表的写入方和运行开始的调查。在询问 AI 中和通过 AI 代理，还能查询某个表由什么构建。
:::
