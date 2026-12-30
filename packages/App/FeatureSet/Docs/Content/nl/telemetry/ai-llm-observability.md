# AI- / LLM-observability

Lees elk gesprek dat je AI heeft gevoerd, speel het af zoals het gebeurde en krijg een waarschuwing wanneer de AI slecht antwoordt. OneUptime bouwt dat allemaal op standaard OpenTelemetry: als je app spans stuurt met de **GenAI-semantische conventies** (`gen_ai.*`), krijg je gesprekken, waarschuwingen, gebruik en kosten, zonder eigen SDK.

:::cards
- [Drie manieren erin](#drie-manieren-erin): Je apps, je accounts bij AI-providers en de AI-tools van je bedrijf.
- [Instellen](#in-vijf-stappen-instellen): Vijf stappen, van de eerste span tot gemarkeerde antwoorden.
- [Een gesprek afspelen](#een-gesprek-lezen-en-opnieuw-afspelen): Lees een chat zoals de persoon hem zag, in het tempo waarin hij gebeurde.
- [Waarschuwingen krijgen](#een-melding-krijgen-wanneer-de-ai-slecht-antwoordt): Kant-en-klare waarschuwingen voor antwoorden die mislukken, worden geweigerd, afgekapt, gemarkeerd of traag zijn.
- [De uitgaven volgen](#zien-wie-wat-uitgeeft): Kosten per persoon, team, model en app, met dagbudgetten.
:::

## Hoe het werkt

De GenAI-instrumentatie van je app exporteert elke aanroep naar het model als een OpenTelemetry-span. Zodra de span binnenkomt, leest OneUptime de `gen_ai.*`-attributen, controleert het antwoord op problemen, berekent de kosten van de aanroep en plaatst die bij het gesprek waar hij bij hoort.

```mermaid title="Van de AI-aanroepen van je app naar OneUptime"
flowchart TB
    app["GenAI-instrumentatie<br/>van je app"] -->|"Spans via OTLP"| ingest["OneUptime-ingestie"]
    ingest --> check["Controleert het antwoord,<br/>berekent de kosten"]
    ingest --> group["Zoekt het gesprek<br/>van de aanroep"]
    check --> tabs["Gesprekken, Aanroepen,<br/>Gebruik, Waarschuwingen,<br/>Budgetten"]
    group --> tabs
```

Open **Producten → LLM-observability**, onder **Observability**. Het product heeft zeven tabbladen:

| Tabblad | Wat het toont |
| --- | --- |
| **Gesprekken** | Elk gesprek dat je AI heeft gevoerd, de gesprekken die aandacht nodig hebben eerst. Boven de lijst: gesprekken, AI-antwoorden, hoeveel er aandacht nodig hebben, kosten en de gebruikelijke antwoordtijd. |
| **Aanroepen** | Elke model-, embedding-, agent- en toolaanroep. Filter op service, provider, model, bewerking, persoon, team, gesprek of status; een mislukte aanroep noemt zijn fout onder zijn status. Klik op een aanroep om hem in de traceviewer te openen. |
| **Gebruik** | Aanroepen, tokens en kosten over een periode, gerangschikt per medewerker, team, model, provider of app; onder **Provideraccounts**, wat je gekoppelde accounts in rekening kregen. |
| **Waarschuwingen** | Kant-en-klare waarschuwingen voor als de AI slecht antwoordt, en je AI / LLM-monitoren. |
| **Budgetten** | Dagelijkse kostenlimieten, gepubliceerd als metrieken waarop je kunt waarschuwen. |
| **Prijzen** | Je eigen prijzen voor modellen die de ingebouwde prijslijst niet kent. |
| **Koppelen** | De drie manieren erin, naast elkaar, elk afgevinkt zodra die werkt. |

In de traceviewer heeft de span van elke AI-aanroep ook een tabblad **LLM**: provider, model, tokens, kosten, aanvraagparameters, en de prompt en het antwoord.

## Drie manieren erin

Alle drie staan onder **Producten → LLM-observability → Koppelen**. Gebruik er een, twee of alle drie: alles komt in dezelfde **Gesprekken**, **Gebruik**, **Waarschuwingen** en **Budgetten**.

| Manier erin | Wat je krijgt | Hoe |
| --- | --- | --- |
| **Je apps** | Elke AI-aanroep terwijl die gebeurt: het gesprek, de persoon, de prompt en het antwoord, tokens, kosten en fouten | OpenTelemetry uit je code of een gateway, in vijf stappen |
| **Je accounts bij AI-providers** | Wat elk account bij OpenAI, Anthropic, Azure, Bedrock, Vertex AI of Cursor verbruikte en kostte, per dag of per uur | Inloggegevens die alleen lezen en geen code: [Accounts bij AI-providers](/docs/telemetry/ai-provider-accounts) |
| **De AI-tools van je bedrijf** | Wat je mensen aan Claude Enterprise of Microsoft 365 Copilot vragen, per persoon | Inloggegevens die alleen lezen en geen code: [AI-tools van je bedrijf](/docs/telemetry/ai-company-tools) |

Provideraccounts en codeerassistenten brengen gebruik en kosten, nooit een aanroep: ze vullen **Gebruik**, en **Gesprekken** en **Aanroepen** blijven leeg tot je apps hun AI-aanroepen sturen of er een AI-tool van je bedrijf gekoppeld is. [Controleer wat er binnenkomt](#controleer-wat-er-binnenkomt) toont welke route wat brengt.

## Controleer wat er binnenkomt

De **Configuratiecontrole** bovenaan **Koppelen** zegt wat elke route nu binnenbrengt, en **Opnieuw controleren** leest het opnieuw. Een lege lijst bij **Gesprekken** of **Aanroepen** begint met dezelfde bevinding, en een knop voor de volgende stap.

| Wat ze vindt | Wat je doet |
| --- | --- |
| Geen app heeft een AI-aanroep gestuurd | [Stuur je AI-aanroepen](#stuur-je-ai-aanroepen): gekoppelde provideraccounts brengen gebruik en kosten per dag, nooit een aanroep |
| Een app roept de API van een AI-provider aan, en geen GenAI-instrumentatie legt het vast | Voeg er een toe voor de taal van de app: de controle vond de HTTP-clientspans van de app naar `api.openai.com`, `*.openai.azure.com`, `*.services.ai.azure.com` of de API van een andere AI-provider |
| Aanroepen komen binnen zonder prompts of antwoorden | [Leg vast wat er gezegd is](#leg-vast-wat-er-gezegd-is), op de spans of als log-events |
| Prompts en antwoorden komen binnen als log-events | Niets: gesprekken lezen ze, en wie de logs van de app kan lezen, kan ze ook lezen op de pagina **Logboeken** |
| De aanroepen vallen net buiten de periode | De lijst biedt de periode aan die de nieuwste bevat |
| Een provideraccount leest geen gebruik | Zijn regel noemt de laatste dag met gebruik, of de eerste gelezen dag; een Azure-koppeling die geen resource vindt, heeft Monitoring Reader nodig waar de resources staan |

## Voordat je begint

- Een OneUptime-project waarin je een telemetrie-ingestiesleutel kunt aanmaken.
- Een app die een model aanroept, en een GenAI-instrumentatie voor de taal ervan: **OpenLLMetry** (Traceloop), **OpenInference** (Arize), de **Vercel AI SDK**, of de OpenTelemetry-instrumentaties voor OpenAI, Anthropic en Gemini.

> [!TIP]
> Modelverkeer dat via een gateway zoals LiteLLM of Portkey loopt, kun je vanuit de gateway exporteren in plaats van vanuit elke app: zie [AI-gateways](/docs/telemetry/ai-gateways). Voor de codeerassistenten die je engineers gebruiken, zie [AI-codeerassistenten](/docs/telemetry/ai-coding-assistants).

## In vijf stappen instellen

De eerste stap is alles wat je nodig hebt om aanroepen te zien. Elke volgende stap laat meer zien.

:::steps
### Stuur je AI-aanroepen

Kies onder **Je apps** op **Koppelen** een ingestiesleutel of maak er een, en kopieer het fragment voor je taal met je endpoint en sleutel erin. Of maak een sleutel aan onder **Projectinstellingen → Telemetrie & APM → Ingestiesleutels** (de [OpenTelemetry-snelstart](/docs/telemetry/open-telemetry#een-ingestiesleutel-maken) loopt het met je door) en richt je instrumentatie op OneUptime:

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

Elk ervan traceert aanroepen naar OpenAI, Azure OpenAI en Microsoft Foundry op dezelfde manier. Zet op .NET en Java ook de variabelen van het tabblad OpenTelemetry SDK: de bibliotheken OpenAI en Azure.AI.OpenAI traceren hun aanroepen zodra hun schakelaar aan staat, en de Java-agent traceert de OpenAI Java SDK.

Host je OneUptime zelf? Gebruik dan `https://YOUR-ONEUPTIME-HOST/otlp` in plaats van `https://oneuptime.com/otlp`. Roep je model één keer aan, en de aanroep verschijnt onder **Aanroepen**.

### Leg vast wat er gezegd is

Een gesprek laat alleen zien wat mensen vroegen en wat de AI antwoordde als je instrumentatie dat vastlegt. OpenLLMetry legt prompts en antwoorden vast, tenzij je `TRACELOOP_TRACE_CONTENT=false` instelt. De OpenTelemetry-instrumentaties leggen ze alleen vast als je erom vraagt:

```bash
export OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT=true
```

Nieuwere OpenTelemetry-instrumentaties accepteren `span_only`, `event_only` of `span_and_event` in plaats van `true`. Zonder vastgelegde inhoud toont een gesprek nog steeds de tijden, de kosten en de problemen. Prompts kunnen gevoelige gegevens bevatten: [Privacy en redactie](#privacy-en-redactie) laat zien hoe je ze maskeert voordat ze worden opgeslagen.

Gesprekken lezen wat er op de span van de aanroep is vastgelegd, en de log-events die de app stuurt met het trace- en span-id van de aanroep. De OpenTelemetry-instrumentatie voor Python legt het op de span vast met `span_only`; de instrumentaties voor JavaScript en Java, en die voor Python met `true` of `event_only`, sturen het als log-events, die met de logs van de app bij OneUptime binnenkomen. De AI Inference SDK van Azure legt het op de span vast met `AZURE_TRACING_GEN_AI_CONTENT_RECORDING_ENABLED=true`, Microsoft.Extensions.AI met `EnableSensitiveData`; de OpenAI-bibliotheek voor .NET legt niets vast.

### Groepeer aanroepen in gesprekken

Een chatapp doet één modelaanroep per beurt. Zet `gen_ai.conversation.id` (of `session.id`) op elke AI-aanroep op het id van je chat, en elke chat verschijnt als één gesprek, hoeveel aanroepen en traces hij ook nodig had. Met OpenLLMetry stel je het één keer per aanvraag in:

```python
from traceloop.sdk import Traceloop

Traceloop.set_association_properties({
    "session_id": chat.id,
    "user_email": user.email,
})
```

Geef met de Vercel AI SDK het id van de chat mee als `experimental_telemetry: { metadata: { sessionId } }`. Aanroepen zonder gespreks-id verschijnen nog steeds, één aanvraag (één trace) tegelijk.

### Geef aan wie het vroeg

Zet `user.id` of `user.email` op elke AI-aanroep (de associatie-eigenschap hierboven zet het e-mailadres). Elk gesprek laat dan zien met wie het was, je kunt de lijst op persoon doorzoeken, en het tabblad **Gebruik** rangschikt de uitgaven per medewerker. [Toewijzing aan medewerkers en teams](/docs/telemetry/ai-coding-assistants#toewijzing-aan-medewerkers-en-teams) somt elke identiteitssleutel op die OneUptime leest.

### Markeer slechte antwoorden

OneUptime controleert elk antwoord zodra het binnenkomt en markeert wat ermee misging:

| Probleem | Wat het betekent | Gevonden via |
| --- | --- | --- |
| Mislukt | De aanroep eindigde met een fout, dus er kwam geen antwoord | Spanstatus Error, `error.type`, of een eindreden `error` |
| Geweigerd | De AI weigerde, of een veiligheidsfilter blokkeerde het antwoord | Een weigerings- of veiligheidseindreden (`content_filter`, `refusal`, `SAFETY` en dergelijke), een weigering in het antwoord, of een antwoord dat opent met een standaardweigering in het Engels |
| Afgekapt | Het antwoord stopte bij de tokenlimiet | Een eindreden `length`, `max_tokens` of `MAX_TOKENS` |
| Leeg | Geen tekst en geen toolaanroep | Vastgelegde inhoud die niets bevat, of 0 uitvoertokens |
| Gemarkeerd | Een evaluatie die je app stuurde, zei dat het antwoord slecht was | Een `gen_ai.evaluation.result`-event |

De eerste vier vragen niets van je. Om een antwoord te markeren dat je guardrail, je evaluatie of een duim-omlaagknop afwijst, voeg je een `gen_ai.evaluation.result`-event toe aan de span van het antwoord, terwijl de span open is, met `gen_ai.evaluation.score.label` op `fail`:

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

Labels zoals `incorrect`, `wrong`, `unhelpful`, `toxic`, `unsafe` en `hallucination` tellen ook als mislukt. OneUptime stuurt je gesprekken nooit naar een andere AI om ze te beoordelen: elke controle leest alleen wat de aanroep zelf meedraagt.
:::

## Een gesprek lezen en opnieuw afspelen

Een gesprek opent in zijn geheel, zoals een chatapp zijn geschiedenis toont: wat de persoon zei rechts, de antwoorden van de AI links met model, tijd, tokens en kosten, toolaanroepen daartussen, en wat er misging gemarkeerd op de plek waar het gebeurde. **Details** onder een antwoord toont waarom het stopte, de evaluaties en een link naar de aanroep in Traces.

De balk onderaan speelt het gesprek af zoals de persoon het beleefde:

| Bediening | Wat het doet |
| --- | --- |
| **Opnieuw afspelen** | Speelt het gesprek af vanaf het eerste bericht, in het tempo waarin het gebeurde. "De AI antwoordt…" telt op terwijl een antwoord onderweg is. Klik op de tijd van een bericht om vanaf daar af te spelen. |
| **Wachten overslaan** | Standaard aan: verkort elke stilte van meer dan 3 seconden. |
| `1x` | Verandert de snelheid: 1x, 2x, 4x of 8x. |
| **K**, **J** of **←**, **L** of **→** | Afspelen of pauzeren, een bericht terug, een bericht vooruit. |

Het adres van de pagina bewaart het bericht waar een afspeelsessie stopte (`?step=`), zodat een link die je deelt op dat moment opent.

## Een melding krijgen wanneer de AI slecht antwoordt

Het tabblad **Waarschuwingen** toont de waarschuwingen die de meeste AI-apps willen. Kies er een en **Monitor maken** opent al ingevuld; je kunt alles aanpassen voordat je opslaat:

| Waarschuwing | Wanneer je een waarschuwing krijgt | Ernst |
| --- | --- | --- |
| Antwoorden gaan mis | Meer dan 5% van de antwoorden in 15 minuten mislukt, wordt geweigerd, afgekapt, is leeg of gemarkeerd | Waarschuwing |
| AI-aanroepen mislukken | Meer dan 10% van de aanroepen naar het model in 5 minuten eindigt met een fout | Critical |
| De AI weigert te antwoorden | Meer dan 5% van de antwoorden in 30 minuten zijn weigeringen | Waarschuwing |
| Antwoorden worden afgekapt | 3 of meer antwoorden in 30 minuten stoppen bij de tokenlimiet | Waarschuwing |
| Antwoorden worden gemarkeerd | Een evaluatie markeert een antwoord als slecht | Waarschuwing |
| Antwoorden zijn traag | Meer dan 10% van de antwoorden in 15 minuten duurt langer dan 30 seconden | Waarschuwing |
| De AI stopt met antwoorden | De AI geeft 30 minuten lang geen antwoorden | Critical |

De waarschuwingen op een aandeel van de antwoorden wachten ook op minstens 3 slechte antwoorden, zodat één slecht antwoord op twee niemand oproept. Een Critical-waarschuwing krijgt de zwaarste waarschuwingsernst van je project en een Warning-waarschuwing de volgende: High en Low in een nieuw project.

Elke waarschuwing is een **AI / LLM**-monitor. De instellingen bepalen wat als slecht antwoord telt (**Een antwoord telt als slecht wanneer het**, **Of langer duurt dan (seconden)**), hoe ver elke controle terugkijkt (**Tijdvenster**, standaard 15 minuten), welke **Apps** hij bewaakt en, onder **Meer velden**, welk **Model**. Een **Voorbeeld** laat zien wat de monitor nu zou tellen. De criteria vergelijken drie getallen: **Slechte AI-antwoorden (in %)**, **Slechte AI-antwoorden** en **AI-antwoorden**.

Een kant-en-klare waarschuwing maakt een waarschuwing die zichzelf oplost, en toont de monitor als **Degraded** zolang de antwoorden slecht zijn. Het incident ervan is ingevuld maar uitgeschakeld: schakel het in om iemand op te roepen.

## Zien wie wat uitgeeft

Het tabblad **Gebruik** toont de aanroepen, tokens en kosten van een periode (de laatste 7 dagen, tenzij je een andere kiest), en een tabel met de top 25 in een van vijf uitsplitsingen: **Medewerker**, **Team**, **Model**, **Provider** en **Applicatie / Service**. Aanroepen die niemand noemen, worden geteld onder **Niet toegewezen**, nooit weggegooid. Het foutpercentage onder **AI-aanroepen** opent **Aanroepen** op de aanroepen van de periode die mislukten, met **Status** op **Fout**.

Dit zijn **Je AI-aanroepen**. Kies in plaats daarvan **Provideraccounts** om te zien wat je gekoppelde accounts bij OpenAI, Anthropic, Azure, Bedrock, Vertex AI en Cursor in rekening kregen: zie [Accounts bij AI-providers](/docs/telemetry/ai-provider-accounts#het-gebruik-bekijken). De twee worden nooit opgeteld.

Personen en teams komen uit identiteitsattributen op de aanroep: zie [Toewijzing aan medewerkers en teams](/docs/telemetry/ai-coding-assistants#toewijzing-aan-medewerkers-en-teams).

### Elke service wordt geteld uit wat hij stuurt

AI-gebruik komt in twee vormen binnen. GenAI-spans zijn AI-aanroepen: één per aanroep, met het model, de tokens en de kosten ervan. GenAI-metrieken zijn gebruiksmetrieken: tellers van tokens en kosten die de meeste codeerassistenten in plaats van spans sturen, en sommige instrumentaties naast hun spans, voor dezelfde aanroepen. Beide optellen zou die aanroepen dubbel tellen, dus telt OneUptime elke service uit één van de twee: zijn tokens uit zijn AI-aanroepen als die tokens melden, anders uit zijn gebruiksmetrieken, en zijn kosten op dezelfde manier, apart. Een codeerassistent die alleen metrieken stuurt, wordt zo naast de apps geteld die spans sturen, in hetzelfde project, en een app die beide stuurt, één keer.

```mermaid title="Waar de tokens of kosten van een service vandaan komen"
flowchart TB
    spans{"Melden zijn<br/>AI-aanroepen het?"}
    spans -->|"Ja"| fromSpans["Geteld uit<br/>AI-aanroepen"]
    spans -->|"Nee"| metrics{"Melden zijn<br/>gebruiksmetrieken het?"}
    metrics -->|"Ja"| fromMetrics["Geteld uit<br/>gebruiksmetrieken"]
    metrics -->|"Nee"| nothing["Niets<br/>te tellen"]
```

| Waar | Uit AI-aanroepen | Uit gebruiksmetrieken |
| --- | --- | --- |
| Invoer- en uitvoertokens | De tokens van elke modelaanroep, één keer | De tokens van een service, als zijn AI-aanroepen er geen melden |
| Kosten (USD) | De kosten van elke modelaanroep, één keer | De kosten van een service, als zijn AI-aanroepen er geen melden, met de micro-USD-kosten van Codex omgerekend naar USD |
| AI-aanroepen | Elke AI-aanroep, zoals **Aanroepen** ze toont | Nooit: een metriek telt geen aanroepen |
| Tabellen **Medewerker**, **Team**, **Model**, **Provider**, **Applicatie / Service** | De aanroepen, tokens en kosten van elke rij | De tokens en kosten van de services die uit metrieken worden geteld, onder de persoon, het team, het model of de provider die hun punten noemen |
| Gesprekken | Opgebouwd uit AI-aanroepen | Nooit |

Onder elk getal zegt het tabblad Gebruik waar het vandaan komt: **Uit AI-aanroepen**, **Uit gebruiksmetrieken**, of **Uit AI-aanroepen en gebruiksmetrieken** als sommige services aanroepen en andere metrieken stuurden. Een tabelrij die uit gebruiksmetrieken is geteld, zegt dat onder haar naam, en haar cel voor aanroepen toont `—` als ze geen AI-aanroep heeft, omdat een metriek geen details per aanroep heeft; de kop van de tabel noemt de services die uit gebruiksmetrieken zijn geteld, behalve bij **Applicatie / Service**, waarvan de rijen de services zelf zijn. Een gebruiksmetriek die geen service noemt, wordt geteld onder **Onbekende service**, een service als elke andere. Als je rol traces mag lezen maar geen metrieken, worden de gebruiksmetrieken weggelaten, en de tabel zegt dat.

Elke modelaanroep wordt één keer geteld. Een agentrun, of de span van een framework rond de eigen span van de SDK, herhaalt vaak de tokens en kosten van de aanroepen erbinnen: de tokens van een span, of zijn kosten, worden weggelaten overal waar een aanroep erbinnen ze meldt, en een agentrun houdt zijn eigen getallen als geen aanroep erbinnen ze meldt. Budgetten en de lijst **Gesprekken** tellen op dezelfde manier, terwijl **Aanroepen** elke span met zijn eigen getallen toont.

Een token- of kostenmetriek is een teller. De punten van een deltateller worden opgeteld; een cumulatieve teller, de standaard van de OpenTelemetry-SDK's, telt hoeveel hij in de periode groeide, elke reeks apart, zodat een lopend totaal dat elke minuut wordt geëxporteerd één keer wordt geteld, en een daling wordt gelezen als een herstart vanaf 0, zoals `increase()` van Prometheus die leest. Budgetten tellen GenAI-metrieken op dezelfde manier.

## Wat een aanroep kost

Kosten die je instrumentatie meldt (`gen_ai.usage.cost`), worden gebruikt zoals ze zijn, ook als ze 0 zijn. Als er geen worden gemeld, schat OneUptime ze bij binnenkomst van de span, op basis van de tokenaantallen en een ingebouwde prijslijst voor gangbare modellen van OpenAI, Anthropic, Google Gemini, Mistral, DeepSeek, xAI, Cohere, Amazon Nova en Meta Llama. Eerst wordt het geleverde model geprijsd, daarna het gevraagde model.

Elk model wordt tegen zijn eigen tarief geprijsd, in welke vorm zijn id ook komt: `gpt-4o-2024-08-06` is GPT-4o, en `claude-opus-4-5-20251101`, `us.anthropic.claude-opus-4-5-20251101-v1:0`, `claude-opus-4-5@20251101` en `anthropic/claude-opus-4.5` zijn allemaal Claude Opus 4.5. Een nieuwere release krijgt nooit de prijs van een ouder model: een model dat de lijst niet kent, wordt nooit geraden, en de kosten blijven 0 tot je het een prijs geeft.

Tokens die een span meldt als gelezen uit of geschreven naar de promptcache van de aanbieder, worden geprijsd tegen de cachetarieven van de aanbieder, schrijfacties tegen het 5-minutentarief, en een model dat meer rekent voor een lange prompt, zoals Claude Haiku 5.5 boven 100.000 tokens, wordt geprijsd naar de lengte van de prompt. Schattingen zijn lijstprijzen: batchkortingen, snelle modi en regionale toeslagen worden niet toegepast.

Om zelf een model te prijzen (een onderhandeld tarief, een fine-tune of een model dat je zelf host), voeg je het toe op het tabblad **Prijzen**, in **Aangepaste LLM-prijzen**: een **Modelvoorvoegsel**, een **Invoerprijs (USD per 1M tokens)** en een **Uitvoerprijs (USD per 1M tokens)**. Het langste overeenkomende voorvoegsel wint, over je eigen prijzen en de ingebouwde lijst heen; bij gelijkspel wint jouw prijs. Jouw prijs geldt voor elk invoertoken, uit de cache of niet. Een prijs geldt voor aanroepen die enkele seconden na het opslaan binnenkomen; al opgeslagen aanroepen houden hun kosten.

## Dagelijkse kostenbudgetten

Een budget volgt de uitgaven van één dag, in USD, over de UTC-dag. Elke 15 minuten telt OneUptime de AI-uitgaven van die dag op (elke service uit zijn AI-aanroepen, of uit zijn kostenmetrieken als zijn aanroepen geen kosten melden), toont ze op het budget en publiceert twee metrieken. Een budget waarvan **Uitgaven tellen vanuit** op **Provideraccounts** staat, telt in plaats daarvan wat je gekoppelde accounts in rekening kregen: zie [Accounts bij AI-providers](/docs/telemetry/ai-provider-accounts#budgetten-en-alarmen).

| Metriek | Wat het is |
| --- | --- |
| `oneuptime.llm.budget.spend.usd` | De uitgaven van de dag tot nu toe, in USD |
| `oneuptime.llm.budget.percent.used` | De uitgaven als percentage van de daglimiet |

Beide dragen `oneuptime.llm.budget.id` en `oneuptime.llm.budget.name`, en het bereik van het budget als het er een heeft.

:::steps
### Maak het budget aan

Klik op het tabblad **Budgetten** op **LLM Cost Budget aanmaken**. Geef het een naam en een **Dagbudget (USD)**, en laat het bereik leeg voor het hele project, of kies een **Service (optioneel)**, een **LLM-provider (optioneel)** of een **LLM-model (optioneel)**. Meerdere budgetten kunnen verschillende bereiken bewaken.

### Waarschuw erop

Maak een [metrics-monitor](/docs/monitor/metrics-monitor) op `oneuptime.llm.budget.percent.used`, gefilterd op `oneuptime.llm.budget.id` (de naam verandert als je het budget hernoemt). Voeg een criterium `>= 80` toe dat een waarschuwing geeft en een `>= 100` dat een kritieke waarschuwing geeft.

### Verbreed het venster

Zet het voortschrijdende venster van de monitor op 30 minuten. Een budget publiceert elke 15 minuten één punt, dus het standaardvenster van 1 minuut zou tussen twee punten niets vinden.
:::

Een budgetwaarschuwing kan ook een workflow starten die een op hol geslagen agent stopt: zie [Circuit breakers voor AI-agents](/docs/telemetry/ai-agent-circuit-breaker).

## Dashboards en metriekwaarschuwingen

GenAI-metrieken zoals `gen_ai.client.token.usage` en `gen_ai.client.operation.duration` komen binnen als gewone OpenTelemetry-metrieken. Zet ze in een [dashboard](/docs/dashboards/index), of waarschuw erop met een [metrics-monitor](/docs/monitor/metrics-monitor), bijvoorbeeld wanneer de p95 van `gen_ai.client.operation.duration` een drempel overschrijdt, gegroepeerd per model.

## Privacy en redactie

AI-aanroepen worden opgeslagen als tracespans, dus de **Scrub-regels** en **Drop-filters** van de traces gelden ook voor hen: maskeer een attribuut, of laat een span vallen, voordat het wordt opgeslagen. Je vindt beide onder **Traces → Instellingen**. De e-mailkolom van de medewerker wordt gemaskeerd samen met het attribuut waaruit hij is gelezen, dus een regel die e-mailadressen maskeert, dekt hem ook.

Een persoon die een opschoonregel verborg, wordt nooit als persoon getoond. **Gesprekken** en **Aanroepen** tonen het id van een aanroep als een regel het e-mailadres verborg maar het id heel liet, en **Verborgen door een opschoonregel** als een regel elke naam van de aanroep verborg, of de regel die nu redigeerde, maskeerde of hashte. **Aanroepen** toont op dezelfde manier een team dat een regel verborg.

Prompts en antwoorden die als log-events worden gestuurd, worden opgeslagen als logs, dus voor hen gelden de **Scrub-regels** en **Drop-filters** van de logs, onder **Logboeken → Instellingen**: een regel die e-mailadressen in de traces maskeert, maskeert ze niet in log-events. Een gesprek toont ze alleen aan wie ook de logs van die app kan lezen, en wie dat kan, vindt ze ook op de pagina **Logboeken**.

Hoe dan ook leest een regel elke tekst in een lijst of een gestructureerde waarde, zoals berichten die een instrumentatie als lijst in plaats van als JSON-tekst stuurt, en behoudt hij de vorm van de waarde: een e-mailadres in een prompt wordt gemaskeerd, waar het ook staat. Zie [Gevoelige gegevens opschonen](/docs/telemetry/drop-filters-and-scrub-rules#gevoelige-gegevens-opschonen).

Gesprekken worden gelezen met dezelfde machtiging als traces: wie de traces van het project kan lezen, kan de gesprekken lezen, en verder niemand. De gesprekken van een AI-tool van je bedrijf zijn de uitzondering: alleen Projecteigenaren en Projectbeheerders kunnen ze lezen, tenzij de verbinding iets anders zegt ([AI-tools van je bedrijf](/docs/telemetry/ai-company-tools#privacy)).

## Attributen die OneUptime leest

OneUptime leest de OpenTelemetry-GenAI-conventies, en de spellingen die OpenLLMetry, OpenInference, de Vercel AI SDK en LiteLLM gebruiken, zodat de gangbare bibliotheken werken zoals ze zijn. Voor elke waarde wint de eerste sleutel die een span draagt:

| Waarde | Sleutels, in de volgorde waarin ze worden geprobeerd |
| --- | --- |
| Provider | `gen_ai.system`, `gen_ai.provider.name`, `llm.system`, `llm.provider` |
| Bewerking | `gen_ai.operation.name`, `llm.request.type`, `openinference.span.kind` |
| Gevraagd model | `gen_ai.request.model`, `llm.model_name`, `llm.request.model` |
| Geleverd model | `gen_ai.response.model`, `llm.response.model` |
| Invoertokens | `gen_ai.usage.input_tokens`, `gen_ai.usage.prompt_tokens`, `llm.token_count.prompt`, `llm.usage.prompt_tokens` |
| Uitvoertokens | `gen_ai.usage.output_tokens`, `gen_ai.usage.completion_tokens`, `llm.token_count.completion`, `llm.usage.completion_tokens` |
| Totaal tokens | `gen_ai.usage.total_tokens`, `llm.token_count.total`, `llm.usage.total_tokens` |
| Uit de cache gelezen tokens | `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_read_input_tokens`, `llm.token_count.prompt_details.cache_read` |
| Naar de cache geschreven tokens | `gen_ai.usage.cache_write.input_tokens`, `gen_ai.usage.cache_creation.input_tokens`, `gen_ai.usage.cache_creation_input_tokens`, `llm.token_count.prompt_details.cache_write` |
| Kosten (USD) | `gen_ai.usage.cost`, `gen_ai.usage.cost_usd`, `gen_ai.usage.total_cost`, `llm.usage.total_cost`, `gen_ai.cost.total_cost`, `litellm.cost.total` |
| Gesprek | `gen_ai.conversation.id`, `session.id`, `langfuse.session.id`, `traceloop.association.properties.session_id`, `ai.telemetry.metadata.sessionId` |
| Agent | `gen_ai.agent.name`, `agent.name` |
| Tool | `gen_ai.tool.name`, `tool.name`, `ai.toolCall.name` |
| Eindreden | `gen_ai.response.finish_reasons`, `gen_ai.response.finish_reason`, `llm.response.finish_reason`, `ai.response.finishReason` |
| Fout | `error.type` |

Een span telt als AI-aanroep als hij met een van deze sleutels een provider, een model, een bewerking, een agent of een tool noemt, of een attribuut draagt dat begint met `gen_ai.`, `llm.`, `openinference.` of `traceloop.`. Alleen een `session.id` of een `error.type` is niet genoeg, want gewone spans dragen die ook. Het totaal aantal tokens is invoer plus uitvoer als er geen totaal wordt gemeld. De sleutels `gen_ai.usage.total_tokens` en `gen_ai.usage.cost` horen niet bij de conventies, die geen van beide definiëren; OneUptime leest ze omdat gangbare instrumentaties ze sturen.

De provider wordt opgeslagen onder de naam van de conventies, in welke spelling hij ook binnenkomt: `az.ai.openai` en `azure_openai` als `azure.ai.openai`, `az.ai.inference` als `azure.ai.inference`, `OpenAI` als `openai`. Een aanroep die een OpenAI-SDK `openai` noemt maar naar een endpoint van Azure OpenAI of Microsoft Foundry stuurt, herkend aan zijn `server.address` of aan `gen_ai.openai.api_base` van OpenLLMetry, wordt opgeslagen als `azure.ai.openai`. **Aanroepen** toont de provider bij naam, en de aanroep van een Azure-deployment toont de gevraagde deployment met daaronder het model dat hem bediende en zijn prijs bepaalt.

Invoertokens tellen ook de gecachete mee, zoals de conventies ze tellen: als de cacheaantallen van een span groter zijn dan zijn invoeraantal, heeft het invoeraantal ze weggelaten, en telt OneUptime ze erbij op. De traces-bèta van Claude Code stuurt geen `gen_ai.usage.*`-sleutels: op een span dat zijn model noemt, leest OneUptime de `input_tokens`, `output_tokens`, `cache_read_tokens` en `cache_creation_tokens`, en telt de twee cacheaantallen op bij `input_tokens`, dat ze weglaat.

De identiteitssleutels (wie de aanroep deed, en het team van die persoon) staan onder [Toewijzing aan medewerkers en teams](/docs/telemetry/ai-coding-assistants#toewijzing-aan-medewerkers-en-teams).

### Waar prompts en antwoorden vandaan worden gelezen

De gespreksweergave leest de berichten van een aanroep, in deze volgorde, uit:

- het event `gen_ai.client.inference.operation.details`;
- de attributen `gen_ai.input.messages`, `gen_ai.output.messages` en `gen_ai.system_instructions`;
- de oudere events per rol: `gen_ai.system.message`, `gen_ai.user.message`, `gen_ai.assistant.message`, `gen_ai.tool.message` en `gen_ai.choice`, met het bericht in `gen_ai.event.content` als de AI Inference SDK van Azure of Semantic Kernel ze stuurde;
- de geïndexeerde attributen: `gen_ai.prompt.N.content` en `gen_ai.completion.N.content` van OpenLLMetry, `llm.input_messages.N.message.content` en `llm.output_messages.N.message.content` van OpenInference;
- de berichtarrays in `gen_ai.prompt`, `gen_ai.completion`, `ai.prompt.messages`, `ai.response.text`, `input.value` en `output.value`.

Als de span van een aanroep geen prompt of geen antwoord bevat, wordt het gelezen uit de logrecords die het trace- en span-id van de aanroep dragen: dezelfde events, gestuurd via het logsignaal, met hun naam in het attribuut `event.name` van het record of in het veld voor de eventnaam. Een record met het id van de trace maar zonder span-id hoort bij de enige modelaanroep van de trace, of bij de aanroep waarin het werd gestuurd, en blijft buiten beschouwing als dat niet één aanroep is. Wat de span vastlegt gaat voor, dus een aanroep die op beide manieren is vastgelegd, toont elk bericht één keer.

Berichten van het model in `gen_ai.output.messages` die niet zeggen waarom ze eindigden, zijn de delen van één antwoord en verschijnen als één. Als een client een prompt of een antwoord heeft afgekapt, zoals Gemini CLI doet na 10.000 tekens, toont het gesprek de berichten vóór de afkapping en zegt het dat de rest ontbreekt.

## Problemen oplossen

:::details Provideraccounts zijn gekoppeld, maar Gesprekken en Aanroepen zijn leeg
Een provideraccount brengt wat het per dag gebruikte en kostte, nooit een aanroep of een gesprek: die komen uit je apps. De **Configuratiecontrole** op **Koppelen** zegt of een app AI-aanroepen stuurt; stuur ze zoals [Stuur je AI-aanroepen](#stuur-je-ai-aanroepen) laat zien.
:::

:::details Aanroepen komen binnen, maar geen enkel gesprek toont tekst
Je instrumentatie legt de inhoud niet vast, of stuurt die als log-events en de logs van de app komen niet bij OneUptime aan. Zet het aan zoals [Leg vast wat er gezegd is](#leg-vast-wat-er-gezegd-is) laat zien, en stuur de logs mee met de traces; aanroepen van daarvoor blijven zonder tekst.
:::

:::details Elke aanroep van een chat verschijnt als een eigen gesprek
De aanroepen dragen geen gespreks-id. Zet `gen_ai.conversation.id` of `session.id` op elke aanroep van de chat, zoals [Groepeer aanroepen in gesprekken](#groepeer-aanroepen-in-gesprekken) laat zien.
:::

:::details Aanroepen tonen tokens maar kosten $0
Het model staat niet in de ingebouwde prijslijst, of de span noemt geen model. Voeg de prijzen van het model toe op het tabblad **Prijzen**; aanroepen die daarna binnenkomen, krijgen een prijs. Een aanroep naar Azure OpenAI krijgt de prijs van het model dat hem bediende, `gen_ai.response.model`: noemt zijn span er geen, geef dan de naam van de deployment een prijs.
:::

:::details Het tabblad Gebruik zegt Uit gebruiksmetrieken en toont `—` voor aanroepen
De getallen komen van een service die metrieken en geen GenAI-spans stuurt, zoals een codeerassistent. Een metriek draagt kosten en tokens, maar geen details per aanroep, dus blijven de cellen voor aanroepen leeg. Zie [Elke service wordt geteld uit wat hij stuurt](#elke-service-wordt-geteld-uit-wat-hij-stuurt).
:::

:::details De kosten op het tabblad Gebruik zijn lager dan de kosten in Aanroepen bij elkaar
Sommige spans herhalen de tokens en kosten van de aanroepen erbinnen, zoals een agentrun of de span van een framework rond de eigen span van de SDK. **Aanroepen** toont elke span met zijn eigen getallen, terwijl het tabblad Gebruik, budgetten en de lijst **Gesprekken** elke modelaanroep één keer tellen.
:::

:::details Een budgetmonitor schiet heen en weer tussen twee toestanden
Het voortschrijdende venster van de monitor is korter dan 15 minuten, dus soms vindt hij geen punt. Zet het op 30 minuten.
:::

## Volgende stappen

:::cards
- [Accounts bij AI-providers](/docs/telemetry/ai-provider-accounts): Gebruik en kosten van je accounts bij OpenAI, Anthropic, Azure, Bedrock, Vertex AI en Cursor, zonder code.
- [AI-tools van je bedrijf](/docs/telemetry/ai-company-tools): Wat je mensen aan Claude Enterprise en Microsoft 365 Copilot vragen.
- [AI-codeerassistenten](/docs/telemetry/ai-coding-assistants): Uitgaven per engineer voor Claude Code, Cursor, Codex, Gemini CLI en Copilot.
- [AI-gateways](/docs/telemetry/ai-gateways): Trace de modelaanroepen van elke app vanuit één LiteLLM- of Portkey-gateway.
- [Circuit breakers voor AI-agents](/docs/telemetry/ai-agent-circuit-breaker): Stop een op hol geslagen agent wanneer een budgetwaarschuwing afgaat.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Endpoints, ingestiesleutels en limieten voor elk signaal.
:::
