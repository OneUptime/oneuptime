# AI- / LLM-observerbarhet

Läs varje konversation som din AI har haft, spela upp den igen som den hände och få veta när den svarar dåligt. OneUptime bygger allt detta på standard-OpenTelemetry: om din app skickar spans med **GenAI-semantiska konventioner** (`gen_ai.*`) får du konversationer, larm, användning och kostnad, utan något proprietärt SDK.

:::cards
- [Tre vägar in](#tre-vägar-in): Dina appar, dina konton hos AI-leverantörer och ditt företags AI-verktyg.
- [Sätt upp det](#sätt-upp-det-i-fem-steg): Fem steg, från det första spannet till flaggade svar.
- [Spela upp en konversation](#läs-och-spela-upp-en-konversation): Läs en chatt som personen såg den, i den takt den hände.
- [Få larm](#få-veta-när-ain-svarar-dåligt): Färdiga larm för svar som misslyckas, nekas, kapas, flaggas eller är långsamma.
- [Håll koll på kostnaderna](#se-vem-som-spenderar-vad): Kostnad per person, team, modell och app, med dagliga budgetar.
:::

## Så fungerar det

Din apps GenAI-instrumentering exporterar varje anrop till modellen som ett OpenTelemetry-span. När spannet kommer in läser OneUptime dess `gen_ai.*`-attribut, kontrollerar svaret efter problem, prissätter anropet och lägger det under den konversation det hör till.

```mermaid title="Från din apps AI-anrop till OneUptime"
flowchart TB
    app["GenAI-instrumentering<br/>i din app"] -->|"Spans via OTLP"| ingest["OneUptime-intag"]
    ingest --> check["Kontrollerar svaret,<br/>prissätter anropet"]
    ingest --> group["Hittar anropets<br/>konversation"]
    check --> tabs["Konversationer, Anrop,<br/>Användning, Larm,<br/>Budgetar"]
    group --> tabs
```

Öppna **Produkter → LLM-observerbarhet** under **Observerbarhet**. Produkten har sju flikar:

| Flik | Vad den visar |
| --- | --- |
| **Konversationer** | Varje konversation som din AI har haft, med de som behöver uppmärksamhet först. Ovanför listan: konversationer, AI-svar, hur många som behöver uppmärksamhet, kostnad och den typiska svarstiden. |
| **Anrop** | Varje modell-, embedding-, agent- och verktygsanrop. Filtrera på tjänst, leverantör, modell, operation, person, team, konversation eller status; ett anrop som misslyckades visar sitt fel under sin status. Klicka på ett anrop för att öppna det i trace-visaren. |
| **Användning** | Anrop, tokens och kostnad för en tidsperiod, rangordnade efter anställd, team, modell, leverantör eller app; under **Leverantörskonton**, vad dina anslutna konton fakturerades. |
| **Larm** | Färdiga larm för när AI:n svarar dåligt, och dina AI / LLM-monitorer. |
| **Budgetar** | Dagliga kostnadsgränser, publicerade som mätvärden som du kan varna på. |
| **Priser** | Dina egna priser för modeller som den inbyggda prislistan inte känner till. |
| **Anslut** | De tre vägarna in, sida vid sida, var och en avbockad så fort den fungerar. |

I trace-visaren har spannet för varje AI-anrop också en **LLM**-flik: leverantör, modell, tokens, kostnad, begärandeparametrar samt prompten och svaret.

## Tre vägar in

Alla tre finns under **Produkter → LLM-observerbarhet → Anslut**. Använd en, två eller alla tre: allt hamnar i samma **Konversationer**, **Användning**, **Larm** och **Budgetar**.

| Väg in | Vad du får | Hur |
| --- | --- | --- |
| **Dina appar** | Varje AI-anrop medan det sker: konversationen, personen, prompten och svaret, tokens, kostnad och fel | OpenTelemetry från din kod eller en gateway, i fem steg |
| **Dina konton hos AI-leverantörer** | Vad varje konto hos OpenAI, Anthropic, Azure, Bedrock, Vertex AI eller Cursor använde och kostade, per dag eller per timme | Inloggningsuppgifter som bara läser, och ingen kod: [Konton hos AI-leverantörer](/docs/telemetry/ai-provider-accounts) |
| **Ditt företags AI-verktyg** | Vad dina medarbetare frågar Claude Enterprise eller Microsoft 365 Copilot, per person | Inloggningsuppgifter som bara läser, och ingen kod: [Företagets AI-verktyg](/docs/telemetry/ai-company-tools) |

Leverantörskonton och kodassistenter ger användning och kostnad, aldrig ett anrop: de fyller **Användning**, och **Konversationer** och **Anrop** förblir tomma tills dina appar skickar sina AI-anrop eller ett AI-verktyg i företaget ansluts. [Kontrollera vad som kommer in](#kontrollera-vad-som-kommer-in) visar vilken väg som ger vad.

## Kontrollera vad som kommer in

**Konfigurationskontroll** överst på **Anslut** säger vad varje väg in tar in just nu, och **Kontrollera igen** läser den på nytt. En tom lista under **Konversationer** eller **Anrop** börjar med samma fynd och en knapp för nästa steg.

| Vad den hittar | Vad du gör |
| --- | --- |
| Ingen app har skickat något AI-anrop | [Skicka dina AI-anrop](#skicka-dina-ai-anrop): anslutna leverantörskonton ger användning och kostnad per dag, aldrig ett anrop |
| En app anropar en AI-leverantörs API, och ingen GenAI-instrumentering registrerar det | Lägg till en för appens språk: kontrollen hittade appens HTTP-klientspans till `api.openai.com`, `*.openai.azure.com`, `*.services.ai.azure.com` eller en annan AI-leverantörs API |
| Anrop kommer in utan promptar eller svar | [Registrera vad som sades](#registrera-vad-som-sades), på spannen eller som logghändelser |
| Promptar och svar kommer in som logghändelser | Inget: konversationer läser dem, och den som kan läsa appens loggar kan också läsa dem på sidan **Loggar** |
| Anropen ligger strax utanför perioden | Listan erbjuder perioden som innehåller det senaste |
| Ett leverantörskonto läser ingen användning | Dess rad anger den senaste dagen med användning, eller den första lästa dagen; en Azure-anslutning som inte hittar någon resurs behöver Monitoring Reader där resurserna finns |

## Innan du börjar

- Ett OneUptime-projekt där du kan skapa en intagningsnyckel för telemetri.
- En app som anropar en modell, och en GenAI-instrumentering för dess språk: **OpenLLMetry** (Traceloop), **OpenInference** (Arize), **Vercel AI SDK** eller OpenTelemetry-instrumenteringarna för OpenAI, Anthropic och Gemini.

> [!TIP]
> Modelltrafik som går genom en gateway som LiteLLM eller Portkey kan exporteras från gatewayen i stället för från varje app: se [AI-gatewayer](/docs/telemetry/ai-gateways). För kodassistenterna som dina utvecklare använder, se [AI-kodassistenter](/docs/telemetry/ai-coding-assistants).

## Sätt upp det i fem steg

Det första steget är allt du behöver för att se anrop. Varje steg efter det visar mer.

:::steps
### Skicka dina AI-anrop

Under **Dina appar** på **Anslut** väljer du en intagningsnyckel eller skapar en, och kopierar kodsnutten för ditt språk med din endpoint och nyckel i. Eller skapa en nyckel under **Projektinställningar → Telemetri och APM → Intagningsnycklar** ([OpenTelemetry-snabbstarten](/docs/telemetry/open-telemetry#skapa-en-intagningsnyckel) går igenom det) och peka din instrumentering mot OneUptime:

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

Var och en spårar anrop till OpenAI, Azure OpenAI och Microsoft Foundry på samma sätt. På .NET och Java anger du även variablerna från fliken OpenTelemetry SDK: biblioteken OpenAI och Azure.AI.OpenAI spårar sina anrop när deras brytare är på, och Java-agenten spårar OpenAI Java SDK.

Driftar du OneUptime själv? Använd `https://YOUR-ONEUPTIME-HOST/otlp` i stället för `https://oneuptime.com/otlp`. Anropa din modell en gång, så dyker anropet upp under **Anrop**.

### Registrera vad som sades

En konversation visar bara vad folk frågade och vad AI:n svarade när din instrumentering registrerar det. OpenLLMetry registrerar prompter och svar om du inte sätter `TRACELOOP_TRACE_CONTENT=false`. OpenTelemetry-instrumenteringarna registrerar dem bara när du ber om det:

```bash
export OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT=true
```

Nyare OpenTelemetry-instrumenteringar tar `span_only`, `event_only` eller `span_and_event` i stället för `true`. Utan registrerat innehåll visar en konversation ändå sina tider, sin kostnad och sina problem. Prompter kan innehålla känsliga data: [Integritet och maskering](#integritet-och-maskering) visar hur du maskerar dem innan de lagras.

Konversationer läser det som registreras på anropets span, och de logghändelser som appen skickar med anropets trace- och span-id. OpenTelemetry-instrumenteringen för Python registrerar det på spannet med `span_only`; instrumenteringarna för JavaScript och Java, och den för Python med `true` eller `event_only`, skickar det som logghändelser, som når OneUptime med appens loggar. Azures AI Inference SDK registrerar det på spannet med `AZURE_TRACING_GEN_AI_CONTENT_RECORDING_ENABLED=true`, Microsoft.Extensions.AI med `EnableSensitiveData`; OpenAI-biblioteket för .NET registrerar ingenting.

### Gruppera anrop i konversationer

En chattapp gör ett modellanrop per tur. Sätt `gen_ai.conversation.id` (eller `session.id`) till din chatts id på varje AI-anrop, så visas varje chatt som en konversation, oavsett hur många anrop och traces den tog. Med OpenLLMetry sätter du det en gång per begäran:

```python
from traceloop.sdk import Traceloop

Traceloop.set_association_properties({
    "session_id": chat.id,
    "user_email": user.email,
})
```

Med Vercel AI SDK skickar du chattens id som `experimental_telemetry: { metadata: { sessionId } }`. Anrop utan konversations-id visas ändå, en begäran (en trace) åt gången.

### Ange vem som frågade

Sätt `user.id` eller `user.email` på varje AI-anrop (associationsegenskapen ovan sätter e-postadressen). Då visar varje konversation vem den var med, du kan söka i listan efter person, och fliken **Användning** rangordnar kostnaderna efter anställd. [Tilldelning till anställda och team](/docs/telemetry/ai-coding-assistants#tilldelning-till-anställda-och-team) listar alla identitetsnycklar som OneUptime läser.

### Flagga dåliga svar

OneUptime kontrollerar varje svar när det kommer in och markerar vad som gick fel med det:

| Problem | Vad det betyder | Hittas via |
| --- | --- | --- |
| Misslyckat | Anropet slutade med ett fel, så inget svar kom | Span-status Error, `error.type` eller en avslutningsorsak `error` |
| Nekat | AI:n vägrade, eller ett säkerhetsfilter blockerade svaret | En avslutningsorsak för vägran eller säkerhet (`content_filter`, `refusal`, `SAFETY` och liknande), en vägran i svaret eller ett svar som börjar med en standardvägran på engelska |
| Kapat | Svaret stannade vid tokengränsen | En avslutningsorsak `length`, `max_tokens` eller `MAX_TOKENS` |
| Tomt | Ingen text och inget verktygsanrop | Registrerat innehåll som inte innehåller något, eller 0 utdatatokens |
| Flaggat | En utvärdering som din app skickade sa att svaret var dåligt | En `gen_ai.evaluation.result`-händelse |

De fyra första kräver inget av dig. För att flagga ett svar som din guardrail, din utvärdering eller en tumme ned-knapp avvisar lägger du till en `gen_ai.evaluation.result`-händelse på svarets span, medan spannet är öppet, med `gen_ai.evaluation.score.label` satt till `fail`:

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

Etiketter som `incorrect`, `wrong`, `unhelpful`, `toxic`, `unsafe` och `hallucination` räknas också som misslyckade. OneUptime skickar aldrig dina konversationer till en annan AI för att bedöma dem: varje kontroll läser bara det som anropet självt bär.
:::

## Läs och spela upp en konversation

En konversation öppnas i sin helhet, som en chattapp visar sin historik: det personen sa till höger, AI:ns svar till vänster med modell, tid, tokens och kostnad, verktygsanrop däremellan, och vad som gick fel, markerat där det hände. **Detaljer** under ett svar visar varför det stannade, dess utvärderingar och en länk till anropet i Spår.

Fältet längst ned spelar upp konversationen som personen upplevde den:

| Kontroll | Vad den gör |
| --- | --- |
| **Spela upp igen** | Spelar upp konversationen från det första meddelandet, i den takt den hände. "AI:n svarar…" räknar upp medan ett svar är på väg. Klicka på tiden för ett meddelande för att spela upp därifrån. |
| **Hoppa över väntan** | På som standard: kortar av all tystnad som är längre än 3 sekunder. |
| `1x` | Ändrar hastigheten: 1x, 2x, 4x eller 8x. |
| **K**, **J** eller **←**, **L** eller **→** | Spela upp eller pausa, gå ett meddelande bakåt, gå ett meddelande framåt. |

Sidans adress sparar meddelandet där en uppspelning stannade (`?step=`), så en länk som du delar öppnas vid det ögonblicket.

## Få veta när AI:n svarar dåligt

Fliken **Larm** listar de larm som de flesta AI-appar vill ha. När du väljer en öppnas **Skapa monitor** ifylld, och du kan ändra allt innan du sparar:

| Larm | När den meddelar dig | Allvarlighetsgrad |
| --- | --- | --- |
| Svar går fel | Mer än 5 % av svaren på 15 minuter misslyckas, nekas, kapas, är tomma eller flaggas | Varning |
| AI-anrop misslyckas | Mer än 10 % av anropen till modellen på 5 minuter slutar med ett fel | Critical |
| AI:n vägrar svara | Mer än 5 % av svaren på 30 minuter är vägranden | Varning |
| Svar kapas | 3 eller fler svar på 30 minuter stannar vid tokengränsen | Varning |
| Svar flaggas | En utvärdering markerar ett svar som dåligt | Varning |
| Svar är långsamma | Mer än 10 % av svaren på 15 minuter tar längre än 30 sekunder | Varning |
| AI:n slutar svara | AI:n ger inga svar på 30 minuter | Critical |

Varningarna på en andel av svaren väntar också på minst 3 dåliga svar, så ett dåligt svar av två larmar ingen. En Critical-varning får ditt projekts högsta varningsgrad och en Warning-varning nästa: High och Low i ett nytt projekt.

Varje larm är en **AI / LLM**-monitor. Dess inställningar anger vad som räknas som ett dåligt svar (**Räkna ett svar som dåligt när det**, **Eller tar längre än (sekunder)**), hur långt bakåt varje kontroll tittar (**Tidsfönster**, 15 minuter som standard), vilka **Appar** den övervakar och, under **Fler fält**, vilken **Modell**. En **Förhandsgranskning** visar vad monitorn skulle räkna just nu. Dess kriterier jämför tre tal: **Dåliga AI-svar (i %)**, **Dåliga AI-svar** och **AI-svar**.

Ett färdigt larm skapar ett larm som löser sig själv, och visar monitorn som **Degraded** medan svaren är dåliga. Dess incident är ifylld men avstängd: slå på den för att larma någon.

## Se vem som spenderar vad

Fliken **Användning** visar anrop, tokens och kostnad för en tidsperiod (de senaste 7 dagarna om du inte väljer en annan) och en tabell över de 25 största i en av fem uppdelningar: **Anställd**, **Team**, **Modell**, **Leverantör** och **Applikation / Tjänst**. Anrop som inte nämner någon räknas under **Ej tilldelat** och slängs aldrig. Felfrekvensen under **AI-anrop** öppnar **Anrop** med tidsperiodens anrop som misslyckades, med **Status** satt till **Fel**.

Det här är **Dina AI-anrop**. Välj **Leverantörskonton** i stället för att se vad dina anslutna konton hos OpenAI, Anthropic, Azure, Bedrock, Vertex AI och Cursor fakturerades: se [Konton hos AI-leverantörer](/docs/telemetry/ai-provider-accounts#se-användningen). De två läggs aldrig ihop.

Personer och team kommer från identitetsattribut på anropet: se [Tilldelning till anställda och team](/docs/telemetry/ai-coding-assistants#tilldelning-till-anställda-och-team).

### Varje tjänst räknas utifrån det den skickar

AI-användning kommer i två former. GenAI-spans är AI-anrop: ett per anrop, med dess modell, tokens och kostnad. GenAI-mätvärden är användningsmätvärden: räknare för tokens och kostnad som de flesta kodassistenter skickar i stället för spans, och som vissa instrumenteringar skickar bredvid sina spans, för samma anrop. Att lägga ihop båda skulle räkna de anropen två gånger, så OneUptime räknar varje tjänst utifrån en av dem: dess tokens från dess AI-anrop när de rapporterar tokens, annars från dess användningsmätvärden, och dess kostnad på samma sätt, för sig. En kodassistent som bara skickar mätvärden räknas då bredvid apparna som skickar spans, i samma projekt, och en app som skickar båda räknas en gång.

```mermaid title="Var en tjänsts tokens eller kostnad kommer ifrån"
flowchart TB
    spans{"Rapporterar dess<br/>AI-anrop det?"}
    spans -->|"Ja"| fromSpans["Räknat från<br/>AI-anrop"]
    spans -->|"Nej"| metrics{"Rapporterar dess<br/>användningsmätvärden<br/>det?"}
    metrics -->|"Ja"| fromMetrics["Räknat från<br/>användningsmätvärden"]
    metrics -->|"Nej"| nothing["Inget<br/>att räkna"]
```

| Var | Från AI-anrop | Från användningsmätvärden |
| --- | --- | --- |
| Indata- och utdatatokens | Varje modellanrops tokens, en gång | En tjänsts tokens, när dess AI-anrop inte rapporterar några |
| Kostnad (USD) | Varje modellanrops kostnad, en gång | En tjänsts kostnad, när dess AI-anrop inte rapporterar någon, med Codex kostnad i mikro-USD omräknad till USD |
| AI-anrop | Varje AI-anrop, så som **Anrop** listar dem | Aldrig: ett mätvärde räknar inga anrop |
| Tabellerna **Anställd**, **Team**, **Modell**, **Leverantör**, **Applikation / Tjänst** | Varje rads anrop, tokens och kostnad | Tokens och kostnad för tjänsterna som räknas från mätvärden, under den person, det team, den modell eller den leverantör som deras punkter nämner |
| Konversationer | Byggda från AI-anrop | Aldrig |

Under varje tal säger fliken Användning var det kommer ifrån: **Från AI-anrop**, **Från användningsmätvärden** eller **Från AI-anrop och användningsmätvärden** när vissa tjänster skickade anrop och andra mätvärden. En tabellrad som räknats från användningsmätvärden säger det under sitt namn, och dess cell för anrop visar `—` när den inte har något AI-anrop, eftersom ett mätvärde saknar detaljer per anrop; tabellens rubrik nämner tjänsterna som räknats från användningsmätvärden, utom i **Applikation / Tjänst**, där raderna är tjänsterna själva. Ett användningsmätvärde som inte nämner någon tjänst räknas under **Okänd tjänst**, en tjänst som alla andra. Om din roll får läsa traces men inte mätvärden utelämnas användningsmätvärdena, och tabellen säger det.

Varje modellanrop räknas en gång. En agentkörning, eller ett ramverks span runt SDK:ns eget span, upprepar ofta tokens och kostnad för anropen i den: ett spans tokens, eller dess kostnad, utelämnas varhelst ett anrop i det rapporterar dem, och en agentkörning behåller sina egna tal när inget anrop i den gör det. Budgetar och listan **Konversationer** räknar på samma sätt, medan **Anrop** listar varje span med dess egna tal.

Ett token- eller kostnadsmätvärde är en räknare. En deltaräknares punkter läggs ihop; en kumulativ räknare, standard i OpenTelemetry-SDK:erna, räknar hur mycket den växte under tidsperioden, varje serie för sig, så att en löpande total som exporteras varje minut räknas en gång, och en minskning läses som en omstart från 0, så som Prometheus `increase()` läser den. Budgetar räknar GenAI-mätvärden på samma sätt.

## Vad ett anrop kostar

En kostnad som din instrumentering rapporterar (`gen_ai.usage.cost`) används som den är, även när den är 0. När ingen rapporteras uppskattar OneUptime en när spannet kommer in, utifrån antalet tokens och en inbyggd prislista för vanliga modeller från OpenAI, Anthropic, Google Gemini, Mistral, DeepSeek, xAI, Cohere, Amazon Nova och Meta Llama. Den levererade modellen prissätts först, sedan den begärda modellen.

Varje modell prissätts till sitt eget pris, oavsett vilken form dess id har: `gpt-4o-2024-08-06` är GPT-4o, och `claude-opus-4-5-20251101`, `us.anthropic.claude-opus-4-5-20251101-v1:0`, `claude-opus-4-5@20251101` och `anthropic/claude-opus-4.5` är alla Claude Opus 4.5. En nyare version får aldrig en äldre modells pris: en modell som listan inte känner till gissas aldrig, och dess kostnad förblir 0 tills du prissätter den.

Tokens som ett span rapporterar som lästa från eller skrivna till leverantörens promptcache prissätts efter leverantörens cachepriser, skrivningar efter 5-minuterspriset, och en modell som tar mer betalt för en lång prompt, som Claude Haiku 5.5 över 100 000 tokens, prissätts efter promptens längd. Uppskattningarna är listpriser: batchrabatter, snabblägen och regionala påslag tillämpas inte.

För att prissätta en modell själv (ett förhandlat pris, en finjusterad modell eller en modell som du driftar själv) lägger du till den på fliken **Priser**, under **Anpassade LLM-priser**: ett **Modellprefix**, ett **Indatapris (USD per 1M tokens)** och ett **Utdatapris (USD per 1M tokens)**. Det längsta matchande prefixet vinner över dina priser och den inbyggda listan; vid lika vinner ditt pris. Ditt pris gäller för varje indatatoken, cachad eller inte. Ett pris gäller för anrop som kommer in några sekunder efter att du har sparat det; anrop som redan lagrats behåller sin kostnad.

## Dagliga kostnadsbudgetar

En budget följer en dags kostnader, i USD, över UTC-dygnet. Var 15:e minut summerar OneUptime dagens AI-kostnader (varje tjänst från sina AI-anrop, eller från sina kostnadsmätvärden när dess anrop inte rapporterar någon kostnad), visar dem på budgeten och publicerar två mätvärden. En budget vars **Räkna utgifter från** är **Leverantörskonton** räknar i stället vad dina anslutna konton fakturerades: se [Konton hos AI-leverantörer](/docs/telemetry/ai-provider-accounts#budgetar-och-larm).

| Mätvärde | Vad det är |
| --- | --- |
| `oneuptime.llm.budget.spend.usd` | Dagens kostnader hittills, i USD |
| `oneuptime.llm.budget.percent.used` | Kostnaderna som procent av den dagliga gränsen |

Båda bär `oneuptime.llm.budget.id` och `oneuptime.llm.budget.name`, och budgetens omfång när den har ett.

:::steps
### Skapa budgeten

På fliken **Budgetar** klickar du på **Skapa LLM Cost Budget**. Ge den ett namn och en **Daglig budget (USD)**, och lämna omfånget tomt för hela projektet, eller välj en **Tjänst (valfritt)**, en **LLM-leverantör (valfritt)** eller en **LLM-modell (valfritt)**. Flera budgetar kan bevaka olika omfång.

### Varna på den

Skapa en [metrikövervakning](/docs/monitor/metrics-monitor) på `oneuptime.llm.budget.percent.used`, filtrerad på `oneuptime.llm.budget.id` (namnet ändras när du byter namn på budgeten). Lägg till ett kriterium `>= 80` som ger en varning och ett `>= 100` som ger en kritisk varning.

### Bredda fönstret

Sätt monitorns rullande fönster till 30 minuter. En budget publicerar en punkt var 15:e minut, så standardfönstret på 1 minut skulle inte hitta något mellan två punkter.
:::

En budgetlarm kan också köra ett arbetsflöde som stoppar en skenande agent: se [Circuit breakers för AI-agenter](/docs/telemetry/ai-agent-circuit-breaker).

## Dashboards och larm på mätvärden

GenAI-mätvärden som `gen_ai.client.token.usage` och `gen_ai.client.operation.duration` kommer in som vanliga OpenTelemetry-mätvärden. Visa dem i en [dashboard](/docs/dashboards/index), eller varna på dem med en [metrikövervakning](/docs/monitor/metrics-monitor), till exempel när p95 för `gen_ai.client.operation.duration` passerar ett tröskelvärde, grupperat per modell.

## Integritet och maskering

AI-anrop lagras som trace-spans, så tracens **Scrub-regler** och **Drop-filter** gäller för dem: maskera ett attribut, eller släpp ett span, innan det lagras. Du hittar båda under **Spår → Inställningar**. Den anställdes e-postkolumn maskeras tillsammans med attributet som den lästes från, så en regel som maskerar e-postadresser täcker den också.

En person som en rensningsregel dolde visas aldrig som en person. **Konversationer** och **Anrop** visar ett anrops id när en regel dolde dess e-postadress men lämnade id:t orört, och **Dold av en rensningsregel** när en regel dolde alla namn anropet har, oavsett om regeln dolde, maskerade eller hashade dem. **Anrop** visar på samma sätt ett team som en regel dolde.

Promptar och svar som skickas som logghändelser lagras som loggar, så det är loggarnas **Scrub-regler** och **Drop-filter** som gäller för dem, under **Loggar → Inställningar**: en regel som maskerar e-postadresser i traces maskerar dem inte i logghändelser. En konversation visar dem bara för den som också kan läsa appens loggar, och den kan också hitta dem på sidan **Loggar**.

Oavsett vilket läser en regel varje text i en lista eller ett strukturerat värde, till exempel meddelanden som en instrumentering skickar som en lista i stället för som JSON-text, och behåller värdets form: en e-postadress i en prompt maskeras var den än står. Se [Rensa känsliga data](/docs/telemetry/drop-filters-and-scrub-rules#rensa-känsliga-data).

Konversationer läses med samma behörighet som traces: den som kan läsa projektets traces kan läsa dess konversationer, och ingen annan. Konversationerna från ett av företagets AI-verktyg är undantaget: bara Projektägare och Projektadministratörer kan läsa dem, om inte anslutningen säger något annat ([Företagets AI-verktyg](/docs/telemetry/ai-company-tools#integritet)).

## Attribut som OneUptime läser

OneUptime läser OpenTelemetrys GenAI-konventioner och de stavningar som OpenLLMetry, OpenInference, Vercel AI SDK och LiteLLM använder, så de vanliga biblioteken fungerar som de är. För varje värde vinner den första nyckeln som ett span bär:

| Värde | Nycklar, i den ordning de prövas |
| --- | --- |
| Leverantör | `gen_ai.system`, `gen_ai.provider.name`, `llm.system`, `llm.provider` |
| Operation | `gen_ai.operation.name`, `llm.request.type`, `openinference.span.kind` |
| Begärd modell | `gen_ai.request.model`, `llm.model_name`, `llm.request.model` |
| Levererad modell | `gen_ai.response.model`, `llm.response.model` |
| Indatatokens | `gen_ai.usage.input_tokens`, `gen_ai.usage.prompt_tokens`, `llm.token_count.prompt`, `llm.usage.prompt_tokens` |
| Utdatatokens | `gen_ai.usage.output_tokens`, `gen_ai.usage.completion_tokens`, `llm.token_count.completion`, `llm.usage.completion_tokens` |
| Totalt antal tokens | `gen_ai.usage.total_tokens`, `llm.token_count.total`, `llm.usage.total_tokens` |
| Tokens lästa från cachen | `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_read_input_tokens`, `llm.token_count.prompt_details.cache_read` |
| Tokens skrivna till cachen | `gen_ai.usage.cache_write.input_tokens`, `gen_ai.usage.cache_creation.input_tokens`, `gen_ai.usage.cache_creation_input_tokens`, `llm.token_count.prompt_details.cache_write` |
| Kostnad (USD) | `gen_ai.usage.cost`, `gen_ai.usage.cost_usd`, `gen_ai.usage.total_cost`, `llm.usage.total_cost`, `gen_ai.cost.total_cost`, `litellm.cost.total` |
| Konversation | `gen_ai.conversation.id`, `session.id`, `langfuse.session.id`, `traceloop.association.properties.session_id`, `ai.telemetry.metadata.sessionId` |
| Agent | `gen_ai.agent.name`, `agent.name` |
| Verktyg | `gen_ai.tool.name`, `tool.name`, `ai.toolCall.name` |
| Avslutningsorsak | `gen_ai.response.finish_reasons`, `gen_ai.response.finish_reason`, `llm.response.finish_reason`, `ai.response.finishReason` |
| Fel | `error.type` |

Ett span räknas som ett AI-anrop när det nämner en leverantör, en modell, en operation, en agent eller ett verktyg med en av dessa nycklar, eller bär ett attribut som börjar med `gen_ai.`, `llm.`, `openinference.` eller `traceloop.`. Enbart ett `session.id` eller en `error.type` räcker inte, för sådana har vanliga span också. Totalt antal tokens är indata plus utdata när ingen total rapporteras. Nycklarna `gen_ai.usage.total_tokens` och `gen_ai.usage.cost` ingår inte i konventionerna, som inte definierar någon av dem; OneUptime läser dem eftersom vanliga instrumenteringar skickar dem.

Leverantören sparas under konventionernas namn, vilken stavning som än kommer: `az.ai.openai` och `azure_openai` som `azure.ai.openai`, `az.ai.inference` som `azure.ai.inference`, `OpenAI` som `openai`. Ett anrop som ett OpenAI-SDK kallar `openai` men skickar till en slutpunkt hos Azure OpenAI eller Microsoft Foundry, igenkänt på sin `server.address` eller OpenLLMetrys `gen_ai.openai.api_base`, sparas som `azure.ai.openai`. **Anrop** visar leverantören med namn, och ett anrop till en Azure-deployment visar den deployment det bad om, med modellen som betjänade det och prissätter det under.

Indatatokens räknar även de cachade, så som konventionerna räknar dem: när ett spans cacheantal är större än dess indataantal har indataantalet utelämnat dem, och OneUptime lägger till dem. Traces-betan i Claude Code skickar inga `gen_ai.usage.*`-nycklar: på ett span som namnger sin modell läser OneUptime dess `input_tokens`, `output_tokens`, `cache_read_tokens` och `cache_creation_tokens` och lägger till de två cacheantalen till `input_tokens`, som utelämnar dem.

Identitetsnycklarna (vem som gjorde anropet, och deras team) listas under [Tilldelning till anställda och team](/docs/telemetry/ai-coding-assistants#tilldelning-till-anställda-och-team).

### Var prompter och svar läses ifrån

Konversationsvyn läser ett anrops meddelanden från, i denna ordning:

- händelsen `gen_ai.client.inference.operation.details`;
- attributen `gen_ai.input.messages`, `gen_ai.output.messages` och `gen_ai.system_instructions`;
- de äldre händelserna per roll: `gen_ai.system.message`, `gen_ai.user.message`, `gen_ai.assistant.message`, `gen_ai.tool.message` och `gen_ai.choice`, med meddelandet i `gen_ai.event.content` när Azures AI Inference SDK eller Semantic Kernel skickade dem;
- de indexerade attributen: OpenLLMetrys `gen_ai.prompt.N.content` och `gen_ai.completion.N.content`, OpenInferences `llm.input_messages.N.message.content` och `llm.output_messages.N.message.content`;
- meddelandearrayerna i `gen_ai.prompt`, `gen_ai.completion`, `ai.prompt.messages`, `ai.response.text`, `input.value` och `output.value`.

När ett anrops span inte har någon prompt eller inget svar läses det från de loggposter som bär anropets trace- och span-id: samma händelser, skickade via loggsignalen, namngivna i postens attribut `event.name` eller i dess fält för händelsenamnet. En post med tracens id men utan span-id hör till tracens enda modellanrop, eller till anropet den skickades under, och lämnas utanför när det inte är ett anrop. Det spannet registrerar vinner, så ett anrop som registrerats på båda sätten visar varje meddelande en gång.

Meddelanden från modellen i `gen_ai.output.messages` som inte säger varför de slutade är delar av ett och samma svar och visas som ett. När en klient har klippt av en prompt eller ett svar, som Gemini CLI gör efter 10 000 tecken, visar konversationen meddelandena före avklippningen och säger att resten saknas.

## Felsökning

:::details Leverantörskonton är anslutna, men Konversationer och Anrop är tomma
Ett leverantörskonto ger det som det använde och kostade, per dag, aldrig ett anrop eller en konversation: de kommer från dina appar. **Konfigurationskontroll** på **Anslut** säger om någon app skickar AI-anrop; skicka dem som [Skicka dina AI-anrop](#skicka-dina-ai-anrop) visar.
:::

:::details Anrop kommer in, men inga konversationer visar text
Din instrumentering registrerar inte innehåll, eller så skickar den det som logghändelser och appens loggar når inte OneUptime. Slå på det som [Registrera vad som sades](#registrera-vad-som-sades) visar, och skicka loggarna med traces; anrop som gjordes innan dess förblir utan text.
:::

:::details Varje anrop i en chatt visas som en egen konversation
Anropen bär inget konversations-id. Sätt `gen_ai.conversation.id` eller `session.id` på varje anrop i chatten, som [Gruppera anrop i konversationer](#gruppera-anrop-i-konversationer) visar.
:::

:::details Anrop visar tokens men kostar $0
Modellen finns inte i den inbyggda prislistan, eller så nämner spannet ingen modell. Lägg till modellens priser på fliken **Priser**; anrop som kommer in efter det prissätts. Ett Azure OpenAI-anrop prissätts efter modellen som betjänade det, `gen_ai.response.model`: när spannet inte nämner någon, prissätt deploymentens namn.
:::

:::details Fliken Användning säger Från användningsmätvärden och visar `—` för anrop
Talen kommer från en tjänst som skickar mätvärden och inga GenAI-spans, till exempel en kodassistent. Ett mätvärde bär kostnad och tokens men inga detaljer per anrop, så cellerna för anrop förblir tomma. Se [Varje tjänst räknas utifrån det den skickar](#varje-tjänst-räknas-utifrån-det-den-skickar).
:::

:::details Kostnaden på fliken Användning är lägre än kostnaderna under Anrop sammanlagt
Vissa spans upprepar tokens och kostnad för anropen i dem, till exempel en agentkörning eller ett ramverks span runt SDK:ns eget span. **Anrop** listar varje span med dess egna tal, medan fliken Användning, budgetar och listan **Konversationer** räknar varje modellanrop en gång.
:::

:::details En budgetmonitor växlar mellan två tillstånd
Monitorns rullande fönster är kortare än 15 minuter, så ibland hittar den ingen punkt. Sätt det till 30 minuter.
:::

## Nästa steg

:::cards
- [Konton hos AI-leverantörer](/docs/telemetry/ai-provider-accounts): Användning och kostnad för dina konton hos OpenAI, Anthropic, Azure, Bedrock, Vertex AI och Cursor, utan kod.
- [Företagets AI-verktyg](/docs/telemetry/ai-company-tools): Vad dina medarbetare frågar Claude Enterprise och Microsoft 365 Copilot.
- [AI-kodassistenter](/docs/telemetry/ai-coding-assistants): Kostnad per utvecklare för Claude Code, Cursor, Codex, Gemini CLI och Copilot.
- [AI-gatewayer](/docs/telemetry/ai-gateways): Traca alla appars modellanrop från en enda LiteLLM- eller Portkey-gateway.
- [Circuit breakers för AI-agenter](/docs/telemetry/ai-agent-circuit-breaker): Stoppa en skenande agent när en budgetlarm utlöses.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Endpoints, intagningsnycklar och gränser för varje signal.
:::
