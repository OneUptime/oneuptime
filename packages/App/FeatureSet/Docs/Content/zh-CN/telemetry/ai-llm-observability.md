# AI / LLM 可观测性

阅读 AI 进行过的每一段对话，按当时的节奏重新播放，并在 AI 回答不佳时收到通知。OneUptime 完全基于标准 OpenTelemetry 构建这一切：只要你的应用发送遵循 **GenAI 语义约定** （`gen_ai.*`）的 span，你就能得到对话、警报、用量和成本，无需专有 SDK。

:::cards
- [三种接入方式](#三种接入方式): 你的应用、你的 AI 提供商账户和公司的 AI 工具。
- [开始设置](#五步完成设置): 五个步骤，从第一个 span 到被标记的回答。
- [重新播放对话](#阅读和重新播放对话): 按对方看到的样子、按当时的节奏阅读一段聊天。
- [接收警报](#ai-回答不佳时收到通知): 针对失败、被拒绝、被截断、被标记或过慢的回答的现成警报。
- [关注支出](#查看谁在花什么钱): 按人员、团队、模型和应用划分的成本，以及每日预算。
:::

## 工作原理

应用的 GenAI 插桩把对模型的每次调用导出为一个 OpenTelemetry span。span 到达时，OneUptime 读取它的 `gen_ai.*` 属性，检查回答是否有问题，为调用计价，并把它归入所属的对话。

```mermaid title="从应用的 AI 调用到 OneUptime"
flowchart TB
    app["应用的 GenAI<br/>插桩"] -->|"通过 OTLP 发送 span"| ingest["OneUptime 摄取"]
    ingest --> check["检查回答，<br/>为调用计价"]
    ingest --> group["找到调用<br/>所属的对话"]
    check --> tabs["对话、调用、用量、<br/>警报、预算"]
    group --> tabs
```

在 **可观测性** 下打开 **产品 → LLM 可观测性** 。这个产品有七个标签页：

| 标签页 | 显示内容 |
| --- | --- |
| **对话** | AI 进行过的每一段对话，需要关注的排在最前。列表上方显示：对话数、AI 回答数、需要关注的数量、成本和典型回答时间。 |
| **调用** | 每一次模型、嵌入、代理和工具调用。可按服务、提供商、模型、操作、人员、团队、对话或状态筛选；失败的调用会在其状态下方显示其错误。点击某次调用即可在追踪查看器中打开。 |
| **用量** | 某个时间范围内的调用、token 和成本，按员工、团队、模型、提供商或应用排名；在 **提供商账户** 下显示已连接账户的账单金额。 |
| **警报** | 针对 AI 回答不佳的现成警报，以及你的 AI / LLM 监视器。 |
| **预算** | 每日成本上限，以可设置警报的指标形式发布。 |
| **定价** | 为内置价目表中没有的模型设置你自己的价格。 |
| **连接** | 三种接入方式并排显示，每种方式开始工作时自动打勾。 |

在追踪查看器中，每次 AI 调用的 span 还有一个 **LLM** 标签页：提供商、模型、token、成本、请求参数，以及提示词和回答。

## 三种接入方式

三种方式都在 **产品 → LLM 可观测性 → 连接** 中。可以使用一种、两种或全部三种：所有内容都会进入相同的 **对话** 、 **用量** 、 **警报** 和 **预算** 。

| 接入方式 | 你会得到什么 | 方法 |
| --- | --- | --- |
| **你的应用** | 实时记录每次 AI 调用：对话、人员、提示词和回答、token、成本和错误 | 来自代码或网关的 OpenTelemetry，分五步完成 |
| **你的 AI 提供商账户** | 每个 OpenAI、Anthropic、Azure、Bedrock、Vertex AI 或 Cursor 账户每天或每小时的用量和成本 | 只需一个只读凭据，无需代码： [AI 提供商账户](/docs/telemetry/ai-provider-accounts) |
| **公司的 AI 工具** | 员工向 Claude Enterprise 或 Microsoft 365 Copilot 提的问题，按人员划分 | 只需一个只读凭据，无需代码： [公司的 AI 工具](/docs/telemetry/ai-company-tools) |

提供商账户和编程助手带来的是用量和成本，从不带来调用：它们填充的是 **用量** ，而 **对话** 和 **调用** 会一直为空，直到你的应用发送 AI 调用，或连接了公司的 AI 工具。[检查正在到达的内容](#检查正在到达的内容) 会说明哪种方式带来什么。

## 检查正在到达的内容

**连接** 顶部的 **设置检查** 会说明每种方式现在带来了什么， **重新检查** 会重新读取。 **对话** 或 **调用** 列表为空时，也会以同样的发现和下一步的按钮开头。

| 发现的情况 | 该怎么做 |
| --- | --- |
| 没有应用发送过 AI 调用 | [发送你的 AI 调用](#发送你的-ai-调用)：已连接的提供商账户按天带来用量和成本，从不带来调用 |
| 应用调用了 AI 提供商的 API，但没有 GenAI 插桩记录 | 为该应用的语言添加一个：检查发现了该应用发往 `api.openai.com`、`*.openai.azure.com`、`*.services.ai.azure.com` 或其他 AI 提供商 API 的 HTTP 客户端 span |
| 调用到达了，但没有提示词或回答 | 在 span 上或以日志事件 [记录说了什么](#记录说了什么) |
| 提示词和回答以日志事件到达 | 无需操作：对话会读取它们，能读取该应用日志的人也能在 **日志** 页面上读到它们 |
| 调用刚好在时间范围之外 | 列表会提供包含最新一次调用的时间范围 |
| 提供商账户读不到用量 | 它的那一行会写出最后一次有用量的日期，或首次读取的日期；找不到资源的 Azure 连接需要在资源所在位置拥有 Monitoring Reader |

## 开始之前

- 一个你可以在其中创建遥测摄取密钥的 OneUptime 项目。
- 一个调用模型的应用，以及适用于其语言的 GenAI 插桩： **OpenLLMetry** （Traceloop）、 **OpenInference** （Arize）、 **Vercel AI SDK** ，或适用于 OpenAI、Anthropic 和 Gemini 的 OpenTelemetry 插桩。

> [!TIP]
> 经过 LiteLLM 或 Portkey 等网关的模型流量，可以从网关导出，而不必从每个应用导出：请参阅 [AI 网关](/docs/telemetry/ai-gateways)。关于工程师使用的编程助手，请参阅 [AI 编程助手](/docs/telemetry/ai-coding-assistants)。

## 五步完成设置

只需第一步就能看到调用。之后的每一步都会让你看到更多。

:::steps
### 发送你的 AI 调用

在 **连接** 的 **你的应用** 中选择或创建一个摄取密钥，然后复制适合你语言的代码片段，其中已经填好你的端点和密钥。或者在 **项目设置 → 遥测与 APM → 摄取密钥** 下创建一个摄取密钥（ [OpenTelemetry 快速入门](/docs/telemetry/open-telemetry#创建摄取密钥) 会逐步介绍），然后把你的插桩指向 OneUptime：

:::tabs
@tab Python
```bash
pip install traceloop-sdk opentelemetry-exporter-otlp
```

```python
from traceloop.sdk import Traceloop

Traceloop.init(
    app_name="my-ai-agent",
    api_endpoint="https://oneuptime.com/otlp",
    headers={"x-oneuptime-token": "YOUR_INGESTION_TOKEN"},
)
# Your OpenAI, Anthropic and LangChain calls are now traced.
```
@tab Node.js
```bash
npm install @traceloop/node-server-sdk
```

```typescript
import * as traceloop from "@traceloop/node-server-sdk";

traceloop.initialize({
  appName: "my-ai-agent",
  baseUrl: "https://oneuptime.com/otlp",
  headers: { "x-oneuptime-token": "YOUR_INGESTION_TOKEN" },
});
```
@tab .NET
```bash
dotnet add package OpenTelemetry.Extensions.Hosting
dotnet add package OpenTelemetry.Exporter.OpenTelemetryProtocol
```

```csharp
// Before any OpenAI or Azure OpenAI client is created:
AppContext.SetSwitch("OpenAI.Experimental.EnableOpenTelemetry", true);

builder.Services.AddOpenTelemetry()
    .WithTracing(tracing => tracing.AddSource("OpenAI.*").AddOtlpExporter())
    .WithMetrics(metrics => metrics.AddMeter("OpenAI.*").AddOtlpExporter());
```
@tab Java
```bash
curl -L -O https://github.com/open-telemetry/opentelemetry-java-instrumentation/releases/latest/download/opentelemetry-javaagent.jar
java -javaagent:opentelemetry-javaagent.jar -jar my-ai-agent.jar
```
@tab OpenTelemetry SDK
```bash
export OTEL_EXPORTER_OTLP_ENDPOINT="https://oneuptime.com/otlp"
export OTEL_EXPORTER_OTLP_HEADERS="x-oneuptime-token=YOUR_INGESTION_TOKEN"
export OTEL_EXPORTER_OTLP_PROTOCOL="http/protobuf"
export OTEL_SERVICE_NAME="my-ai-agent"
```
:::

它们都会以同样的方式追踪对 OpenAI、Azure OpenAI 和 Microsoft Foundry 的调用。在 .NET 和 Java 上，还要设置 OpenTelemetry SDK 标签页中的变量：OpenAI 和 Azure.AI.OpenAI 库在打开开关后会追踪其调用，Java 代理会追踪 OpenAI Java SDK。

自托管 OneUptime？请用 `https://YOUR-ONEUPTIME-HOST/otlp` 代替 `https://oneuptime.com/otlp`。调用一次模型，这次调用就会出现在 **调用** 中。

### 记录说了什么

只有当你的插桩记录了内容时，对话中才会显示人们问了什么、AI 答了什么。除非你设置 `TRACELOOP_TRACE_CONTENT=false`，OpenLLMetry 会记录提示词和回答。OpenTelemetry 插桩只有在你要求时才会记录：

```bash
export OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT=true
```

较新的 OpenTelemetry 插桩接受 `span_only`、`event_only` 或 `span_and_event`，而不是 `true`。即使没有记录内容，对话仍会显示其耗时、成本和问题。提示词可能包含敏感数据： [隐私与脱敏](#隐私与脱敏) 说明了如何在存储前将其屏蔽。

对话读取的是记录在调用的 span 上的内容，以及应用带着调用的追踪 ID 和 span ID 发送的日志事件。Python 的 OpenTelemetry 插桩用 `span_only` 把它记录在 span 上；JavaScript 和 Java 的插桩，以及设置为 `true` 或 `event_only` 的 Python 插桩，会把它作为日志事件发送，这些事件随应用的日志一起到达 OneUptime。Azure 的 AI Inference SDK 用 `AZURE_TRACING_GEN_AI_CONTENT_RECORDING_ENABLED=true` 把它记录在 span 上，Microsoft.Extensions.AI 用 `EnableSensitiveData`；.NET 的 OpenAI 库什么也不记录。

### 把调用归入对话

聊天应用每一轮调用一次模型。在每次 AI 调用上把 `gen_ai.conversation.id`（或 `session.id`）设为你的聊天 ID，每个聊天就会显示为一段对话，无论它用了多少次调用和多少个追踪。使用 OpenLLMetry 时，每个请求设置一次即可：

```python
from traceloop.sdk import Traceloop

Traceloop.set_association_properties({
    "session_id": chat.id,
    "user_email": user.email,
})
```

使用 Vercel AI SDK 时，把聊天 ID 作为 `experimental_telemetry: { metadata: { sessionId } }` 传入。没有对话 ID 的调用仍会显示，每次一个请求（一个追踪）。

### 说明是谁问的

在每次 AI 调用上设置 `user.id` 或 `user.email`（上面的关联属性会设置邮箱）。这样每段对话都会显示对方是谁，你可以按人员搜索列表， **用量** 标签页也会按员工对支出排名。 [员工和团队归属](/docs/telemetry/ai-coding-assistants#员工和团队归属) 列出了 OneUptime 读取的所有身份键。

### 标记不佳的回答

OneUptime 会在每个回答到达时检查它，并标记出了什么问题：

| 问题 | 含义 | 判断依据 |
| --- | --- | --- |
| 失败 | 调用以错误结束，因此没有回答 | span 状态 Error、`error.type`，或结束原因 `error` |
| 被拒绝 | AI 拒绝回答，或安全过滤器拦截了回答 | 因拒绝或安全原因结束（`content_filter`、`refusal`、`SAFETY` 等）、回答中的拒绝，或以英文固定拒绝语开头的回答 |
| 被截断 | 回答在 token 上限处停止 | 结束原因 `length`、`max_tokens` 或 `MAX_TOKENS` |
| 空 | 既没有文本也没有工具调用 | 记录的内容为空，或输出 token 为 0 |
| 被标记 | 你的应用发送的评估认为回答不佳 | `gen_ai.evaluation.result` 事件 |

前四种无需你做任何事。若要标记被你的护栏、评估或“踩”按钮否决的回答，请在 span 仍处于打开状态时，向回答的 span 添加一个 `gen_ai.evaluation.result` 事件，并把 `gen_ai.evaluation.score.label` 设为 `fail`：

```python
from opentelemetry import trace

trace.get_current_span().add_event(
    "gen_ai.evaluation.result",
    {
        "gen_ai.evaluation.name": "relevance",
        "gen_ai.evaluation.score.label": "fail",
        "gen_ai.evaluation.explanation": "The answer is about another product.",
    },
)
```

`incorrect`、`wrong`、`unhelpful`、`toxic`、`unsafe` 和 `hallucination` 等标签也算作失败。OneUptime 从不把你的对话发给另一个 AI 去评判：每项检查只读取调用本身携带的信息。
:::

## 阅读和重新播放对话

对话会像聊天应用显示历史记录那样整段打开：对方说的话在右边，AI 的回答在左边，附带模型、时间、token 和成本，工具调用夹在中间，出问题的地方会在发生处标出。回答下方的 **详情** 会显示它停止的原因、它的评估，以及指向追踪中该调用的链接。

底部的进度条会按对方经历的样子重新播放对话：

| 控件 | 作用 |
| --- | --- |
| **重新播放** | 从第一条消息开始，按当时的节奏播放对话。回答在路上时，“AI 正在回答…”会计时。点击任意消息的时间即可从那里开始播放。 |
| **跳过等待** | 默认开启：缩短任何超过 3 秒的静默。 |
| `1x` | 更改速度：1x、2x、4x 或 8x。 |
| **K** 、 **J** 或 **←** 、 **L** 或 **→** | 播放或暂停、后退一条消息、前进一条消息。 |

页面地址会保存播放停止时的消息（`?step=`），因此你分享的链接会在那个时刻打开。

## AI 回答不佳时收到通知

**警报** 标签页列出了大多数 AI 应用需要的警报。选择其中一个会打开已填好内容的 **创建监视器** ，保存前你可以修改任何内容：

| 警报 | 何时通知你 | 严重性 |
| --- | --- | --- |
| 回答出错 | 15 分钟内超过 5% 的回答失败、被拒绝、被截断、为空或被标记 | 警告 |
| AI 调用失败 | 5 分钟内超过 10% 的模型调用以错误结束 | Critical |
| AI 拒绝回答 | 30 分钟内超过 5% 的回答是拒绝 | 警告 |
| 回答被截断 | 30 分钟内有 3 个或更多回答在 token 上限处停止 | 警告 |
| 回答被标记 | 某项评估把回答标记为不佳 | 警告 |
| 回答缓慢 | 15 分钟内超过 10% 的回答耗时超过 30 秒 | 警告 |
| AI 停止回答 | AI 在 30 分钟内没有给出任何回答 | Critical |

基于回答比例的警报还会等到至少有 3 个不佳回答才触发，因此两个回答中有一个不佳不会呼叫任何人。Critical 警报会采用你项目中最严重的警报严重性，Warning 警报则采用下一级：在新项目中分别是 High 和 Low。

每个警报都是一个 **AI / LLM** 监视器。它的设置决定什么算作不佳回答（ **出现以下情况时将回答计为不佳** 、 **或耗时超过（秒）** ）、每次检查回看多远（ **时间窗口** ，默认 15 分钟）、监视哪些 **应用** ，以及在 **更多字段** 下监视哪个 **模型** 。 **预览** 会显示监视器此刻会统计到什么。它的条件比较三个数字： **不佳的 AI 回答 (%)** 、 **不佳的 AI 回答** 和 **AI 回答** 。

现成警报会触发一个能自行解决的警报，并在回答不佳期间把监视器显示为 **Degraded** 。它的事件已填好但处于关闭状态：如需呼叫某人，请将其开启。

## 查看谁在花什么钱

**用量** 标签页显示某个时间范围（除非你另选，否则为最近 7 天）内的调用、token 和成本，以及按五种细分之一列出的前 25 名表格： **员工** 、 **团队** 、 **模型** 、 **提供商** 和 **应用 / 服务** 。没有指明任何人的调用计入 **未归属** ，从不丢弃。 **AI 调用** 下方的错误率会打开 **调用** ，列出该时间范围内失败的调用，并将 **状态** 设为 **错误** 。

这些是 **你的 AI 调用** 。如果想查看已连接的 OpenAI、Anthropic、Azure、Bedrock、Vertex AI 和 Cursor 账户的账单金额，请改选 **提供商账户** ：参见 [AI 提供商账户](/docs/telemetry/ai-provider-accounts#查看用量)。两者永远不会相加。

人员和团队来自调用上的身份属性：请参阅 [员工和团队归属](/docs/telemetry/ai-coding-assistants#员工和团队归属)。

### 每个服务按其发送的数据计数

AI 用量以两种形式到达。GenAI span 是 AI 调用：每次调用一个，带有其模型、token 和成本。GenAI 指标是用量指标：token 和成本的计数器，大多数编程助手发送它们来代替 span，一些插桩则为同样的调用在 span 之外一并发送。把两者相加会让这些调用被计算两次，因此 OneUptime 对每个服务只按其中一种来计数：当其 AI 调用报告 token 时，从 AI 调用计数其 token，否则从其用量指标计数；成本也以同样的方式单独决定。这样，只发送指标的编程助手会与发送 span 的应用一起在同一个项目中计数，而同时发送两者的应用只计一次。

```mermaid title="服务的 token 或成本从何而来"
flowchart TB
    spans{"它的 AI 调用<br/>报告了吗？"}
    spans -->|"是"| fromSpans["按 AI 调用<br/>计数"]
    spans -->|"否"| metrics{"它的用量指标<br/>报告了吗？"}
    metrics -->|"是"| fromMetrics["按用量指标<br/>计数"]
    metrics -->|"否"| nothing["没有可<br/>计数的内容"]
```

| 位置 | 来自 AI 调用 | 来自用量指标 |
| --- | --- | --- |
| 输入和输出 token | 每次模型调用的 token，只计一次 | 某个服务的 token，当其 AI 调用没有报告任何 token 时 |
| 成本（USD） | 每次模型调用的成本，只计一次 | 某个服务的成本，当其 AI 调用没有报告任何成本时，Codex 以微美元计的成本会换算为 USD |
| AI 调用 | 每次 AI 调用，与 **调用** 列出的一致 | 从不：指标不计任何调用 |
| **员工** 、 **团队** 、 **模型** 、 **提供商** 、 **应用 / 服务** 表 | 每一行的调用、token 和成本 | 按指标计数的服务的 token 和成本，归入其数据点指明的人员、团队、模型或提供商 |
| 对话 | 由 AI 调用构建 | 从不 |

在每个数字下方，用量标签页会说明它的来源： **来自 AI 调用** 、 **来自用量指标** ，或者在一些服务发送调用、另一些服务发送指标时显示 **来自 AI 调用和用量指标** 。按用量指标计数的表格行会在其名称下方注明，当它没有 AI 调用时，其调用单元格显示 `—`，因为指标没有逐次调用的细节；表格的标题会列出按用量指标计数的服务， **应用 / 服务** 表除外，因为它的行本身就是服务。不指明任何服务的用量指标会计入 **未知服务** ，它和其他服务一样算作一个服务。如果你的角色可以读取追踪但不能读取指标，用量指标会被排除，表格会注明这一点。

每次模型调用只计一次。代理运行，或者框架包在 SDK 自身 span 外面的 span，常常会重复其内部调用的 token 和成本：只要其内部的某个调用报告了 token 或成本，该 span 的 token 或成本就不计入；而当其内部没有任何调用报告时，代理运行会保留自己的数字。预算和 **对话** 列表也以同样的方式计数，而 **调用** 会列出每个 span 及其自身的数字。

token 或成本指标是计数器。delta 计数器的数据点会相加；累积计数器（OpenTelemetry SDK 的默认方式）按时间范围内增长了多少来计数，每个序列单独计算，因此每分钟导出一次的累计值只会计一次，而数值下降会被视为从 0 重新开始，就像 Prometheus 的 `increase()` 那样。预算也以同样的方式计算 GenAI 指标。

## 一次调用的成本

插桩报告的成本（`gen_ai.usage.cost`）会原样使用，即使它为 0。没有报告时，OneUptime 会在 span 到达时，根据 token 数量和内置价目表估算成本，价目表涵盖 OpenAI、Anthropic、Google Gemini、Mistral、DeepSeek、xAI、Cohere、Amazon Nova 和 Meta Llama 的常用模型。先按实际响应的模型定价，再按请求的模型定价。

每个模型都按自己的费率定价，不论其 ID 是什么形式：`gpt-4o-2024-08-06` 是 GPT-4o，而 `claude-opus-4-5-20251101`、`us.anthropic.claude-opus-4-5-20251101-v1:0`、`claude-opus-4-5@20251101` 和 `anthropic/claude-opus-4.5` 都是 Claude Opus 4.5。较新的版本绝不会沿用较旧模型的价格：价目表不认识的模型绝不会被猜测，在你为它定价之前，其成本保持为 0。

span 报告为从提供商的提示缓存读取或写入其中的 token，按提供商的缓存费率计价，写入按 5 分钟的费率计价；对长提示收取更高费用的模型（例如超过 100,000 token 的 Claude Haiku 5.5）按提示的长度计价。估算使用标价：不计批处理折扣、快速模式和区域加价。

若要自行为模型定价（协商费率、微调模型或你自托管的模型），请在 **定价** 标签页的 **自定义 LLM 定价** 中添加： **模型前缀** 、 **输入价格（每 100 万 token 美元）** 和 **输出价格（每 100 万 token 美元）** 。在你的价格和内置价目表之间，匹配最长前缀的胜出；长度相同时，你的价格胜出。你的价格适用于每个输入 token，无论是否来自缓存。价格适用于保存后几秒钟起到达的调用；已存储的调用保留原有成本。

## 每日成本预算

预算按 UTC 日以 USD 跟踪一天的支出。OneUptime 每 15 分钟汇总当天的 AI 支出（每个服务来自其 AI 调用，或在其调用没有报告成本时来自其成本指标），显示在预算上，并发布两个指标。 **支出统计来源** 为 **提供商账户** 的预算则改为统计已连接账户的账单金额：参见 [AI 提供商账户](/docs/telemetry/ai-provider-accounts#预算和警报)。

| 指标 | 含义 |
| --- | --- |
| `oneuptime.llm.budget.spend.usd` | 当天到目前为止的支出，单位为 USD |
| `oneuptime.llm.budget.percent.used` | 支出占每日上限的百分比 |

两者都携带 `oneuptime.llm.budget.id` 和 `oneuptime.llm.budget.name`，以及预算的范围（如果有）。

:::steps
### 创建预算

在 **预算** 标签页上，点击 **创建LLM Cost Budget** 。为它设置名称和 **每日预算（美元）** ，范围留空表示整个项目，或者选择 **服务（可选）** 、 **LLM 提供商（可选）** 或 **LLM 模型（可选）** 。多个预算可以监视不同的范围。

### 为它设置警报

在 `oneuptime.llm.budget.percent.used` 上创建一个 [指标监控](/docs/monitor/metrics-monitor)，并按 `oneuptime.llm.budget.id` 筛选（重命名预算时名称会变）。添加一个触发警告的条件 `>= 80`，以及一个触发严重警报的条件 `>= 100`。

### 扩大窗口

把监视器的滚动窗口设为 30 分钟。预算每 15 分钟发布一个点，因此默认的 1 分钟窗口在两个点之间找不到任何东西。
:::

预算警报还可以运行一个工作流来阻止失控的代理：请参阅 [AI 代理熔断器](/docs/telemetry/ai-agent-circuit-breaker)。

## 仪表盘和指标警报

`gen_ai.client.token.usage` 和 `gen_ai.client.operation.duration` 等 GenAI 指标会作为普通的 OpenTelemetry 指标到达。你可以在 [仪表盘](/docs/dashboards/index) 上绘制它们，或用 [指标监控](/docs/monitor/metrics-monitor) 为它们设置警报，例如当按模型分组的 `gen_ai.client.operation.duration` 的 p95 超过阈值时。

## 隐私与脱敏

AI 调用以追踪 span 的形式存储，因此追踪的 **清理规则** 和 **丢弃过滤器** 也适用于它们：在存储之前屏蔽某个属性或丢弃某个 span。两者都在 **追踪 → 设置** 下。员工邮箱列会与其来源属性一起被清理，因此屏蔽邮箱的规则也会覆盖这一列。

被清除规则隐藏的人员从不以个人身份显示。若规则隐藏了调用的邮箱但保留了完整的 ID， **对话** 和 **调用** 会显示该调用的 ID；若规则隐藏了调用的所有名称，无论规则是脱敏、掩码还是哈希处理，都会显示 **已被清除规则隐藏** 。 **调用** 也以同样的方式显示被规则隐藏的团队。

以日志事件发送的提示词和回答以日志的形式存储，因此适用于它们的是日志的 **清理规则** 和 **丢弃过滤器**，两者都在 **日志 → 设置** 下：在追踪中屏蔽邮箱的规则不会屏蔽日志事件中的邮箱。对话只向也能读取该应用日志的人显示它们，这些人也能在 **日志** 页面上找到它们。

无论哪种情况，规则都会读取列表或结构化值中的每一段文本（例如插桩以列表而不是 JSON 文本发送的消息），并保留值的形状：提示词中的邮箱地址无论位于何处都会被屏蔽。参见 [清理敏感数据](/docs/telemetry/drop-filters-and-scrub-rules#清理敏感数据)。

读取对话所需的权限与追踪相同：能读取项目追踪的人才能读取其对话，其他人都不能。公司 AI 工具的对话是例外：除非其连接另有设置，否则只有项目所有者和项目管理员可以阅读（ [公司的 AI 工具](/docs/telemetry/ai-company-tools#隐私) ）。

## OneUptime 读取的属性

OneUptime 读取 OpenTelemetry GenAI 约定，以及 OpenLLMetry、OpenInference、Vercel AI SDK 和 LiteLLM 使用的写法，因此常用的库可以直接使用。对每个值，span 上出现的第一个键胜出：

| 值 | 键（按尝试顺序） |
| --- | --- |
| 提供商 | `gen_ai.system`、`gen_ai.provider.name`、`llm.system`、`llm.provider` |
| 操作 | `gen_ai.operation.name`、`llm.request.type`、`openinference.span.kind` |
| 请求的模型 | `gen_ai.request.model`、`llm.model_name`、`llm.request.model` |
| 响应的模型 | `gen_ai.response.model`、`llm.response.model` |
| 输入 token | `gen_ai.usage.input_tokens`、`gen_ai.usage.prompt_tokens`、`llm.token_count.prompt`、`llm.usage.prompt_tokens` |
| 输出 token | `gen_ai.usage.output_tokens`、`gen_ai.usage.completion_tokens`、`llm.token_count.completion`、`llm.usage.completion_tokens` |
| 总 token | `gen_ai.usage.total_tokens`、`llm.token_count.total`、`llm.usage.total_tokens` |
| 缓存读取 token | `gen_ai.usage.cache_read.input_tokens`、`gen_ai.usage.cache_read_input_tokens`、`llm.token_count.prompt_details.cache_read` |
| 缓存写入 token | `gen_ai.usage.cache_write.input_tokens`、`gen_ai.usage.cache_creation.input_tokens`、`gen_ai.usage.cache_creation_input_tokens`、`llm.token_count.prompt_details.cache_write` |
| 成本（USD） | `gen_ai.usage.cost`、`gen_ai.usage.cost_usd`、`gen_ai.usage.total_cost`、`llm.usage.total_cost`、`gen_ai.cost.total_cost`、`litellm.cost.total` |
| 对话 | `gen_ai.conversation.id`、`session.id`、`langfuse.session.id`、`traceloop.association.properties.session_id`、`ai.telemetry.metadata.sessionId` |
| 代理 | `gen_ai.agent.name`、`agent.name` |
| 工具 | `gen_ai.tool.name`、`tool.name`、`ai.toolCall.name` |
| 结束原因 | `gen_ai.response.finish_reasons`、`gen_ai.response.finish_reason`、`llm.response.finish_reason`、`ai.response.finishReason` |
| 错误 | `error.type` |

当 span 用其中一个键写明了提供商、模型、操作、代理或工具，或带有任何以 `gen_ai.`、`llm.`、`openinference.` 或 `traceloop.` 开头的属性时，它就算作一次 AI 调用。只有 `session.id` 或 `error.type` 并不算，因为普通的 span 也带有它们。没有报告总数时，总 token 为输入加输出。`gen_ai.usage.total_tokens` 和 `gen_ai.usage.cost` 这两个键不属于约定，约定对两者都没有定义；OneUptime 读取它们是因为常见的插桩会发送它们。

提供商会以约定中的名称保存，无论传来的是哪种写法：`az.ai.openai` 和 `azure_openai` 存为 `azure.ai.openai`，`az.ai.inference` 存为 `azure.ai.inference`，`OpenAI` 存为 `openai`。OpenAI SDK 命名为 `openai`、但发往 Azure OpenAI 或 Microsoft Foundry 端点的调用，会根据其 `server.address` 或 OpenLLMetry 的 `gen_ai.openai.api_base` 存为 `azure.ai.openai`。 **调用** 按名称显示提供商，Azure 部署的调用会显示它请求的部署，并在下方显示处理该调用并为其定价的模型。

按照约定的计法，输入 token 也包括缓存 token：如果 span 的缓存计数大于其输入计数，说明输入计数没有包括它们，OneUptime 会把它们加上。Claude Code 的测试版追踪不发送 `gen_ai.usage.*` 键：在指明模型的 span 上，OneUptime 读取其 `input_tokens`、`output_tokens`、`cache_read_tokens` 和 `cache_creation_tokens`，并把两个缓存计数加到不包括它们的 `input_tokens` 上。

身份键（谁发起了调用，以及其团队）列在 [员工和团队归属](/docs/telemetry/ai-coding-assistants#员工和团队归属) 中。

### 提示词和回答从哪里读取

对话视图按以下顺序读取一次调用的消息：

- `gen_ai.client.inference.operation.details` 事件；
- `gen_ai.input.messages`、`gen_ai.output.messages` 和 `gen_ai.system_instructions` 属性；
- 旧的按角色划分的事件：`gen_ai.system.message`、`gen_ai.user.message`、`gen_ai.assistant.message`、`gen_ai.tool.message` 和 `gen_ai.choice`，当 Azure 的 AI Inference SDK 或 Semantic Kernel 发送它们时，消息位于 `gen_ai.event.content` 中；
- 带索引的属性：OpenLLMetry 的 `gen_ai.prompt.N.content` 和 `gen_ai.completion.N.content`，OpenInference 的 `llm.input_messages.N.message.content` 和 `llm.output_messages.N.message.content`；
- `gen_ai.prompt`、`gen_ai.completion`、`ai.prompt.messages`、`ai.response.text`、`input.value` 和 `output.value` 中的消息数组。

当调用的 span 中没有提示词或没有回答时，会从带有该调用的追踪 ID 和 span ID 的日志记录中读取：同样的事件，通过日志信号发送，名称位于记录的 `event.name` 属性或其事件名称字段中。带有追踪 ID 但没有 span ID 的记录归入该追踪唯一的模型调用，或归入发送它时正在进行的调用；如果这不是唯一一次调用，则不予采用。span 记录的内容优先，因此两种方式都记录了的调用，每条消息只显示一次。

`gen_ai.output.messages` 中没有说明为何结束的模型消息，是同一条回答的片段，会显示为一条回答。当客户端截断了提示词或回答时（例如 Gemini CLI 会在 10,000 个字符之后截断），对话会显示截断之前的消息，并说明其余内容缺失。

## 故障排除

:::details 已连接提供商账户，但对话和调用为空
提供商账户按天带来它的用量和成本，从不带来调用或对话：这些来自你的应用。 **连接** 上的 **设置检查** 会说明是否有应用在发送 AI 调用；请按照 [发送你的 AI 调用](#发送你的-ai-调用) 的说明发送。
:::

:::details 调用已到达，但没有任何对话显示文本
你的插桩没有记录内容，或者它以日志事件发送内容，而应用的日志没有到达 OneUptime。请按 [记录说了什么](#记录说了什么) 中的说明开启，并把日志和追踪一起发送；在那之前的调用仍然没有文本。
:::

:::details 一个聊天的每次调用都显示为单独的对话
这些调用没有对话 ID。请按 [把调用归入对话](#把调用归入对话) 中的说明，在聊天的每次调用上设置 `gen_ai.conversation.id` 或 `session.id`。
:::

:::details 调用显示了 token，但成本为 $0
模型不在内置价目表中，或者 span 没有指明模型。请在 **定价** 标签页上添加该模型的价格；此后到达的调用会被定价。Azure OpenAI 调用按处理它的模型 `gen_ai.response.model` 定价：如果 span 没有指明模型，请为部署名称定价。
:::

:::details 用量标签页显示“来自用量指标”，调用显示 `—`
这些数字来自只发送指标、不发送 GenAI span 的服务，例如编程助手。指标携带成本和 token，但没有逐次调用的细节，因此调用单元格保持为空。请参阅 [每个服务按其发送的数据计数](#每个服务按其发送的数据计数)。
:::

:::details 用量标签页上的成本低于调用中各项成本的总和
有些 span 会重复其内部调用的 token 和成本，例如代理运行，或者框架包在 SDK 自身 span 外面的 span。 **调用** 会列出每个 span 及其自身的数字，而用量标签页、预算和 **对话** 列表对每次模型调用只计一次。
:::

:::details 预算监视器在两种状态之间来回切换
监视器的滚动窗口短于 15 分钟，因此有时找不到任何点。请把它设为 30 分钟。
:::

## 后续步骤

:::cards
- [AI 提供商账户](/docs/telemetry/ai-provider-accounts): 无需代码，查看你的 OpenAI、Anthropic、Azure、Bedrock、Vertex AI 和 Cursor 账户的用量和成本。
- [公司的 AI 工具](/docs/telemetry/ai-company-tools): 你的员工向 Claude Enterprise 和 Microsoft 365 Copilot 提了什么问题。
- [AI 编程助手](/docs/telemetry/ai-coding-assistants): Claude Code、Cursor、Codex、Gemini CLI 和 Copilot 按工程师划分的支出。
- [AI 网关](/docs/telemetry/ai-gateways): 通过一个 LiteLLM 或 Portkey 网关追踪每个应用的模型调用。
- [AI 代理熔断器](/docs/telemetry/ai-agent-circuit-breaker): 预算警报触发时阻止失控的代理。
- [OpenTelemetry](/docs/telemetry/open-telemetry): 每种信号的端点、摄取密钥和限制。
:::
