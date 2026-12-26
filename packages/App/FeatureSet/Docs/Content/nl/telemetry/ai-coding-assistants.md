# AI-codeerassistenten

Je engineers gebruiken Claude Code, Cursor, Codex, Gemini CLI en Copilot, en de facturen blijven groeien. Deze pagina beantwoordt de vragen die een manager heeft: **wie welke tool gebruikt, met welke modellen, en wat elke persoon en elk team uitgeeft**.

De meeste codeerassistenten exporteren zelf OpenTelemetry, dus er hoeft niets op de machines van ontwikkelaars te worden geïnstalleerd: richt de export op OneUptime, en tokens, kosten en toolgebruik komen binnen naast de AI-aanroepen van je eigen apps. Alles hier komt binnen via OpenTelemetry. Ook de rekening van de modelaccounts achter de tools, zoals die van je Anthropic- of OpenAI-organisatie, is te lezen, zonder code: zie [Accounts bij AI-providers](/docs/telemetry/ai-provider-accounts).

:::cards
- [Ondersteuningsmatrix](#ondersteuningsmatrix): Wat elke tool stuurt, en of hij een persoon noemt.
- [Toewijzing aan medewerkers en teams](#toewijzing-aan-medewerkers-en-teams): De sleutels die een naam en een team aan de uitgaven koppelen.
- [Het tabblad Gebruik](#het-tabblad-gebruik): Wat de uitgaventabellen wel en niet kunnen tonen voor een codeerassistent.
- [Waar je begint](#waar-je-begint): Een volgorde van uitrol die op de eerste dag resultaat laat zien.
:::

## Hoe het werkt

Elke tool stuurt zijn telemetrie naar het OTLP-endpoint van OneUptime met je ingestiesleutel: vanaf elke ontwikkelaarsmachine, vanaf de servers van de leverancier (Cursor), of vanaf een gateway waar je modelverkeer doorheen gaat.

```mermaid title="Hoe codeerassistenten OneUptime bereiken"
flowchart TB
    subgraph sources["Via OTLP gestuurd door"]
        direction TB
        machines["Claude Code, Codex, Gemini CLI<br/>en Copilot op elke machine"]
        cursor["De servers van Cursor"]
        gateway["Een AI-gateway"]
        machines ~~~ cursor ~~~ gateway
    end
    sources --> ingest["OneUptime"]
    ingest --> usage["Tabblad Gebruik: medewerker,<br/>team en model"]
```

## Voordat je begint

1. Maak een telemetrie-ingestiesleutel aan onder **Projectinstellingen → Telemetrie & APM → Ingestiesleutels**.
2. Je OTLP-endpoint is `https://oneuptime.com/otlp`, of `https://YOUR-ONEUPTIME-HOST/otlp` als je OneUptime zelf host.
3. Elke export stuurt de sleutel mee in de header `x-oneuptime-token`.

Eén ingestiesleutel voor de hele vloot is prima. Hij komt op elke ontwikkelaarsmachine terecht, dus behandel hem als een gedeelde referentie die alleen gegevens kan sturen, en roteer hem zoals elke andere.

## Ondersteuningsmatrix

Drie dingen bepalen wat je van een tool krijgt: of hij überhaupt OpenTelemetry stuurt, hoe zijn telemetrie OneUptime bereikt, en of iets erin een persoon noemt.

| Tool | Wat hij stuurt | Hoe het OneUptime bereikt | Wie hij noemt | Handleiding |
| --- | --- | --- | --- | --- |
| Claude Code | Metrieken en logs; traces in bèta | Vanaf elke machine; omgevingsvariabelen of een bestand met beheerde instellingen | `user.email`, als er is ingelogd met een Claude-account | [Claude Code](/docs/telemetry/claude-code) |
| Cursor | Metrieken en logs | Vanaf de servers van Cursor, eenmalig ingesteld in het dashboard van Cursor; alleen met het Enterprise-abonnement | `cursor.user.id`, een geheel getal | [Cursor](/docs/telemetry/cursor) |
| OpenAI Codex | Traces, metrieken en logs, elk aangezet in `~/.codex/config.toml` | Vanaf elke machine, een volledige URL per signaal | Niemand op spans of metrieken: je zet zelf `user.id` en `user.email` in `[otel.span_attributes]` | [OpenAI Codex](/docs/telemetry/openai-codex) |
| Gemini CLI | Traces, metrieken en logs | Vanaf elke machine, meestal via een lokale collector | `user.email`, als er is ingelogd | [Gemini CLI en GitHub Copilot](/docs/telemetry/gemini-cli-and-copilot) |
| GitHub Copilot | Traces, metrieken en logs, alleen vanuit zijn agentomgevingen | Vanuit de editor of de agenthost | Niemand: je zet zelf `enduser.id` en `user.email` op elke machine | [Gemini CLI en GitHub Copilot](/docs/telemetry/gemini-cli-and-copilot) |
| Cline | Metrieken en logs | Centraal geconfigureerd, in het organisatiedashboard van Cline | Een geanonimiseerde `user_id` | — |
| LiteLLM en Portkey | Traces van elke aanroep via de gateway | Vanuit het gatewayproces | Bij LiteLLM de eigenaar van de virtuele sleutel | [AI-gateways](/docs/telemetry/ai-gateways) |
| Je eigen apps | Wat je GenAI-instrumentatie stuurt | Vanuit je app | Wie je ook als `user.id` instelt | [AI- / LLM-observability](/docs/telemetry/ai-llm-observability) |
| Windsurf, JetBrains AI, Amazon Bedrock, Azure OpenAI | Geen eigen OpenTelemetry | Alleen via een gateway die je ervoor zet; het gebruik en de kosten van Bedrock en Azure ook als [provideraccount](/docs/telemetry/ai-provider-accounts) | Wie de gateway noemt | [AI-gateways](/docs/telemetry/ai-gateways) |

Een streepje betekent dat OneUptime nog geen handleiding voor de tool heeft. De telemetrie ervan wordt toch ingenomen zoals alle andere OpenTelemetry.

:::details Wat GitHub Copilot precies exporteert
Copilot exporteert OpenTelemetry alleen vanuit zijn agentomgevingen: de chat en agentmodus van VS Code, de agenthost achter Copilot CLI, de Copilot SDK, en agentworkflows in JetBrains-IDE's via de Copilot-plugin. GitHub documenteert geen export voor inline-aanvullingen, Copilot op github.com of codereview door Copilot. Copilot stuurt geen enkel gebruikersattribuut, dus zet `enduser.id` en `user.email` per machine via `resourceAttributes` of `OTEL_RESOURCE_ATTRIBUTES`.
:::

:::details Amazon Bedrock, Azure OpenAI, Windsurf en JetBrains AI
- **Amazon Bedrock**: de API's `InvokeModel` en `Converse` sturen geen OpenTelemetry. Bedrock AgentCore is anders: AWS documenteert er metrieken, spans en logs voor, standaard naar CloudWatch gestuurd. Met `DISABLE_ADOT_OBSERVABILITY=true` zet je de standaard ADOT-configuratie van de runtime uit, zodat je de ADOT-SDK op OneUptime kunt richten. Het gebruik van de modellen per regio en model is uit CloudWatch te lezen als [provideraccount](/docs/telemetry/ai-provider-accounts#amazon-bedrock).
- **Azure OpenAI**: de service stuurt niets, en de Azure Monitor-metrieken hebben geen gebruikersdimensie. Instrumenteer de client, of zet API Management of een andere gateway ervoor. Het gebruik per resource en model is te lezen als [provideraccount](/docs/telemetry/ai-provider-accounts#azure-openai-en-microsoft-foundry).
- **Windsurf**: documenteert geen telemetrie-export. Gegevens per gebruiker staan in de Enterprise-API van Windsurf, die OneUptime niet bevraagt.
- **JetBrains AI Assistant en Junie**: exporteren geen gebruik. De OpenTelemetry-plugin van JetBrains ontvangt de telemetrie van je eigen app binnen de IDE; hij stuurt niets naar buiten.
:::

## Toewijzing aan medewerkers en teams

OneUptime kopieert de persoon die een aanroep deed, en diens team, naar kolommen zodra de telemetrie binnenkomt, zodat het tabblad **Gebruik** personen en teams kan rangschikken zonder attribuutfilters.

### Attributen die als de medewerker worden gelezen

Op een span wint de eerste aanwezige sleutel, in deze volgorde:

| Kolom | Sleutels, de voorkeur eerst |
| --- | --- |
| Medewerker-id | `user.id`, `enduser.id`, `litellm.metadata.user_api_key_user_id`, `metadata.user_api_key_user_id`, `traceloop.association.properties.user_id`, `langfuse.user.id`, `user.account_uuid`, `user.account_id`, `cursor.user.id` |
| E-mail van de medewerker | `user.email`, `litellm.metadata.user_api_key_user_email`, `metadata.user_api_key_user_email`, `traceloop.association.properties.user_email`, `enduser.email` |
| Team / kostenplaats | `team.id`, `team`, `cost_center`, `department`, `litellm.metadata.user_api_key_team_id`, `litellm.team.id`, `metadata.user_api_key_team_id`, `cursor.team.id` |

Op een datapunt van een metriek is de lijst korter en begint hij met het e-mailadres, omdat de codeerassistenten die metrieken sturen zelf `user.email` meesturen:

| Kolom | Sleutels, de voorkeur eerst |
| --- | --- |
| Medewerker | `user.email`, `cursor.user.email`, `user.id`, `user.account_uuid`, `user.account_id`, `cursor.user.id` |
| Team / kostenplaats | `team.id`, `team`, `cost_center`, `department`, `cursor.team.id` |
| Model | `gen_ai.request.model`, `model`, `cursor.model.name` |

Hoe deze sleutels worden gelezen:

- **Elke sleutel wordt ook gelezen met het voorvoegsel `resource.`.** OTLP-ingestie slaat resource-attributen op onder dat voorvoegsel, dus `OTEL_RESOURCE_ATTRIBUTES=team.id=platform` komt binnen als `resource.team.id`. De sleutels zonder voorvoegsel worden eerst geprobeerd, zodat een waarde op de span wint van een waarde op het hele proces.
- **Het tabblad Gebruik toont het e-mailadres van een persoon als de aanroep er een heeft, en anders het id.** Rijen met hetzelfde e-mailadres worden bij elkaar opgeteld, zodat één engineer op twee machines één rij is.
- **Een aanroep die niemand noemt, telt bij de persoon die de gebruiksmetrics van zijn sessie noemen.** Gemini CLI zet `user.email` op zijn metrics en niet op zijn aanroepen, en het id van de sessie op allebei. Kan je rol wel traces maar geen metrics lezen, dan telt het tabblad Gebruik zulke aanroepen onder **Niet toegewezen**.
- **Een persoon of team dat een opschoonregel verborg, krijgt nooit kosten toegerekend.** Een aanroep waarvan een regel het e-mailadres verborg, wordt onder zijn id getoond als de regel het id heel liet. Anders telt het tabblad Gebruik hem in één rij met kosten die een opschoonregel verborg, of de regel het nu redigeerde, maskeerde of hashte.
- **Identiteit wordt alleen uit AI-aanroepen gelezen.** `user.id`, `user.email` en `team.id` zijn algemene sleutels die ook browser- en backendspans dragen; alleen spans die al als AI-aanroep zijn herkend, krijgen de kolommen.
- **Logrecords worden niet gelezen voor identiteit.** Dat doet ertoe voor Codex, dat `user.email` alleen in zijn logs zet.
- LiteLLM schrijft deze sleutels op twee manieren: de standaard `otel`-callback gebruikt het voorvoegsel `metadata.`, en de optionele OpenTelemetry v2-modus (`LITELLM_OTEL_V2=true`) de naamruimte `litellm.`. OneUptime leest beide, dus een standaardproxy werkt zonder extra instellingen.

### Teams en kostenplaatsen

Geen enkele instrumentatie stuurt `team.id`, `team`, `cost_center` of `department`: je organisatie stelt ze in, meestal via `OTEL_RESOURCE_ATTRIBUTES` op het proces van de tool.

```bash
export OTEL_RESOURCE_ATTRIBUTES="team.id=platform,team=Platform_Engineering,cost_center=eng-123,department=engineering"
```

Stel het in waar je ontwikkelaarsmachines al inricht: een MDM-profiel, een bestand met beheerde instellingen, of een shellprofiel uit je dotfiles. Waarden mogen geen spaties bevatten: gebruik underscores, of procentcodering zoals `%20`. Codex heeft geen resource-attributen, dus zet dezelfde sleutels in plaats daarvan in zijn `[otel.span_attributes]`.

Om uitgaven per applicatie te scheiden, gebruik je de servicenaam (`OTEL_SERVICE_NAME`, of de eigen instelling van de tool). De uitsplitsing **Applicatie / Service** rangschikt elke service, of hij nu GenAI-spans stuurt of alleen metrieken.

### Wat bewust niet als de medewerker wordt behandeld

Een aanroep kan twee verschillende personen dragen: de medewerker die hem deed, en de klant voor wie hij werd gedaan. Deze sleutels dragen de klant, en OneUptime leest ze nooit in een identiteitskolom:

- `gen_ai.user` en `llm.user`: hoe instrumentaties de aanvraagparameter `user` van OpenAI doorgeven, die OpenAI beschrijft als een identificatie van je eindgebruikers.
- `litellm.metadata.user_api_key_end_user_id`, `metadata.user_api_key_end_user_id` en `litellm.end_user.id`: de eindgebruiker van LiteLLM, in tegenstelling tot de eigenaar van de sleutel, die de medewerker is.

Het id van een klant als medewerker lezen zou van een supportbot die 40.000 klanten bedient 40.000 spookmedewerkers maken, terwijl de engineer die eigenaar is van de uitgaven niets lijkt uit te geven. De sleutels blijven in de attributen van de span, en het tabblad **LLM** van de traceviewer toont ze als de eindgebruiker.

### Privacy

De e-mailkolom van de medewerker bevat persoonsgegevens. De **Scrub-regels** van de traces dekken hem precies zoals ze het attribuut dekken waaruit hij is gelezen, dus een regel die e-mailadressen maskeert, maskeert ook de kolom. Je vindt ze onder **Traces → Instellingen**.

## Metrieken van codeerassistenten die OneUptime leest

De codeerassistenten geven hun metrieken een eigen voorvoegsel in plaats van `gen_ai.*`, dus OneUptime kent ze elk bij naam:

| Metriek | Tool | Eenheid |
| --- | --- | --- |
| `claude_code.token.usage` | Claude Code | Tokens |
| `claude_code.cost.usage` | Claude Code | USD |
| `cursor.token.usage` | Cursor | Tokens |
| `cursor.cost.usage` | Cursor | USD, een schatting volgens Cursor zelf |
| `codex.turn.token_usage` | OpenAI Codex | Tokens |
| `codex.turn.cost_microusd` | OpenAI Codex | Miljoenste delen van een USD: OneUptime rekent het om, doe het dus niet zelf |

OneUptime leest ook tokens uit `gen_ai.client.token.usage`, `gen_ai.client.token.count`, `llm.token.usage` en `llm.usage.tokens`, en kosten uit `gen_ai.client.cost`, `gen_ai.client.cost.usd`, `gen_ai.usage.cost`, `litellm_spend_metric` en `litellm.cost.total`.

Twee dingen om te weten voordat je de getallen leest:

- **`gemini_cli.token.usage` wordt bewust overgeslagen.** Gemini CLI stuurt zijn tokens twee keer, als eigen metriek en als `gen_ai.client.token.usage`, en beide lezen zou ze verdubbelen. Zijn tokens worden één keer geteld, via `gen_ai.client.token.usage`. Gemini CLI stuurt geen kostenmetriek: zet zijn traces aan om elke aanroep een prijs te geven.
- **Alleen invoer- en uitvoertokens worden geteld.** Het tokentype wordt gelezen uit `gen_ai.token.type`, `llm.token.type`, `type`, `cursor.token.type` of `token_type`, en alleen `input` en `output` (of de oudere `prompt` en `completion`) tellen, met `cacheRead` en `cacheCreation` van Claude Code als invoer, omdat zijn `input` ze weglaat. Ander cachelezen en -schrijven, de `total` van Codex (die de andere herhaalt) en `reasoning_output` (onderdeel van `output`) worden weggelaten, dus een totaal uit metrieken is kleiner dan de som van alles wat een tool stuurt.

## Het tabblad Gebruik

Open **Producten → LLM-observability** en ga naar **Gebruik**. Het rangschikt **Medewerker**, **Team**, **Model**, **Provider** en **Applicatie / Service** op uitgaven, over de laatste 7 dagen, tenzij je een andere periode kiest. Aanroepen die niemand noemen, worden geteld onder **Niet toegewezen**: een grote rij **Niet toegewezen** vertelt je welke tool zijn identiteit nog moet krijgen.

### Metrieken van codeerassistenten worden naast de aanroepen van je apps geteld

Elke service wordt geteld uit wat hij stuurt ([hoe](/docs/telemetry/ai-llm-observability#elke-service-wordt-geteld-uit-wat-hij-stuurt)). De metrieken van een codeerassistent komen binnen onder zijn eigen service, dus worden zijn uitgaven opgeteld bij de AI-aanroepen die je apps naar hetzelfde project sturen, nooit in hun plaats, en een app die voor dezelfde aanroepen GenAI-spans en metrieken stuurt, wordt één keer geteld, uit zijn spans.

Dit toont elke uitsplitsing voor een tool die alleen metrieken stuurt:

| Uitsplitsing | Uit metrieken |
| --- | --- |
| **Medewerker** | Ja, uit elke identiteitssleutel hierboven, met en zonder voorvoegsel `resource.` |
| **Team** | Ja, uit de teamsleutels |
| **Model** | Ja: Claude Code en Codex sturen een kale `model`, Cursor `cursor.model.name` |
| **Provider** | Onder **Niet toegewezen**: de metrieken van codeerassistenten noemen geen provider |
| **Applicatie / Service** | Ja: elke tool onder de service die zijn metrieken noemen, zoals `cursor` |

Een rij die uit metrieken is gelezen, zegt **Uit gebruiksmetrieken** onder haar naam. Haar cel voor aanroepen toont `—`, omdat een teller geen details per aanroep heeft, en een 0 daar zou beweren dat de persoon geen aanroepen deed; haar cellen voor tokens tonen de tokens die haar metrieken telden.

## Geen OpenTelemetry? Zet er een gateway voor

Voor Windsurf, JetBrains AI, de model-API's van Bedrock, Azure OpenAI en alles zonder eigen export zet je er een AI-gateway voor. Elke aanroep gaat dan door één proces dat OpenTelemetry stuurt, en je configureert de export één keer.

**Gebruik LiteLLM met één virtuele sleutel per medewerker.** LiteLLM zet het id en het e-mailadres van de sleuteleigenaar op elke span, die OneUptime als de medewerker leest, en het team van de sleutel als het team. Het prijst ook zelf elke aanroep, met de aangepaste tarieven die je op de proxy instelt, en de kosten die het meldt winnen van de schatting van OneUptime. Gebruik hiervoor niet het eindgebruikers-id: dat is de klant. De instelling staat in [AI-gateways](/docs/telemetry/ai-gateways).

Twee beperkingen voordat je rond een gateway plant:

- **Een gateway ziet alleen verkeer dat erdoorheen wordt gestuurd.** De eigen overschrijving van de basis-URL in Cursor is een instelling per gebruiker die alleen chatmodellen dekt (Tab-aanvulling blijft de modellen van Cursor gebruiken), dus geef de voorkeur aan de eigen export van Cursor.
- **Een gateway ziet de modelaanroep, niet de agent.** Hij legt prompts en antwoorden vast, maar niet de toolaanroepen, bestandsbewerkingen en beslissingen om te accepteren of te weigeren die de eigen telemetrie van een tool meldt.

## Promptinhoud: de standaardinstellingen verschillen per tool

Prompts en antwoorden zijn de riskantste gegevens in deze pijplijn: ze bevatten regelmatig broncode, klantgegevens en geplakte inloggegevens. Controleer de standaardinstelling van elke tool:

| Tool | Promptinhoud standaard |
| --- | --- |
| Claude Code | Uit: elk soort inhoud heeft een eigen variabele om het aan te zetten |
| Cursor | Uit: alleen de optionele familie `conversation_content` stuurt berichttekst |
| OpenAI Codex | Uit: `log_user_prompt` staat standaard op `false` |
| Gemini CLI | **Aan**: `logPrompts` staat standaard op `true`, dus zet het op `false` wanneer je telemetrie aanzet |
| GitHub Copilot | Uit: `captureContent`, dat beheerde instellingen kunnen vergrendelen met `lockCaptureContent` |
| LiteLLM | Aan met de standaard `otel`-callback (zet het uit met `turn_off_message_logging`); uit in de OpenTelemetry v2-modus |

Codex stuurt zijn metrieken ook standaard naar OpenAI: zie [OpenAI Codex](/docs/telemetry/openai-codex). Waar je bewust inhoud vastlegt, maskeer je die of laat je die vallen voordat die wordt opgeslagen, met de regels van de plek waar die binnenkomt. Claude Code, Cursor, Codex en Gemini CLI sturen die in log-events, dus gelden de **Scrub-regels** en **Drop-filters** van de logs, onder **Logboeken → Instellingen**. Voor wat een tool of gateway op spans zet, gelden die van de traces, onder **Traces → Instellingen**. Een regel op het ene raakt het andere niet: zie [Gevoelige gegevens opschonen](/docs/telemetry/drop-filters-and-scrub-rules#gevoelige-gegevens-opschonen).

## Wat OneUptime nog niet doet

- **Geen beheerkoppelingen met codeertools, behalve die van Cursor.** OneUptime leest de accounts bij OpenAI, Anthropic, Azure, Bedrock en Vertex AI achter de tools, en de Admin API van een Cursor-team ([Accounts bij AI-providers](/docs/telemetry/ai-provider-accounts)), maar niet de Copilot-facturatie van GitHub of de API's van Windsurf of JetBrains.
- **Kosten zijn een schatting, tenzij een tool ze meldt.** Gemelde kosten worden gebruikt zoals ze zijn; anders prijst OneUptime tokens tegen lijstprijzen. De `cursor.cost.usage` van Cursor is zelf een schatting.
- **Identiteit op logrecords wordt niet gelezen.** De `user.email` van Codex, die het alleen in logs stuurt, wordt niet aan de uitgaven gekoppeld.
- **Codex-spans noemen geen model**, dus OneUptime kan ze niet prijzen: Codex toont tokens per persoon, en zijn kosten alleen in de totalen.
- **Tools veranderen snel.** Als deze pagina zegt dat een tool geen export heeft, controleer dan de actuele documentatie voordat je rond een gateway bouwt.

## Waar je begint

Rol uit in deze volgorde; elke stap is op zichzelf nuttig. De codeerassistenten kunnen een project delen met je eigen apps: [elk wordt ernaast geteld](#metrieken-van-codeerassistenten-worden-naast-de-aanroepen-van-je-apps-geteld).

1. **Gemini CLI**, als iemand het gebruikt. Het stuurt `user.email` zonder instellingen, dus het laat de toewijzing van begin tot eind werken. Zet ook zijn traces aan: het stuurt geen kostenmetriek.
2. **Claude Code**: één bestand met beheerde instellingen voor de vloot, `user.email` gratis, een echte kostenmetriek, en acceptatiegraad, commits, pull requests en regels code per ontwikkelaar.
3. **Cursor**, met het Enterprise-abonnement: één scherm in het dashboard van Cursor, geen ontwikkelaarsmachine aangeraakt, al komen personen binnen als gehele getallen. Met het Teams-abonnement, of voor wat Cursor per persoon in rekening bracht, koppel je zijn beheerders-API-sleutel als [provideraccount](/docs/telemetry/ai-provider-accounts#cursor), met of zonder de export.
4. **Copilot en Codex**, die allebei een identiteit op elke machine nodig hebben. Doe het wanneer je machines inricht: aanroepen die zonder identiteit binnenkwamen, kunnen later niet worden toegewezen.
5. **Een LiteLLM-gateway** voor al het andere, met één virtuele sleutel per medewerker.

## Volgende stappen

:::cards
- [Claude Code](/docs/telemetry/claude-code): Zet de export van Claude Code aan voor één machine of de hele vloot.
- [Cursor](/docs/telemetry/cursor): Stuur de teamtelemetrie van Cursor vanuit het dashboard van Cursor.
- [OpenAI Codex](/docs/telemetry/openai-codex): Configureer de drie exporters van Codex en zet een identiteit op zijn spans.
- [AI- / LLM-observability](/docs/telemetry/ai-llm-observability): Gesprekken, waarschuwingen, kosten en budgetten voor elke AI-aanroep.
:::
