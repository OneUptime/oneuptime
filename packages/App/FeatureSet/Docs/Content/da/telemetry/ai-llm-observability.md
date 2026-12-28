# AI- / LLM-observability

Læs hver samtale, din AI har haft, afspil den, som den skete, og få besked, når den svarer dårligt. OneUptime bygger det hele på standard-OpenTelemetry: Hvis din app sender spans med **GenAI-semantiske konventioner** (`gen_ai.*`), får du samtaler, advarsler, forbrug og omkostninger uden et proprietært SDK.

:::cards
- [Tre veje ind](#tre-veje-ind): Dine apps, dine konti hos AI-udbydere og din virksomheds AI-værktøjer.
- [Sæt det op](#sæt-det-op-i-fem-trin): Fem trin, fra det første span til markerede svar.
- [Afspil en samtale](#læs-og-afspil-en-samtale): Læs en chat, som personen så den, i det tempo, den skete.
- [Få advarsler](#få-besked-når-aien-svarer-dårligt): Færdige advarsler for svar, der fejler, bliver afvist, afkortet, markeret eller er langsomme.
- [Hold øje med forbruget](#se-hvem-der-bruger-hvad): Omkostninger pr. person, team, model og app, med daglige budgetter.
:::

## Sådan virker det

Din apps GenAI-instrumentering eksporterer hvert kald til modellen som et OpenTelemetry-span. Når spannet ankommer, læser OneUptime dets `gen_ai.*`-attributter, tjekker svaret for problemer, prissætter kaldet og lægger det under den samtale, det hører til.

```mermaid title="Fra din apps AI-kald til OneUptime"
flowchart TB
    app["GenAI-instrumentering<br/>i din app"] -->|"Spans via OTLP"| ingest["OneUptime-indtagelse"]
    ingest --> check["Tjekker svaret,<br/>prissætter kaldet"]
    ingest --> group["Finder kaldets<br/>samtale"]
    check --> tabs["Samtaler, Kald, Forbrug,<br/>Advarsler, Budgetter"]
    group --> tabs
```

Åbn **Produkter → LLM-observabilitet** under **Observabilitet**. Produktet har syv faner:

| Fane | Hvad den viser |
| --- | --- |
| **Samtaler** | Hver samtale, din AI har haft, med dem, der kræver opmærksomhed, først. Over listen: samtaler, AI-svar, hvor mange der kræver opmærksomhed, omkostninger og den typiske svartid. |
| **Kald** | Hvert model-, embedding-, agent- og værktøjskald. Filtrér efter tjeneste, udbyder, model, operation, person, team, samtale eller status; et kald, der fejlede, viser sin fejl under sin status. Klik på et kald for at åbne det i trace-fremviseren. |
| **Forbrug** | Kald, tokens og omkostninger for et tidsrum, rangeret efter medarbejder, team, model, udbyder eller app; under **Udbyderkonti**, hvad dine forbundne konti blev faktureret. |
| **Advarsler** | Færdige advarsler for, når AI'en svarer dårligt, og dine AI / LLM-monitorer. |
| **Budgetter** | Daglige omkostningsgrænser, offentliggjort som metrikker, du kan advare på. |
| **Priser** | Dine egne priser for modeller, som den indbyggede prisliste ikke kender. |
| **Forbind** | De tre veje ind, side om side, hver krydset af, så snart den virker. |

I trace-fremviseren har spannet for hvert AI-kald også en **LLM**-fane: udbyder, model, tokens, omkostninger, anmodningsparametre samt prompten og svaret.

## Tre veje ind

Alle tre ligger under **Produkter → LLM-observabilitet → Forbind**. Brug én, to eller alle tre: alt lander i de samme **Samtaler**, **Forbrug**, **Advarsler** og **Budgetter**.

| Vej ind | Hvad du får | Hvordan |
| --- | --- | --- |
| **Dine apps** | Hvert AI-kald, mens det sker: samtalen, personen, prompten og svaret, tokens, omkostninger og fejl | OpenTelemetry fra din kode eller en gateway, i fem trin |
| **Dine konti hos AI-udbydere** | Hvad hver konto hos OpenAI, Anthropic, Azure, Bedrock, Vertex AI eller Cursor brugte og kostede, pr. dag eller pr. time | Legitimationsoplysninger, der kun læser, og ingen kode: [AI-udbyderkonti](/docs/telemetry/ai-provider-accounts) |
| **Din virksomheds AI-værktøjer** | Hvad dine folk spørger Claude Enterprise eller Microsoft 365 Copilot om, pr. person | Legitimationsoplysninger, der kun læser, og ingen kode: [Virksomhedens AI-værktøjer](/docs/telemetry/ai-company-tools) |

Udbyderkonti og kodningsassistenter bringer forbrug og omkostninger, aldrig et kald: de fylder **Forbrug**, og **Samtaler** og **Kald** forbliver tomme, indtil dine apps sender deres AI-kald, eller et AI-værktøj i virksomheden er forbundet. [Tjek, hvad der kommer ind](#tjek-hvad-der-kommer-ind) viser, hvilken vej der bringer hvad.

## Tjek, hvad der kommer ind

**Opsætningstjek** øverst på **Forbind** siger, hvad hver vej ind bringer lige nu, og **Tjek igen** læser det igen. En tom liste under **Samtaler** eller **Kald** starter med det samme fund og en knap til næste skridt.

| Hvad det finder | Hvad du gør |
| --- | --- |
| Ingen app har sendt et AI-kald | [Send dine AI-kald](#send-dine-ai-kald): forbundne udbyderkonti bringer forbrug og omkostninger pr. dag, aldrig et kald |
| En app kalder en AI-udbyders API, og ingen GenAI-instrumentering registrerer det | Tilføj en til appens sprog: tjekket fandt appens HTTP-klientspans til `api.openai.com`, `*.openai.azure.com`, `*.services.ai.azure.com` eller en anden AI-udbyders API |
| Kald ankommer uden prompts eller svar | [Registrér, hvad der blev sagt](#registrér-hvad-der-blev-sagt), på spans eller som loghændelser |
| Prompts og svar ankommer som loghændelser | Intet: samtaler læser dem, og den, der kan læse appens logs, kan også læse dem på siden **Protokoller** |
| Kaldene ligger lige uden for tidsrummet | Listen tilbyder det tidsrum, der rummer det nyeste |
| En udbyderkonto læser intet forbrug | Dens linje nævner den seneste dag med forbrug eller den første læste dag; en Azure-forbindelse, der ikke finder nogen ressource, skal have Monitoring Reader der, hvor ressourcerne ligger |

## Før du begynder

- Et OneUptime-projekt, hvor du kan oprette en telemetri-indtagelsesnøgle.
- En app, der kalder en model, og en GenAI-instrumentering til dens sprog: **OpenLLMetry** (Traceloop), **OpenInference** (Arize), **Vercel AI SDK** eller OpenTelemetry-instrumenteringerne til OpenAI, Anthropic og Gemini.

> [!TIP]
> Modeltrafik, der går gennem en gateway som LiteLLM eller Portkey, kan eksporteres fra gatewayen i stedet for fra hver app: se [AI-gateways](/docs/telemetry/ai-gateways). For de kodeassistenter, dine udviklere bruger, se [AI-kodeassistenter](/docs/telemetry/ai-coding-assistants).

## Sæt det op i fem trin

Det første trin er alt, hvad du behøver for at se kald. Hvert trin derefter viser mere.

:::steps
### Send dine AI-kald

Under **Dine apps** på **Forbind** vælger du en indtagelsesnøgle eller opretter en og kopierer snippet'et til dit sprog med dit endpoint og din nøgle i. Eller opret en nøgle under **Projektindstillinger → Telemetri og APM → Indtagelsesnøgler** ([OpenTelemetry-hurtigstarten](/docs/telemetry/open-telemetry#opret-en-indtagelsesnøgle) gennemgår det), og peg din instrumentering på OneUptime:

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

Hver af dem sporer kald til OpenAI, Azure OpenAI og Microsoft Foundry på samme måde. På .NET og Java skal du også sætte variablerne fra fanen OpenTelemetry SDK: bibliotekerne OpenAI og Azure.AI.OpenAI sporer deres kald, når deres kontakt er slået til, og Java-agenten sporer OpenAI Java SDK.

Hoster du selv OneUptime? Brug `https://YOUR-ONEUPTIME-HOST/otlp` i stedet for `https://oneuptime.com/otlp`. Kald din model én gang, så dukker kaldet op under **Kald**.

### Registrér, hvad der blev sagt

En samtale viser kun, hvad folk spurgte om, og hvad AI'en svarede, når din instrumentering registrerer det. OpenLLMetry registrerer prompts og svar, medmindre du sætter `TRACELOOP_TRACE_CONTENT=false`. OpenTelemetry-instrumenteringerne registrerer dem kun, når du beder om det:

```bash
export OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT=true
```

Nyere OpenTelemetry-instrumenteringer tager `span_only`, `event_only` eller `span_and_event` i stedet for `true`. Uden registreret indhold viser en samtale stadig sine tider, sine omkostninger og sine problemer. Prompts kan indeholde følsomme data: [Privatliv og maskering](#privatliv-og-maskering) viser, hvordan du maskerer dem, før de gemmes.

Samtaler læser det, der er registreret på kaldets span, og de loghændelser, appen sender med kaldets trace- og span-id. OpenTelemetry-instrumenteringen til Python registrerer det på spannet med `span_only`; instrumenteringerne til JavaScript og Java, og den til Python med `true` eller `event_only`, sender det som loghændelser, der når OneUptime med appens logs. Azures AI Inference SDK registrerer det på spannet med `AZURE_TRACING_GEN_AI_CONTENT_RECORDING_ENABLED=true`, Microsoft.Extensions.AI med `EnableSensitiveData`; OpenAI-biblioteket til .NET registrerer intet.

### Saml kald i samtaler

En chatapp laver ét modelkald pr. tur. Sæt `gen_ai.conversation.id` (eller `session.id`) til din chats id på hvert AI-kald, så vises hver chat som én samtale, uanset hvor mange kald og traces den tog. Med OpenLLMetry sætter du det én gang pr. anmodning:

```python
from traceloop.sdk import Traceloop

Traceloop.set_association_properties({
    "session_id": chat.id,
    "user_email": user.email,
})
```

Med Vercel AI SDK sender du chattens id som `experimental_telemetry: { metadata: { sessionId } }`. Kald uden samtale-id vises stadig, én anmodning (ét trace) ad gangen.

### Angiv, hvem der spurgte

Sæt `user.id` eller `user.email` på hvert AI-kald (associationsegenskaben ovenfor sætter e-mailen). Så viser hver samtale, hvem den var med, du kan søge i listen efter person, og fanen **Forbrug** rangerer forbruget efter medarbejder. [Tildeling til medarbejdere og teams](/docs/telemetry/ai-coding-assistants#tildeling-til-medarbejdere-og-teams) viser alle de identitetsnøgler, OneUptime læser.

### Markér dårlige svar

OneUptime tjekker hvert svar, når det ankommer, og markerer, hvad der gik galt med det:

| Problem | Hvad det betyder | Fundet ud fra |
| --- | --- | --- |
| Fejlet | Kaldet endte med en fejl, så der kom intet svar | Span-status Error, `error.type` eller en afslutningsårsag `error` |
| Afvist | AI'en nægtede, eller et sikkerhedsfilter blokerede svaret | En afslutningsårsag for afvisning eller sikkerhed (`content_filter`, `refusal`, `SAFETY` og lignende), en afvisning i svaret eller et svar, der starter med en standardafvisning på engelsk |
| Afkortet | Svaret stoppede ved tokengrænsen | En afslutningsårsag `length`, `max_tokens` eller `MAX_TOKENS` |
| Tomt | Ingen tekst og intet værktøjskald | Registreret indhold, der ikke indeholder noget, eller 0 outputtokens |
| Markeret | En evaluering, din app sendte, sagde, at svaret var dårligt | En `gen_ai.evaluation.result`-hændelse |

De første fire kræver intet af dig. For at markere et svar, som din guardrail, din evaluering eller en tommel-ned-knap afviser, tilføjer du en `gen_ai.evaluation.result`-hændelse til svarets span, mens spannet er åbent, med `gen_ai.evaluation.score.label` sat til `fail`:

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

Etiketter som `incorrect`, `wrong`, `unhelpful`, `toxic`, `unsafe` og `hallucination` tæller også som fejlet. OneUptime sender aldrig dine samtaler til en anden AI for at bedømme dem: hvert tjek læser kun det, kaldet selv bærer.
:::

## Læs og afspil en samtale

En samtale åbner i sin helhed, som en chatapp viser sin historik: det, personen sagde, til højre, AI'ens svar til venstre med model, tid, tokens og omkostninger, værktøjskald imellem, og hvad der gik galt, markeret der, hvor det skete. **Detaljer** under et svar viser, hvorfor det stoppede, dets evalueringer og et link til kaldet i Spor.

Bjælken nederst afspiller samtalen, som personen oplevede den:

| Knap | Hvad den gør |
| --- | --- |
| **Afspil igen** | Afspiller samtalen fra den første besked, i det tempo, den skete. "AI'en svarer…" tæller op, mens et svar er på vej. Klik på tidspunktet for en besked for at afspille derfra. |
| **Spring ventetid over** | Slået til som standard: forkorter enhver stilhed på mere end 3 sekunder. |
| `1x` | Ændrer hastigheden: 1x, 2x, 4x eller 8x. |
| **K**, **J** eller **←**, **L** eller **→** | Afspil eller pause, gå en besked tilbage, gå en besked frem. |

Sidens adresse husker den besked, en afspilning stoppede ved (`?step=`), så et link, du deler, åbner på det tidspunkt.

## Få besked, når AI'en svarer dårligt

Fanen **Advarsler** viser de advarsler, de fleste AI-apps har brug for. Når du vælger en, åbner **Opret monitor** udfyldt, og du kan ændre alt, før du gemmer:

| Advarsel | Hvornår den giver besked | Alvorlighed |
| --- | --- | --- |
| Svar går galt | Mere end 5 % af svarene på 15 minutter fejler, bliver afvist, afkortet, er tomme eller markeret | Advarsel |
| AI-kald fejler | Mere end 10 % af kaldene til modellen på 5 minutter ender med en fejl | Critical |
| AI'en nægter at svare | Mere end 5 % af svarene på 30 minutter er afvisninger | Advarsel |
| Svar bliver afkortet | 3 eller flere svar på 30 minutter stopper ved tokengrænsen | Advarsel |
| Svar bliver markeret | En evaluering markerer et svar som dårligt | Advarsel |
| Svar er langsomme | Mere end 10 % af svarene på 15 minutter tager mere end 30 sekunder | Advarsel |
| AI'en holder op med at svare | AI'en giver ingen svar i 30 minutter | Critical |

Advarslerne på en andel af svarene venter også på mindst 3 dårlige svar, så ét dårligt svar ud af to tilkalder ingen. En Critical-advarsel får dit projekts højeste advarselsalvorlighed og en Warning-advarsel den næste: High og Low i et nyt projekt.

Hver advarsel er en **AI / LLM**-monitor. Dens indstillinger siger, hvad der tæller som et dårligt svar (**Tæl et svar som dårligt, når det**, **Eller tager længere end (sekunder)**), hvor langt tilbage hvert tjek kigger (**Tidsvindue**, 15 minutter som standard), hvilke **Apps** den overvåger og, under **Flere felter**, hvilken **Model**. En **Forhåndsvisning** viser, hvad monitoren ville tælle lige nu. Dens kriterier sammenligner tre tal: **Dårlige AI-svar (i %)**, **Dårlige AI-svar** og **AI-svar**.

En færdig advarsel opretter en advarsel, der løser sig selv, og viser monitoren som **Degraded**, mens svarene er dårlige. Dens incident er udfyldt, men slået fra: slå den til for at tilkalde nogen.

## Se, hvem der bruger hvad

Fanen **Forbrug** viser kald, tokens og omkostninger for et tidsrum (de seneste 7 dage, medmindre du vælger et andet) og en tabel over de 25 største i én af fem opdelinger: **Medarbejder**, **Team**, **Model**, **Udbyder** og **Applikation / Tjeneste**. Kald, der ikke nævner nogen, tælles under **Ikke tildelt** og smides aldrig væk. Fejlraten under **AI-kald** åbner **Kald** med tidsrummets kald, der fejlede, med **Status** sat til **Fejl**.

Det er **Dine AI-kald**. Vælg **Udbyderkonti** i stedet for at se, hvad dine forbundne konti hos OpenAI, Anthropic, Azure, Bedrock, Vertex AI og Cursor blev faktureret: se [AI-udbyderkonti](/docs/telemetry/ai-provider-accounts#se-forbruget). De to lægges aldrig sammen.

Personer og teams kommer fra identitetsattributter på kaldet: se [Tildeling til medarbejdere og teams](/docs/telemetry/ai-coding-assistants#tildeling-til-medarbejdere-og-teams).

### Hver tjeneste tælles ud fra det, den sender

AI-forbrug kommer i to former. GenAI-spans er AI-kald: ét pr. kald, med dets model, tokens og omkostninger. GenAI-metrikker er forbrugsmetrikker: tællere for tokens og omkostninger, som de fleste kodeassistenter sender i stedet for spans, og som nogle instrumenteringer sender ved siden af deres spans, for de samme kald. At lægge begge sammen ville tælle de kald to gange, så OneUptime tæller hver tjeneste ud fra én af dem: dens tokens fra dens AI-kald, når de rapporterer tokens, ellers fra dens forbrugsmetrikker, og dens omkostninger på samme måde, for sig. En kodeassistent, der kun sender metrikker, tælles dermed ved siden af de apps, der sender spans, i samme projekt, og en app, der sender begge dele, tælles én gang.

```mermaid title="Hvor en tjenestes tokens eller omkostninger kommer fra"
flowchart TB
    spans{"Rapporterer dens<br/>AI-kald det?"}
    spans -->|"Ja"| fromSpans["Talt fra<br/>AI-kald"]
    spans -->|"Nej"| metrics{"Rapporterer dens<br/>forbrugsmetrikker det?"}
    metrics -->|"Ja"| fromMetrics["Talt fra<br/>forbrugsmetrikker"]
    metrics -->|"Nej"| nothing["Intet<br/>at tælle"]
```

| Hvor | Fra AI-kald | Fra forbrugsmetrikker |
| --- | --- | --- |
| Input- og outputtokens | Hvert modelkalds tokens, én gang | En tjenestes tokens, når dens AI-kald ikke rapporterer nogen |
| Omkostninger (USD) | Hvert modelkalds omkostninger, én gang | En tjenestes omkostninger, når dens AI-kald ikke rapporterer nogen, med Codex' omkostninger i mikro-USD omregnet til USD |
| AI-kald | Hvert AI-kald, som **Kald** viser dem | Aldrig: en metrik tæller ingen kald |
| Tabellerne **Medarbejder**, **Team**, **Model**, **Udbyder**, **Applikation / Tjeneste** | Hver rækkes kald, tokens og omkostninger | Tokens og omkostninger for de tjenester, der tælles fra metrikker, under den person, det team, den model eller den udbyder, som deres punkter nævner |
| Samtaler | Bygget ud fra AI-kald | Aldrig |

Under hvert tal siger fanen Forbrug, hvor det kommer fra: **Fra AI-kald**, **Fra forbrugsmetrikker** eller **Fra AI-kald og forbrugsmetrikker**, når nogle tjenester sendte kald og andre metrikker. En tabelrække, der er talt fra forbrugsmetrikker, siger det under sit navn, og dens celle for kald viser `—`, når den ikke har noget AI-kald, fordi en metrik ikke har detaljer pr. kald; tabellens overskrift nævner de tjenester, der er talt fra forbrugsmetrikker, undtagen i **Applikation / Tjeneste**, hvis rækker er tjenesterne. En forbrugsmetrik, der ikke nævner nogen tjeneste, tælles under **Ukendt tjeneste**, én tjeneste som enhver anden. Hvis din rolle må læse traces, men ikke metrikker, udelades forbrugsmetrikkerne, og tabellen siger det.

Hvert modelkald tælles én gang. En agentkørsel, eller et frameworks span omkring SDK'ets eget span, gentager ofte tokens og omkostninger for kaldene i den: et spans tokens, eller dets omkostninger, udelades, hvor som helst et kald i det rapporterer dem, og en agentkørsel beholder sine egne tal, når intet kald i den gør det. Budgetter og listen **Samtaler** tæller på samme måde, mens **Kald** viser hvert span med dets egne tal.

En token- eller omkostningsmetrik er en tæller. En deltatællers punkter lægges sammen; en kumulativ tæller, standarden i OpenTelemetry-SDK'erne, tæller, hvor meget den voksede i tidsrummet, hver serie for sig, så en løbende total, der eksporteres hvert minut, tælles én gang, og et fald læses som en genstart fra 0, sådan som Prometheus' `increase()` læser det. Budgetter tæller GenAI-metrikker på samme måde.

## Hvad et kald koster

En omkostning, som din instrumentering rapporterer (`gen_ai.usage.cost`), bruges, som den er, også når den er 0. Når der ikke rapporteres nogen, anslår OneUptime en, når spannet ankommer, ud fra antallet af tokens og en indbygget prisliste for almindelige modeller fra OpenAI, Anthropic, Google Gemini, Mistral, DeepSeek, xAI, Cohere, Amazon Nova og Meta Llama. Den leverede model prissættes først, derefter den anmodede model.

Hver model prissættes til sin egen pris, uanset hvilken form dens id har: `gpt-4o-2024-08-06` er GPT-4o, og `claude-opus-4-5-20251101`, `us.anthropic.claude-opus-4-5-20251101-v1:0`, `claude-opus-4-5@20251101` og `anthropic/claude-opus-4.5` er alle Claude Opus 4.5. En nyere udgivelse får aldrig en ældre models pris: en model, som listen ikke kender, bliver aldrig gættet, og dens omkostning forbliver 0, indtil du prissætter den.

Tokens, som et span rapporterer som læst fra eller skrevet til udbyderens prompt-cache, prissættes efter udbyderens cachepriser, skrivninger til 5-minutters-prisen, og en model, der tager mere for en lang prompt, som Claude Haiku 5.5 over 100.000 tokens, prissættes efter promptens længde. Overslag er listepriser: rabatter for batch, hurtige tilstande og regionale tillæg medregnes ikke.

For selv at prissætte en model (en forhandlet pris, en fine-tune eller en model, du selv hoster) tilføjer du den på fanen **Priser** under **Tilpassede LLM-priser**: et **Modelpræfiks**, en **Inputpris (USD pr. 1M tokens)** og en **Outputpris (USD pr. 1M tokens)**. Det længste matchende præfiks vinder på tværs af dine priser og den indbyggede liste; ved uafgjort vinder din pris. Din pris opkræves for hver inputtoken, cachet eller ej. En pris gælder for kald, der ankommer nogle sekunder efter, at du har gemt den; allerede gemte kald beholder deres omkostning.

## Daglige omkostningsbudgetter

Et budget følger én dags forbrug i USD over UTC-døgnet. Hvert 15. minut lægger OneUptime dagens AI-forbrug sammen (hver tjeneste fra dens AI-kald, eller fra dens omkostningsmetrikker, når dens kald ikke rapporterer nogen omkostninger), viser det på budgettet og udgiver to metrikker. Et budget, hvis **Tæl udgifter fra** er **Udbyderkonti**, tæller i stedet, hvad dine forbundne konti blev faktureret: se [AI-udbyderkonti](/docs/telemetry/ai-provider-accounts#budgetter-og-advarsler).

| Metrik | Hvad den er |
| --- | --- |
| `oneuptime.llm.budget.spend.usd` | Dagens forbrug indtil nu, i USD |
| `oneuptime.llm.budget.percent.used` | Forbruget som en procentdel af den daglige grænse |

Begge bærer `oneuptime.llm.budget.id` og `oneuptime.llm.budget.name` samt budgettets omfang, når det har et.

:::steps
### Opret budgettet

På fanen **Budgetter** klikker du på **Opret LLM Cost Budget**. Giv det et navn og et **Dagligt budget (USD)**, og lad omfanget være tomt for hele projektet, eller vælg en **Tjeneste (valgfrit)**, en **LLM-udbyder (valgfri)** eller en **LLM-model (valgfri)**. Flere budgetter kan overvåge forskellige omfang.

### Advar på det

Opret en [metrik-monitor](/docs/monitor/metrics-monitor) på `oneuptime.llm.budget.percent.used`, filtreret på `oneuptime.llm.budget.id` (navnet ændres, når du omdøber budgettet). Tilføj et kriterie `>= 80`, der udløser en advarsel, og et `>= 100`, der udløser en kritisk advarsel.

### Udvid vinduet

Sæt monitorens rullende vindue til 30 minutter. Et budget udgiver ét punkt hvert 15. minut, så standardvinduet på 1 minut ville ikke finde noget mellem to punkter.
:::

En budgetadvarsel kan også køre en arbejdsgang, der stopper en løbsk agent: se [Circuit breakers til AI-agenter](/docs/telemetry/ai-agent-circuit-breaker).

## Dashboards og advarsler på metrikker

GenAI-metrikker som `gen_ai.client.token.usage` og `gen_ai.client.operation.duration` ankommer som almindelige OpenTelemetry-metrikker. Vis dem i et [dashboard](/docs/dashboards/index), eller advar på dem med en [metrik-monitor](/docs/monitor/metrics-monitor), for eksempel når p95 for `gen_ai.client.operation.duration` krydser en tærskel, grupperet efter model.

## Privatliv og maskering

AI-kald gemmes som trace-spans, så traces' **Scrub-regler** og **Drop-filtre** gælder for dem: maskér en attribut, eller drop et span, før det gemmes. Du finder begge under **Spor → Indstillinger**. Medarbejderens e-mailkolonne maskeres sammen med den attribut, den blev læst fra, så en regel, der maskerer e-mails, dækker også den.

En person, som en rensningsregel skjulte, vises aldrig som en person. **Samtaler** og **Kald** viser et kalds id, når en regel skjulte dets e-mail, men lod id'et være, og **Skjult af en rensningsregel**, når en regel skjulte alle de navne, kaldet har, uanset om reglen skjulte, maskerede eller hashede dem. **Kald** viser et team, som en regel skjulte, på samme måde.

Prompts og svar sendt som loghændelser gemmes som logs, så det er logs' **Scrub-regler** og **Drop-filtre**, der gælder for dem, under **Protokoller → Indstillinger**: en regel, der maskerer e-mails i traces, maskerer dem ikke i loghændelser. En samtale viser dem kun til den, der også kan læse appens logs, og den kan også finde dem på siden **Protokoller**.

Uanset hvad læser en regel hver tekst i en liste eller en struktureret værdi, såsom beskeder, som en instrumentering sender som en liste i stedet for som JSON-tekst, og bevarer værdiens form: en e-mailadresse i en prompt maskeres, uanset hvor den står. Se [Rens følsomme data](/docs/telemetry/drop-filters-and-scrub-rules#rens-følsomme-data).

Samtaler læses med samme tilladelse som traces: den, der kan læse projektets traces, kan læse dets samtaler, og ingen andre. Samtalerne fra et af virksomhedens AI-værktøjer er undtagelsen: kun Projektejere og Projektadministratorer kan læse dem, medmindre forbindelsen siger andet ([Virksomhedens AI-værktøjer](/docs/telemetry/ai-company-tools#privatliv)).

## Attributter, som OneUptime læser

OneUptime læser OpenTelemetrys GenAI-konventioner og de stavemåder, som OpenLLMetry, OpenInference, Vercel AI SDK og LiteLLM bruger, så de almindelige biblioteker virker, som de er. For hver værdi vinder den første nøgle, et span bærer:

| Værdi | Nøgler, i den rækkefølge de prøves |
| --- | --- |
| Udbyder | `gen_ai.system`, `gen_ai.provider.name`, `llm.system`, `llm.provider` |
| Operation | `gen_ai.operation.name`, `llm.request.type`, `openinference.span.kind` |
| Anmodet model | `gen_ai.request.model`, `llm.model_name`, `llm.request.model` |
| Leveret model | `gen_ai.response.model`, `llm.response.model` |
| Inputtokens | `gen_ai.usage.input_tokens`, `gen_ai.usage.prompt_tokens`, `llm.token_count.prompt`, `llm.usage.prompt_tokens` |
| Outputtokens | `gen_ai.usage.output_tokens`, `gen_ai.usage.completion_tokens`, `llm.token_count.completion`, `llm.usage.completion_tokens` |
| Tokens i alt | `gen_ai.usage.total_tokens`, `llm.token_count.total`, `llm.usage.total_tokens` |
| Cache-læste tokens | `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_read_input_tokens`, `llm.token_count.prompt_details.cache_read` |
| Cache-skrevne tokens | `gen_ai.usage.cache_write.input_tokens`, `gen_ai.usage.cache_creation.input_tokens`, `gen_ai.usage.cache_creation_input_tokens`, `llm.token_count.prompt_details.cache_write` |
| Omkostninger (USD) | `gen_ai.usage.cost`, `gen_ai.usage.cost_usd`, `gen_ai.usage.total_cost`, `llm.usage.total_cost`, `gen_ai.cost.total_cost`, `litellm.cost.total` |
| Samtale | `gen_ai.conversation.id`, `session.id`, `langfuse.session.id`, `traceloop.association.properties.session_id`, `ai.telemetry.metadata.sessionId` |
| Agent | `gen_ai.agent.name`, `agent.name` |
| Værktøj | `gen_ai.tool.name`, `tool.name`, `ai.toolCall.name` |
| Afslutningsårsag | `gen_ai.response.finish_reasons`, `gen_ai.response.finish_reason`, `llm.response.finish_reason`, `ai.response.finishReason` |
| Fejl | `error.type` |

Et span tæller som et AI-kald, når det nævner en udbyder, en model, en operation, en agent eller et værktøj med en af disse nøgler, eller når det bærer en attribut, der begynder med `gen_ai.`, `llm.`, `openinference.` eller `traceloop.`. Et `session.id` eller en `error.type` alene gør det ikke til et, for dem har almindelige spans også. Tokens i alt er input plus output, når der ikke rapporteres en total. Nøglerne `gen_ai.usage.total_tokens` og `gen_ai.usage.cost` er ikke en del af konventionerne, som ikke definerer nogen af dem; OneUptime læser dem, fordi almindelige instrumenteringer sender dem.

Udbyderen gemmes under konventionernes navn, uanset hvilken stavemåde der kommer: `az.ai.openai` og `azure_openai` som `azure.ai.openai`, `az.ai.inference` som `azure.ai.inference`, `OpenAI` som `openai`. Et kald, som et OpenAI-SDK kalder `openai`, men sender til et endpoint hos Azure OpenAI eller Microsoft Foundry, kendt på sin `server.address` eller OpenLLMetrys `gen_ai.openai.api_base`, gemmes som `azure.ai.openai`. **Kald** viser udbyderen ved navn, og et kald til en Azure-deployment viser den deployment, det bad om, med den model, der betjente det og prissætter det, nedenunder.

Inputtokens tæller også de cachede, som konventionerne tæller dem: når et spans cachetal er større end dets inputtal, har inputtallet udeladt dem, og OneUptime lægger dem til. Claude Codes traces-beta sender ingen `gen_ai.usage.*`-nøgler: på et span, der navngiver sin model, læser OneUptime dets `input_tokens`, `output_tokens`, `cache_read_tokens` og `cache_creation_tokens` og lægger de to cachetal til `input_tokens`, som udelader dem.

Identitetsnøglerne (hvem der foretog kaldet, og deres team) står under [Tildeling til medarbejdere og teams](/docs/telemetry/ai-coding-assistants#tildeling-til-medarbejdere-og-teams).

### Hvor prompts og svar læses fra

Samtalevisningen læser et kalds beskeder fra, i denne rækkefølge:

- hændelsen `gen_ai.client.inference.operation.details`;
- attributterne `gen_ai.input.messages`, `gen_ai.output.messages` og `gen_ai.system_instructions`;
- de ældre hændelser pr. rolle: `gen_ai.system.message`, `gen_ai.user.message`, `gen_ai.assistant.message`, `gen_ai.tool.message` og `gen_ai.choice`, med beskeden i `gen_ai.event.content`, når Azures AI Inference SDK eller Semantic Kernel sendte dem;
- de indekserede attributter: OpenLLMetrys `gen_ai.prompt.N.content` og `gen_ai.completion.N.content`, OpenInferences `llm.input_messages.N.message.content` og `llm.output_messages.N.message.content`;
- beskedarrays i `gen_ai.prompt`, `gen_ai.completion`, `ai.prompt.messages`, `ai.response.text`, `input.value` og `output.value`.

Når et kalds span ikke rummer nogen prompt eller noget svar, læses det fra de logposter, der bærer kaldets trace- og span-id: de samme hændelser, sendt via logsignalet, navngivet i postens attribut `event.name` eller i dens felt til hændelsesnavnet. En post med tracens id, men uden span-id går til tracens eneste modelkald eller til det kald, den blev sendt under, og udelades, når det ikke er ét kald. Det, spannet registrerer, vinder, så et kald, der er registreret på begge måder, viser hver besked én gang.

Beskeder fra modellen i `gen_ai.output.messages`, som ikke siger, hvorfor de sluttede, er dele af ét svar og vises som ét. Når en klient har skåret en prompt eller et svar af, som Gemini CLI gør efter 10.000 tegn, viser samtalen beskederne før afskæringen og siger, at resten mangler.

## Fejlfinding

:::details Udbyderkonti er forbundet, men Samtaler og Kald er tomme
En udbyderkonto bringer det, den brugte og kostede, pr. dag, aldrig et kald eller en samtale: de kommer fra dine apps. **Opsætningstjek** på **Forbind** siger, om en app sender AI-kald; send dem, som [Send dine AI-kald](#send-dine-ai-kald) viser.
:::

:::details Kald ankommer, men ingen samtaler viser tekst
Din instrumentering registrerer ikke indhold, eller den sender det som loghændelser, og appens logs når ikke frem til OneUptime. Slå det til, som [Registrér, hvad der blev sagt](#registrér-hvad-der-blev-sagt) viser, og send logs sammen med traces; kald foretaget før det forbliver uden tekst.
:::

:::details Hvert kald i en chat vises som sin egen samtale
Kaldene bærer intet samtale-id. Sæt `gen_ai.conversation.id` eller `session.id` på hvert kald i chatten, som [Saml kald i samtaler](#saml-kald-i-samtaler) viser.
:::

:::details Kald viser tokens, men koster $0
Modellen er ikke i den indbyggede prisliste, eller spannet nævner ingen model. Tilføj modellens priser på fanen **Priser**; kald, der ankommer derefter, bliver prissat. Et Azure OpenAI-kald prissættes efter den model, der betjente det, `gen_ai.response.model`: nævner dets span ingen, så prissæt deploymentens navn.
:::

:::details Fanen Forbrug siger Fra forbrugsmetrikker og viser `—` for kald
Tallene kommer fra en tjeneste, der sender metrikker og ingen GenAI-spans, som en kodeassistent. En metrik bærer omkostninger og tokens, men ingen detaljer pr. kald, så cellerne for kald forbliver tomme. Se [Hver tjeneste tælles ud fra det, den sender](#hver-tjeneste-tælles-ud-fra-det-den-sender).
:::

:::details Omkostningerne på fanen Forbrug er lavere end omkostningerne under Kald lagt sammen
Nogle spans gentager tokens og omkostninger for kaldene i dem, som en agentkørsel eller et frameworks span omkring SDK'ets eget span. **Kald** viser hvert span med dets egne tal, mens fanen Forbrug, budgetter og listen **Samtaler** tæller hvert modelkald én gang.
:::

:::details En budgetmonitor skifter frem og tilbage mellem to tilstande
Monitorens rullende vindue er kortere end 15 minutter, så nogle gange finder den intet punkt. Sæt det til 30 minutter.
:::

## Næste trin

:::cards
- [AI-udbyderkonti](/docs/telemetry/ai-provider-accounts): Forbrug og omkostninger for dine konti hos OpenAI, Anthropic, Azure, Bedrock, Vertex AI og Cursor, uden kode.
- [Virksomhedens AI-værktøjer](/docs/telemetry/ai-company-tools): Hvad dine folk spørger Claude Enterprise og Microsoft 365 Copilot om.
- [AI-kodeassistenter](/docs/telemetry/ai-coding-assistants): Forbrug pr. udvikler for Claude Code, Cursor, Codex, Gemini CLI og Copilot.
- [AI-gateways](/docs/telemetry/ai-gateways): Trace alle apps' modelkald fra én LiteLLM- eller Portkey-gateway.
- [Circuit breakers til AI-agenter](/docs/telemetry/ai-agent-circuit-breaker): Stop en løbsk agent, når en budgetadvarsel udløses.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Endpoints, indtagelsesnøgler og grænser for hvert signal.
:::
