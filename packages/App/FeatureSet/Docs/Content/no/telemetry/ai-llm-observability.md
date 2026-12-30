# AI- / LLM-observerbarhet

Les hver samtale AI-en din har hatt, spill den av slik den skjedde, og få beskjed når den svarer dårlig. OneUptime bygger alt dette på standard OpenTelemetry: Hvis appen din sender spans med **GenAI-semantiske konvensjoner** (`gen_ai.*`), får du samtaler, varsler, forbruk og kostnad uten et proprietært SDK.

:::cards
- [Tre veier inn](#tre-veier-inn): Appene dine, kontoene dine hos AI-leverandører og virksomhetens AI-verktøy.
- [Sett det opp](#sett-det-opp-i-fem-steg): Fem steg, fra det første spannet til merkede svar.
- [Spill av en samtale](#les-og-spill-av-en-samtale): Les en chat slik personen så den, i tempoet den skjedde i.
- [Få varsler](#få-beskjed-når-ai-en-svarer-dårlig): Ferdige varsler for svar som feiler, blir avvist, kuttet, merket eller er trege.
- [Følg med på forbruket](#se-hvem-som-bruker-hva): Kostnad per person, team, modell og app, med daglige budsjetter.
:::

## Slik fungerer det

GenAI-instrumenteringen i appen din eksporterer hvert kall til modellen som et OpenTelemetry-span. Når spannet kommer inn, leser OneUptime `gen_ai.*`-attributtene, sjekker svaret for problemer, priser kallet og legger det under samtalen det hører til.

```mermaid title="Fra AI-kallene i appen din til OneUptime"
flowchart TB
    app["GenAI-instrumentering<br/>i appen din"] -->|"Spans via OTLP"| ingest["OneUptime-inntak"]
    ingest --> check["Sjekker svaret,<br/>priser kallet"]
    ingest --> group["Finner kallets<br/>samtale"]
    check --> tabs["Samtaler, Kall, Forbruk,<br/>Varsler, Budsjetter"]
    group --> tabs
```

Åpne **Produkter → LLM-observerbarhet** under **Observerbarhet**. Produktet har sju faner:

| Fane | Hva den viser |
| --- | --- |
| **Samtaler** | Hver samtale AI-en din har hatt, med dem som trenger oppmerksomhet først. Over listen: samtaler, AI-svar, hvor mange som trenger oppmerksomhet, kostnad og den typiske svartiden. |
| **Kall** | Hvert modell-, embedding-, agent- og verktøykall. Filtrer på tjeneste, leverandør, modell, operasjon, person, team, samtale eller status; et kall som feilet, viser feilen sin under statusen sin. Klikk på et kall for å åpne det i trace-visningen. |
| **Forbruk** | Kall, tokens og kostnad for et tidsrom, rangert etter ansatt, team, modell, leverandør eller app; under **Leverandørkontoer**, hva de tilkoblede kontoene dine ble fakturert. |
| **Varsler** | Ferdige varsler for når AI-en svarer dårlig, og AI / LLM-monitorene dine. |
| **Budsjetter** | Daglige kostnadsgrenser, publisert som målinger du kan varsle på. |
| **Priser** | Dine egne priser for modeller den innebygde prislisten ikke kjenner. |
| **Koble til** | De tre veiene inn, side om side, hver krysset av så snart den virker. |

I trace-visningen har spannet for hvert AI-kall også en **LLM**-fane: leverandør, modell, tokens, kostnad, forespørselsparametere og prompten og svaret.

## Tre veier inn

Alle tre ligger under **Produkter → LLM-observerbarhet → Koble til**. Bruk én, to eller alle tre: alt havner i de samme **Samtaler**, **Forbruk**, **Varsler** og **Budsjetter**.

| Vei inn | Hva du får | Hvordan |
| --- | --- | --- |
| **Appene dine** | Hvert AI-kall mens det skjer: samtalen, personen, prompten og svaret, tokens, kostnad og feil | OpenTelemetry fra koden din eller en gateway, i fem steg |
| **Kontoene dine hos AI-leverandører** | Hva hver konto hos OpenAI, Anthropic, Azure, Bedrock, Vertex AI eller Cursor brukte og kostet, per dag eller per time | Påloggingsinformasjon som bare leser, og ingen kode: [Kontoer hos AI-leverandører](/docs/telemetry/ai-provider-accounts) |
| **Virksomhetens AI-verktøy** | Hva folkene dine spør Claude Enterprise eller Microsoft 365 Copilot om, per person | Påloggingsinformasjon som bare leser, og ingen kode: [Virksomhetens AI-verktøy](/docs/telemetry/ai-company-tools) |

Leverandørkontoer og kodeassistenter henter forbruk og kostnad, aldri et kall: de fyller **Forbruk**, og **Samtaler** og **Kall** forblir tomme til appene dine sender AI-kallene sine eller et AI-verktøy i virksomheten er koblet til. [Sjekk hva som kommer inn](#sjekk-hva-som-kommer-inn) viser hvilken vei som henter hva.

## Sjekk hva som kommer inn

**Oppsettsjekk** øverst på **Koble til** sier hva hver vei inn henter akkurat nå, og **Sjekk igjen** leser den på nytt. En tom liste under **Samtaler** eller **Kall** starter med det samme funnet og en knapp for neste steg.

| Hva den finner | Hva du gjør |
| --- | --- |
| Ingen app har sendt et AI-kall | [Send AI-kallene dine](#send-ai-kallene-dine): tilkoblede leverandørkontoer henter forbruk og kostnad per dag, aldri et kall |
| En app kaller API-et til en AI-leverandør, og ingen GenAI-instrumentering registrerer det | Legg til en for appens språk: sjekken fant appens HTTP-klientspenn til `api.openai.com`, `*.openai.azure.com`, `*.services.ai.azure.com` eller API-et til en annen AI-leverandør |
| Kall kommer uten prompter eller svar | [Registrer hva som ble sagt](#registrer-hva-som-ble-sagt), på spennene eller som logghendelser |
| Prompter og svar kommer som logghendelser | Ingenting: samtaler leser dem, og den som kan lese appens logger, kan også lese dem på siden **Logger** |
| Kallene ligger rett utenfor tidsrommet | Listen tilbyr tidsrommet som inneholder det nyeste |
| En leverandørkonto leser ingen bruk | Linjen dens nevner den siste dagen med bruk, eller den første leste dagen; en Azure-tilkobling som ikke finner noen ressurs, trenger Monitoring Reader der ressursene ligger |

## Før du begynner

- Et OneUptime-prosjekt der du kan opprette en inntaksnøkkel for telemetri.
- En app som kaller en modell, og en GenAI-instrumentering for språket den bruker: **OpenLLMetry** (Traceloop), **OpenInference** (Arize), **Vercel AI SDK** eller OpenTelemetry-instrumenteringene for OpenAI, Anthropic og Gemini.

> [!TIP]
> Modelltrafikk som går gjennom en gateway som LiteLLM eller Portkey, kan eksporteres fra gatewayen i stedet for fra hver app: se [AI-gatewayer](/docs/telemetry/ai-gateways). For kodeassistentene utviklerne dine bruker, se [AI-kodeassistenter](/docs/telemetry/ai-coding-assistants).

## Sett det opp i fem steg

Det første steget er alt du trenger for å se kall. Hvert steg etter det viser mer.

:::steps
### Send AI-kallene dine

Under **Appene dine** på **Koble til** velger du en inntaksnøkkel eller lager en, og kopierer kodebiten for språket ditt med endpointet og nøkkelen din i. Eller opprett en nøkkel under **Prosjektinnstillinger → Telemetri og APM → Inntaksnøkler** ([OpenTelemetry-hurtigstarten](/docs/telemetry/open-telemetry#opprett-en-inntaksnøkkel) går gjennom det), og pek instrumenteringen din mot OneUptime:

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

Hver av dem sporer kall til OpenAI, Azure OpenAI og Microsoft Foundry på samme måte. På .NET og Java setter du også variablene fra fanen OpenTelemetry SDK: bibliotekene OpenAI og Azure.AI.OpenAI sporer kallene sine når bryteren deres er på, og Java-agenten sporer OpenAI Java SDK.

Drifter du OneUptime selv? Bruk `https://YOUR-ONEUPTIME-HOST/otlp` i stedet for `https://oneuptime.com/otlp`. Kall modellen din én gang, så dukker kallet opp under **Kall**.

### Registrer hva som ble sagt

En samtale viser bare hva folk spurte om og hva AI-en svarte når instrumenteringen din registrerer det. OpenLLMetry registrerer prompter og svar med mindre du setter `TRACELOOP_TRACE_CONTENT=false`. OpenTelemetry-instrumenteringene registrerer dem bare når du ber om det:

```bash
export OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT=true
```

Nyere OpenTelemetry-instrumenteringer tar `span_only`, `event_only` eller `span_and_event` i stedet for `true`. Uten registrert innhold viser en samtale fortsatt tidene, kostnaden og problemene sine. Prompter kan inneholde sensitive data: [Personvern og maskering](#personvern-og-maskering) viser hvordan du maskerer dem før de lagres.

Samtaler leser det som er registrert på kallets spenn, og logghendelsene appen sender med kallets trace- og span-id. OpenTelemetry-instrumenteringen for Python registrerer det på spennet med `span_only`; instrumenteringene for JavaScript og Java, og den for Python med `true` eller `event_only`, sender det som logghendelser, som når OneUptime sammen med appens logger. Azures AI Inference SDK registrerer det på spennet med `AZURE_TRACING_GEN_AI_CONTENT_RECORDING_ENABLED=true`, Microsoft.Extensions.AI med `EnableSensitiveData`; OpenAI-biblioteket for .NET registrerer ingenting.

### Samle kall i samtaler

En chatapp gjør ett modellkall per tur. Sett `gen_ai.conversation.id` (eller `session.id`) til chattens id på hvert AI-kall, så vises hver chat som én samtale, uansett hvor mange kall og traces den tok. Med OpenLLMetry setter du det én gang per forespørsel:

```python
from traceloop.sdk import Traceloop

Traceloop.set_association_properties({
    "session_id": chat.id,
    "user_email": user.email,
})
```

Med Vercel AI SDK sender du chattens id som `experimental_telemetry: { metadata: { sessionId } }`. Kall uten samtale-id vises fortsatt, én forespørsel (én trace) om gangen.

### Oppgi hvem som spurte

Sett `user.id` eller `user.email` på hvert AI-kall (assosiasjonsegenskapen ovenfor setter e-posten). Da viser hver samtale hvem den var med, du kan søke i listen etter person, og fanen **Forbruk** rangerer forbruket etter ansatt. [Tilordning til ansatte og team](/docs/telemetry/ai-coding-assistants#tilordning-til-ansatte-og-team) viser alle identitetsnøklene OneUptime leser.

### Merk dårlige svar

OneUptime sjekker hvert svar når det kommer inn, og merker hva som gikk galt med det:

| Problem | Hva det betyr | Funnet fra |
| --- | --- | --- |
| Feilet | Kallet endte med en feil, så det kom ikke noe svar | Span-status Error, `error.type` eller en avslutningsårsak `error` |
| Avvist | AI-en nektet, eller et sikkerhetsfilter blokkerte svaret | En avslutningsårsak for avvisning eller sikkerhet (`content_filter`, `refusal`, `SAFETY` og lignende), en avvisning i svaret eller et svar som starter med en standardavvisning på engelsk |
| Kuttet | Svaret stoppet ved tokengrensen | En avslutningsårsak `length`, `max_tokens` eller `MAX_TOKENS` |
| Tomt | Ingen tekst og ikke noe verktøykall | Registrert innhold som ikke inneholder noe, eller 0 outputtokens |
| Merket | En evaluering appen din sendte, sa at svaret var dårlig | En `gen_ai.evaluation.result`-hendelse |

De fire første krever ingenting av deg. For å merke et svar som guardrailen din, evalueringen din eller en tommel ned-knapp avviser, legger du til en `gen_ai.evaluation.result`-hendelse på svarets span, mens spannet er åpent, med `gen_ai.evaluation.score.label` satt til `fail`:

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

Etiketter som `incorrect`, `wrong`, `unhelpful`, `toxic`, `unsafe` og `hallucination` teller også som feilet. OneUptime sender aldri samtalene dine til en annen AI for å vurdere dem: hver sjekk leser bare det kallet selv bærer.
:::

## Les og spill av en samtale

En samtale åpnes i sin helhet, slik en chatapp viser historikken sin: det personen sa til høyre, AI-ens svar til venstre med modell, tid, tokens og kostnad, verktøykall imellom, og hva som gikk galt, merket der det skjedde. **Detaljer** under et svar viser hvorfor det stoppet, evalueringene og en lenke til kallet i Spor.

Linjen nederst spiller av samtalen slik personen opplevde den:

| Kontroll | Hva den gjør |
| --- | --- |
| **Spill av på nytt** | Spiller av samtalen fra den første meldingen, i tempoet den skjedde i. "AI-en svarer…" teller opp mens et svar er på vei. Klikk på tidspunktet for en melding for å spille av derfra. |
| **Hopp over ventetid** | På som standard: forkorter all stillhet som varer mer enn 3 sekunder. |
| `1x` | Endrer hastigheten: 1x, 2x, 4x eller 8x. |
| **K**, **J** eller **←**, **L** eller **→** | Spill av eller pause, gå én melding tilbake, gå én melding fram. |

Sidens adresse husker meldingen en avspilling stoppet ved (`?step=`), så en lenke du deler, åpnes på det tidspunktet.

## Få beskjed når AI-en svarer dårlig

Fanen **Varsler** viser varslene de fleste AI-apper trenger. Når du velger ett, åpnes **Opprett monitor** ferdig utfylt, og du kan endre alt før du lagrer:

| Varsel | Når det gir beskjed | Alvorlighetsgrad |
| --- | --- | --- |
| Svar går galt | Mer enn 5 % av svarene på 15 minutter feiler, blir avvist, kuttet, er tomme eller merket | Advarsel |
| AI-kall feiler | Mer enn 10 % av kallene til modellen på 5 minutter ender med en feil | Critical |
| AI-en nekter å svare | Mer enn 5 % av svarene på 30 minutter er avvisninger | Advarsel |
| Svar blir kuttet | 3 eller flere svar på 30 minutter stopper ved tokengrensen | Advarsel |
| Svar blir merket | En evaluering merker et svar som dårlig | Advarsel |
| Svar er trege | Mer enn 10 % av svarene på 15 minutter tar mer enn 30 sekunder | Advarsel |
| AI-en slutter å svare | AI-en gir ingen svar på 30 minutter | Critical |

Varslene på en andel av svarene venter også på minst 3 dårlige svar, så ett dårlig svar av to tilkaller ingen. Et Critical-varsel får prosjektets høyeste varselalvorlighetsgrad og et Warning-varsel den neste: High og Low i et nytt prosjekt.

Hvert varsel er en **AI / LLM**-monitor. Innstillingene sier hva som teller som et dårlig svar (**Tell et svar som dårlig når det**, **Eller tar lenger enn (sekunder)**), hvor langt tilbake hver sjekk ser (**Tidsvindu**, 15 minutter som standard), hvilke **Apper** den overvåker og, under **Flere felt**, hvilken **Modell**. En **Forhåndsvisning** viser hva monitoren ville telt akkurat nå. Kriteriene sammenligner tre tall: **Dårlige AI-svar (i %)**, **Dårlige AI-svar** og **AI-svar**.

Et ferdig varsel oppretter et varsel som løser seg selv, og viser monitoren som **Degraded** mens svarene er dårlige. Hendelsen er fylt ut, men slått av: slå den på for å tilkalle noen.

## Se hvem som bruker hva

Fanen **Forbruk** viser kall, tokens og kostnad for et tidsrom (de siste 7 dagene, med mindre du velger et annet) og en tabell over de 25 største i én av fem inndelinger: **Ansatt**, **Team**, **Modell**, **Leverandør** og **Applikasjon / Tjeneste**. Kall som ikke nevner noen, telles under **Ikke tilordnet** og kastes aldri. Feilraten under **AI-kall** åpner **Kall** med tidsrommets kall som feilet, med **Status** satt til **Feil**.

Dette er **AI-kallene dine**. Velg **Leverandørkontoer** i stedet for å se hva de tilkoblede kontoene dine hos OpenAI, Anthropic, Azure, Bedrock, Vertex AI og Cursor ble fakturert: se [Kontoer hos AI-leverandører](/docs/telemetry/ai-provider-accounts#se-forbruket). De to legges aldri sammen.

Personer og team kommer fra identitetsattributter på kallet: se [Tilordning til ansatte og team](/docs/telemetry/ai-coding-assistants#tilordning-til-ansatte-og-team).

### Hver tjeneste telles ut fra det den sender

AI-forbruk kommer i to former. GenAI-spans er AI-kall: ett per kall, med modell, tokens og kostnad. GenAI-målinger er bruksmålinger: tellere for tokens og kostnad som de fleste kodeassistenter sender i stedet for spans, og som noen instrumenteringer sender ved siden av spansene sine, for de samme kallene. Å legge sammen begge ville telle de kallene to ganger, så OneUptime teller hver tjeneste ut fra én av dem: tokenene fra AI-kallene dens når de rapporterer tokens, ellers fra bruksmålingene dens, og kostnaden på samme måte, for seg. En kodeassistent som bare sender målinger, telles dermed ved siden av appene som sender spans, i samme prosjekt, og en app som sender begge deler, telles én gang.

```mermaid title="Hvor en tjenestes tokens eller kostnad kommer fra"
flowchart TB
    spans{"Rapporterer<br/>AI-kallene den?"}
    spans -->|"Ja"| fromSpans["Telt fra<br/>AI-kall"]
    spans -->|"Nei"| metrics{"Rapporterer<br/>bruksmålingene den?"}
    metrics -->|"Ja"| fromMetrics["Telt fra<br/>bruksmålinger"]
    metrics -->|"Nei"| nothing["Ingenting<br/>å telle"]
```

| Hvor | Fra AI-kall | Fra bruksmålinger |
| --- | --- | --- |
| Input- og outputtokens | Tokenene til hvert modellkall, én gang | Tokenene til en tjeneste, når AI-kallene dens ikke rapporterer noen |
| Kostnad (USD) | Kostnaden til hvert modellkall, én gang | Kostnaden til en tjeneste, når AI-kallene dens ikke rapporterer noen, med Codex' kostnad i mikro-USD regnet om til USD |
| AI-kall | Hvert AI-kall, slik **Kall** viser dem | Aldri: en måling teller ingen kall |
| Tabellene **Ansatt**, **Team**, **Modell**, **Leverandør**, **Applikasjon / Tjeneste** | Kallene, tokenene og kostnaden til hver rad | Tokenene og kostnaden til tjenestene som telles fra målinger, under personen, teamet, modellen eller leverandøren punktene deres nevner |
| Samtaler | Bygget fra AI-kall | Aldri |

Under hvert tall sier fanen Forbruk hvor det kommer fra: **Fra AI-kall**, **Fra bruksmålinger** eller **Fra AI-kall og bruksmålinger** når noen tjenester sendte kall og andre målinger. En tabellrad som er telt fra bruksmålinger, sier det under navnet sitt, og cellen for kall viser `—` når den ikke har noe AI-kall, fordi en måling ikke har detaljer per kall; tabellens overskrift nevner tjenestene som er telt fra bruksmålinger, unntatt i **Applikasjon / Tjeneste**, der radene er tjenestene selv. En bruksmåling som ikke nevner noen tjeneste, telles under **Ukjent tjeneste**, én tjeneste som alle andre. Hvis rollen din kan lese traces, men ikke målinger, utelates bruksmålingene, og tabellen sier det.

Hvert modellkall telles én gang. En agentkjøring, eller et rammeverks span rundt SDK-ets eget span, gjentar ofte tokenene og kostnaden til kallene inni den: tokenene til et span, eller kostnaden, utelates der et kall inni det rapporterer dem, og en agentkjøring beholder sine egne tall når ingen kall inni den gjør det. Budsjetter og listen **Samtaler** teller på samme måte, mens **Kall** viser hvert span med sine egne tall.

En token- eller kostnadsmåling er en teller. Punktene til en deltateller legges sammen; en kumulativ teller, standarden i OpenTelemetry-SDK-ene, teller hvor mye den vokste i tidsrommet, hver serie for seg, så en løpende total som eksporteres hvert minutt, telles én gang, og et fall leses som en omstart fra 0, slik Prometheus' `increase()` leser det. Budsjetter teller GenAI-målinger på samme måte.

## Hva et kall koster

En kostnad instrumenteringen din rapporterer (`gen_ai.usage.cost`), brukes som den er, også når den er 0. Når ingen rapporteres, anslår OneUptime en når spannet kommer inn, ut fra antall tokens og en innebygd prisliste for vanlige modeller fra OpenAI, Anthropic, Google Gemini, Mistral, DeepSeek, xAI, Cohere, Amazon Nova og Meta Llama. Den leverte modellen prises først, deretter den forespurte modellen.

Hver modell prises etter sin egen pris, uansett hvilken form id-en har: `gpt-4o-2024-08-06` er GPT-4o, og `claude-opus-4-5-20251101`, `us.anthropic.claude-opus-4-5-20251101-v1:0`, `claude-opus-4-5@20251101` og `anthropic/claude-opus-4.5` er alle Claude Opus 4.5. En nyere utgivelse får aldri prisen til en eldre modell: en modell listen ikke kjenner, blir aldri gjettet, og kostnaden blir stående på 0 til du priser den.

Tokens som et span rapporterer som lest fra eller skrevet til leverandørens prompt-cache, prises etter leverandørens cachepriser, skrivinger etter 5-minuttersprisen, og en modell som tar mer for en lang prompt, som Claude Haiku 5.5 over 100 000 tokens, prises etter lengden på prompten. Anslagene er listepriser: batchrabatter, hurtigmoduser og regionale tillegg tas ikke med.

For å prise en modell selv (en forhandlet pris, en finjustert modell eller en modell du drifter selv) legger du den til på fanen **Priser**, under **Egendefinerte LLM-priser**: et **Modellprefiks**, en **Inputpris (USD per 1M tokens)** og en **Outputpris (USD per 1M tokens)**. Det lengste matchende prefikset vinner på tvers av prisene dine og den innebygde listen; ved likt vinner prisen din. Prisen din gjelder for hvert inputtoken, bufret eller ikke. En pris gjelder for kall som kommer inn noen sekunder etter at du lagrer den; kall som allerede er lagret, beholder kostnaden sin.

## Daglige kostnadsbudsjetter

Et budsjett følger én dags forbruk, i USD, over UTC-døgnet. Hvert 15. minutt legger OneUptime sammen dagens AI-forbruk (hver tjeneste fra AI-kallene sine, eller fra kostnadsmålingene sine når kallene ikke rapporterer noen kostnad), viser det på budsjettet og publiserer to målinger. Et budsjett der **Tell utgifter fra** er **Leverandørkontoer**, teller i stedet hva de tilkoblede kontoene dine ble fakturert: se [Kontoer hos AI-leverandører](/docs/telemetry/ai-provider-accounts#budsjetter-og-varsler).

| Måling | Hva den er |
| --- | --- |
| `oneuptime.llm.budget.spend.usd` | Dagens forbruk så langt, i USD |
| `oneuptime.llm.budget.percent.used` | Forbruket som prosent av den daglige grensen |

Begge bærer `oneuptime.llm.budget.id` og `oneuptime.llm.budget.name`, og budsjettets omfang når det har et.

:::steps
### Opprett budsjettet

På fanen **Budsjetter** klikker du på **Opprett LLM Cost Budget**. Gi det et navn og et **Daglig budsjett (USD)**, og la omfanget stå tomt for hele prosjektet, eller velg en **Tjeneste (valgfritt)**, en **LLM-leverandør (valgfritt)** eller en **LLM-modell (valgfritt)**. Flere budsjetter kan overvåke ulike omfang.

### Varsle på det

Opprett en [målingsmonitor](/docs/monitor/metrics-monitor) på `oneuptime.llm.budget.percent.used`, filtrert på `oneuptime.llm.budget.id` (navnet endres når du gir budsjettet nytt navn). Legg til et kriterium `>= 80` som utløser en advarsel, og ett `>= 100` som utløser et kritisk varsel.

### Utvid vinduet

Sett monitorens rullerende vindu til 30 minutter. Et budsjett publiserer ett punkt hvert 15. minutt, så standardvinduet på 1 minutt ville ikke finne noe mellom to punkter.
:::

Et budsjettvarsel kan også kjøre en arbeidsflyt som stopper en løpsk agent: se [Circuit breakers for AI-agenter](/docs/telemetry/ai-agent-circuit-breaker).

## Dashboards og varsler på målinger

GenAI-målinger som `gen_ai.client.token.usage` og `gen_ai.client.operation.duration` kommer inn som vanlige OpenTelemetry-målinger. Vis dem i et [dashboard](/docs/dashboards/index), eller varsle på dem med en [målingsmonitor](/docs/monitor/metrics-monitor), for eksempel når p95 for `gen_ai.client.operation.duration` krysser en terskel, gruppert etter modell.

## Personvern og maskering

AI-kall lagres som trace-spans, så traces' **Scrub-regler** og **Drop-filtre** gjelder for dem: masker et attributt, eller dropp et span, før det lagres. Du finner begge under **Spor → Innstillinger**. Den ansattes e-postkolonne maskeres sammen med attributtet den ble lest fra, så en regel som maskerer e-poster, dekker den også.

En person som en rensingsregel skjulte, vises aldri som en person. **Samtaler** og **Kall** viser id-en til et kall når en regel skjulte e-posten, men lot id-en være, og **Skjult av en rensingsregel** når en regel skjulte alle navnene kallet har, enten regelen sladdet, maskerte eller hashet dem. **Kall** viser et team som en regel skjulte, på samme måte.

Prompter og svar sendt som logghendelser lagres som logger, så det er loggenes **Scrub-regler** og **Drop-filtre** som gjelder for dem, under **Logger → Innstillinger**: en regel som maskerer e-poster i traces, maskerer dem ikke i logghendelser. En samtale viser dem bare til den som også kan lese appens logger, og den kan også finne dem på siden **Logger**.

Uansett leser en regel hver tekst i en liste eller en strukturert verdi, som meldinger en instrumentering sender som en liste i stedet for som JSON-tekst, og beholder verdiens form: en e-postadresse i en prompt maskeres uansett hvor den står. Se [Rens sensitive data](/docs/telemetry/drop-filters-and-scrub-rules#rens-sensitive-data).

Samtaler leses med samme tillatelse som traces: den som kan lese prosjektets traces, kan lese samtalene, og ingen andre. Samtalene fra et av virksomhetens AI-verktøy er unntaket: bare Prosjekteiere og Prosjektadministratorer kan lese dem, med mindre tilkoblingen sier noe annet ([Virksomhetens AI-verktøy](/docs/telemetry/ai-company-tools#personvern)).

## Attributter OneUptime leser

OneUptime leser OpenTelemetrys GenAI-konvensjoner og skrivemåtene OpenLLMetry, OpenInference, Vercel AI SDK og LiteLLM bruker, så de vanlige bibliotekene fungerer som de er. For hver verdi vinner den første nøkkelen et span bærer:

| Verdi | Nøkler, i rekkefølgen de prøves |
| --- | --- |
| Leverandør | `gen_ai.system`, `gen_ai.provider.name`, `llm.system`, `llm.provider` |
| Operasjon | `gen_ai.operation.name`, `llm.request.type`, `openinference.span.kind` |
| Forespurt modell | `gen_ai.request.model`, `llm.model_name`, `llm.request.model` |
| Levert modell | `gen_ai.response.model`, `llm.response.model` |
| Inputtokens | `gen_ai.usage.input_tokens`, `gen_ai.usage.prompt_tokens`, `llm.token_count.prompt`, `llm.usage.prompt_tokens` |
| Outputtokens | `gen_ai.usage.output_tokens`, `gen_ai.usage.completion_tokens`, `llm.token_count.completion`, `llm.usage.completion_tokens` |
| Tokens totalt | `gen_ai.usage.total_tokens`, `llm.token_count.total`, `llm.usage.total_tokens` |
| Tokens lest fra cache | `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_read_input_tokens`, `llm.token_count.prompt_details.cache_read` |
| Tokens skrevet til cache | `gen_ai.usage.cache_write.input_tokens`, `gen_ai.usage.cache_creation.input_tokens`, `gen_ai.usage.cache_creation_input_tokens`, `llm.token_count.prompt_details.cache_write` |
| Kostnad (USD) | `gen_ai.usage.cost`, `gen_ai.usage.cost_usd`, `gen_ai.usage.total_cost`, `llm.usage.total_cost`, `gen_ai.cost.total_cost`, `litellm.cost.total` |
| Samtale | `gen_ai.conversation.id`, `session.id`, `langfuse.session.id`, `traceloop.association.properties.session_id`, `ai.telemetry.metadata.sessionId` |
| Agent | `gen_ai.agent.name`, `agent.name` |
| Verktøy | `gen_ai.tool.name`, `tool.name`, `ai.toolCall.name` |
| Avslutningsårsak | `gen_ai.response.finish_reasons`, `gen_ai.response.finish_reason`, `llm.response.finish_reason`, `ai.response.finishReason` |
| Feil | `error.type` |

Et span teller som et AI-kall når det nevner en leverandør, en modell, en operasjon, en agent eller et verktøy med en av disse nøklene, eller bærer et attributt som begynner med `gen_ai.`, `llm.`, `openinference.` eller `traceloop.`. En `session.id` eller en `error.type` alene er ikke nok, for dem har vanlige span også. Tokens totalt er input pluss output når ingen total rapporteres. Nøklene `gen_ai.usage.total_tokens` og `gen_ai.usage.cost` er ikke en del av konvensjonene, som ikke definerer noen av dem; OneUptime leser dem fordi vanlige instrumenteringer sender dem.

Leverandøren lagres under navnet fra konvensjonene, uansett hvilken stavemåte som kommer: `az.ai.openai` og `azure_openai` som `azure.ai.openai`, `az.ai.inference` som `azure.ai.inference`, `OpenAI` som `openai`. Et kall som et OpenAI-SDK kaller `openai`, men sender til et endepunkt hos Azure OpenAI eller Microsoft Foundry, kjent på sin `server.address` eller OpenLLMetrys `gen_ai.openai.api_base`, lagres som `azure.ai.openai`. **Kall** viser leverandøren ved navn, og et kall til en Azure-deployment viser deploymenten det ba om, med modellen som betjente det og priser det, under.

Inputtokens teller også de bufrede, slik konvensjonene teller dem: når et spans cachetall er større enn inputtallet, har inputtallet utelatt dem, og OneUptime legger dem til. Traces-betaen til Claude Code sender ingen `gen_ai.usage.*`-nøkler: på et span som navngir modellen sin, leser OneUptime `input_tokens`, `output_tokens`, `cache_read_tokens` og `cache_creation_tokens` og legger de to cachetallene til `input_tokens`, som utelater dem.

Identitetsnøklene (hvem som gjorde kallet, og teamet deres) står under [Tilordning til ansatte og team](/docs/telemetry/ai-coding-assistants#tilordning-til-ansatte-og-team).

### Hvor prompter og svar leses fra

Samtalevisningen leser meldingene til et kall fra, i denne rekkefølgen:

- hendelsen `gen_ai.client.inference.operation.details`;
- attributtene `gen_ai.input.messages`, `gen_ai.output.messages` og `gen_ai.system_instructions`;
- de eldre hendelsene per rolle: `gen_ai.system.message`, `gen_ai.user.message`, `gen_ai.assistant.message`, `gen_ai.tool.message` og `gen_ai.choice`, med meldingen i `gen_ai.event.content` når Azures AI Inference SDK eller Semantic Kernel sendte dem;
- de indekserte attributtene: OpenLLMetrys `gen_ai.prompt.N.content` og `gen_ai.completion.N.content`, OpenInferences `llm.input_messages.N.message.content` og `llm.output_messages.N.message.content`;
- meldingsmatrisene i `gen_ai.prompt`, `gen_ai.completion`, `ai.prompt.messages`, `ai.response.text`, `input.value` og `output.value`.

Når et kalls spenn ikke har noen prompt eller noe svar, leses det fra loggpostene som bærer kallets trace- og span-id: de samme hendelsene, sendt via loggsignalet, navngitt i postens attributt `event.name` eller i feltet for hendelsesnavnet. En post med tracens id, men uten span-id hører til tracens eneste modellkall, eller til kallet den ble sendt under, og utelates når det ikke er ett kall. Det spennet registrerer, vinner, så et kall som er registrert på begge måter, viser hver melding én gang.

Meldinger fra modellen i `gen_ai.output.messages` som ikke sier hvorfor de sluttet, er deler av ett svar og vises som ett. Når en klient har kuttet en prompt eller et svar, slik Gemini CLI gjør etter 10 000 tegn, viser samtalen meldingene før kuttet og sier at resten mangler.

## Feilsøking

:::details Leverandørkontoer er koblet til, men Samtaler og Kall er tomme
En leverandørkonto henter det den brukte og kostet, per dag, aldri et kall eller en samtale: de kommer fra appene dine. **Oppsettsjekk** på **Koble til** sier om en app sender AI-kall; send dem slik [Send AI-kallene dine](#send-ai-kallene-dine) viser.
:::

:::details Kall kommer inn, men ingen samtaler viser tekst
Instrumenteringen din registrerer ikke innhold, eller den sender det som logghendelser og appens logger når ikke fram til OneUptime. Slå det på slik [Registrer hva som ble sagt](#registrer-hva-som-ble-sagt) viser, og send loggene sammen med traces; kall som ble gjort før det, forblir uten tekst.
:::

:::details Hvert kall i en chat vises som en egen samtale
Kallene bærer ingen samtale-id. Sett `gen_ai.conversation.id` eller `session.id` på hvert kall i chatten, slik [Samle kall i samtaler](#samle-kall-i-samtaler) viser.
:::

:::details Kall viser tokens, men koster $0
Modellen står ikke i den innebygde prislisten, eller spannet nevner ingen modell. Legg til modellens priser på fanen **Priser**; kall som kommer inn etter det, blir priset. Et Azure OpenAI-kall prises etter modellen som betjente det, `gen_ai.response.model`: når spennet nevner ingen, priser du navnet på deploymenten.
:::

:::details Fanen Forbruk sier Fra bruksmålinger og viser `—` for kall
Tallene kommer fra en tjeneste som sender målinger og ingen GenAI-spans, for eksempel en kodeassistent. En måling bærer kostnad og tokens, men ingen detaljer per kall, så cellene for kall forblir tomme. Se [Hver tjeneste telles ut fra det den sender](#hver-tjeneste-telles-ut-fra-det-den-sender).
:::

:::details Kostnaden på fanen Forbruk er lavere enn kostnadene under Kall lagt sammen
Noen spans gjentar tokenene og kostnaden til kallene inni dem, for eksempel en agentkjøring eller et rammeverks span rundt SDK-ets eget span. **Kall** viser hvert span med sine egne tall, mens fanen Forbruk, budsjetter og listen **Samtaler** teller hvert modellkall én gang.
:::

:::details En budsjettmonitor veksler mellom to tilstander
Monitorens rullerende vindu er kortere enn 15 minutter, så noen ganger finner den ikke noe punkt. Sett det til 30 minutter.
:::

## Neste steg

:::cards
- [Kontoer hos AI-leverandører](/docs/telemetry/ai-provider-accounts): Forbruk og kostnad for kontoene dine hos OpenAI, Anthropic, Azure, Bedrock, Vertex AI og Cursor, uten kode.
- [Virksomhetens AI-verktøy](/docs/telemetry/ai-company-tools): Hva folkene dine spør Claude Enterprise og Microsoft 365 Copilot om.
- [AI-kodeassistenter](/docs/telemetry/ai-coding-assistants): Forbruk per utvikler for Claude Code, Cursor, Codex, Gemini CLI og Copilot.
- [AI-gatewayer](/docs/telemetry/ai-gateways): Trace modellkallene til alle apper fra én LiteLLM- eller Portkey-gateway.
- [Circuit breakers for AI-agenter](/docs/telemetry/ai-agent-circuit-breaker): Stopp en løpsk agent når et budsjettvarsel utløses.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Endpoints, inntaksnøkler og grenser for hvert signal.
:::
