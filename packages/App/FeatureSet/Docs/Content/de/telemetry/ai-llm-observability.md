# KI- / LLM-Observability

Lesen Sie jede Unterhaltung, die Ihre KI geführt hat, spielen Sie sie so ab, wie sie geschehen ist, und erfahren Sie, wenn sie schlecht antwortet. OneUptime baut all das aus Standard-OpenTelemetry: Wenn Ihre App Spans mit den **GenAI-Semantikkonventionen** (`gen_ai.*`) sendet, bekommen Sie Unterhaltungen, Warnungen, Nutzung und Kosten, ohne proprietäres SDK.

:::cards
- [Drei Wege hinein](#drei-wege-hinein): Ihre Apps, Ihre KI-Anbieterkonten und die KI-Tools Ihres Unternehmens.
- [Einrichten](#in-fünf-schritten-einrichten): Fünf Schritte, vom ersten Span bis zu markierten Antworten.
- [Eine Unterhaltung abspielen](#eine-unterhaltung-lesen-und-abspielen): Einen Chat so lesen, wie die Person ihn gesehen hat, im Tempo, in dem er geschah.
- [Gewarnt werden](#erfahren-wenn-die-ki-schlecht-antwortet): Fertige Warnungen für Antworten, die fehlschlagen, verweigert, abgeschnitten, markiert oder langsam sind.
- [Die Ausgaben im Blick](#sehen-wer-was-ausgibt): Kosten nach Person, Team, Modell und App, mit Tagesbudgets.
:::

## So funktioniert es

Die GenAI-Instrumentierung Ihrer App exportiert jeden Aufruf des Modells als OpenTelemetry-Span. Sobald der Span ankommt, liest OneUptime seine `gen_ai.*`-Attribute, prüft die Antwort auf Probleme, bepreist den Aufruf und ordnet ihn seiner Unterhaltung zu.

```mermaid title="Von den KI-Aufrufen Ihrer App zu OneUptime"
flowchart TB
    app["GenAI-Instrumentierung<br/>Ihrer App"] -->|"Spans über OTLP"| ingest["OneUptime-Ingest"]
    ingest --> check["Prüft die Antwort,<br/>bepreist den Aufruf"]
    ingest --> group["Findet die Unterhaltung<br/>des Aufrufs"]
    check --> tabs["Unterhaltungen, Aufrufe,<br/>Nutzung, Warnungen,<br/>Budgets"]
    group --> tabs
```

Öffnen Sie **Produkte → LLM-Observability** unter **Observability**. Das Produkt hat sieben Tabs:

| Tab | Was er zeigt |
| --- | --- |
| **Unterhaltungen** | Jede Unterhaltung, die Ihre KI geführt hat, die mit Handlungsbedarf zuerst. Über der Liste: Unterhaltungen, KI-Antworten, wie viele Aufmerksamkeit brauchen, Kosten und die typische Antwortzeit. |
| **Aufrufe** | Jeder Modell-, Embedding-, Agenten- und Tool-Aufruf. Filtern Sie nach Dienst, Anbieter, Modell, Operation, Person, Team, Unterhaltung oder Status; ein fehlgeschlagener Aufruf nennt seinen Fehler unter seinem Status. Ein Klick öffnet den Aufruf im Trace-Viewer. |
| **Nutzung** | Aufrufe, Tokens und Kosten eines Zeitraums, gereiht nach Mitarbeiter, Team, Modell, Anbieter oder App; unter **Anbieterkonten**, was Ihren verbundenen Konten berechnet wurde. |
| **Warnungen** | Fertige Warnungen für den Fall, dass die KI schlecht antwortet, und Ihre KI- / LLM-Monitore. |
| **Budgets** | Tägliche Kostenlimits, als Metriken veröffentlicht, auf die Sie Warnungen setzen können. |
| **Preise** | Ihre eigenen Preise für Modelle, die die integrierte Preisliste nicht kennt. |
| **Verbinden** | Die drei Wege hinein, nebeneinander, jeder abgehakt, sobald er funktioniert. |

Im Trace-Viewer hat der Span jedes KI-Aufrufs außerdem einen Tab **LLM**: Anbieter, Modell, Tokens, Kosten, Anfrageparameter sowie den Prompt und die Antwort.

## Drei Wege hinein

Alle drei liegen unter **Produkte → LLM-Observability → Verbinden**. Nutzen Sie einen, zwei oder alle: Alles landet in denselben **Unterhaltungen**, **Nutzung**, **Warnungen** und **Budgets**.

| Weg hinein | Was Sie bekommen | Wie |
| --- | --- | --- |
| **Deine Apps** | Jeder KI-Aufruf, während er passiert: die Unterhaltung, die Person, der Prompt und die Antwort, Tokens, Kosten und Fehler | OpenTelemetry aus Ihrem Code oder einem Gateway, in fünf Schritten |
| **Deine KI-Anbieterkonten** | Was jedes Konto bei OpenAI, Anthropic, Azure, Bedrock, Vertex AI oder Cursor verbraucht und gekostet hat, pro Tag oder pro Stunde | Zugangsdaten, die nur lesen, und kein Code: [KI-Anbieterkonten](/docs/telemetry/ai-provider-accounts) |
| **Die KI-Tools deines Unternehmens** | Was Ihre Leute Claude Enterprise oder Microsoft 365 Copilot fragen, pro Person | Zugangsdaten, die nur lesen, und kein Code: [KI-Tools im Unternehmen](/docs/telemetry/ai-company-tools) |

Anbieterkonten und Coding-Assistenten bringen Nutzung und Kosten, nie einen Aufruf: Diese füllen **Nutzung**, und **Unterhaltungen** und **Aufrufe** bleiben leer, bis Ihre Apps ihre KI-Aufrufe senden oder ein KI-Tool des Unternehmens verbunden ist. [Prüfen, was ankommt](#prüfen-was-ankommt) zeigt, welcher Weg was bringt.

## Prüfen, was ankommt

Die **Einrichtungsprüfung** oben auf **Verbinden** sagt, was jeder Weg hinein gerade bringt, und **Erneut prüfen** liest sie erneut. Eine leere Liste unter **Unterhaltungen** oder **Aufrufe** beginnt mit demselben Befund und einer Schaltfläche für den nächsten Schritt.

| Was sie findet | Was zu tun ist |
| --- | --- |
| Keine App hat einen KI-Aufruf gesendet | [Ihre KI-Aufrufe senden](#ihre-ki-aufrufe-senden): Verbundene Anbieterkonten bringen Nutzung und Kosten pro Tag, nie einen Aufruf |
| Eine App ruft die API eines KI-Anbieters auf, und keine GenAI-Instrumentierung zeichnet das auf | Fügen Sie eine für die Sprache der App hinzu: Die Prüfung fand die HTTP-Client-Spans der App zu `api.openai.com`, `*.openai.azure.com`, `*.services.ai.azure.com` oder zur API eines anderen KI-Anbieters |
| Aufrufe kommen ohne Prompts oder Antworten an | [Festhalten, was gesagt wurde](#festhalten-was-gesagt-wurde), auf den Spans oder als Log-Ereignisse |
| Prompts und Antworten kommen als Log-Ereignisse an | Nichts: Unterhaltungen lesen sie, und wer die Logs der App lesen darf, kann sie auch auf der Seite **Protokolle** lesen |
| Die Aufrufe liegen knapp außerhalb des Zeitraums | Die Liste bietet den Zeitraum an, der den neuesten enthält |
| Ein Anbieterkonto liest keine Nutzung | Seine Zeile nennt den letzten Tag mit Nutzung oder den ersten gelesenen Tag; eine Azure-Verbindung, die keine Ressource findet, braucht Monitoring Reader dort, wo die Ressourcen liegen |

## Bevor Sie beginnen

- Ein OneUptime-Projekt, in dem Sie einen Telemetrie-Ingestion-Schlüssel erstellen können.
- Eine App, die ein Modell aufruft, und eine GenAI-Instrumentierung für ihre Sprache: **OpenLLMetry** (Traceloop), **OpenInference** (Arize), das **Vercel AI SDK** oder die OpenTelemetry-Instrumentierungen für OpenAI, Anthropic und Gemini.

> [!TIP]
> Modellverkehr, der über ein Gateway wie LiteLLM oder Portkey läuft, können Sie aus dem Gateway exportieren statt aus jeder App: siehe [KI-Gateways](/docs/telemetry/ai-gateways). Für die Coding-Assistenten Ihrer Entwickler siehe [KI-Coding-Assistenten](/docs/telemetry/ai-coding-assistants).

## In fünf Schritten einrichten

Der erste Schritt genügt, um Aufrufe zu sehen. Jeder weitere Schritt zeigt mehr.

:::steps
### Ihre KI-Aufrufe senden

Wählen Sie unter **Deine Apps** auf **Verbinden** einen Ingestion-Schlüssel oder erstellen Sie einen, und kopieren Sie das Snippet für Ihre Sprache mit Ihrem Endpunkt und Schlüssel darin. Oder erstellen Sie einen Schlüssel unter **Projekteinstellungen → Telemetrie & APM → Ingestion-Schlüssel** (der [OpenTelemetry-Schnellstart](/docs/telemetry/open-telemetry#einen-ingestion-schlüssel-erstellen) zeigt den Weg) und richten Sie Ihre Instrumentierung auf OneUptime:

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

Jeder davon verfolgt Aufrufe an OpenAI, Azure OpenAI und Microsoft Foundry gleichermaßen. Setzen Sie unter .NET und Java auch die Variablen des Tabs OpenTelemetry SDK: Die Bibliotheken OpenAI und Azure.AI.OpenAI verfolgen ihre Aufrufe, sobald ihr Schalter an ist, und der Java-Agent verfolgt das OpenAI Java SDK.

Betreiben Sie OneUptime selbst? Verwenden Sie `https://YOUR-ONEUPTIME-HOST/otlp` statt `https://oneuptime.com/otlp`. Rufen Sie Ihr Modell einmal auf, und der Aufruf erscheint unter **Aufrufe**.

### Festhalten, was gesagt wurde

Eine Unterhaltung zeigt, was Menschen gefragt und was die KI geantwortet hat, nur wenn Ihre Instrumentierung es aufzeichnet. OpenLLMetry zeichnet Prompts und Antworten auf, solange Sie nicht `TRACELOOP_TRACE_CONTENT=false` setzen. Die OpenTelemetry-Instrumentierungen zeichnen sie nur auf, wenn Sie darum bitten:

```bash
export OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT=true
```

Neuere OpenTelemetry-Instrumentierungen erwarten `span_only`, `event_only` oder `span_and_event` statt `true`. Ohne aufgezeichneten Inhalt zeigt eine Unterhaltung trotzdem ihre Zeiten, Kosten und Probleme. Prompts können sensible Daten enthalten: [Datenschutz und Schwärzung](#datenschutz-und-schwärzung) zeigt, wie Sie sie vor dem Speichern maskieren.

Unterhaltungen lesen, was auf dem Span des Aufrufs aufgezeichnet ist, und die Log-Ereignisse, die die App mit der Trace- und Span-ID des Aufrufs sendet. Die OpenTelemetry-Instrumentierung für Python zeichnet es mit `span_only` auf dem Span auf; die Instrumentierungen für JavaScript und Java und die für Python mit `true` oder `event_only` senden es als Log-Ereignisse, die mit den Logs der App bei OneUptime ankommen. Das AI Inference SDK von Azure zeichnet es mit `AZURE_TRACING_GEN_AI_CONTENT_RECORDING_ENABLED=true` auf dem Span auf, Microsoft.Extensions.AI mit `EnableSensitiveData`; die OpenAI-Bibliothek für .NET zeichnet nichts auf.

### Aufrufe zu Unterhaltungen gruppieren

Eine Chat-App ruft das Modell einmal pro Runde auf. Setzen Sie `gen_ai.conversation.id` (oder `session.id`) bei jedem KI-Aufruf auf die ID Ihres Chats, dann erscheint jeder Chat als eine Unterhaltung, egal wie viele Aufrufe und Traces er brauchte. Mit OpenLLMetry setzen Sie sie einmal pro Anfrage:

```python
from traceloop.sdk import Traceloop

Traceloop.set_association_properties({
    "session_id": chat.id,
    "user_email": user.email,
})
```

Mit dem Vercel AI SDK übergeben Sie die ID des Chats als `experimental_telemetry: { metadata: { sessionId } }`. Aufrufe ohne Unterhaltungs-ID erscheinen trotzdem, je eine Anfrage (ein Trace).

### Sagen, wer gefragt hat

Setzen Sie bei jedem KI-Aufruf `user.id` oder `user.email` (die Association-Property oben setzt die E-Mail). Dann zeigt jede Unterhaltung, mit wem sie geführt wurde, Sie können die Liste nach Person durchsuchen, und der Tab **Nutzung** reiht die Ausgaben nach Mitarbeiter. [Zuordnung zu Mitarbeitern und Teams](/docs/telemetry/ai-coding-assistants#zuordnung-zu-mitarbeitern-und-teams) listet jeden Identitätsschlüssel, den OneUptime liest.

### Schlechte Antworten markieren

OneUptime prüft jede Antwort beim Eintreffen und markiert, was mit ihr schiefgelaufen ist:

| Problem | Was es bedeutet | Erkannt an |
| --- | --- | --- |
| Fehlgeschlagen | Der Aufruf endete mit einem Fehler, es kam keine Antwort an | Span-Status Error, `error.type` oder einem Abschlussgrund `error` |
| Verweigert | Die KI hat abgelehnt, oder ein Sicherheitsfilter hat die Antwort blockiert | Einem Abschlussgrund für Verweigerung oder Sicherheit (`content_filter`, `refusal`, `SAFETY` und ähnliche), einer Verweigerung in der Antwort oder einer Antwort, die mit einer englischen Standardablehnung beginnt |
| Abgeschnitten | Die Antwort endete am Token-Limit | Einem Abschlussgrund `length`, `max_tokens` oder `MAX_TOKENS` |
| Leer | Kein Text und kein Tool-Aufruf | Aufgezeichnetem Inhalt, der nichts enthält, oder 0 Ausgabe-Tokens |
| Markiert | Eine Bewertung, die Ihre App gesendet hat, nennt die Antwort schlecht | Einem `gen_ai.evaluation.result`-Ereignis |

Die ersten vier brauchen nichts von Ihnen. Um eine Antwort zu markieren, die Ihr Guardrail, Ihre Evaluation oder ein Daumen-runter-Knopf ablehnt, fügen Sie dem Span der Antwort, solange er offen ist, ein `gen_ai.evaluation.result`-Ereignis hinzu, mit `gen_ai.evaluation.score.label` auf `fail`:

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

Labels wie `incorrect`, `wrong`, `unhelpful`, `toxic`, `unsafe` und `hallucination` zählen ebenfalls als durchgefallen. OneUptime schickt Ihre Unterhaltungen nie an eine andere KI zur Bewertung: Jede Prüfung liest nur, was der Aufruf selbst mitbringt.
:::

## Eine Unterhaltung lesen und abspielen

Eine Unterhaltung öffnet sich vollständig, so wie eine Chat-App ihren Verlauf zeigt: was die Person gesagt hat, rechts; die Antworten der KI links, mit Modell, Zeit, Tokens und Kosten; Tool-Aufrufe dazwischen; und was schiefging, dort markiert, wo es geschah. **Details** unter einer Antwort zeigt, warum sie endete, ihre Bewertungen und einen Link zum Aufruf in Traces.

Die Leiste unten spielt die Unterhaltung so ab, wie die Person sie erlebt hat:

| Steuerung | Was sie tut |
| --- | --- |
| **Erneut abspielen** | Spielt die Unterhaltung ab der ersten Nachricht ab, im Tempo, in dem sie geschah. „KI antwortet…“ zählt hoch, während eine Antwort unterwegs ist. Klicken Sie auf die Uhrzeit einer Nachricht, um ab dort abzuspielen. |
| **Wartezeiten überspringen** | Standardmäßig an: kürzt jede Stille, die länger als 3 Sekunden ist. |
| `1x` | Ändert die Geschwindigkeit: 1x, 2x, 4x oder 8x. |
| **K**, **J** oder **←**, **L** oder **→** | Abspielen oder anhalten, eine Nachricht zurück, eine Nachricht vor. |

Die Adresse der Seite merkt sich die Nachricht, an der eine Wiedergabe stehen blieb (`?step=`), sodass ein geteilter Link an diesem Moment öffnet.

## Erfahren, wenn die KI schlecht antwortet

Der Tab **Warnungen** listet die Warnungen, die die meisten KI-Apps brauchen. Wenn Sie eine wählen, öffnet sich **Monitor erstellen** ausgefüllt, und Sie können vor dem Speichern alles ändern:

| Warnung | Wann sie Sie benachrichtigt | Schweregrad |
| --- | --- | --- |
| Antworten gehen schief | Mehr als 5 % der Antworten in 15 Minuten schlagen fehl, werden verweigert, abgeschnitten, sind leer oder markiert | Warning |
| KI-Aufrufe schlagen fehl | Mehr als 10 % der Aufrufe des Modells in 5 Minuten enden mit einem Fehler | Critical |
| Die KI verweigert Antworten | Mehr als 5 % der Antworten in 30 Minuten sind Verweigerungen | Warning |
| Antworten werden abgeschnitten | 3 oder mehr Antworten in 30 Minuten enden am Token-Limit | Warning |
| Antworten werden markiert | Eine Bewertung nennt eine Antwort schlecht | Warning |
| Antworten sind langsam | Mehr als 10 % der Antworten in 15 Minuten dauern länger als 30 Sekunden | Warning |
| Die KI antwortet nicht mehr | Die KI gibt 30 Minuten lang keine Antworten | Critical |

Die Warnungen auf einen Anteil der Antworten warten außerdem auf mindestens 3 schlechte Antworten, sodass eine schlechte von zwei Antworten niemanden alarmiert. Eine Critical-Warnung nimmt den schwersten Warnungsschweregrad Ihres Projekts, eine Warning-Warnung den nächsten: in einem neuen Projekt High und Low.

Jede Warnung ist ein Monitor vom Typ **KI / LLM**. Seine Einstellungen legen fest, was als schlechte Antwort zählt (**Eine Antwort als schlecht zählen, wenn sie**, **Oder länger dauert als (Sekunden)**), wie weit jede Prüfung zurückschaut (**Zeitfenster**, standardmäßig 15 Minuten), welche **Apps** er beobachtet und, unter **Weitere Felder**, welches **Modell**. Eine **Vorschau** zeigt, was der Monitor gerade zählen würde. Seine Kriterien vergleichen drei Zahlen: **Schlechte KI-Antworten (in %)**, **Schlechte KI-Antworten** und **KI-Antworten**.

Eine fertige Warnung löst eine Warnung aus, die sich selbst auflöst, und zeigt den Monitor als **Degraded**, solange die Antworten schlecht sind. Ihr Vorfall ist ausgefüllt, aber ausgeschaltet: Schalten Sie ihn ein, um stattdessen jemanden zu alarmieren.

## Sehen, wer was ausgibt

Der Tab **Nutzung** zeigt die Aufrufe, Tokens und Kosten eines Zeitraums (die letzten 7 Tage, wenn Sie keinen anderen wählen) und eine Tabelle der Top 25 nach einer von fünf Aufschlüsselungen: **Mitarbeiter**, **Team**, **Modell**, **Anbieter** und **Anwendung / Dienst**. Aufrufe, die niemanden nennen, werden unter **Nicht zugeordnet** gezählt, nie verworfen. Die Fehlerquote unter **KI-Aufrufe** öffnet **Aufrufe** mit den Aufrufen des Zeitraums, die fehlschlugen, mit **Status** auf **Fehler**.

Das sind **Deine KI-Aufrufe**. Wählen Sie stattdessen **Anbieterkonten**, um zu sehen, was Ihren verbundenen Konten bei OpenAI, Anthropic, Azure, Bedrock, Vertex AI und Cursor berechnet wurde: siehe [KI-Anbieterkonten](/docs/telemetry/ai-provider-accounts#die-nutzung-ansehen). Beides wird nie addiert.

Personen und Teams kommen aus Identitätsattributen des Aufrufs: siehe [Zuordnung zu Mitarbeitern und Teams](/docs/telemetry/ai-coding-assistants#zuordnung-zu-mitarbeitern-und-teams).

### Jeder Dienst wird aus dem gezählt, was er sendet

KI-Nutzung kommt in zwei Formen an. GenAI-Spans sind KI-Aufrufe: einer pro Aufruf, mit Modell, Tokens und Kosten. GenAI-Metriken sind Nutzungsmetriken: Zähler für Tokens und Kosten, die die meisten Coding-Assistenten statt Spans senden und manche Instrumentierungen neben ihren Spans, für dieselben Aufrufe. Beides zu addieren würde diese Aufrufe doppelt zählen, also zählt OneUptime jeden Dienst aus einem von beiden: seine Tokens aus seinen KI-Aufrufen, wenn sie Tokens melden, und sonst aus seinen Nutzungsmetriken, und seine Kosten genauso, für sich. Ein Coding-Assistent, der nur Metriken sendet, wird so neben den Apps gezählt, die Spans senden, im selben Projekt, und eine App, die beides sendet, einmal.

```mermaid title="Woher die Tokens oder Kosten eines Dienstes kommen"
flowchart TB
    spans{"Melden seine<br/>KI-Aufrufe sie?"}
    spans -->|"Ja"| fromSpans["Aus KI-Aufrufen<br/>gezählt"]
    spans -->|"Nein"| metrics{"Melden seine<br/>Nutzungsmetriken sie?"}
    metrics -->|"Ja"| fromMetrics["Aus Nutzungs-<br/>metriken gezählt"]
    metrics -->|"Nein"| nothing["Nichts<br/>zu zählen"]
```

| Wo | Aus KI-Aufrufen | Aus Nutzungsmetriken |
| --- | --- | --- |
| Eingabe- und Ausgabe-Tokens | Die Tokens jedes Modellaufrufs, einmal | Die Tokens eines Dienstes, wenn seine KI-Aufrufe keine melden |
| Kosten (USD) | Die Kosten jedes Modellaufrufs, einmal | Die Kosten eines Dienstes, wenn seine KI-Aufrufe keine melden, mit den Mikro-USD-Kosten von Codex in USD umgerechnet |
| KI-Aufrufe | Jeder KI-Aufruf, wie **Aufrufe** sie auflistet | Nie: Eine Metrik zählt keine Aufrufe |
| Tabellen **Mitarbeiter**, **Team**, **Modell**, **Anbieter**, **Anwendung / Dienst** | Aufrufe, Tokens und Kosten jeder Zeile | Tokens und Kosten der aus Metriken gezählten Dienste, unter der Person, dem Team, dem Modell oder dem Anbieter, den ihre Punkte nennen |
| Unterhaltungen | Aus KI-Aufrufen gebaut | Nie |

Unter jeder Zahl sagt der Tab Nutzung, woher sie kommt: **Aus KI-Aufrufen**, **Aus Nutzungsmetriken** oder **Aus KI-Aufrufen und Nutzungsmetriken**, wenn manche Dienste Aufrufe und andere Metriken gesendet haben. Eine aus Nutzungsmetriken gezählte Tabellenzeile sagt es unter ihrem Namen, und ihre Zelle für Aufrufe zeigt `—`, wenn sie keinen KI-Aufruf hat, weil eine Metrik keine Details pro Aufruf hat; der Kopf der Tabelle nennt die aus Nutzungsmetriken gezählten Dienste, außer bei **Anwendung / Dienst**, deren Zeilen die Dienste selbst sind. Eine Nutzungsmetrik, die keinen Dienst nennt, wird unter **Unbekannter Dienst** gezählt, einem Dienst wie jedem anderen. Wenn Ihre Rolle Traces lesen darf, aber keine Metriken, bleiben die Nutzungsmetriken weg, und die Tabelle sagt es.

Jeder Modellaufruf wird einmal gezählt. Ein Agentenlauf oder der Span eines Frameworks um den eigenen Span des SDKs wiederholt oft die Tokens und Kosten der Aufrufe darin: Die Tokens eines Spans oder seine Kosten bleiben weg, wo immer ein Aufruf darin sie meldet, und ein Agentenlauf behält seine eigenen Zahlen, wenn kein Aufruf darin welche meldet. Budgets und die Liste **Unterhaltungen** zählen genauso, während **Aufrufe** jeden Span mit seinen eigenen Zahlen auflistet.

Eine Token- oder Kostenmetrik ist ein Zähler. Die Punkte eines Delta-Zählers werden addiert; ein kumulativer Zähler, der Standard der OpenTelemetry-SDKs, zählt, um wie viel er im Zeitraum gewachsen ist, jede Serie für sich, sodass eine jede Minute exportierte laufende Summe einmal gezählt wird, und ein Rückgang gilt als Neustart bei 0, so wie `increase()` von Prometheus ihn liest. Budgets zählen GenAI-Metriken genauso.

## Was ein Aufruf kostet

Kosten, die Ihre Instrumentierung meldet (`gen_ai.usage.cost`), werden unverändert verwendet, auch wenn sie 0 sind. Meldet sie keine, schätzt OneUptime sie beim Eintreffen des Spans, aus seinen Token-Zahlen und einer integrierten Preisliste für gängige Modelle von OpenAI, Anthropic, Google Gemini, Mistral, DeepSeek, xAI, Cohere, Amazon Nova und Meta Llama. Bepreist wird zuerst das ausgelieferte Modell, dann das angefragte.

Jedes Modell wird zu seinem eigenen Preis berechnet, in welcher Form seine ID auch kommt: `gpt-4o-2024-08-06` ist GPT-4o, und `claude-opus-4-5-20251101`, `us.anthropic.claude-opus-4-5-20251101-v1:0`, `claude-opus-4-5@20251101` und `anthropic/claude-opus-4.5` sind alle Claude Opus 4.5. Ein neueres Release übernimmt nie den Preis eines älteren Modells: Ein Modell, das die Liste nicht kennt, wird nie geraten, und seine Kosten bleiben 0, bis Sie es bepreisen.

Tokens, die ein Span als aus dem Prompt-Cache des Anbieters gelesen oder in ihn geschrieben meldet, werden zu den Cache-Preisen des Anbieters berechnet, Schreibvorgänge zum 5-Minuten-Preis, und ein Modell, das für einen langen Prompt mehr verlangt, etwa Claude Haiku 5.5 über 100.000 Tokens, wird nach der Länge seines Prompts bepreist. Schätzungen sind Listenpreise: Batch-Rabatte, schnelle Modi und regionale Aufschläge werden nicht angewendet.

Um ein Modell selbst zu bepreisen (ein ausgehandelter Tarif, ein Fine-Tune oder ein selbst betriebenes Modell), fügen Sie es im Tab **Preise** unter **Benutzerdefinierte LLM-Preise** hinzu: ein **Modellpräfix**, ein **Eingabepreis (USD pro 1 Mio. Tokens)** und ein **Ausgabepreis (USD pro 1 Mio. Tokens)**. Das längste passende Präfix gewinnt über Ihre Preise und die integrierte Liste hinweg; bei Gleichstand gewinnt Ihr Preis. Ihr Preis gilt für jeden Eingabe-Token, ob aus dem Cache oder nicht. Ein Preis gilt für Aufrufe, die wenige Sekunden nach dem Speichern ankommen; bereits gespeicherte Aufrufe behalten ihre Kosten.

## Tägliche Kostenbudgets

Ein Budget verfolgt die Ausgaben eines Tages in USD, über den UTC-Tag. Alle 15 Minuten addiert OneUptime die KI-Ausgaben des Tages (jeden Dienst aus seinen KI-Aufrufen oder, wenn seine Aufrufe keine Kosten melden, aus seinen Kostenmetriken), zeigt sie am Budget und veröffentlicht zwei Metriken. Ein Budget, dessen **Ausgaben zählen aus** auf **Anbieterkonten** steht, zählt stattdessen, was Ihren verbundenen Konten berechnet wurde: siehe [KI-Anbieterkonten](/docs/telemetry/ai-provider-accounts#budgets-und-warnungen).

| Metrik | Was sie ist |
| --- | --- |
| `oneuptime.llm.budget.spend.usd` | Die bisherigen Ausgaben des Tages, in USD |
| `oneuptime.llm.budget.percent.used` | Die Ausgaben in Prozent des Tageslimits |

Beide tragen `oneuptime.llm.budget.id` und `oneuptime.llm.budget.name` sowie den Geltungsbereich des Budgets, wenn es einen hat.

:::steps
### Das Budget erstellen

Klicken Sie im Tab **Budgets** auf **LLM-Kostenbudget erstellen**. Geben Sie ihm einen Namen und ein **Tagesbudget (USD)**, und lassen Sie den Geltungsbereich für das ganze Projekt leer oder wählen Sie einen **Dienst (optional)**, einen **LLM-Anbieter (optional)** oder ein **LLM-Modell (optional)**. Mehrere Budgets können verschiedene Bereiche beobachten.

### Darauf warnen

Erstellen Sie eine [Metriken-Überwachung](/docs/monitor/metrics-monitor) auf `oneuptime.llm.budget.percent.used`, gefiltert nach `oneuptime.llm.budget.id` (der Name ändert sich, wenn Sie das Budget umbenennen). Fügen Sie ein Kriterium `>= 80` hinzu, das eine Warnung auslöst, und eines `>= 100`, das eine kritische Warnung auslöst.

### Das Fenster vergrößern

Setzen Sie das rollierende Fenster des Monitors auf 30 Minuten. Ein Budget veröffentlicht alle 15 Minuten einen Punkt, sodass das Standardfenster von 1 Minute zwischen zwei Punkten nichts fände.
:::

Eine Budgetwarnung kann auch einen Workflow starten, der einen außer Kontrolle geratenen Agenten stoppt: siehe [Schutzschalter für KI-Agenten](/docs/telemetry/ai-agent-circuit-breaker).

## Dashboards und Metrikwarnungen

GenAI-Metriken wie `gen_ai.client.token.usage` und `gen_ai.client.operation.duration` kommen als gewöhnliche OpenTelemetry-Metriken an. Stellen Sie sie in einem [Dashboard](/docs/dashboards/index) dar oder warnen Sie darauf mit einer [Metriken-Überwachung](/docs/monitor/metrics-monitor), zum Beispiel wenn das p95 von `gen_ai.client.operation.duration` eine Schwelle überschreitet, gruppiert nach Modell.

## Datenschutz und Schwärzung

KI-Aufrufe werden als Trace-Spans gespeichert, daher gelten die **Scrub-Regeln** und **Drop-Filter** der Traces für sie: Maskieren Sie ein Attribut oder verwerfen Sie einen Span, bevor er gespeichert wird. Beides finden Sie unter **Traces → Einstellungen**. Die Spalte mit der E-Mail des Mitarbeiters wird mit dem Attribut bereinigt, aus dem sie gelesen wurde, sodass eine Regel, die E-Mails maskiert, sie ebenfalls erfasst.

Eine Person, die eine Bereinigungsregel verborgen hat, wird nie als Person gezeigt. **Unterhaltungen** und **Aufrufe** zeigen die ID eines Aufrufs, wenn eine Regel seine E-Mail verborgen, die ID aber unverändert gelassen hat, und **Von einer Bereinigungsregel verborgen**, wenn eine Regel jeden Namen des Aufrufs verborgen hat, ob sie ihn geschwärzt, maskiert oder gehasht hat. **Aufrufe** zeigt ein Team, das eine Regel verborgen hat, genauso.

Als Log-Ereignisse gesendete Prompts und Antworten werden als Logs gespeichert, daher gelten für sie die **Scrub-Regeln** und **Drop-Filter** der Logs, unter **Protokolle → Einstellungen**: Eine Regel, die E-Mails in den Traces maskiert, maskiert sie nicht in Log-Ereignissen. Eine Unterhaltung zeigt sie nur denen, die auch die Logs dieser App lesen dürfen, und diese finden sie auch auf der Seite **Protokolle**.

In beiden Fällen liest eine Regel jeden Text in einer Liste oder einem strukturierten Wert, etwa Nachrichten, die eine Instrumentierung als Liste statt als JSON-Text sendet, und behält die Form des Werts bei: Eine E-Mail-Adresse in einem Prompt wird maskiert, wo immer sie steht. Siehe [Sensible Daten bereinigen](/docs/telemetry/drop-filters-and-scrub-rules#sensible-daten-bereinigen).

Unterhaltungen werden mit derselben Berechtigung gelesen wie Traces: Wer die Traces des Projekts lesen darf, darf seine Unterhaltungen lesen, und niemand sonst. Die Unterhaltungen eines KI-Tools des Unternehmens sind die Ausnahme: Nur Projektinhaber und Projektadministratoren können sie lesen, es sei denn, seine Verbindung sagt etwas anderes ([KI-Tools im Unternehmen](/docs/telemetry/ai-company-tools#datenschutz)).

## Attribute, die OneUptime liest

OneUptime liest die OpenTelemetry-GenAI-Konventionen und die Schreibweisen von OpenLLMetry, OpenInference, dem Vercel AI SDK und LiteLLM, sodass die gängigen Bibliotheken so funktionieren, wie sie sind. Für jeden Wert gewinnt der erste Schlüssel, den ein Span trägt:

| Wert | Schlüssel, in der Reihenfolge, in der sie probiert werden |
| --- | --- |
| Anbieter | `gen_ai.system`, `gen_ai.provider.name`, `llm.system`, `llm.provider` |
| Operation | `gen_ai.operation.name`, `llm.request.type`, `openinference.span.kind` |
| Angefragtes Modell | `gen_ai.request.model`, `llm.model_name`, `llm.request.model` |
| Ausgeliefertes Modell | `gen_ai.response.model`, `llm.response.model` |
| Eingabe-Tokens | `gen_ai.usage.input_tokens`, `gen_ai.usage.prompt_tokens`, `llm.token_count.prompt`, `llm.usage.prompt_tokens` |
| Ausgabe-Tokens | `gen_ai.usage.output_tokens`, `gen_ai.usage.completion_tokens`, `llm.token_count.completion`, `llm.usage.completion_tokens` |
| Gesamt-Tokens | `gen_ai.usage.total_tokens`, `llm.token_count.total`, `llm.usage.total_tokens` |
| Aus dem Cache gelesene Tokens | `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_read_input_tokens`, `llm.token_count.prompt_details.cache_read` |
| In den Cache geschriebene Tokens | `gen_ai.usage.cache_write.input_tokens`, `gen_ai.usage.cache_creation.input_tokens`, `gen_ai.usage.cache_creation_input_tokens`, `llm.token_count.prompt_details.cache_write` |
| Kosten (USD) | `gen_ai.usage.cost`, `gen_ai.usage.cost_usd`, `gen_ai.usage.total_cost`, `llm.usage.total_cost`, `gen_ai.cost.total_cost`, `litellm.cost.total` |
| Unterhaltung | `gen_ai.conversation.id`, `session.id`, `langfuse.session.id`, `traceloop.association.properties.session_id`, `ai.telemetry.metadata.sessionId` |
| Agent | `gen_ai.agent.name`, `agent.name` |
| Tool | `gen_ai.tool.name`, `tool.name`, `ai.toolCall.name` |
| Abschlussgrund | `gen_ai.response.finish_reasons`, `gen_ai.response.finish_reason`, `llm.response.finish_reason`, `ai.response.finishReason` |
| Fehler | `error.type` |

Ein Span zählt als KI-Aufruf, wenn er mit einem dieser Schlüssel einen Anbieter, ein Modell, eine Operation, einen Agenten oder ein Tool nennt oder irgendein Attribut trägt, das mit `gen_ai.`, `llm.`, `openinference.` oder `traceloop.` beginnt. Eine `session.id` oder ein `error.type` allein macht ihn nicht dazu, denn gewöhnliche Spans tragen sie auch. Gesamt-Tokens sind Eingabe plus Ausgabe, wenn keine Summe gemeldet wird. Die Schlüssel `gen_ai.usage.total_tokens` und `gen_ai.usage.cost` gehören nicht zu den Konventionen, die keinen von beiden definieren; OneUptime liest sie, weil gängige Instrumentierungen sie senden.

Der Anbieter wird unter dem Namen der Konventionen gespeichert, in welcher Schreibweise er auch ankommt: `az.ai.openai` und `azure_openai` als `azure.ai.openai`, `az.ai.inference` als `azure.ai.inference`, `OpenAI` als `openai`. Ein Aufruf, den ein OpenAI-SDK `openai` nennt, aber an einen Endpunkt von Azure OpenAI oder Microsoft Foundry sendet, erkannt an seiner `server.address` oder an `gen_ai.openai.api_base` von OpenLLMetry, wird als `azure.ai.openai` gespeichert. **Aufrufe** zeigt den Anbieter mit Namen, und der Aufruf eines Azure-Deployments zeigt das angefragte Deployment und darunter das Modell, das ihn bedient hat und bepreist.

Eingabe-Tokens zählen auch die gecachten mit, wie die Konventionen sie zählen: Sind die Cache-Zahlen eines Spans größer als seine Eingabezahl, hat die Eingabezahl sie ausgelassen, und OneUptime rechnet sie hinzu. Die Traces-Beta von Claude Code sendet keine `gen_ai.usage.*`-Schlüssel: Auf einem Span, der sein Modell nennt, liest OneUptime seine `input_tokens`, `output_tokens`, `cache_read_tokens` und `cache_creation_tokens` und rechnet die beiden Cache-Zahlen zu `input_tokens` hinzu, das sie auslässt.

Die Identitätsschlüssel (wer den Aufruf gemacht hat und sein Team) stehen unter [Zuordnung zu Mitarbeitern und Teams](/docs/telemetry/ai-coding-assistants#zuordnung-zu-mitarbeitern-und-teams).

### Woher Prompts und Antworten gelesen werden

Die Unterhaltungsansicht liest die Nachrichten eines Aufrufs aus, in dieser Reihenfolge:

- dem Ereignis `gen_ai.client.inference.operation.details`;
- den Attributen `gen_ai.input.messages`, `gen_ai.output.messages` und `gen_ai.system_instructions`;
- den älteren Ereignissen pro Rolle: `gen_ai.system.message`, `gen_ai.user.message`, `gen_ai.assistant.message`, `gen_ai.tool.message` und `gen_ai.choice`, mit der Nachricht in `gen_ai.event.content`, wenn das AI Inference SDK von Azure oder Semantic Kernel sie gesendet hat;
- den indizierten Attributen: `gen_ai.prompt.N.content` und `gen_ai.completion.N.content` von OpenLLMetry, `llm.input_messages.N.message.content` und `llm.output_messages.N.message.content` von OpenInference;
- den Nachrichten-Arrays in `gen_ai.prompt`, `gen_ai.completion`, `ai.prompt.messages`, `ai.response.text`, `input.value` und `output.value`.

Hält der Span eines Aufrufs keinen Prompt oder keine Antwort, wird das aus den Log-Einträgen gelesen, die die Trace- und Span-ID des Aufrufs tragen: dieselben Ereignisse, über das Log-Signal gesendet, benannt im Attribut `event.name` des Eintrags oder in seinem Feld für den Ereignisnamen. Ein Eintrag mit der ID des Traces, aber ohne Span-ID gehört zum einzigen Modellaufruf des Traces oder zu dem Aufruf, während dessen er gesendet wurde, und bleibt außen vor, wenn das nicht genau ein Aufruf ist. Was der Span aufzeichnet, hat Vorrang, sodass ein auf beide Arten aufgezeichneter Aufruf jede Nachricht einmal zeigt.

Nachrichten des Modells in `gen_ai.output.messages`, die nicht sagen, warum sie endeten, sind Teile einer Antwort und erscheinen als eine. Hat ein Client einen Prompt oder eine Antwort abgeschnitten, wie Gemini CLI nach 10.000 Zeichen, zeigt die Unterhaltung die Nachrichten vor dem Schnitt und sagt, dass der Rest fehlt.

## Fehlerbehebung

:::details Anbieterkonten sind verbunden, aber Unterhaltungen und Aufrufe sind leer
Ein Anbieterkonto bringt, was es pro Tag verbraucht und gekostet hat, nie einen Aufruf oder eine Unterhaltung: Die kommen aus Ihren Apps. Die **Einrichtungsprüfung** auf **Verbinden** sagt, ob eine App KI-Aufrufe sendet; senden Sie sie, wie [Ihre KI-Aufrufe senden](#ihre-ki-aufrufe-senden) zeigt.
:::

:::details Aufrufe kommen an, aber keine Unterhaltung zeigt Text
Ihre Instrumentierung zeichnet keinen Inhalt auf, oder sie sendet ihn als Log-Ereignisse und die Logs der App kommen nicht bei OneUptime an. Schalten Sie es ein, wie [Festhalten, was gesagt wurde](#festhalten-was-gesagt-wurde) zeigt, und senden Sie die Logs mit den Traces; Aufrufe von davor bleiben ohne Text.
:::

:::details Jeder Aufruf eines Chats erscheint als eigene Unterhaltung
Die Aufrufe tragen keine Unterhaltungs-ID. Setzen Sie `gen_ai.conversation.id` oder `session.id` bei jedem Aufruf des Chats, wie [Aufrufe zu Unterhaltungen gruppieren](#aufrufe-zu-unterhaltungen-gruppieren) zeigt.
:::

:::details Aufrufe zeigen Tokens, kosten aber $0
Das Modell steht nicht in der integrierten Preisliste, oder der Span nennt kein Modell. Fügen Sie die Preise des Modells im Tab **Preise** hinzu; Aufrufe, die danach ankommen, werden bepreist. Ein Aufruf an Azure OpenAI wird nach dem Modell bepreist, das ihn bedient hat, `gen_ai.response.model`: Nennt sein Span keines, bepreisen Sie den Namen des Deployments.
:::

:::details Der Tab Nutzung zeigt Aus Nutzungsmetriken und `—` für Aufrufe
Die Zahlen kommen von einem Dienst, der Metriken und keine GenAI-Spans sendet, etwa einem Coding-Assistenten. Eine Metrik trägt Kosten und Tokens, aber keine Details pro Aufruf, also bleiben die Zellen für Aufrufe leer. Siehe [Jeder Dienst wird aus dem gezählt, was er sendet](#jeder-dienst-wird-aus-dem-gezählt-was-er-sendet).
:::

:::details Die Kosten im Tab Nutzung sind kleiner als die Summe der Kosten unter Aufrufe
Manche Spans wiederholen die Tokens und Kosten der Aufrufe darin, etwa ein Agentenlauf oder der Span eines Frameworks um den eigenen Span des SDKs. **Aufrufe** listet jeden Span mit seinen eigenen Zahlen auf, während der Tab Nutzung, Budgets und die Liste **Unterhaltungen** jeden Modellaufruf einmal zählen.
:::

:::details Ein Budget-Monitor springt zwischen zwei Zuständen hin und her
Das rollierende Fenster des Monitors ist kürzer als 15 Minuten, daher findet er manchmal keinen Punkt. Setzen Sie es auf 30 Minuten.
:::

## Nächste Schritte

:::cards
- [KI-Anbieterkonten](/docs/telemetry/ai-provider-accounts): Nutzung und Kosten Ihrer Konten bei OpenAI, Anthropic, Azure, Bedrock, Vertex AI und Cursor, ohne Code.
- [KI-Tools im Unternehmen](/docs/telemetry/ai-company-tools): Was Ihre Leute Claude Enterprise und Microsoft 365 Copilot fragen.
- [KI-Coding-Assistenten](/docs/telemetry/ai-coding-assistants): Ausgaben pro Entwickler für Claude Code, Cursor, Codex, Gemini CLI und Copilot.
- [KI-Gateways](/docs/telemetry/ai-gateways): Die Modellaufrufe jeder App über ein LiteLLM- oder Portkey-Gateway tracen.
- [Schutzschalter für KI-Agenten](/docs/telemetry/ai-agent-circuit-breaker): Einen außer Kontrolle geratenen Agenten stoppen, wenn eine Budgetwarnung auslöst.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Endpunkte, Ingestion-Schlüssel und Limits für jedes Signal.
:::
