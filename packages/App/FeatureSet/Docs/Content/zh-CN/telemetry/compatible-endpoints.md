# Prometheus, Loki, Splunk, Datadog & Sentry

已经在运行 Prometheus、Loki 客户端、Splunk 转发器、Datadog Agent 或 Sentry SDK？保留它们即可。OneUptime 在这些工具本来就使用的路径上接收它们各自发送的数据，并将其存储为 OpenTelemetry 数据。试用 OneUptime 只需更换 URL 和密钥，无需重新埋点；你的丢弃过滤器、清理规则、日志管道、数据保留和摄取预算，也会像对待其他数据一样作用于这些数据。

:::cards
- [Prometheus remote write](#prometheus-remote-write): 来自 Prometheus、Grafana Alloy 或任何 remote write 发送方的指标。
- [Loki](#loki): 来自 Promtail、Grafana Alloy、Fluent Bit 或 Vector 的日志。
- [Splunk HTTP Event Collector](#splunk-http-event-collector): 来自任何 HEC 客户端的日志和指标事件。
- [Datadog Agent](#datadog-agent): 来自 Datadog Agent 的指标、日志和 APM 追踪。
- [Sentry SDK](#sentry-sdk): 来自任何 Sentry SDK 的错误、事务、日志、cron check-in、反馈和性能剖析数据。
:::

## 工作原理

```mermaid title="从你运行的工具到 OneUptime"
flowchart TB
    subgraph tools["你已在运行的代理和 SDK"]
        direction LR
        prometheus["Prometheus"]
        loki["Loki 客户端"]
        splunk["Splunk HEC 客户端"]
        datadog["Datadog Agent"]
        sentry["Sentry SDK"]
    end
    tools -->|"各自的协议 + 你的摄取密钥"| endpoint["OneUptime 兼容端点"]
    endpoint --> otlp["存储为 OpenTelemetry 数据"]
    otlp --> signals["日志、指标、追踪、异常和性能剖析"]
```

每个端点都按其工具自己的方式应答：Prometheus 和 Loki 得到 `204`，HEC 得到 `{"text": "Success", "code": 0}`，Datadog 得到 `202`，Sentry 得到事件 ID，因此工具会像以往一样报告成功和失败。随后，这些数据的处理方式与来自 OpenTelemetry SDK 的数据完全相同。

## 开始之前

- **一个 OneUptime 项目**：在 OneUptime Cloud 上，遥测数据按摄取的 GB 计费，而且 Free 套餐的项目需要先添加付款方式才能发送遥测数据。
- **遥测摄取密钥**：在 **产品 → 项目设置 → 遥测与 APM → 摄取密钥** 下创建一个 **服务器** 密钥，并复制它的 **密钥**。每个工具都会在发送自身凭据的位置发送它。浏览器应用的 Sentry DSN 则要改用一个 **浏览器** 密钥，并在其中设置你网站的来源。
- **你的主机**：示例使用 `oneuptime.com`。如果你自托管 OneUptime，请使用你自己的主机。

> [!TIP]
> 日志、指标、追踪和异常的设置指南标签页，在它自己的发送方式中列出了这些工具，并已填好你的主机和你选择的密钥。

## 端点

| 工具 | 指向的地址 | 密钥放在哪里 |
| --- | --- | --- |
| Prometheus remote write | `https://oneuptime.com/telemetry/prometheus/api/v1/write` | Bearer 令牌，或以密钥作为密码的 Basic 认证。 |
| Loki | `https://oneuptime.com/telemetry/loki/api/v1/push` | 以密钥作为密码的 Basic 认证，或 Bearer 令牌。 |
| Splunk HTTP Event Collector | `https://oneuptime.com/telemetry/services/collector` | HEC 令牌：`Authorization: Splunk <key>`。 |
| Datadog Agent | `https://oneuptime.com/telemetry/datadog` | API 密钥：`DD-API-KEY`。 |
| Sentry SDK | DSN `https://<key>@oneuptime.com/telemetry/sentry/1` | DSN 的公钥。 |

每个端点也都接受放在 `x-oneuptime-token` 请求头中的密钥，而 `x-oneuptime-service-name` 请求头用来指定所发送的全部数据所属的服务。密钥可以写成不带连字符的 32 个十六进制字符；Sentry DSN 和 Datadog API 密钥必须这样写。

## Prometheus remote write

把 OneUptime 添加为 remote write 目标。Prometheus 会像现在一样继续抓取，并把每个样本的副本发送过来：

```yaml title="prometheus.yml"
remote_write:
  - url: https://oneuptime.com/telemetry/prometheus/api/v1/write
    authorization:
      credentials: YOUR_TELEMETRY_KEY
    send_exemplars: true
```

使用 Grafana Alloy 时，添加一个 `prometheus.remote_write` 组件，并把抓取结果转发给它：

```text title="config.alloy"
prometheus.remote_write "oneuptime" {
  endpoint {
    url          = "https://oneuptime.com/telemetry/prometheus/api/v1/write"
    bearer_token = "YOUR_TELEMETRY_KEY"
  }
}

prometheus.scrape "app" {
  targets    = [{"__address__" = "localhost:8080"}]
  forward_to = [prometheus.remote_write.oneuptime.receiver]
}
```

remote write 1.0 和 2.0 都可以接受，并且与所有发送方的发送方式一样，经过 snappy 压缩。要发送携带每个序列的类型、单位和描述的 2.0，请设置 `protobuf_message: io.prometheus.write.v2.Request`（Prometheus 3）或 `protobuf_message = "io.prometheus.write.v2.Request"`（Alloy）。Prometheus 在保存 exemplar 后（`--enable-feature=exemplar-storage`），会通过 `send_exemplars: true` 发送它们；Alloy 默认就会发送。

当 OneUptime 仍在存储某个项目先前发送的指标时，该项目的 remote write 请求会在读取正文之前收到带 `Retry-After` 的 `503`，Prometheus 会重新发送这些请求。超过速率的请求会收到带 `Retry-After` 的 `429`，除非在 `queue_config` 中设置了 `retry_on_http_429`，否则 Prometheus 会丢弃它。

### 序列会变成什么

- **名称和标签保持不变。** `http_requests_total{job="checkout", code="500"}` 会成为带有属性 `job` 和 `code` 的指标 `http_requests_total`，因此从 Grafana 迁移过来的查询也能找到它。
- **job 就是服务。** 按照 OpenTelemetry 对 Prometheus 的映射规则，每个 `job` 成为一个服务，每个 `instance` 成为该服务的实例。
- **类型会保留。** 计数器以及直方图的桶和计数都是累积总和，因此它们的速率能正确绘制成图表。类型来自发送方附带的元数据；没有元数据时，名称以 `_total` 结尾的是计数器，带有 `le` 标签的 `_bucket` 是直方图的桶。 Remote write 1.0 sends the metadata about once a minute, apart from the samples, and OneUptime remembers it: a counter whose name doesn't end in `_total` can be a gauge for its first minute.
- **经典直方图可以绘制百分位数。** 经典直方图保留其 `_bucket`、`_count` 和 `_sum` 序列。在[指标浏览器](/docs/telemetry/metrics-explorer)中用 P50 到 P99 绘制其 `_bucket` 指标，或用[指标监控](/docs/monitor/metrics-monitor)监视它，桶从一次抓取到下一次抓取的增长量会作为一个直方图读取，无论每个桶是通过哪个请求到达的。在 [PromQL](/docs/telemetry/promql) 中，`histogram_quantile(0.95, sum by (le) (rate(<name>_bucket[5m])))` 的结果与 Prometheus 中相同。
- **原生直方图** 会变成指数直方图，带自定义桶的原生直方图会变成直方图。
- **exemplar 链接到追踪。** 带有 `trace_id`（或 `traceID`）标签的 exemplar 会把它的数据点链接到该追踪和 span：在指标的图表上点击它的点，即可查看该追踪或它的日志。它的值和其他标签不会保留，数据点通过另一个请求到达的 exemplar 也不会保留。
- **不保留：** 陈旧标记（staleness marker）以及其他 NaN 或无穷大的值，以及计数器的 `_created` 序列。它们仍会计为已写入，因此发送方不会报告失败的样本。
- **拒绝：** 任何版本的 remote write 都不允许的数据，例如没有指标名称的序列，或时间戳为负数的样本。请求的其余部分会被存储，发送方会收到说明哪些内容被拒绝的 `400`。

## Loki

OneUptime 在 Loki 自己的路径上接收 Loki 的 push API，格式可以是 JSON，也可以是 Promtail 和 Grafana Alloy 发送的 snappy 压缩 protobuf。把它添加为一个客户端：

```yaml title="promtail.yaml"
clients:
  - url: https://oneuptime.com/telemetry/loki/api/v1/push
    bearer_token: YOUR_TELEMETRY_KEY
```

Fluent Bit 的 `loki` 输出需要分开填写主机和路径：

```text title="fluent-bit.conf"
[OUTPUT]
    Name         loki
    Match        *
    Host         oneuptime.com
    Port         443
    Tls          On
    Uri          /telemetry/loki/api/v1/push
    Http_User    oneuptime
    Http_Passwd  YOUR_TELEMETRY_KEY
    Labels       job=fluent-bit
```

OneUptime 按 Loki 的方式应答：push 存储后返回 `204`，无法读取的 push 返回 `400`，超过下方限制的 push 返回 `413`，缺少密钥或密钥未知时返回 `401`，每日预算用完时返回 `403`，超过速率时返回带 `Retry-After` 的 `429`，暂时无法接收时返回 `503`。Promtail、Alloy 和 Vector 会重试 `429` 或 `503`，对其他被拒绝的批次则记录原因并丢弃；Fluent Bit 会丢弃 `400`，其他情况一律重试，直到达到它的 `Retry_Limit`。

### 日志流会变成什么

- **每个条目都是一条日志**，带有精确到纳秒的自身时间戳，并以该行作为正文。
- **标签和结构化元数据都是属性**，名称与在 Loki 中的相同。
- **服务** 取流所带有的 `service_name`、`service`、`app`、`application`、`name`、`app_kubernetes_io_name`、`container`、`container_name`、`component`、`workload` 和 `job` 中排在最前面的一个，与 Loki 的查找方式相同。`host` 或 `hostname` 标签指定主机。
- **级别** 来自 `level`、`detected_level` 或 `severity` 标签或元数据，否则来自 logfmt 的 `level=` 或 JSON 行的 `level` 字段。
- **追踪上下文：** 结构化元数据中的 `trace_id` 和 `span_id` 会把日志关联到它的追踪。

## Splunk HTTP Event Collector

把 OneUptime 用作 HTTP Event Collector，并以你的摄取密钥作为 HEC 令牌。Splunk 的 Docker 日志驱动会自己添加路径，所以只需填写主机：

```bash
docker run \
  --log-driver=splunk \
  --log-opt splunk-url=https://oneuptime.com \
  --log-opt splunk-token=YOUR_TELEMETRY_KEY \
  --log-opt splunk-format=json \
  your-image
```

其他任何 HEC 客户端都会 POST 到 `/services/collector/event` 或 `/services/collector/raw`。发送一个事件：

```bash
curl https://oneuptime.com/telemetry/services/collector/event \
  -H "Authorization: Splunk YOUR_TELEMETRY_KEY" \
  -d '{"event": "Payment failed for order 42", "sourcetype": "app", "fields": {"service": "checkout"}}'
```

返回 `200` 且带有 `{"text": "Success", "code": 0}`，表示事件已被接受。该端点也会用 HEC 自己的代码应答：`No data`（5）、附带无效事件序号的 `Invalid data format`（6），以及 `Event field is required`（12）；并且无需令牌即可应答 `GET /services/collector/health`。

### 事件会变成什么

- **一条日志**，以其 `time` 作为时间戳。字符串事件本身就是正文；对象事件的 `message`、`msg`、`log`、`line` 或 `text` 是正文，其他字段是属性。容器输出的 JSON 行由 Docker 驱动作为对象放入 `line`，读取方式相同：它自己的消息是正文，`level` 是日志的级别，其他字段是 `line.order` 这样的属性。
- **元数据会保留：** `host` 是主机，`source`、`sourcetype` 和 `index` 分别保存为 `com.splunk.source`、`com.splunk.sourcetype` 和 `com.splunk.index`。事件中缺少的部分，由查询字符串中的 `host`、`source`、`sourcetype` 和 `index` 补上。
- **字段都是属性。** `service.name` 字段指定服务，日志的 `service` 字段也一样。
- **指标事件**（`"event": "metric"`，带有 `metric_name` 和 `_value`，或 `metric_name:<name>` 字段）会存储为指标，绝不会存储为日志。
- **不提供：** 索引器确认（indexer acknowledgement）。请求它的客户端不会得到 `ackId`。

## Datadog Agent

把 Agent 的指标、日志和 APM 追踪指向 OneUptime，并以你的摄取密钥作为它的 API 密钥：

```yaml title="datadog.yaml"
api_key: YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS
dd_url: https://oneuptime.com/telemetry/datadog
logs_enabled: true
logs_config:
  use_http: true
  logs_dd_url: oneuptime.com:443
apm_config:
  enabled: true
  apm_dd_url: https://oneuptime.com/telemetry/datadog
process_config:
  process_collection:
    enabled: false
```

Agent 会在 `dd_url` 和 `apm_dd_url` 后加上自己的路径，并把日志发送到 `logs_dd_url` 所指定主机和端口上的 `/api/v2/logs`。只有对带有 `DD-API-KEY` 请求头的请求，OneUptime 才会在根路径上应答这些路径。修改后重启 Agent；当 OneUptime 接受该 API 密钥时，`datadog-agent status` 会显示它有效。

### Agent 的数据会变成什么

- **指标** 保留名称。Gauge 仍为 Gauge，Count 变为 Sum，Rate 变为其每秒值的 Gauge。
- **分布**（distribution）会变为带有计数、总和、最小值和最大值的摘要（summary）。
- **服务检查** 会变成以该检查命名的指标，其值为检查的状态：0 表示 OK，1 表示警告，2 表示严重，3 表示未知。
- **日志** 保留消息、状态、主机和服务，其余字段作为属性保留。
- **APM 追踪** 会出现在“追踪”中。每个 span 以它的资源命名（`GET /users/:id`、一条查询），并属于它的服务；集成为其另起服务名的 span（例如 `checkout-postgres`）属于发起调用的服务。它的操作名称和类型保留为 `datadog.operation_name` 和 `datadog.span_type`。
- **span 中的错误** 会出现在“异常”中，并带有追踪器记录的堆栈追踪。
- **标签都是属性**，`service`、`env` 和 `version` 标签分别指定服务、其环境和其版本。span 的 HTTP 标签和数据库标签还会以它们的 OpenTelemetry 名称写入：`http.status_code` 写为 `http.response.status_code`，`db.type` 写为 `db.system.name`。
- **尚未读取：** 进程、容器、网络数据和性能剖析数据。请像上面那样在 `datadog.yaml` 中把它们关闭。Agent 的 APM 统计会被接受但不保留：OneUptime 会根据 span 自行计算。

Datadog 的 HTTP API 客户端（向 `/api/v2/logs` 发送 POST 的日志库、发送序列的脚本）也可以带上 `DD-API-KEY` 请求头，发送到同一个端点。

### 不经过 Agent

dd-trace-go 可以自己把追踪发送到 OneUptime，只需把你的摄取密钥作为它的 Agent URL 的密码：

```bash
DD_TRACE_AGENT_URL=https://oneuptime:YOUR_TELEMETRY_KEY@oneuptime.com/telemetry/datadog
```

Python 和 Node.js 的追踪器会去掉 URL 中的路径和密码，因此请通过 Agent 发送它们的追踪。

## Sentry SDK

在你设置 Sentry 的地方替换 DSN。其余的 Sentry 代码保持不变：

```javascript
Sentry.init({
  dsn: "https://YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS@oneuptime.com/telemetry/sentry/1",
  release: "checkout@1.4.2",
  environment: "production",
});
```

```python
sentry_sdk.init(
    dsn="https://YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS@oneuptime.com/telemetry/sentry/1",
    release="checkout@1.4.2",
    environment="production",
)
```

DSN 末尾的 `1` 是 Sentry SDK 所要求的，不会被读取。浏览器应用的 DSN 是公开的，所以那里请使用一个 **浏览器** 摄取密钥，并在其中设置你网站的来源。这样它发送的所有内容都会作为该浏览器应用的 RUM 遥测存储，绝不会作为后端服务存储。

### 信封会变成什么

- **错误** 会出现在“异常”中，带有它们的堆栈追踪和导致它们的异常，并像其他异常一样被分组。每个错误都是其追踪上的一个 span，位于当时处于活动状态的 span 之下。
- **事务** 及其 span 会出现在“追踪”中。
- **Sentry 日志** 以及用 `capture_message` 捕获的消息会出现在“日志”中。
- **cron check-in** 会出现在“日志”中，每个 check-in 一条记录，监控的 slug 在 `sentry.monitor.slug` 中，状态在 `sentry.check_in.status` 中。失败、超时或错过的 check-in 以 Error 级别记录。若要在任务失败或没有运行时得知，请针对它的 slug 创建[日志监控](/docs/monitor/logs-monitor)。
- **用户反馈** 来自 Sentry 的反馈小部件或 `capture_user_feedback`，会出现在“日志”中，位于发送它的追踪里。它的 `sentry.feedback.associated_event_id` 就是它所涉及错误的 `sentry.event_id`。
- **性能剖析数据** 无论来自事务还是持续性能剖析，都会作为挂钟时间（wall time）剖析出现在“性能剖析”中，并关联到其事务的追踪。Android 的性能剖析数据尚未读取。
- **服务** 取 `service` 标签，否则取发布版本名称中 `@` 之前的部分：`checkout@1.4.2` 即 `checkout`。发布版本即服务版本，环境也会保留。
- **不保留：** 会话、回放和附件。SDK 仍会发送它们；OneUptime 接受后将其丢弃。

## 限制与摄取预算

- **请求大小**：OneUptime 的入口在 `/telemetry` 下接受最大 4 MB 的请求，无论由哪个客户端发送，每个正文解压后最多 50 MB。
- **请求中的记录**：一个请求的记录读取后，最多占用服务器 256 MB 内存，因此任何单个请求都无法耗尽服务器的内存。每个样本、日志、事件和 span 至少按 1 KB 计算，再加上它的文本和标签，包括它所属序列或日志流的标签。因此，包含大量小记录的请求，在解压后远未达到 50 MB 时就会被拒绝：最多约能容纳 260,000 条，标签越多，能容纳的越少。在 JSON 正文中，每个对象、数组和字符串（包括名称）按 256 字节计算；MessagePack 正文最多包含 1,000,000 个值。
- **以 `413` 拒绝的请求**：它超过了其中一个上限，请减少每个请求中的记录：在 Prometheus 和 Alloy 中调低 `queue_config` 的 `max_samples_per_send`，在发送日志的客户端中调低批次大小。默认值远低于这些上限：Prometheus 和 Alloy 每个请求发送 2,000 个样本，Promtail 和 Alloy 发送 1 MB 日志的批次。
- **摄取预算**：Prometheus remote write 和 Loki 在读取正文之前就会对照指标或日志预算进行检查，预算用完时以 `403` 拒绝。之后，每个请求都会像 OTLP 请求一样按存储的大小计入，也会计入团队或标签的预算。HEC 批次、Datadog 负载或 Sentry 信封可能携带多种信号，因此每种信号会在存储时计入它自己的预算，并在该预算用完时被丢弃：HEC 批次中的日志和指标事件以及 Sentry 信封中的每个条目都计入它们自己的信号——性能剖析数据计入性能剖析预算，check-in 和反馈计入日志预算——而不保留的附件、回放和会话不计入任何预算。

## 故障排除

### 每个请求都以 401 被拒绝

密钥没有出现在端点查找它的位置，或者它不是这个项目的密钥。对照[端点](#端点)表检查工具的凭据设置，并确认该密钥没有被关闭或过期。

### Sentry SDK 提示 DSN 无效

Sentry SDK 会拒绝密钥中带有连字符的 DSN。请把密钥写成不带连字符的 32 个十六进制字符。

### Datadog 指标能到达，但日志没有

检查 `logs_config.use_http` 是否为 `true`，以及 `logs_config.logs_dd_url` 是否为主机和端口，而不是 URL。未设置 `use_http` 时，Agent 会通过 TCP 发送日志。

### Datadog 日志没有关联到它的追踪

追踪器只把追踪 ID 的低 64 位写入了日志。请在追踪器上设置 `DD_TRACE_128_BIT_TRACEID_LOGGING_ENABLED=true`，让它写入完整的 ID。

### Prometheus 报告 415

发送方请求了 OneUptime 不读取的 remote write 协议。请发送 remote write 1.0 或 2.0。
