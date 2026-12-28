# AI / LLM 옵저버빌리티

AI가 나눈 모든 대화를 읽고, 일어난 그대로 다시 재생하고, AI가 잘못 답할 때 경고를 받으세요. OneUptime은 이 모든 것을 표준 OpenTelemetry로 만듭니다. 앱이 **GenAI 시맨틱 규칙**(`gen_ai.*`)에 따른 스팬을 보내면, 독점 SDK 없이 대화, 경고, 사용량, 비용을 얻을 수 있습니다.

:::cards
- [세 가지 연결 방법](#세-가지-연결-방법): 자체 앱, AI 공급자 계정, 회사의 AI 도구.
- [설정하기](#다섯-단계로-설정하기): 첫 스팬부터 플래그가 지정된 답변까지 다섯 단계.
- [대화 다시 재생하기](#대화-읽기와-다시-재생하기): 사람이 본 그대로, 일어난 속도로 채팅을 읽습니다.
- [경고 받기](#ai가-잘못-답할-때-경고-받기): 실패, 거부, 잘림, 플래그 지정, 느린 답변을 위한 기본 제공 경고.
- [지출 지켜보기](#누가-무엇에-지출하는지-보기): 사람, 팀, 모델, 앱별 비용과 일일 예산.
:::

## 작동 방식

앱의 GenAI 계측은 모델에 대한 각 호출을 OpenTelemetry 스팬으로 내보냅니다. 스팬이 도착하면 OneUptime은 `gen_ai.*` 속성을 읽고, 답변에 문제가 있는지 확인하고, 호출 비용을 계산한 뒤, 해당 대화에 분류합니다.

```mermaid title="앱의 AI 호출에서 OneUptime까지"
flowchart TB
    app["앱의 GenAI<br/>계측"] -->|"OTLP로 보내는 스팬"| ingest["OneUptime 수집"]
    ingest --> check["답변을 확인하고<br/>호출 비용을 계산"]
    ingest --> group["호출의 대화를<br/>찾음"]
    check --> tabs["대화, 호출, 사용량,<br/>경고, 예산"]
    group --> tabs
```

**관측 가능성** 아래의 **제품 → LLM 관측 가능성** 을 엽니다. 이 제품에는 일곱 개의 탭이 있습니다.

| 탭 | 표시 내용 |
| --- | --- |
| **대화** | AI가 나눈 모든 대화. 주의가 필요한 대화가 먼저 표시됩니다. 목록 위에는 대화 수, AI 답변 수, 주의가 필요한 수, 비용, 일반적인 답변 시간이 표시됩니다. |
| **호출** | 모든 모델, 임베딩, 에이전트, 도구 호출. 서비스, 공급자, 모델, 작업, 사람, 팀, 대화, 상태로 필터링하며, 실패한 호출은 상태 아래에 그 오류를 보여 줍니다. 호출을 클릭하면 트레이스 뷰어에서 열립니다. |
| **사용량** | 기간별 호출, 토큰, 비용을 직원, 팀, 모델, 공급자, 앱별로 순위를 매기며, **공급자 계정**에서는 연결된 계정에 청구된 금액을 보여 줍니다. |
| **경고** | AI가 잘못 답할 때를 위한 기본 제공 경고와 AI / LLM 모니터. |
| **예산** | 경고를 설정할 수 있는 메트릭으로 게시되는 일일 비용 한도. |
| **가격** | 기본 제공 가격표에 없는 모델에 대한 사용자 지정 가격. |
| **연결** | 세 가지 연결 방법이 나란히 있고, 각 방법이 작동하기 시작하면 저절로 체크됩니다. |

트레이스 뷰어에서 각 AI 호출의 스팬에는 **LLM** 탭도 있으며, 공급자, 모델, 토큰, 비용, 요청 매개변수, 프롬프트와 답변을 보여 줍니다.

## 세 가지 연결 방법

세 가지 모두 **제품 → LLM 관측 가능성 → 연결**에 있습니다. 하나, 둘 또는 셋 모두 쓸 수 있으며, 모든 데이터는 같은 **대화**, **사용량**, **경고**, **예산**으로 들어옵니다.

| 연결 방법 | 얻는 것 | 방법 |
| --- | --- | --- |
| **내 앱** | 일어나는 즉시 모든 AI 호출: 대화, 사람, 프롬프트와 답변, 토큰, 비용, 오류 | 코드나 게이트웨이에서 보내는 OpenTelemetry, 다섯 단계로 설정 |
| **AI 공급자 계정** | OpenAI, Anthropic, Azure, Bedrock, Vertex AI, Cursor 각 계정의 일별 또는 시간별 사용량과 비용 | 읽기 전용 자격 증명만 있으면 되고 코드는 필요 없음: [AI 공급자 계정](/docs/telemetry/ai-provider-accounts) |
| **회사의 AI 도구** | 직원들이 Claude Enterprise나 Microsoft 365 Copilot에 묻는 내용, 사람별 | 읽기 전용 자격 증명만 있으면 되고 코드는 필요 없음: [회사의 AI 도구](/docs/telemetry/ai-company-tools) |

공급자 계정과 코딩 도우미는 사용량과 비용을 가져올 뿐 호출은 가져오지 않습니다. 이들이 채우는 곳은 **사용량**이며, **대화**와 **호출**은 앱이 AI 호출을 보내거나 회사의 AI 도구가 연결될 때까지 비어 있습니다. 어떤 방식이 무엇을 가져오는지는 [들어오는 내용 확인하기](#들어오는-내용-확인하기)에서 볼 수 있습니다.

## 들어오는 내용 확인하기

**연결** 상단의 **설정 점검**은 각 방식이 지금 무엇을 가져오는지 알려 주며, **다시 확인**으로 다시 읽습니다. **대화**나 **호출** 목록이 비어 있을 때도 같은 결과와 다음 단계 버튼이 맨 앞에 표시됩니다.

| 찾는 것 | 할 일 |
| --- | --- |
| 어떤 앱도 AI 호출을 보내지 않음 | [AI 호출 보내기](#ai-호출-보내기). 연결된 공급자 계정은 일별 사용량과 비용을 가져올 뿐 호출은 가져오지 않습니다 |
| 앱이 AI 공급자의 API를 호출하지만 GenAI 계측이 기록하지 않음 | 앱의 언어에 맞는 계측을 추가하세요. 점검에서 앱의 HTTP 클라이언트 스팬이 `api.openai.com`, `*.openai.azure.com`, `*.services.ai.azure.com` 또는 다른 AI 공급자의 API로 향하는 것을 찾았습니다 |
| 호출은 도착하지만 프롬프트와 응답이 없음 | 스팬에 또는 로그 이벤트로 [오간 내용 기록하기](#오간-내용-기록하기) |
| 프롬프트와 응답이 로그 이벤트로 도착함 | 할 일이 없습니다. 대화가 이를 읽으며, 앱의 로그를 읽을 수 있는 사람은 **로그** 페이지에서도 읽을 수 있습니다 |
| 호출이 기간 바로 바깥에 있음 | 목록에서 최근 호출이 포함된 기간을 제안합니다 |
| 공급자 계정이 사용량을 읽지 못함 | 그 줄에 사용량이 있었던 마지막 날이나 처음 읽은 날이 표시됩니다. 리소스를 찾지 못하는 Azure 연결에는 리소스가 있는 곳의 Monitoring Reader가 필요합니다 |

## 시작하기 전에

- 텔레메트리 수집 키를 만들 수 있는 OneUptime 프로젝트.
- 모델을 호출하는 앱과, 그 언어용 GenAI 계측. **OpenLLMetry**(Traceloop), **OpenInference**(Arize), **Vercel AI SDK**, 또는 OpenAI, Anthropic, Gemini용 OpenTelemetry 계측입니다.

> [!TIP]
> LiteLLM이나 Portkey 같은 게이트웨이를 거치는 모델 트래픽은 각 앱 대신 게이트웨이에서 내보낼 수 있습니다. [AI 게이트웨이](/docs/telemetry/ai-gateways)를 참조하세요. 엔지니어가 사용하는 코딩 어시스턴트는 [AI 코딩 어시스턴트](/docs/telemetry/ai-coding-assistants)를 참조하세요.

## 다섯 단계로 설정하기

호출을 보려면 첫 단계만으로 충분합니다. 그 뒤의 각 단계는 더 많은 것을 보여 줍니다.

:::steps
### AI 호출 보내기

**연결**의 **내 앱**에서 수집 키를 고르거나 만들고, 엔드포인트와 키가 들어간 언어별 스니펫을 복사합니다. 또는 **프로젝트 설정 → 텔레메트리 및 APM → 수집 키**에서 수집 키를 만들고([OpenTelemetry 빠른 시작](/docs/telemetry/open-telemetry#수집-키-만들기)에서 과정을 안내합니다), 계측이 OneUptime을 향하도록 합니다.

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

모두 OpenAI, Azure OpenAI, Microsoft Foundry 호출을 같은 방식으로 추적합니다. .NET과 Java에서는 OpenTelemetry SDK 탭의 변수도 설정하세요. OpenAI와 Azure.AI.OpenAI 라이브러리는 스위치를 켜면 호출을 추적하고, Java 에이전트는 OpenAI Java SDK를 추적합니다.

OneUptime을 직접 호스팅하나요? `https://oneuptime.com/otlp` 대신 `https://YOUR-ONEUPTIME-HOST/otlp`를 사용하세요. 모델을 한 번 호출하면 그 호출이 **호출** 에 나타납니다.

### 오간 내용 기록하기

대화에는 계측이 기록한 경우에만 사람들이 물은 내용과 AI가 답한 내용이 표시됩니다. OpenLLMetry는 `TRACELOOP_TRACE_CONTENT=false`를 설정하지 않는 한 프롬프트와 답변을 기록합니다. OpenTelemetry 계측은 요청할 때만 기록합니다.

```bash
export OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT=true
```

최신 OpenTelemetry 계측은 `true` 대신 `span_only`, `event_only`, `span_and_event`를 받습니다. 기록된 내용이 없어도 대화에는 타이밍, 비용, 문제가 표시됩니다. 프롬프트에는 민감한 데이터가 들어 있을 수 있습니다. 저장 전에 마스킹하는 방법은 [개인정보 보호와 마스킹](#개인정보-보호와-마스킹)에서 설명합니다.

대화는 호출의 스팬에 기록된 내용과, 앱이 호출의 트레이스 ID와 스팬 ID를 붙여 보내는 로그 이벤트를 읽습니다. Python용 OpenTelemetry 계측은 `span_only`로 스팬에 기록합니다. JavaScript와 Java용 계측, 그리고 `true`나 `event_only`로 설정한 Python용 계측은 이를 로그 이벤트로 보내며, 이 이벤트는 앱의 로그와 함께 OneUptime에 도착합니다. Azure의 AI Inference SDK는 `AZURE_TRACING_GEN_AI_CONTENT_RECORDING_ENABLED=true`로 스팬에 기록하고, Microsoft.Extensions.AI는 `EnableSensitiveData`로 기록합니다. .NET용 OpenAI 라이브러리는 아무것도 기록하지 않습니다.

### 호출을 대화로 묶기

채팅 앱은 한 차례마다 모델을 한 번 호출합니다. 모든 AI 호출에서 `gen_ai.conversation.id`(또는 `session.id`)를 채팅의 ID로 설정하면, 호출과 트레이스가 몇 개이든 각 채팅이 하나의 대화로 표시됩니다. OpenLLMetry에서는 요청마다 한 번 설정합니다.

```python
from traceloop.sdk import Traceloop

Traceloop.set_association_properties({
    "session_id": chat.id,
    "user_email": user.email,
})
```

Vercel AI SDK에서는 채팅의 ID를 `experimental_telemetry: { metadata: { sessionId } }`로 전달합니다. 대화 ID가 없는 호출도 한 번에 한 요청(한 트레이스)씩 표시됩니다.

### 누가 물었는지 알려 주기

모든 AI 호출에 `user.id` 또는 `user.email`을 설정합니다(위의 연결 속성은 이메일을 설정합니다). 그러면 각 대화에 상대가 표시되고, 목록을 사람으로 검색할 수 있으며, **사용량** 탭에서 지출이 직원별로 순위가 매겨집니다. OneUptime이 읽는 모든 신원 키는 [직원 및 팀 귀속](/docs/telemetry/ai-coding-assistants#직원-및-팀-귀속)에 나와 있습니다.

### 잘못된 답변에 플래그 지정하기

OneUptime은 도착하는 모든 답변을 확인하고 무엇이 잘못되었는지 표시합니다.

| 문제 | 의미 | 판단 근거 |
| --- | --- | --- |
| 실패 | 호출이 오류로 끝나 답변이 오지 않음 | 스팬 상태 Error, `error.type`, 또는 종료 이유 `error` |
| 거부 | AI가 거절했거나 안전 필터가 답변을 차단함 | 거부 또는 안전 관련 종료 이유(`content_filter`, `refusal`, `SAFETY` 등), 답변 안의 거부, 또는 영어로 된 정형화된 거부 문구로 시작하는 답변 |
| 잘림 | 답변이 토큰 한도에서 멈춤 | 종료 이유 `length`, `max_tokens`, `MAX_TOKENS` |
| 비어 있음 | 텍스트도 도구 호출도 없음 | 아무것도 없는 기록된 내용, 또는 출력 토큰 0 |
| 플래그 지정됨 | 앱이 보낸 평가가 답변이 나쁘다고 판단함 | `gen_ai.evaluation.result` 이벤트 |

처음 네 가지는 아무것도 하지 않아도 됩니다. 가드레일, 평가, 또는 싫어요 버튼이 거부한 답변에 플래그를 지정하려면, 스팬이 열려 있는 동안 답변의 스팬에 `gen_ai.evaluation.result` 이벤트를 추가하고 `gen_ai.evaluation.score.label`을 `fail`로 설정합니다.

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

`incorrect`, `wrong`, `unhelpful`, `toxic`, `unsafe`, `hallucination` 같은 레이블도 실패로 셉니다. OneUptime은 대화를 판단하기 위해 다른 AI에 보내지 않습니다. 모든 확인은 호출 자체가 가진 정보만 읽습니다.
:::

## 대화 읽기와 다시 재생하기

대화는 채팅 앱이 기록을 보여 주는 것처럼 통째로 열립니다. 사람이 한 말은 오른쪽에, AI의 답변은 왼쪽에 모델, 시간, 토큰, 비용과 함께 표시되고, 그 사이에 도구 호출이 있으며, 잘못된 부분은 일어난 자리에 표시됩니다. 답변 아래의 **세부 정보** 는 멈춘 이유, 평가, 트레이스에 있는 해당 호출로 가는 링크를 보여 줍니다.

아래쪽 막대는 그 사람이 겪은 그대로 대화를 다시 재생합니다.

| 컨트롤 | 동작 |
| --- | --- |
| **다시 재생** | 첫 메시지부터 실제로 일어난 속도로 대화를 재생합니다. 답변이 오는 동안 "AI가 답변하는 중…"이 시간을 셉니다. 아무 메시지의 시간을 클릭하면 거기서부터 재생합니다. |
| **대기 건너뛰기** | 기본으로 켜져 있으며, 3초가 넘는 침묵을 줄입니다. |
| `1x` | 속도를 바꿉니다. 1x, 2x, 4x, 8x 중에서 고릅니다. |
| **K**, **J** 또는 **←**, **L** 또는 **→** | 재생 또는 일시 정지, 이전 메시지로 이동, 다음 메시지로 이동. |

재생이 멈춘 메시지는 페이지 주소에 남으므로(`?step=`), 공유한 링크는 그 순간에서 열립니다.

## AI가 잘못 답할 때 경고 받기

**경고** 탭에는 대부분의 AI 앱에 필요한 경고가 나열되어 있습니다. 하나를 고르면 내용이 채워진 **모니터 생성** 이 열리고, 저장하기 전에 무엇이든 바꿀 수 있습니다.

| 경고 | 알려 주는 시점 | 심각도 |
| --- | --- | --- |
| 답변이 잘못됨 | 15분 동안의 답변 중 5% 넘게 실패, 거부, 잘림, 비어 있음, 플래그 지정됨일 때 | 경고 |
| AI 호출이 실패함 | 5분 동안의 모델 호출 중 10% 넘게 오류로 끝날 때 | Critical |
| AI가 답변을 거부함 | 30분 동안의 답변 중 5% 넘게 거부일 때 | 경고 |
| 답변이 잘림 | 30분 동안 답변 3개 이상이 토큰 한도에서 멈출 때 | 경고 |
| 답변에 플래그가 지정됨 | 평가가 답변을 나쁘다고 표시할 때 | 경고 |
| 답변이 느림 | 15분 동안의 답변 중 10% 넘게 30초보다 오래 걸릴 때 | 경고 |
| AI가 답변을 멈춤 | AI가 30분 동안 아무 답변도 하지 않을 때 | Critical |

답변 비율에 대한 알림은 나쁜 답변이 3개 이상이 될 때까지도 기다리므로, 두 개 중 한 개가 나쁘다고 해서 누군가를 호출하지는 않습니다. Critical 알림에는 프로젝트에서 가장 심각한 알림 심각도가, Warning 알림에는 그다음 심각도가 지정됩니다. 새 프로젝트에서는 High와 Low입니다.

각 경고는 **AI / LLM** 모니터입니다. 설정에서는 무엇을 나쁜 답변으로 볼지( **다음의 경우 답변을 나쁜 답변으로 셉니다** , **또는 다음보다 오래 걸림(초)** ), 각 확인이 얼마나 이전까지 볼지( **기간** , 기본값 15분), 어떤 **앱** 을 감시할지, 그리고 **추가 필드** 아래에서 어떤 **모델** 을 감시할지 정합니다. **미리 보기** 는 모니터가 지금 무엇을 세는지 보여 줍니다. 조건은 세 숫자, 즉 **나쁜 AI 답변 (%)** , **나쁜 AI 답변** , **AI 답변** 을 비교합니다.

기본 제공 경고는 스스로 해결되는 경고를 발생시키고, 답변이 나쁜 동안 모니터를 **Degraded** 로 표시합니다. 인시던트는 채워져 있지만 꺼져 있습니다. 누군가를 호출하려면 켜세요.

## 누가 무엇에 지출하는지 보기

**사용량** 탭은 기간(다른 기간을 고르지 않으면 지난 7일)의 호출, 토큰, 비용과, 다섯 가지 분류( **직원** , **팀** , **모델** , **공급자** , **애플리케이션 / 서비스** ) 중 하나에 따른 상위 25개 표를 보여 줍니다. 아무도 지목하지 않는 호출은 **미지정** 으로 집계되며, 버려지지 않습니다. **AI 호출** 아래의 오류율은 **상태** 를 **오류** 로 두고 **호출** 을 열어, 기간 중 실패한 호출을 보여 줍니다.

이것은 **내 AI 호출**입니다. 연결된 OpenAI, Anthropic, Azure, Bedrock, Vertex AI, Cursor 계정에 청구된 금액을 보려면 대신 **공급자 계정**을 선택하세요. [AI 공급자 계정](/docs/telemetry/ai-provider-accounts#사용량-보기)을 참고하세요. 두 데이터는 절대 합산되지 않습니다.

사람과 팀은 호출의 신원 속성에서 가져옵니다. [직원 및 팀 귀속](/docs/telemetry/ai-coding-assistants#직원-및-팀-귀속)을 참조하세요.

### 각 서비스는 보내는 데이터를 기준으로 셉니다

AI 사용량은 두 가지 형태로 들어옵니다. GenAI 스팬은 AI 호출입니다. 호출마다 하나씩 있고, 그 모델, 토큰, 비용을 담습니다. GenAI 메트릭은 사용량 메트릭입니다. 토큰과 비용의 카운터로, 대부분의 코딩 어시스턴트는 스팬 대신 이것을 보내고, 일부 계측은 같은 호출에 대해 스팬과 함께 보냅니다. 둘을 합산하면 그 호출이 두 번 계산되므로, OneUptime은 각 서비스를 둘 중 하나로 셉니다. 토큰은 AI 호출이 토큰을 보고하면 AI 호출에서, 그렇지 않으면 사용량 메트릭에서 세고, 비용도 같은 방식으로 따로 셉니다. 그래서 메트릭만 보내는 코딩 어시스턴트는 같은 프로젝트에서 스팬을 보내는 앱과 나란히 계산되고, 둘 다 보내는 앱은 한 번만 계산됩니다.

```mermaid title="서비스의 토큰이나 비용은 어디에서 오나"
flowchart TB
    spans{"그 AI 호출이<br/>보고하나요?"}
    spans -->|"예"| fromSpans["AI 호출에서<br/>셈"]
    spans -->|"아니요"| metrics{"그 사용량 메트릭이<br/>보고하나요?"}
    metrics -->|"예"| fromMetrics["사용량 메트릭에서<br/>셈"]
    metrics -->|"아니요"| nothing["셀 것<br/>없음"]
```

| 위치 | AI 호출에서 | 사용량 메트릭에서 |
| --- | --- | --- |
| 입력 및 출력 토큰 | 각 모델 호출의 토큰, 한 번 | AI 호출이 토큰을 보고하지 않는 서비스의 토큰 |
| 비용(USD) | 각 모델 호출의 비용, 한 번 | AI 호출이 비용을 보고하지 않는 서비스의 비용. Codex의 마이크로 USD 비용은 USD로 환산 |
| AI 호출 | **호출** 에 나오는 모든 AI 호출 | 없음. 메트릭은 호출을 세지 않음 |
| **직원** , **팀** , **모델** , **공급자** , **애플리케이션 / 서비스** 표 | 각 행의 호출, 토큰, 비용 | 메트릭에서 세는 서비스의 토큰과 비용. 포인트가 지목하는 사람, 팀, 모델 또는 공급자 아래에 들어감 |
| 대화 | AI 호출로 만들어짐 | 없음 |

사용량 탭은 각 수치 아래에 출처를 알려 줍니다. **AI 호출 기준** , **사용량 메트릭 기준** , 또는 일부 서비스는 호출을, 다른 서비스는 메트릭을 보낸 경우 **AI 호출 및 사용량 메트릭 기준** 입니다. 사용량 메트릭에서 센 표의 행은 이름 아래에 그렇게 표시되고, AI 호출이 없으면 호출 셀에 `—`가 표시됩니다. 메트릭에는 호출별 세부 정보가 없기 때문입니다. 표의 머리글에는 사용량 메트릭에서 센 서비스의 이름이 나옵니다. 단, **애플리케이션 / 서비스** 표는 행 자체가 서비스이므로 머리글에 나오지 않습니다. 서비스를 지목하지 않는 사용량 메트릭은 **알 수 없는 서비스** 아래에서 세며, 다른 서비스와 같은 하나의 서비스입니다. 역할이 트레이스는 읽을 수 있지만 메트릭은 읽을 수 없으면 사용량 메트릭은 빠지고, 표에 그렇게 표시됩니다.

각 모델 호출은 한 번만 셉니다. 에이전트 실행이나 SDK 자체 스팬을 감싸는 프레임워크 스팬은 안쪽 호출의 토큰과 비용을 반복하는 경우가 많습니다. 스팬의 토큰이나 비용은 안쪽 호출이 그것을 보고하는 곳에서는 빠지고, 안쪽의 어떤 호출도 보고하지 않는 에이전트 실행은 자신의 수치를 유지합니다. 예산과 **대화** 목록도 같은 방식으로 세며, **호출** 은 각 스팬을 그 자체의 수치와 함께 보여 줍니다.

토큰이나 비용 메트릭은 카운터입니다. 델타 카운터는 포인트를 더하고, 누적 카운터(OpenTelemetry SDK의 기본값)는 기간 동안 늘어난 양을 시리즈별로 세므로, 매분 내보내는 누계도 한 번만 셉니다. 값이 떨어지면 Prometheus의 `increase()`처럼 0에서 다시 시작한 것으로 읽습니다. 예산도 GenAI 메트릭을 같은 방식으로 셉니다.

## 호출 비용

계측이 보고한 비용(`gen_ai.usage.cost`)은 0이라도 그대로 사용됩니다. 보고된 비용이 없으면, OneUptime은 스팬이 도착할 때 토큰 수와, OpenAI, Anthropic, Google Gemini, Mistral, DeepSeek, xAI, Cohere, Amazon Nova, Meta Llama의 일반적인 모델에 대한 기본 제공 가격표로 비용을 추정합니다. 가격은 응답한 모델을 먼저, 그다음 요청한 모델을 기준으로 정합니다.

모델 ID가 어떤 형식이든 각 모델에는 고유한 가격이 매겨집니다. `gpt-4o-2024-08-06`는 GPT-4o이고, `claude-opus-4-5-20251101`, `us.anthropic.claude-opus-4-5-20251101-v1:0`, `claude-opus-4-5@20251101`, `anthropic/claude-opus-4.5`는 모두 Claude Opus 4.5입니다. 새 릴리스가 이전 모델의 가격을 가져가는 일은 없습니다. 목록에 없는 모델은 추측하지 않으며, 가격을 정할 때까지 비용은 0으로 남습니다.

스팬이 공급자의 프롬프트 캐시에서 읽었거나 캐시에 썼다고 보고하는 토큰은 공급자의 캐시 요율로 계산하고, 쓰기는 5분 요율로 계산합니다. 긴 프롬프트에 더 많은 요금을 받는 모델(100,000 토큰을 넘는 Claude Haiku 5.5 등)은 프롬프트 길이에 따라 가격을 매깁니다. 추정치는 정가이며, 배치 할인, 빠른 모드, 지역별 할증은 반영하지 않습니다.

모델 가격을 직접 정하려면(협상된 요율, 파인튜닝한 모델, 직접 호스팅하는 모델 등), **가격** 탭의 **사용자 지정 LLM 가격** 에서 추가합니다. **모델 접두사** , **입력 가격(100만 토큰당 USD)** , **출력 가격(100만 토큰당 USD)** 을 입력합니다. 사용자 지정 가격과 기본 제공 목록을 통틀어 가장 길게 일치하는 접두사가 우선하며, 길이가 같으면 사용자 지정 가격이 우선합니다. 사용자 지정 가격은 캐시 여부와 관계없이 모든 입력 토큰에 적용됩니다. 가격은 저장하고 몇 초 뒤에 도착하는 호출부터 적용되며, 이미 저장된 호출의 비용은 바뀌지 않습니다.

## 일일 비용 예산

예산은 UTC 기준 하루의 지출을 USD로 추적합니다. OneUptime은 15분마다 그날의 AI 지출을 합산하고(각 서비스의 AI 호출에서, 또는 그 호출이 비용을 보고하지 않으면 그 비용 메트릭에서), 예산에 표시하고, 두 메트릭을 게시합니다. **지출 집계 기준**이 **공급자 계정**인 예산은 대신 연결된 계정에 청구된 금액을 셉니다. [AI 공급자 계정](/docs/telemetry/ai-provider-accounts#예산과-경고)을 참고하세요.

| 메트릭 | 의미 |
| --- | --- |
| `oneuptime.llm.budget.spend.usd` | 지금까지의 그날 지출(USD) |
| `oneuptime.llm.budget.percent.used` | 일일 한도 대비 지출 비율 |

둘 다 `oneuptime.llm.budget.id`와 `oneuptime.llm.budget.name`, 그리고 예산에 범위가 있으면 그 범위를 담고 있습니다.

:::steps
### 예산 만들기

**예산** 탭에서 **LLM Cost Budget 만들기** 를 클릭합니다. 이름과 **일일 예산(USD)** 을 지정하고, 프로젝트 전체가 대상이면 범위를 비워 두거나 **서비스(선택 사항)** , **LLM 공급자(선택 사항)** , **LLM 모델(선택 사항)** 중 하나를 고릅니다. 여러 예산이 서로 다른 범위를 감시할 수 있습니다.

### 경고 설정하기

`oneuptime.llm.budget.percent.used`에 대해 [메트릭 모니터](/docs/monitor/metrics-monitor)를 만들고 `oneuptime.llm.budget.id`로 필터링합니다(예산 이름을 바꾸면 이름이 바뀌기 때문입니다). 경고를 발생시키는 조건 `>= 80`과 심각한 알림을 발생시키는 조건 `>= 100`을 추가합니다.

### 기간 넓히기

모니터의 롤링 기간을 30분으로 설정합니다. 예산은 15분마다 점 하나를 게시하므로, 기본값인 1분 기간으로는 두 점 사이에서 아무것도 찾지 못합니다.
:::

예산 경고로 폭주하는 에이전트를 멈추는 워크플로를 실행할 수도 있습니다. [AI 에이전트 서킷 브레이커](/docs/telemetry/ai-agent-circuit-breaker)를 참조하세요.

## 대시보드와 메트릭 경고

`gen_ai.client.token.usage`와 `gen_ai.client.operation.duration` 같은 GenAI 메트릭은 일반 OpenTelemetry 메트릭으로 들어옵니다. [대시보드](/docs/dashboards/index)에 차트로 그리거나, [메트릭 모니터](/docs/monitor/metrics-monitor)로 경고를 설정하세요. 예를 들어 모델별로 묶은 `gen_ai.client.operation.duration`의 p95가 임계값을 넘을 때입니다.

## 개인정보 보호와 마스킹

AI 호출은 트레이스 스팬으로 저장되므로, 트레이스의 **스크럽 규칙** 과 **드롭 필터** 가 적용됩니다. 저장 전에 속성을 마스킹하거나 스팬을 버릴 수 있습니다. 둘 다 **트레이스 → 설정** 에 있습니다. 직원 이메일 열은 읽어 온 속성과 함께 스크럽되므로, 이메일을 마스킹하는 규칙이 이 열에도 적용됩니다.

정리 규칙이 숨긴 사람은 사람으로 표시되지 않습니다. **대화**와 **호출**은 규칙이 이메일을 숨겼지만 ID를 그대로 남긴 호출이면 그 ID를 표시하고, 규칙이 호출의 모든 이름을 숨겼다면 삭제 처리했든, 마스크했든, 해시했든 **정리 규칙에 의해 숨겨짐**을 표시합니다. **호출**은 규칙이 숨긴 팀도 같은 방식으로 표시합니다.

로그 이벤트로 보낸 프롬프트와 응답은 로그로 저장되므로, 로그의 **스크럽 규칙** 과 **드롭 필터** 가 적용되며 둘 다 **로그 → 설정** 에 있습니다. 트레이스에서 이메일을 마스킹하는 규칙은 로그 이벤트의 이메일을 마스킹하지 않습니다. 대화는 그 앱의 로그도 읽을 수 있는 사람에게만 이를 보여 주며, 그런 사람은 **로그** 페이지에서도 찾을 수 있습니다.

어느 쪽이든 규칙은 목록이나 구조화된 값 안의 모든 텍스트를 읽습니다. 계측이 JSON 텍스트가 아니라 목록으로 보내는 메시지도 마찬가지이며, 값의 형태는 유지됩니다. 프롬프트 안의 이메일 주소는 어디에 있든 마스킹됩니다. [민감한 데이터 스크럽](/docs/telemetry/drop-filters-and-scrub-rules#민감한-데이터-스크럽)을 참고하세요.

대화는 트레이스와 같은 권한으로 읽습니다. 프로젝트의 트레이스를 읽을 수 있는 사람만 대화를 읽을 수 있습니다. 회사 AI 도구의 대화는 예외입니다. 연결에서 따로 정하지 않는 한 프로젝트 소유자와 프로젝트 관리자만 읽을 수 있습니다([회사의 AI 도구](/docs/telemetry/ai-company-tools#개인정보-보호)).

## OneUptime이 읽는 속성

OneUptime은 OpenTelemetry GenAI 규칙과 함께 OpenLLMetry, OpenInference, Vercel AI SDK, LiteLLM이 쓰는 표기도 읽으므로, 일반적인 라이브러리는 그대로 작동합니다. 각 값에 대해 스팬이 가진 첫 번째 키가 우선합니다.

| 값 | 키(시도하는 순서) |
| --- | --- |
| 공급자 | `gen_ai.system`, `gen_ai.provider.name`, `llm.system`, `llm.provider` |
| 작업 | `gen_ai.operation.name`, `llm.request.type`, `openinference.span.kind` |
| 요청한 모델 | `gen_ai.request.model`, `llm.model_name`, `llm.request.model` |
| 응답한 모델 | `gen_ai.response.model`, `llm.response.model` |
| 입력 토큰 | `gen_ai.usage.input_tokens`, `gen_ai.usage.prompt_tokens`, `llm.token_count.prompt`, `llm.usage.prompt_tokens` |
| 출력 토큰 | `gen_ai.usage.output_tokens`, `gen_ai.usage.completion_tokens`, `llm.token_count.completion`, `llm.usage.completion_tokens` |
| 총 토큰 | `gen_ai.usage.total_tokens`, `llm.token_count.total`, `llm.usage.total_tokens` |
| 캐시에서 읽은 토큰 | `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_read_input_tokens`, `llm.token_count.prompt_details.cache_read` |
| 캐시에 쓴 토큰 | `gen_ai.usage.cache_write.input_tokens`, `gen_ai.usage.cache_creation.input_tokens`, `gen_ai.usage.cache_creation_input_tokens`, `llm.token_count.prompt_details.cache_write` |
| 비용(USD) | `gen_ai.usage.cost`, `gen_ai.usage.cost_usd`, `gen_ai.usage.total_cost`, `llm.usage.total_cost`, `gen_ai.cost.total_cost`, `litellm.cost.total` |
| 대화 | `gen_ai.conversation.id`, `session.id`, `langfuse.session.id`, `traceloop.association.properties.session_id`, `ai.telemetry.metadata.sessionId` |
| 에이전트 | `gen_ai.agent.name`, `agent.name` |
| 도구 | `gen_ai.tool.name`, `tool.name`, `ai.toolCall.name` |
| 종료 이유 | `gen_ai.response.finish_reasons`, `gen_ai.response.finish_reason`, `llm.response.finish_reason`, `ai.response.finishReason` |
| 오류 | `error.type` |

이 키 중 하나로 공급자, 모델, 작업, 에이전트, 도구를 밝히거나, `gen_ai.`, `llm.`, `openinference.`, `traceloop.`로 시작하는 속성을 가진 스팬은 AI 호출로 셉니다. `session.id`나 `error.type`만으로는 세지 않습니다. 일반 스팬에도 있기 때문입니다. 합계가 보고되지 않으면 총 토큰은 입력과 출력의 합입니다. `gen_ai.usage.total_tokens`와 `gen_ai.usage.cost` 키는 규칙에 포함되지 않으며, 규칙은 둘 다 정의하지 않습니다. 일반적인 계측이 보내기 때문에 OneUptime이 읽습니다.

공급자는 어떤 표기로 들어오든 규약의 이름으로 저장됩니다. `az.ai.openai`와 `azure_openai`는 `azure.ai.openai`로, `az.ai.inference`는 `azure.ai.inference`로, `OpenAI`는 `openai`로 저장됩니다. OpenAI SDK가 `openai`라고 부르지만 Azure OpenAI 또는 Microsoft Foundry 엔드포인트로 보낸 호출은 그 `server.address`나 OpenLLMetry의 `gen_ai.openai.api_base`로 판단해 `azure.ai.openai`로 저장됩니다. **호출**에는 공급자가 이름으로 표시되고, Azure 배포의 호출에는 요청한 배포와 그 아래에 호출을 처리하고 가격을 정한 모델이 표시됩니다.

입력 토큰에는 규약의 방식대로 캐시 토큰도 포함됩니다. 스팬의 캐시 수가 입력 수보다 크면 입력 수에서 캐시가 빠진 것이므로 OneUptime이 더합니다. Claude Code의 트레이스 베타는 `gen_ai.usage.*` 키를 보내지 않습니다. 모델 이름이 있는 스팬에서 OneUptime은 `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_creation_tokens`를 읽고, 두 캐시 수를 캐시가 빠진 `input_tokens`에 더합니다.

신원 키(누가 호출했는지와 그 팀)는 [직원 및 팀 귀속](/docs/telemetry/ai-coding-assistants#직원-및-팀-귀속)에 나와 있습니다.

### 프롬프트와 답변을 읽어 오는 위치

대화 보기는 호출의 메시지를 다음 순서로 읽습니다.

- `gen_ai.client.inference.operation.details` 이벤트.
- `gen_ai.input.messages`, `gen_ai.output.messages`, `gen_ai.system_instructions` 속성.
- 역할별 이전 이벤트: `gen_ai.system.message`, `gen_ai.user.message`, `gen_ai.assistant.message`, `gen_ai.tool.message`, `gen_ai.choice`. Azure의 AI Inference SDK나 Semantic Kernel이 보냈다면 메시지는 `gen_ai.event.content`에 있습니다.
- 인덱스가 붙은 속성: OpenLLMetry의 `gen_ai.prompt.N.content`와 `gen_ai.completion.N.content`, OpenInference의 `llm.input_messages.N.message.content`와 `llm.output_messages.N.message.content`.
- `gen_ai.prompt`, `gen_ai.completion`, `ai.prompt.messages`, `ai.response.text`, `input.value`, `output.value` 안의 메시지 배열.

호출의 스팬에 프롬프트나 응답이 없으면, 호출의 트레이스 ID와 스팬 ID를 가진 로그 레코드에서 읽습니다. 로그 신호로 보낸 같은 이벤트이며, 이름은 레코드의 `event.name` 속성이나 이벤트 이름 필드에 있습니다. 트레이스 ID만 있고 스팬 ID가 없는 레코드는 트레이스의 유일한 모델 호출이나, 그 레코드를 보낸 동안의 호출에 배정되며, 하나의 호출로 정해지지 않으면 제외됩니다. 스팬의 기록이 우선하므로, 두 방식으로 모두 기록된 호출도 각 메시지를 한 번만 보여 줍니다.

`gen_ai.output.messages` 에서 끝난 이유를 말하지 않는 모델의 메시지는 하나의 응답을 이루는 조각이며, 하나의 응답으로 표시됩니다. Gemini CLI가 10,000자 이후를 자르는 것처럼 클라이언트가 프롬프트나 응답을 자른 경우, 대화에는 잘린 곳 앞의 메시지가 표시되고 나머지가 없다고 알려 줍니다.

## 문제 해결

:::details 공급자 계정을 연결했는데 대화와 호출이 비어 있음
공급자 계정은 일별 사용량과 비용을 가져올 뿐 호출이나 대화는 가져오지 않습니다. 이는 앱에서 옵니다. **연결**의 **설정 점검**에서 AI 호출을 보내는 앱이 있는지 확인하고, [AI 호출 보내기](#ai-호출-보내기)에 나온 대로 보내세요.
:::

:::details 호출은 들어오지만 대화에 텍스트가 표시되지 않음
계측이 내용을 기록하지 않거나, 로그 이벤트로 보내는데 앱의 로그가 OneUptime에 도착하지 않고 있습니다. [오간 내용 기록하기](#오간-내용-기록하기)에 나온 대로 켜고, 로그도 트레이스와 함께 보내세요. 그 전에 만들어진 호출은 텍스트 없이 남습니다.
:::

:::details 채팅의 호출이 각각 별개의 대화로 표시됨
호출에 대화 ID가 없습니다. [호출을 대화로 묶기](#호출을-대화로-묶기)에 나온 대로 채팅의 모든 호출에 `gen_ai.conversation.id` 또는 `session.id`를 설정하세요.
:::

:::details 호출에 토큰은 표시되지만 비용이 $0
모델이 기본 제공 가격표에 없거나, 스팬이 모델을 지목하지 않습니다. **가격** 탭에서 모델의 가격을 추가하세요. 그 뒤에 도착하는 호출에는 가격이 매겨집니다. Azure OpenAI 호출에는 그 호출을 처리한 모델 `gen_ai.response.model`의 가격이 매겨집니다. 스팬에 모델이 없으면 배포 이름에 가격을 정하세요.
:::

:::details 사용량 탭에 사용량 메트릭 기준이라고 나오고 호출이 `—`로 표시됨
수치가 코딩 어시스턴트처럼 메트릭은 보내고 GenAI 스팬은 보내지 않는 서비스에서 왔습니다. 메트릭은 비용과 토큰을 담지만 호출별 세부 정보는 없으므로, 호출 셀은 비어 있습니다. [각 서비스는 보내는 데이터를 기준으로 셉니다](#각-서비스는-보내는-데이터를-기준으로-셉니다)를 참조하세요.
:::

:::details 사용량 탭의 비용이 호출의 비용을 모두 더한 것보다 적음
일부 스팬은 에이전트 실행이나 SDK 자체 스팬을 감싸는 프레임워크 스팬처럼, 안쪽 호출의 토큰과 비용을 반복합니다. **호출** 은 각 스팬을 그 자체의 수치와 함께 보여 주지만, 사용량 탭, 예산, **대화** 목록은 각 모델 호출을 한 번만 셉니다.
:::

:::details 예산 모니터가 두 상태 사이를 오감
모니터의 롤링 기간이 15분보다 짧아서 가끔 점을 찾지 못합니다. 30분으로 설정하세요.
:::

## 다음 단계

:::cards
- [AI 공급자 계정](/docs/telemetry/ai-provider-accounts): OpenAI, Anthropic, Azure, Bedrock, Vertex AI, Cursor 계정의 사용량과 비용을 코드 없이.
- [회사의 AI 도구](/docs/telemetry/ai-company-tools): 직원들이 Claude Enterprise와 Microsoft 365 Copilot에 묻는 내용.
- [AI 코딩 어시스턴트](/docs/telemetry/ai-coding-assistants): Claude Code, Cursor, Codex, Gemini CLI, Copilot의 엔지니어별 지출.
- [AI 게이트웨이](/docs/telemetry/ai-gateways): LiteLLM 또는 Portkey 게이트웨이 하나로 모든 앱의 모델 호출을 트레이스합니다.
- [AI 에이전트 서킷 브레이커](/docs/telemetry/ai-agent-circuit-breaker): 예산 경고가 발생하면 폭주하는 에이전트를 멈춥니다.
- [OpenTelemetry](/docs/telemetry/open-telemetry): 모든 신호의 엔드포인트, 수집 키, 한도.
:::
