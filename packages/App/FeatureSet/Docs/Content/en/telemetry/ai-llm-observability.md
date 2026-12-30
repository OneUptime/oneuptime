# AI / LLM Observability

Read every conversation your AI had, replay it the way it happened, and get told when it answers badly. OneUptime builds all of it from standard OpenTelemetry: if your app sends spans with the **GenAI semantic conventions** (`gen_ai.*`), you get conversations, alerts, usage and cost, with no proprietary SDK.

:::cards
- [Three ways in](#three-ways-in): Your apps, your AI provider accounts and your company's AI tools.
- [Set it up](#set-it-up-in-five-steps): Five steps, from the first span to flagged answers.
- [Replay a conversation](#read-and-replay-a-conversation): Read a chat as the person saw it, at the pace it happened.
- [Get alerted](#get-told-when-the-ai-answers-badly): Ready-made alerts for answers that fail, get refused, cut off, flagged or slow.
- [Watch the spend](#see-who-spends-what): Cost by person, team, model and app, with daily budgets.
:::

## How it works

Your app's GenAI instrumentation exports each call to the model as an OpenTelemetry span. As the span arrives, OneUptime reads its `gen_ai.*` attributes, checks the answer for problems, prices the call and files it under its conversation.

```mermaid title="From your app's AI calls to OneUptime"
flowchart TB
    app["Your app's GenAI<br/>instrumentation"] -->|"Spans over OTLP"| ingest["OneUptime ingest"]
    ingest --> check["Checks the answer,<br/>prices the call"]
    ingest --> group["Finds the call's<br/>conversation"]
    check --> tabs["Conversations, Calls,<br/>Usage, Alerts, Budgets"]
    group --> tabs
```

Open **Products → LLM Observability**, under **Observability**. The product has seven tabs:

| Tab | What it shows |
| --- | --- |
| **Conversations** | Every conversation your AI had, the ones that need attention first. Above the list: conversations, AI answers, how many need attention, cost and the typical answer time. |
| **Calls** | Every model, embedding, agent and tool call. Filter by service, provider, model, operation, person, team, conversation or status; a call that failed says its error under its status. Click a call to open it in the trace viewer. |
| **Usage** | Calls, tokens and cost for a time range, ranked by employee, team, model, provider or app; under **Provider accounts**, what your connected accounts were billed. |
| **Alerts** | Ready-made alerts for when the AI answers badly, and your AI / LLM monitors. |
| **Budgets** | Daily cost limits, published as metrics you can alert on. |
| **Pricing** | Your own prices for models the built-in price list does not know. |
| **Connect** | The three ways in, side by side, each ticked once it starts working. |

In the trace viewer, the span of each AI call also has an **LLM** tab: provider, model, tokens, cost, request parameters, and the prompt and the answer.

## Three ways in

All three are under **Products → LLM Observability → Connect**. Use one, two or all of them: everything lands in the same **Conversations**, **Usage**, **Alerts** and **Budgets**.

| Way in | What you get | How |
| --- | --- | --- |
| **Your apps** | Every AI call as it happens: the conversation, the person, the prompt and the answer, tokens, cost and errors | OpenTelemetry from your code or a gateway, in five steps |
| **Your AI provider accounts** | What each OpenAI, Anthropic, Azure, Bedrock, Vertex AI or Cursor account used and cost, by day or by hour | A read-only credential and no code: [AI Provider Accounts](/docs/telemetry/ai-provider-accounts) |
| **Your company's AI tools** | What your people ask Claude Enterprise or Microsoft 365 Copilot, by person | A read-only credential and no code: [Company AI Tools](/docs/telemetry/ai-company-tools) |

Provider accounts and coding assistants bring usage and cost, never a call: they fill **Usage**, and **Conversations** and **Calls** stay empty until your apps send their AI calls or a company AI tool is connected. [Check what is arriving](#check-what-is-arriving) shows which way brings what.

## Check what is arriving

The **Setup check** at the top of **Connect** says what each way in is bringing right now, and **Check again** reads it again. An empty **Conversations** or **Calls** list leads with the same finding, and a button for what to do next.

| What it finds | What to do |
| --- | --- |
| No app has sent an AI call | [Send your AI calls](#send-your-ai-calls): connected provider accounts bring usage and cost by day, never a call |
| An app calls an AI provider's API, and no GenAI instrumentation records it | Add one for the app's language: the check found the app's HTTP client spans to `api.openai.com`, `*.openai.azure.com`, `*.services.ai.azure.com` or another AI provider's API |
| Calls arrive without prompts or answers | [Record what was said](#record-what-was-said), on the spans or as log events |
| Prompts and answers arrive as log events | Nothing: conversations read them, and whoever can read the app's logs can read them on the **Logs** page too |
| The calls are just outside the time range | The list offers the range that holds the newest one |
| A provider account reads no usage | Its line says the last day with usage, or the first day read; an Azure connection that finds no resource needs Monitoring Reader where the resources are |

## Before you begin

- A OneUptime project where you can create a telemetry ingestion key.
- An app that calls a model, and a GenAI instrumentation for its language: **OpenLLMetry** (Traceloop), **OpenInference** (Arize), the **Vercel AI SDK**, or the OpenTelemetry instrumentations for OpenAI, Anthropic and Gemini.

> [!TIP]
> Model traffic that goes through a gateway such as LiteLLM or Portkey can be exported from the gateway instead of from every app: see [AI Gateways](/docs/telemetry/ai-gateways). For the coding assistants your engineers run, see [AI Coding Assistants](/docs/telemetry/ai-coding-assistants).

## Set it up in five steps

The first step is all you need to see calls. Each step after it shows more.

:::steps
### Send your AI calls

Under **Your apps** on **Connect**, pick an ingestion key or create one, and copy the snippet for your language with your endpoint and key in it. Or create a key under **Project Settings → Telemetry & APM → Ingestion Keys** (the [OpenTelemetry quickstart](/docs/telemetry/open-telemetry#create-an-ingestion-key) walks through it), and point your instrumentation at OneUptime:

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

Each of them traces calls to OpenAI, Azure OpenAI and Microsoft Foundry alike. On .NET and Java, set the variables of the OpenTelemetry SDK tab too: the OpenAI and Azure.AI.OpenAI libraries trace their calls once their switch is on, and the Java agent traces the OpenAI Java SDK.

Self-hosting OneUptime? Use `https://YOUR-ONEUPTIME-HOST/otlp` instead of `https://oneuptime.com/otlp`. Call your model once, and the call shows under **Calls**.

### Record what was said

A conversation shows what people asked and what the AI answered only when your instrumentation records it. OpenLLMetry records prompts and answers unless you set `TRACELOOP_TRACE_CONTENT=false`. The OpenTelemetry instrumentations record them only when you ask:

```bash
export OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT=true
```

Newer OpenTelemetry instrumentations take `span_only`, `event_only` or `span_and_event` instead of `true`. Without recorded content, a conversation still shows its timing, cost and problems. Prompts can carry sensitive data: [Privacy and redaction](#privacy-and-redaction) shows how to mask it before it is stored.

Conversations read what is recorded on the call's span, and the log events the app sends with the call's trace and span id. Python's OpenTelemetry instrumentation records it on the span with `span_only`; the JavaScript and Java instrumentations, and Python's with `true` or `event_only`, send it as log events, which reach OneUptime with the app's logs. Azure's AI Inference SDK records it on the span with `AZURE_TRACING_GEN_AI_CONTENT_RECORDING_ENABLED=true`, Microsoft.Extensions.AI with `EnableSensitiveData`; the OpenAI .NET library records none.

### Group calls into conversations

A chat app makes one model call per turn. Set `gen_ai.conversation.id` (or `session.id`) to your chat's id on every AI call, and each chat shows as one conversation, however many calls and traces it took. With OpenLLMetry, set it once per request:

```python
from traceloop.sdk import Traceloop

Traceloop.set_association_properties({
    "session_id": chat.id,
    "user_email": user.email,
})
```

With the Vercel AI SDK, pass the chat's id as `experimental_telemetry: { metadata: { sessionId } }`. Calls without a conversation id still show, one request (one trace) at a time.

### Say who asked

Set `user.id` or `user.email` on every AI call (the association property above sets the email). Each conversation then shows who it was with, you can search the list by person, and the **Usage** tab ranks spend by employee. [Employee and team attribution](/docs/telemetry/ai-coding-assistants#employee-and-team-attribution) lists every identity key OneUptime reads.

### Flag bad answers

OneUptime checks every answer as it arrives and marks what went wrong with it:

| Problem | What it means | Found from |
| --- | --- | --- |
| Failed | The call ended in an error, so no answer arrived | Span status Error, `error.type`, or a finish reason of `error` |
| Refused | The AI declined, or a safety filter blocked the answer | A refusal or safety finish reason (`content_filter`, `refusal`, `SAFETY` and the like), a refusal in the answer, or an answer that opens with a stock English refusal |
| Cut off | The answer stopped at the token limit | A finish reason of `length`, `max_tokens` or `MAX_TOKENS` |
| Empty | No text and no tool call | Recorded content that holds nothing, or 0 output tokens |
| Flagged | An evaluation your app sent said the answer was bad | A `gen_ai.evaluation.result` event |

The first four need nothing from you. To flag an answer your guardrail, your eval or a thumbs-down button rejects, add a `gen_ai.evaluation.result` event to the answer's span, while the span is open, with `gen_ai.evaluation.score.label` set to `fail`:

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

Labels such as `incorrect`, `wrong`, `unhelpful`, `toxic`, `unsafe` and `hallucination` count as failing too. OneUptime never sends your conversations to another AI to judge them: every check reads only what the call itself carries.
:::

## Read and replay a conversation

A conversation opens whole, the way a chat app shows its history: what the person said on the right, the AI's answers on the left with their model, time, tokens and cost, tool calls in between, and what went wrong marked where it happened. **Details** under an answer shows why it stopped, its evaluations, and a link to the call in Traces.

The bar at the bottom replays the conversation the way the person lived it:

| Control | What it does |
| --- | --- |
| **Replay** | Plays the conversation from the first message, at the pace it happened. "AI is answering…" counts up while an answer is on its way. Click the time of any message to replay from there. |
| **Skip waiting** | On by default: shortens any silence longer than 3 seconds. |
| `1x` | Changes the speed: 1x, 2x, 4x or 8x. |
| **K**, **J** or **←**, **L** or **→** | Play or pause, go back a message, go forward a message. |

The page's address keeps the message a replay stopped at (`?step=`), so a link you share opens on that moment.

## Get told when the AI answers badly

The **Alerts** tab lists the alerts most AI apps want. Picking one opens **Create Monitor** filled in, and you can change anything before you save:

| Alert | When it tells you | Severity |
| --- | --- | --- |
| Answers go wrong | More than 5% of answers in 15 minutes fail, are refused, cut off, empty or flagged | Warning |
| AI calls fail | More than 10% of the calls to the model in 5 minutes end in an error | Critical |
| The AI refuses to answer | More than 5% of answers in 30 minutes are refusals | Warning |
| Answers are cut off | 3 or more answers in 30 minutes stop at the token limit | Warning |
| Answers are flagged | An evaluation marks an answer as bad | Warning |
| Answers are slow | More than 10% of answers in 15 minutes take longer than 30 seconds | Warning |
| The AI stops answering | The AI gives no answers for 30 minutes | Critical |

The alerts on a share of answers also wait for at least 3 bad answers, so one bad answer out of two pages nobody. A Critical alert takes your project's most severe alert severity and a Warning alert the next one: High and Low in a new project.

Each alert is an **AI / LLM** monitor. Its settings say what counts as a bad answer (**Count an answer as bad when it**, **Or takes longer than (seconds)**), how far back each check looks (**Time window**, 15 minutes by default), which **Apps** it watches and, under **More fields**, which **Model**. A **Preview** shows what the monitor would count right now. Its criteria compare three numbers: **Bad AI Answers (in %)**, **Bad AI Answers** and **AI Answers**.

A ready-made alert raises an alert that resolves itself, and shows the monitor as **Degraded** while answers are bad. Its incident is filled in but switched off: switch it on to page someone instead.

## See who spends what

The **Usage** tab shows the calls, tokens and cost of a time range (the last 7 days unless you pick another), and a table of the top 25 under one of five breakdowns: **Employee**, **Team**, **Model**, **Provider** and **Application / Service**. Calls that name nobody are counted under **Unattributed**, never dropped. The error rate under **AI calls** opens **Calls** on the calls of the range that failed, with **Status** set to **Error**.

These are **Your AI calls**. Pick **Provider accounts** instead to see what your connected OpenAI, Anthropic, Azure, Bedrock, Vertex AI and Cursor accounts were billed: see [AI Provider Accounts](/docs/telemetry/ai-provider-accounts#see-the-usage). The two are never added together.

People and teams come from identity attributes on the call: see [Employee and team attribution](/docs/telemetry/ai-coding-assistants#employee-and-team-attribution).

### Each service is counted from what it sends

AI usage arrives in two forms. GenAI spans are AI calls: one per call, with its model, tokens and cost. GenAI metrics are usage metrics: counters of tokens and cost, which most coding assistants send instead of spans, and some instrumentations send beside their spans, for the same calls. Adding the two up would count those calls twice, so OneUptime counts each service from one of them: its tokens from its AI calls when they report tokens, and from its usage metrics when they do not, and its cost the same way, on its own. A coding assistant that sends only metrics is then counted beside the apps that send spans, in the same project, and an app that sends both is counted once.

```mermaid title="Where a service's tokens or cost come from"
flowchart TB
    spans{"Its AI calls<br/>report it?"}
    spans -->|"Yes"| fromSpans["Counted<br/>from AI calls"]
    spans -->|"No"| metrics{"Its usage metrics<br/>report it?"}
    metrics -->|"Yes"| fromMetrics["Counted from<br/>usage metrics"]
    metrics -->|"No"| nothing["Nothing<br/>to count"]
```

| Where | From AI calls | From usage metrics |
| --- | --- | --- |
| Input and output tokens | Each model call's tokens, once | A service's tokens, when its AI calls report none |
| Cost (USD) | Each model call's cost, once | A service's cost, when its AI calls report none, with Codex's micro-USD cost scaled to USD |
| AI calls | Every AI call, as **Calls** lists them | Never: a metric counts no calls |
| **Employee**, **Team**, **Model**, **Provider**, **Application / Service** tables | Each row's calls, tokens and cost | The tokens and cost of the services counted from metrics, under the person, team, model or provider their points name |
| Conversations | Built from AI calls | Never |

Under each figure, the Usage tab says where it came from: **From AI calls**, **From usage metrics**, or **From AI calls and usage metrics** when some services sent calls and others metrics. A table row counted from usage metrics says so under its name, and its calls cell shows `—` when it has no AI call, because a metric has no per-call detail; the table's header names the services counted from usage metrics, except in **Application / Service**, whose rows are the services. A usage metric that names no service is counted under **Unknown Service**, one service like any other. If your role can read traces but not metrics, the usage metrics are left out, and the table says so.

Each model call is counted once. An agent run, or a framework's span around the SDK's own span, often repeats the tokens and cost of the calls inside it: a span's tokens, or its cost, are left out wherever a call inside it reports them, and an agent run keeps its own figures when no call inside it does. Budgets and the **Conversations** list count the same way, while **Calls** lists every span with its own figures.

A token or cost metric is a counter. A delta counter's points are added up; a cumulative counter, the OpenTelemetry SDKs' default, counts what it grew by in the time range, each series on its own, so a running total exported every minute is counted once, and a drop is read as a restart from 0, the way Prometheus's `increase()` reads it. Budgets count GenAI metrics the same way.

## What a call costs

A cost your instrumentation reports (`gen_ai.usage.cost`) is used as it is, even when it is 0. When none is reported, OneUptime estimates one as the span arrives, from its token counts and a built-in list of prices for common OpenAI, Anthropic, Google Gemini, Mistral, DeepSeek, xAI, Cohere, Amazon Nova and Meta Llama models. The served model is priced first, then the requested model.

Each model is priced at its own rate, whatever form its id takes: `gpt-4o-2024-08-06` is GPT-4o, and `claude-opus-4-5-20251101`, `us.anthropic.claude-opus-4-5-20251101-v1:0`, `claude-opus-4-5@20251101` and `anthropic/claude-opus-4.5` are all Claude Opus 4.5. A newer release never takes an older model's price: a model the list does not know is never guessed, and its cost stays 0 until you price it.

Tokens a span reports as read from or written to the provider's prompt cache are priced at the provider's cache rates, writes at the 5-minute rate, and a model that charges more for a long prompt, such as Claude Haiku 5.5 past 100,000 tokens, is priced by its prompt's length. Estimates are list prices: batch discounts, fast modes and regional premiums are not applied.

To price a model yourself (a negotiated rate, a fine-tune or a model you host), add it on the **Pricing** tab, in **Custom LLM Pricing**: a **Model Prefix**, an **Input Price (USD per 1M tokens)** and an **Output Price (USD per 1M tokens)**. The longest matching prefix wins across your prices and the built-in list; your price wins a tie. Your price is charged for every input token, cached or not. A price applies to calls that arrive a few seconds after you save it; calls already stored keep their cost.

## Daily cost budgets

A budget tracks one day's spend, in USD, over the UTC day. Every 15 minutes OneUptime adds up the day's AI spend (each service from its AI calls, or from its cost metrics when its calls report no cost), shows it on the budget, and publishes two metrics. A budget whose **Count spend from** is **Provider accounts** counts what your connected accounts were billed instead: see [AI Provider Accounts](/docs/telemetry/ai-provider-accounts#budgets-and-alerts).

| Metric | What it is |
| --- | --- |
| `oneuptime.llm.budget.spend.usd` | The day's spend so far, in USD |
| `oneuptime.llm.budget.percent.used` | The spend as a percent of the daily limit |

Both carry `oneuptime.llm.budget.id` and `oneuptime.llm.budget.name`, and the budget's scope when it has one.

:::steps
### Create the budget

On the **Budgets** tab, click **Create LLM Cost Budget**. Give it a name and a **Daily Budget (USD)**, and leave the scope empty for the whole project, or pick a **Service (optional)**, an **LLM Provider (optional)** or an **LLM Model (optional)**. Several budgets can watch different scopes.

### Alert on it

Create a [Metrics Monitor](/docs/monitor/metrics-monitor) on `oneuptime.llm.budget.percent.used`, filtered by `oneuptime.llm.budget.id` (the name changes when you rename the budget). Add a criterion `>= 80` that raises a warning and one `>= 100` that raises a critical alert.

### Widen the window

Set the monitor's rolling window to 30 minutes. A budget publishes one point every 15 minutes, so the default 1-minute window would find nothing between two points.
:::

A budget alert can also run a workflow that stops a runaway agent: see [AI Agent Circuit Breakers](/docs/telemetry/ai-agent-circuit-breaker).

## Dashboards and metric alerts

GenAI metrics such as `gen_ai.client.token.usage` and `gen_ai.client.operation.duration` arrive as ordinary OpenTelemetry metrics. Chart them on a [dashboard](/docs/dashboards/index), or alert on them with a [Metrics Monitor](/docs/monitor/metrics-monitor), for example when the p95 of `gen_ai.client.operation.duration` crosses a threshold, grouped by model.

## Privacy and redaction

AI calls are stored as trace spans, so the traces' **Scrub Rules** and **Drop Filters** apply to them: mask an attribute, or drop a span, before it is stored. Find both under **Traces → Settings**. The employee email column is scrubbed with the attribute it was read from, so a rule that masks emails covers it too.

A person a scrub rule hid is never shown as one. **Conversations** and **Calls** show a call's ID when a rule hid its email but left the ID whole, and **Hidden by a scrub rule** where a rule hid every name the call has, whether it redacted, masked or hashed them. **Calls** shows a team a rule hid the same way.

Prompts and answers sent as log events are stored as logs, so it is the logs' **Scrub Rules** and **Drop Filters** that apply to them, under **Logs → Settings**: a rule that masks emails on the traces does not mask them in log events. A conversation shows them only to whoever can also read that app's logs, and those readers can find them on the **Logs** page too.

Either way, a rule reads every text inside a list or a structured value, such as messages an instrumentation sends as a list rather than as JSON text, and keeps the value's shape: an email address in a prompt is masked wherever it sits. See [Scrub sensitive data](/docs/telemetry/drop-filters-and-scrub-rules#scrub-sensitive-data).

Conversations are read with the same permission as traces: whoever can read the project's traces can read its conversations, and nobody else. The conversations of a company AI tool are the exception: only Project Owners and Project Admins can read them unless its connection says otherwise ([Company AI Tools](/docs/telemetry/ai-company-tools#privacy)).

## Attributes OneUptime reads

OneUptime reads the OpenTelemetry GenAI conventions, and the spellings OpenLLMetry, OpenInference, the Vercel AI SDK and LiteLLM use, so the common libraries work as they are. For each value, the first key a span carries wins:

| Value | Keys, in the order they are tried |
| --- | --- |
| Provider | `gen_ai.system`, `gen_ai.provider.name`, `llm.system`, `llm.provider` |
| Operation | `gen_ai.operation.name`, `llm.request.type`, `openinference.span.kind` |
| Requested model | `gen_ai.request.model`, `llm.model_name`, `llm.request.model` |
| Served model | `gen_ai.response.model`, `llm.response.model` |
| Input tokens | `gen_ai.usage.input_tokens`, `gen_ai.usage.prompt_tokens`, `llm.token_count.prompt`, `llm.usage.prompt_tokens` |
| Output tokens | `gen_ai.usage.output_tokens`, `gen_ai.usage.completion_tokens`, `llm.token_count.completion`, `llm.usage.completion_tokens` |
| Total tokens | `gen_ai.usage.total_tokens`, `llm.token_count.total`, `llm.usage.total_tokens` |
| Cache-read tokens | `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_read_input_tokens`, `llm.token_count.prompt_details.cache_read` |
| Cache-write tokens | `gen_ai.usage.cache_write.input_tokens`, `gen_ai.usage.cache_creation.input_tokens`, `gen_ai.usage.cache_creation_input_tokens`, `llm.token_count.prompt_details.cache_write` |
| Cost (USD) | `gen_ai.usage.cost`, `gen_ai.usage.cost_usd`, `gen_ai.usage.total_cost`, `llm.usage.total_cost`, `gen_ai.cost.total_cost`, `litellm.cost.total` |
| Conversation | `gen_ai.conversation.id`, `session.id`, `langfuse.session.id`, `traceloop.association.properties.session_id`, `ai.telemetry.metadata.sessionId` |
| Agent | `gen_ai.agent.name`, `agent.name` |
| Tool | `gen_ai.tool.name`, `tool.name`, `ai.toolCall.name` |
| Finish reason | `gen_ai.response.finish_reasons`, `gen_ai.response.finish_reason`, `llm.response.finish_reason`, `ai.response.finishReason` |
| Error | `error.type` |

A span counts as an AI call when it names a provider, a model, an operation, an agent or a tool with one of these keys, or carries any attribute that starts with `gen_ai.`, `llm.`, `openinference.` or `traceloop.`. A `session.id` or an `error.type` alone does not make it one, because ordinary spans carry them too. Total tokens are input plus output when no total is reported. The `gen_ai.usage.total_tokens` and `gen_ai.usage.cost` keys are not part of the conventions, which define neither; OneUptime reads them because common instrumentations send them.

The provider is stored under the conventions' name, whatever spelling arrives: `az.ai.openai` and `azure_openai` as `azure.ai.openai`, `az.ai.inference` as `azure.ai.inference`, `OpenAI` as `openai`. A call an OpenAI SDK names `openai` but sends to an Azure OpenAI or Microsoft Foundry endpoint, by its `server.address` or OpenLLMetry's `gen_ai.openai.api_base`, is stored as `azure.ai.openai`. **Calls** shows the provider by name, and an Azure deployment's call shows the deployment it asked for with, under it, the model that served it and prices it.

Input tokens count the cached ones too, as the conventions count them: when a span's cache counts are larger than its input count, the input count left them out, and OneUptime adds them in. Claude Code's traces beta sends no `gen_ai.usage.*` keys: on a span that names its model, OneUptime reads its `input_tokens`, `output_tokens`, `cache_read_tokens` and `cache_creation_tokens`, and adds the two cache counts to `input_tokens`, which leaves them out.

The identity keys (who made the call, and their team) are listed under [Employee and team attribution](/docs/telemetry/ai-coding-assistants#employee-and-team-attribution).

### Where prompts and answers are read from

The conversation view reads a call's messages from, in this order:

- the `gen_ai.client.inference.operation.details` event;
- the `gen_ai.input.messages`, `gen_ai.output.messages` and `gen_ai.system_instructions` attributes;
- the older per-role events: `gen_ai.system.message`, `gen_ai.user.message`, `gen_ai.assistant.message`, `gen_ai.tool.message` and `gen_ai.choice`, with the message in `gen_ai.event.content` when Azure's AI Inference SDK or Semantic Kernel sent them;
- the indexed attributes: OpenLLMetry's `gen_ai.prompt.N.content` and `gen_ai.completion.N.content`, OpenInference's `llm.input_messages.N.message.content` and `llm.output_messages.N.message.content`;
- the message arrays in `gen_ai.prompt`, `gen_ai.completion`, `ai.prompt.messages`, `ai.response.text`, `input.value` and `output.value`.

When a call's span holds no prompt or no answer, it is read from the log records that carry the call's trace and span id: the same events, sent on the logs signal, named in the record's `event.name` attribute or its event name field. A record with the trace's id and no span id goes to the trace's one model call, or to the call it was sent during, and is left out when that is not one call. What the span records wins, so a call recorded both ways shows each message once.

Messages of the model in `gen_ai.output.messages` that do not say why they ended are the pieces of one answer, and show as one. When a client cut a prompt or an answer off, as Gemini CLI does after 10,000 characters, the conversation shows the messages before the cut and says that the rest is missing.

## Troubleshooting

:::details Provider accounts are connected, but Conversations and Calls are empty
A provider account brings what it used and cost, by day, never a call or a conversation: those come from your apps. The **Setup check** on **Connect** says whether any app sends AI calls; send them as [Send your AI calls](#send-your-ai-calls) shows.
:::

:::details Calls arrive, but no conversations show any text
Your instrumentation is not recording content, or it sends it as log events and the app's logs do not reach OneUptime. Turn it on as [Record what was said](#record-what-was-said) shows, and send the logs with the traces; calls made before that stay without text.
:::

:::details Every call of a chat shows as its own conversation
The calls carry no conversation id. Set `gen_ai.conversation.id` or `session.id` on every call of the chat, as [Group calls into conversations](#group-calls-into-conversations) shows.
:::

:::details Calls show tokens but cost $0
The model is not in the built-in price list, or the span names no model. Add the model's prices on the **Pricing** tab; calls that arrive after that are priced. An Azure OpenAI call is priced by the model that served it, `gen_ai.response.model`: when its span names none, price the deployment's name.
:::

:::details The Usage tab says From usage metrics and shows `—` for calls
The figures come from a service that sends metrics and no GenAI spans, such as a coding assistant. A metric carries cost and tokens but no per-call detail, so the calls cells stay empty. See [Each service is counted from what it sends](#each-service-is-counted-from-what-it-sends).
:::

:::details The Usage tab's cost is less than the costs in Calls add up to
Some spans repeat the tokens and cost of the calls inside them, such as an agent run, or a framework's span around the SDK's own span. **Calls** lists every span with its own figures, while the Usage tab, budgets and the **Conversations** list count each model call once.
:::

:::details A budget monitor flaps between two states
The monitor's rolling window is shorter than 15 minutes, so it sometimes finds no point. Set it to 30 minutes.
:::

## Next steps

:::cards
- [AI Provider Accounts](/docs/telemetry/ai-provider-accounts): Usage and cost of your OpenAI, Anthropic, Azure, Bedrock, Vertex AI and Cursor accounts, with no code.
- [Company AI Tools](/docs/telemetry/ai-company-tools): What your people ask Claude Enterprise and Microsoft 365 Copilot.
- [AI Coding Assistants](/docs/telemetry/ai-coding-assistants): Spend by engineer for Claude Code, Cursor, Codex, Gemini CLI and Copilot.
- [AI Gateways](/docs/telemetry/ai-gateways): Trace every app's model calls from one LiteLLM or Portkey gateway.
- [AI Agent Circuit Breakers](/docs/telemetry/ai-agent-circuit-breaker): Stop a runaway agent when a budget alert fires.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Endpoints, ingestion keys and limits for every signal.
:::
