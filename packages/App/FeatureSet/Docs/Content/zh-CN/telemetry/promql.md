# 使用 PromQL 查询指标

PromQL 是 Prometheus 的查询语言，也是大多数为指标绘制图表的人早已熟悉的语言。OneUptime 用它读取你的项目的指标：既可以在指标的 **PromQL** 标签页中使用，也可以通过兼容 Prometheus 的 API 使用，Grafana 或任何支持 Prometheus 数据源的工具都可以指向这个 API。

:::cards
- [编写查询](#编写查询): 在指标页面运行 PromQL，以图表或表格查看结果。
- [指标的命名方式](#指标的命名方式): OpenTelemetry 的名称和属性在 PromQL 中如何读取。
- [连接 Grafana](#连接-grafana): 将 OneUptime 添加为 Prometheus 数据源。
- [限制](#限制): 一个查询可以读取多少数据，以及可以运行多长时间。
:::

## 工作原理

PromQL 标签页和 Grafana 请求的是同一个 API。OneUptime 会检查调用方是否有权读取项目的指标，只读取调用方有权读取的服务，并以与 Prometheus 相同的方式对查询求值。

```mermaid title="从 PromQL 查询到你的指标，再回来"
flowchart TB
    T["PromQL 标签页、<br/>Grafana 或 curl"] --> A["/api/prometheus：<br/>检查请求者身份"]
    A --> E["以与 Prometheus<br/>相同的方式对查询求值"]
    E --> M["读取项目的指标，<br/>仅限调用方<br/>有权读取的服务"]
    M --> R["以 Prometheus<br/>格式返回结果"]
```

## 开始之前

- **正在到达的指标。** 通过 [OpenTelemetry](/docs/telemetry/open-telemetry) 发送，或者从代理发送，例如 [主机 OpenTelemetry Collector](/docs/telemetry/host-otel-collector)。
- **可以读取指标的角色。** 项目所有者、项目管理员、项目成员、查看者、遥测管理员、遥测成员或遥测查看者，或者拥有 Read Metrics 权限的自定义角色。仅限部分服务的角色只能读取这些服务的指标。
- **用于 Grafana 或脚本：项目 API 密钥**，需具有上述角色之一或 Read Metrics 权限。参见 [创建 API 密钥](/docs/api-reference/api-reference#创建-api-密钥)。在 OneUptime Cloud 上，API 密钥需要 **Growth** 套餐。

## 编写查询

:::steps
### 打开 PromQL

打开 **指标**，然后点击 **PromQL** 标签页。

### 输入查询

在编辑器中输入查询，从 **示例** 中选择一个，或者从 **添加指标名称** 开始，它会按 PromQL 的命名列出你的项目的指标。

### 运行查询

点击 **运行查询**，或按 Ctrl+Enter（在 Mac 上按 ⌘+Enter）。**图表** 在整个时间范围内绘制查询结果；**表格** 显示每个序列在时间范围结束时的值。
:::

可以从以下几个查询开始：

```text title="PromQL"
# Requests per second, by service
sum by (job) (rate(http_requests_total[5m]))

# The 95th percentile of a latency histogram
histogram_quantile(0.95, sum by (le) (rate(http_server_request_duration_seconds_bucket[5m])))

# The five hosts using the most memory
topk(5, system_memory_usage)
```

对于无法运行的查询，编辑器会指出哪里出了问题、问题出在什么位置：比如对于 `rate(http_requests_total)`，编辑器会提示该函数需要 `[5m]` 这样的范围。

## 查询什么也没找到时

无论是指标名称写错，还是那段时间本来就很平静，Prometheus 的回答都一样：什么也没有。OneUptime 会说明是哪一种情况。在 **PromQL** 标签页、[仪表板小部件](/docs/dashboards/data-sources) 的设置和 [指标监控](/docs/monitor/metrics-monitor) 中，原因显示在查询下方；在小部件本身中，原因显示在提示没有数据的那一行下方。

| 显示的内容 | 该怎么做 |
| --- | --- |
| 没有名为 `http_requsts_total` 的指标。是不是要找 `http_requests_total`？ | 点击建议的名称，它就会替换你在查询中写的名称。如果没有建议，请检查该指标是否正在发送。 |
| `http_requests_total` 没有标签 `staus_code`。该指标有 `status_code`, `method`。 | 使用该指标具有的标签。与你所写的标签最相近的排在最前面。 |
| `http_requests_total` 在此时间范围内有数据，但没有符合 `method="PUT"` 的数据。 | 检查这个值：该指标有这个标签，但从来没有这个值。 |
| `http_requests_total` 存在，但在此时间范围内没有数据。 | 查看更长的时间范围，或检查是什么在发送该指标。 |
| `rate()` 的范围内至少需要两个数据点，而 `http_requests_total` 在 `[1m]` 内不足两个。请尝试 `[5m]`。 | 使用更长的范围。除非另行设置，OpenTelemetry 每分钟发送一次指标，因此 `[1m]` 内往往只有一个数据点。 |
| `histogram_quantile()` 需要标签 `le`，而此查询没有保留它。 | 聚合桶时保留这个标签：`sum by (le) (...)`。 |
| 此查询中的指标和标签都存在，但在此时间范围内没有结果。 | 名称都没有问题。请检查查询的其余部分：可能没有任何序列满足 `> 0.5` 这样的比较。 |

- **只会告诉你有权读取的内容。** 对你来说，无权读取的服务的指标就是不存在的。
- **[公开仪表板](/docs/dashboards/sharing) 只说明没有数据。** 不会告诉访客你的项目有哪些指标和标签。
- **Grafana 不显示原因。** API 对空结果的响应与 Prometheus 相同。要查看原因，请在 **PromQL** 标签页中运行该查询。

## 指标的命名方式

OneUptime 以 OpenTelemetry 的方式存储指标。PromQL 按照 Prometheus 自身的 OpenTelemetry 支持给它们起的名称来读取它们，因此为 Prometheus 编写的查询在这里同样可用：

| 在 OneUptime 中 | 在 PromQL 中 |
| --- | --- |
| 单位为 `1` 的仪表 `system.cpu.utilization` | `system_cpu_utilization_ratio`，或 `system_cpu_utilization` |
| 单位为 `By` 的仪表 `system.memory.usage` | `system_memory_usage_bytes`，或 `system_memory_usage` |
| 计数器 `http.requests` | `http_requests_total`，或 `http_requests` |
| 单位为 `s` 的直方图 `http.server.request.duration` | `http_server_request_duration_seconds_bucket`（带 `le`）、`_count` 和 `_sum`，或去掉 `_seconds` 的同名序列 |
| 摘要 `rpc.latency` | `rpc_latency`（带 `quantile`）、`_count` 和 `_sum` |
| 属性 `http.route` | 标签 `http_route` |
| 资源属性 `service.name` | 标签 `resource_service_name`，以及 `job` |
| 资源属性 `service.instance.id` | 标签 `resource_service_instance_id`，以及 `instance` |

- **指标名称和标签名称中的点和连字符会变成下划线。** 要按存储时的原样指定指标或标签，请像 Prometheus 3 那样给名称加上引号：`{"http.requests", "http.route"="/checkout"}`。
- **单位是名称的一部分**，与 Prometheus 3 和 OpenTelemetry Collector 的写法相同：`s` 加上 `_seconds`，`By` 加上 `_bytes`，`By/s` 加上 `_bytes_per_second`，`%` 加上 `_percent`；单位为 `1` 的仪表以 `_ratio` 结尾，计数器以 `_total` 结尾，而像 `{request}` 这样写在花括号里的单位什么也不加。不带单位的名称同样能找到指标，**添加指标名称** 会列出带单位的每个指标。
- **Delta 计数器会从查询时间范围的起点开始累加**，因此 `rate()` 和 `increase()` 会像读取其他任何计数器一样读取它们。
- **指数直方图** 有 `_count` 和 `_sum`，但没有桶。
- **序列在被标记为陈旧之处结束**，与 Prometheus 相同。当 Collector 的 Prometheus 接收器因抓取失败或序列消失而发送陈旧标记时，从那一刻起直到该序列的下一个样本，选择器都找不到该序列的任何数据。它的最后一个值不会在选择器回溯的 5 分钟内继续代表该序列。范围、`rate()` 和 `_over_time` 函数只读取样本。

## 连接 Grafana

:::steps
### 创建 API 密钥

在 OneUptime 中，打开 **项目设置 → 高级 → API 密钥**，然后点击 **创建API 密钥**。为密钥分配一个可以读取遥测的角色，或者 Read Metrics 权限。

### 添加 Prometheus 数据源

在 Grafana 中，打开 **Connections → Data sources → Add data source**，然后选择 **Prometheus**。

### 输入服务器 URL

把 **Prometheus server URL** 设置为你的 OneUptime 地址加上 `/api/prometheus`。在 OneUptime Cloud 上，就是 `https://oneuptime.com/api/prometheus`。**PromQL** 标签页会显示你自己服务器的地址，并附带一个复制按钮。

### 发送 API 密钥

在 **HTTP headers** 下，添加请求头 `Authorization`，值为 `Bearer`，后跟一个空格和你的 API 密钥。也可以使用基本认证：用户名任意，密码填写 API 密钥。

### 设置抓取间隔

在 **Interval behavior** 下，把 **Scrape interval** 设置为你的指标的发送间隔：对于 OpenTelemetry 的 SDK，除非另行设置，就是 `60s`。Grafana 默认按 15 秒计算，因此那里的 `$__rate_interval` 只有一分钟；如果指标每分钟发送一次，`rate()` 在其中找到的数据点就太少。

### 保存并测试

点击 **Save & test**。Grafana 会运行一个查询，并提示数据源工作正常。
:::

其他任何 Prometheus 客户端的用法都相同。使用 curl：

```bash title="查询 OneUptime 的 Prometheus API"
curl -H "Authorization: Bearer $ONEUPTIME_API_KEY" \
  "https://oneuptime.com/api/prometheus/api/v1/query?query=up"
```

## API

该 API 在 `/api/prometheus` 下响应 Prometheus HTTP API 的各个路由，支持 `GET` 或 `POST`：

| 路由 | 返回内容 |
| --- | --- |
| `/api/v1/query` | 某一时刻的查询（`time`，默认为当前时间）。 |
| `/api/v1/query_range` | 从 `start` 到 `end` 每隔 `step` 的查询。 |
| `/api/v1/series` | `match[]` 选中的序列。 |
| `/api/v1/labels` | `match[]` 选中的序列或所有指标的标签名称。 |
| `/api/v1/label/<name>/values` | 某个标签的值。`__name__` 会列出指标名称。 |
| `/api/v1/metadata` | 每个指标的类型、帮助信息和单位。 |

时间使用 Unix 秒数或 RFC 3339，时长使用秒数或 `15s` 这样的时长，响应采用 Prometheus 的格式。`/api/v1/status/buildinfo` 以 Prometheus 3 服务器的身份响应；规则和警报为空，因为 OneUptime 通过 [监视器](/docs/monitor/metrics-monitor) 发出警报。

响应会保留几秒钟。时间为现在或范围在现在结束的查询，最多每 15 秒求值一次，由所有发送该查询且有权读取相同服务的调用方共享；超过一小时的范围最多每 30 秒求值一次，超过一天的每 45 秒一次，一周或更长的每 60 秒一次。因此，查看同一仪表板的人共享一个响应，其中最新的点可能已是这么多秒之前的数据。更早时间或范围的查询，按其请求的时间精确响应。由保留的响应作答的查询计入每分钟 12,000 个请求的上限，但不计入 1,200 个的上限。

## 支持的 PromQL 功能

- **选择器**：支持所有匹配器（`=`、`!=`、`=~`、`!~`）、范围、`offset`、`@`（以及 `start()` 和 `end()`）和子查询。
- **运算符**：算术运算、比较运算（含 `bool`）、`and`、`or`、`unless`，以及使用 `on`、`ignoring`、`group_left` 和 `group_right` 的向量匹配。
- **聚合**：`sum`、`avg`、`min`、`max`、`count`、`group`、`stddev`、`stdvar`、`topk`、`bottomk`、`quantile` 和 `count_values`，可搭配 `by` 或 `without`。
- **函数**：`rate`、`irate`、`increase`、`delta`、`idelta`、`deriv`、`predict_linear`、`histogram_quantile`、所有 `*_over_time` 函数、`changes`、`resets`、`absent`、`label_replace`、`label_join`、`sort`、`clamp`、`round`、数学和日期函数等。

Prometheus 的原生直方图函数（例如 `histogram_count()`）不可用：OneUptime 以带桶的形式存储直方图，由 `histogram_quantile()` 以及 `_count` 和 `_sum` 序列读取。

## 限制

每个查询都有上限，因此包含许多面板的仪表板也不会让 OneUptime 过载：

| 限制 | 值 |
| --- | --- |
| 范围查询中单个序列的数据点 | 11,000 |
| 单个查询可读取并保留的样本 | 5,000,000 |
| 单个选择器可读取的指标数据点 | 1,000,000 |
| 单个列表可包含的指标、标签或值 | 10,000 |
| 生成标签或值列表所用的指标数据点，从最新的开始 | 10,000,000 或 2 GB |
| 一次读取的最长时间 | 30 秒 |
| 求值的最长时间 | 30 秒 |
| 选择器回溯查找序列最新样本的时长 | 5 分钟 |
| 子查询未指定步长时的默认步长 | 1 分钟 |
| 一个项目每分钟可以发送的请求 | 12,000 |
| 每分钟不由保留的响应作答的请求 | 1,200 |

## 故障排除

:::details Grafana 提示数据源无法工作
检查 URL 是否以 `/api/prometheus` 结尾，以及 `Authorization` 请求头是否包含 `Bearer`、一个空格和 API 密钥。没有可读取指标的角色的密钥会被拒绝：在 **项目设置 → 高级 → API 密钥** 中为它分配一个角色。
:::

:::details 指标浏览器中的指标查不到任何结果
它的 PromQL 名称在存储名称中有点的地方使用下划线，而直方图要通过 `_bucket`、`_count` 或 `_sum` 读取。PromQL 标签页上的 **添加指标名称** 会按 PromQL 的写法列出每个名称。
:::

:::details "The query reads more than 1,000,000 metric points"
查询请求的数据超过了一次读取所能容纳的量。请添加标签匹配器、缩短时间范围，或使用更大的步长。
:::

:::details "This project sent more queries this minute than OneUptime answers."
该项目的仪表板、Grafana 和脚本在这一分钟内总共发送了超过 1,200 个未由保留的响应作答的请求，或总共超过 12,000 个请求。面板会在下一分钟重新加载；请降低仪表板的刷新频率，以免超出上限。
:::

## 后续步骤

:::cards
- [指标浏览器](/docs/telemetry/metrics-explorer): 无需编写查询即可为指标绘制图表。
- [指标监控](/docs/monitor/metrics-monitor): 针对指标或 PromQL 表达式发出警报，每个序列一个事件。
- [外部数据源](/docs/dashboards/data-sources): 在仪表板上为 PromQL 绘制图表，可以针对此项目的指标或外部 Prometheus。
- [LogQL](/docs/telemetry/logql): 用 LogQL 查询日志，也可以通过 Grafana 的 Loki 数据源查询。
:::
