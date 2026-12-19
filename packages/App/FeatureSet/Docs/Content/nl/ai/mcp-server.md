# MCP-server

Met de MCP-server van OneUptime kan een AI-assistent rechtstreeks met je OneUptime-project werken. Koppel Claude, Cursor, VS Code met GitHub Copilot of een andere client van het Model Context Protocol (MCP), en vraag hem een incident te bekijken, logs en traces op te vragen, een waarschuwing te bevestigen of een monitor in te stellen: hij roept de tools van OneUptime aan met jouw machtigingen, of met die van een API-sleutel.

:::cards
- [Een client koppelen](#een-client-koppelen): Geef je client het adres van de server en meld je aan.
- [Aanmelden met OneUptime](#aanmelden-met-oneuptime): Wat een gekoppelde client mag, en hoe je hem loskoppelt.
- [Je API-sleutel ophalen](#je-api-sleutel-ophalen): Voor een agent die zonder toezicht draait.
- [Problemen oplossen](#problemen-oplossen): Problemen met aanmelden, machtigingen en verbinding.
:::

Deze pagina gaat over AI-assistenten die verbinding maken met OneUptime. Om OneUptime AI in plaats daarvan de tools van andere MCP-servers te laten gebruiken, zoals die van AWS of GitHub, zie [Externe MCP-servers](/docs/ai/external-mcp-servers).

## Hoe het werkt

De MCP-server maakt deel uit van elke OneUptime-instantie, op `/mcp` op hetzelfde adres als het dashboard, en gebruikt het streamable HTTP-transport. Er hoeft niets geïnstalleerd te worden.

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **Zelf gehost**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="Hoe een client je project bereikt"
flowchart TB
    C["Je MCP-client:<br/>Claude,<br/>Cursor,<br/>VS Code"] -->|"HTTP naar /mcp"| M["De MCP-server<br/>van OneUptime"]
    M --> W{"Hoe identificeert<br/>de client zich?"}
    W -->|"hij heeft<br/>zich aangemeld"| P["Als jij,<br/>in het<br/>gekozen<br/>project"]
    W -->|"een API-sleutel"| K["Als de<br/>sleutel, in<br/>het project ervan"]
    W -->|"geen van beide"| U["Alleen<br/>tools voor<br/>openbare<br/>statuspagina's"]
    P --> A["De API van<br/>OneUptime,<br/>met precies die<br/>machtigingen"]
    K --> A
```

De server is stateless: hij geeft geen sessie-id's uit en elk verzoek staat op zichzelf, zodat hij werkt achter load balancers en met meerdere replica's.

## Wat de tools afdekken

- **Monitoren**: monitoren aanmaken en configureren, hun status controleren en hun geschiedenis bekijken.
- **Incidentrespons**: incidenten aanmaken, bevestigen en oplossen, interne of openbare notities toevoegen en ze tot de oplossing volgen.
- **Waarschuwingen**: waarschuwingen bevestigen en oplossen, notities toevoegen en de toestanden en ernstniveaus van waarschuwingen beheren.
- **Teams en bereikbaarheid**: teams en bereikbaarheidsbeleid beheren.
- **Statuspagina's**: statuspagina's beheren en aankondigingen plaatsen.
- **Gepland onderhoud**: onderhoudsgebeurtenissen aanmaken en beheren.
- **Telemetrie**: logs, metrieken, traces, uitzonderingen, monitorlogs, beveiligingsgebeurtenissen en meer opvragen, alleen lezen.

Er zijn tools om aan te maken, op te halen, op te sommen, bij te werken, te verwijderen en te tellen voor 68 soorten records, tools om op te sommen en te tellen voor 9 soorten telemetrie, en tools speciaal voor incidentrespons. Een soort record zonder veld dat je na het aanmaken kunt wijzigen, zoals de koppeling van een incident aan een waarschuwing, heeft geen tool om bij te werken. Alleen-lezen-tools hebben `readOnlyHint` en elke tool die iets wijzigt heeft `destructiveHint`, zodat een client alleen-lezen-aanroepen zelf kan uitvoeren en je vóór elke wijziging iets kan vragen. `openWorldHint` markeert de tools die verder reiken dan je project: de tools voor openbare statuspagina's; de wijzigingen die op een statuspagina worden getoond en naar de abonnees ervan worden gestuurd, zoals een nieuw incident, een wijziging van de toestand ervan of een openbare notitie; uitnodigingen, die worden gemaild naar mensen die nog niet in je project hoeven te zitten; en de tools die een monitor, een datastore of een BI-tool aanmaken of wijzigen, omdat OneUptime daarna het adres benadert dat je opgeeft. Een mislukte toolaanroep komt terug als toolresultaat (`isError: true`) met een `statusCode`, de details en een suggestie, niet als MCP-protocolfout, zodat de agent de fout kan lezen en zichzelf kan corrigeren. Standaard geeft `tools/list` de geselecteerde `core`-toolset terug (tot 60 tools) zodat IDE-clients binnen hun toollimiet blijven; voeg `?toolsets=core,incidents,monitors,telemetry` of `?toolsets=all` toe om te kiezen welke toolgroepen worden getoond. Datum- en kleurvelden accepteren naast getypeerde objecten ook gewone ISO-8601-tekenreeksen (`"2026-07-04T00:00:00Z"`) en hex-kleuren (`"#ff0000"`).

## Voordat je begint

- Een OneUptime-instantie: OneUptime Cloud of zelf gehost.
- Een MCP-client, zoals Claude Code, Claude, VS Code met GitHub Copilot of Cursor.
- Een OneUptime-account om mee aan te melden, of een OneUptime-API-sleutel voor een agent die zonder toezicht draait. De tools voor openbare statuspagina's hebben geen van beide nodig.
- Op OneUptime Cloud het Growth-abonnement of hoger: een MCP-client koppelen is beschikbaar in dezelfde abonnementen als API-sleutels.

## Een client koppelen

Geef de client het adres van de server en verder niets. De eerste keer dat hij je gegevens nodig heeft, opent hij OneUptime in je browser zodat je je kunt aanmelden (zie [Aanmelden met OneUptime](#aanmelden-met-oneuptime)). Gebruik op een zelf gehoste instantie `https://your-oneuptime-domain.com/mcp` in plaats van `https://oneuptime.com/mcp`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
Voer daarna `/mcp` uit in Claude Code en kies **oneuptime** om je aan te melden.
@tab Claude
Open in Claude **Customize → Connectors**, kies **Add custom connector** en voer `https://oneuptime.com/mcp` in. Claude vraagt je om je bij OneUptime aan te melden de eerste keer dat het je gegevens nodig heeft.
@tab VS Code
Voeg dit toe aan je MCP-configuratie (zie [VS Code met GitHub Copilot](#vs-code-met-github-copilot) voor waar die staat). VS Code opent OneUptime om je aan te melden wanneer je de server start:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```
@tab ChatGPT
Open in ChatGPT Instellingen > Apps en connectors, kies Maken en voer `https://oneuptime.com/mcp` in. ChatGPT vraagt u zich bij OneUptime aan te melden zodra het uw gegevens voor het eerst nodig heeft.
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
Voer daarna `codex mcp login oneuptime` uit om u aan te melden.
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp"
    }
  }
}
```
:::

Elke andere client die MCP-autorisatie ondersteunt, werkt op dezelfde manier: geef hem het adres en hij ontdekt de rest zelf. Zie [Aanmelden (OAuth 2.1)](#aanmelden-oauth-21) voor het protocol.

Het dashboard heeft deze stappen ook, met het adres van je instantie al ingevuld: **Projectinstellingen → AI → MCP-server**. En vanuit elke resource (een monitor, een incident, een statuspagina enzovoort) klap je **Ontwikkelaars** uit in het zijmenu en kies je **AI-assistenten**: die pagina stelt ook prompts voor die de resource en de ID ervan noemen, zodat de assistent hem meteen vindt. Voor een resource waarvoor de MCP-server nog geen tools heeft, zoals een monitorgroep, laat de pagina zien hoe een assistent die opdrachten kan uitvoeren er in plaats daarvan via de REST API mee kan werken.

## Aanmelden met OneUptime

De eenvoudigste manier om te koppelen is je MCP-client het adres van de server te geven en verder niets. De eerste keer dat de client je gegevens nodig heeft, opent hij een OneUptime-pagina in je browser:

:::steps
1. Meld je aan bij OneUptime, als je nog niet bent aangemeld.
2. Kies het project waarin de client moet werken.
3. Kies **Lezen en schrijven** of **Alleen lezen**.
4. Klik op **Autoriseren**.
:::

De client handelt dan als jou in dat project. Er is geen API-sleutel om aan te maken, te kopiëren of te roteren, en er wordt niets geheims in een configuratiebestand opgeslagen.

Wat een gekoppelde client kan:

- **Hij heeft jouw machtigingen, en nooit meer.** Wat je teams je in het project toestaan, kan de client ook. Verandert je rol of verlaat je het project, dan geldt dat vanaf het volgende verzoek van de client. Als je het project verlaat, wordt de client ook losgekoppeld: de autorisatie ervan wordt verwijderd, en als je terugkomt, verbind je hem opnieuw.
- **Alleen lezen betekent alleen lezen.** Een client die alleen-lezen is geautoriseerd, kan de tools `get_`, `list_` en `count_` gebruiken. Tools die aanmaken, bijwerken, verwijderen, bevestigen of oplossen, worden geweigerd, door de MCP-server en door de OneUptime-API erachter. Je kunt een client nooit meer toegang geven dan hij vroeg.
- **Hij geldt voor één project.** Om een tweede project te gebruiken, koppel je de client opnieuw en kies je dat project.
- **Hij werkt alleen via de MCP-server.** Het toegangstoken van de client wordt door het MCP-endpoint geaccepteerd en nergens anders. Het kan niet worden gebruikt om de REST API van OneUptime rechtstreeks aan te roepen.
- **Instantiebeheerders krijgen geen speciale behandeling.** Een client die een master-admin heeft gekoppeld, heeft wat de teams van die persoon in het project toekennen, geen toegang tot de hele instantie.

### Gekoppelde clients beheren

Elke client die door aanmelden is gekoppeld, staat op **Projectinstellingen → AI → MCP-server**, onder **Verbonden MCP-clients**, met wie hem heeft gekoppeld, wat hij mag en wanneer hij voor het laatst is gebruikt. Je ziet de clients die je zelf hebt gekoppeld; Projecteigenaren en Projectbeheerders zien die van iedereen.

Klik op **Verbinding verbreken** om een client af te melden. Hij werkt meteen niet meer.

Een client blijft gekoppeld zolang hij wordt gebruikt. Een client die 30 dagen niet is gebruikt, moet zich opnieuw aanmelden.

### Bepalen wie clients mag koppelen

Standaard kan elk projectlid een MCP-client koppelen. Om de leden van een team dat te verbieden, open je de pagina **Machtigingen** van het team, open je onderaan **Meer instellingen** en voeg je de machtiging **Authorize MCP Client** toe onder **Machtigingen blokkeren**. Clients die die leden al hadden gekoppeld, werken meteen niet meer.

Als het project single sign-on vereist, meld je dan in je browser met SSO aan bij het project voordat je een client autoriseert. De verbinding van de client duurt zo lang als die SSO-aanmelding; als die verloopt, of de SSO-provider waarmee je je aanmeldde wordt uitgezet of verwijderd, koppel je de client opnieuw.

Op OneUptime Cloud is een MCP-client koppelen beschikbaar in dezelfde abonnementen als API-sleutels (Growth en hoger).

In de Enterprise Edition wordt elke wijziging die een gekoppelde client maakt, in het auditlog vastgelegd onder de persoon die hem heeft gekoppeld, met de naam van de client. Wijzigingen met een API-sleutel tonen de naam van de sleutel.

## Je API-sleutel ophalen

Gebruik een API-sleutel voor een agent die zonder toezicht draait, zoals een geplande taak of een CI-pipeline, waar niemand is om zich aan te melden.

:::steps
### Maak de sleutel aan

Ga naar **Projectinstellingen → Geavanceerd → API-sleutels** en klik op **API-sleutel aanmaken**. Geef hem een naam, zoals "MCP Server".

### Kies wat hij mag

Kies onder **Toegang** **Kijker** voor een agent die alleen leest, of **Projectbeheerder** voor een agent die ook aanmaakt, bijwerkt en verwijdert (zie [Machtigingen van API-sleutels](#machtigingen-van-api-sleutels)).

### Kopieer de sleutel

Klik op **API-sleutel aanmaken**. OneUptime toont de sleutel één keer, in het dialoogvenster **Kopieer uw API-sleutel**: kopieer hem voordat je op **Klaar** drukt.
:::

API-sleutels horen bij één project: de MCP-server haalt het project uit de sleutel, zodat aanmaaktools nooit een argument `projectId` nodig hebben.

> [!WARNING]
> Geef een AI-agent nooit een mastersleutel. Een master-API-sleutel van OneUptime wordt ook in deze header geaccepteerd en geeft beheerdertoegang tot de hele instantie. Gebruik altijd een project-API-sleutel met het minimum dat de agent nodig heeft: een alleen-lezen-sleutel is genoeg voor alle tools `get_`, `list_` en `count_`.

## Koppelen met een API-sleutel

Stuur de sleutel mee in de header `x-api-key`. Een verzoek met een API-sleutel wordt nooit gevraagd om aan te melden. Gebruik op een zelf gehoste instantie je eigen domein in plaats van `oneuptime.com`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
Voeg dit toe aan `claude_desktop_config.json`, in `~/Library/Application Support/Claude/` op macOS, `%APPDATA%\Claude\` op Windows of `~/.config/Claude/` op Linux:
```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab VS Code
De invoervariabele met `"password": true` vraagt om de sleutel wanneer de server start, in plaats van hem als platte tekst te bewaren:
```json
{
  "servers": {
    "oneuptime": {
      "type": "http",
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "${input:oneuptime-api-key}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "oneuptime-api-key",
      "description": "OneUptime API Key",
      "password": true
    }
  ]
}
```
@tab Cursor
```json
{
  "mcpServers": {
    "oneuptime": {
      "url": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
@tab ChatGPT
```json
{
  "url": "https://oneuptime.com/mcp",
  "headers": {
    "x-api-key": "your-api-key-here"
  }
}
```
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Windsurf
```json
{
  "mcpServers": {
    "oneuptime": {
      "serverUrl": "https://oneuptime.com/mcp",
      "headers": {
        "x-api-key": "your-api-key-here"
      }
    }
  }
}
```
:::

## VS Code met GitHub Copilot

VS Code 1.99 en later ondersteunt MCP-servers rechtstreeks in GitHub Copilot Chat.

:::steps
### Controleer wat je nodig hebt

VS Code 1.99 of later, met de GitHub Copilot-extensie geïnstalleerd en aangemeld, en GitHub Copilot Chat ingeschakeld.

### Open de MCP-configuratie

Druk op `Ctrl+Shift+P` (`Cmd+Shift+P` op macOS), typ "MCP: Open User Configuration" en druk op Enter. Dat opent of maakt het bestand `mcp.json`. Voor één workspace maak je in plaats daarvan `.vscode/mcp.json` daarin aan.

### Voeg OneUptime toe

Plak de VS Code-configuratie hierboven: die zonder sleutel om je aan te melden, of die met een API-sleutel.

### Start de server

Druk op `Ctrl+Shift+P` (`Cmd+Shift+P` op macOS), typ "MCP: List Servers" en kies **oneuptime** om hem te starten. VS Code vraagt je de eerste keer de server te vertrouwen, en daarna om je aan te melden of je API-sleutel in te voeren.

### Vraag het Copilot

Open GitHub Copilot Chat in agentmodus en vraag bijvoorbeeld "Welke monitoren heb ik in OneUptime?", "Laat me recente incidenten zien" of "Maak een nieuwe monitor aan voor https://example.com".
:::

## Authenticatie

De MCP-server werkt op drie manieren.

### Openbare tools (geen authenticatie nodig)

Zonder API-sleutel of aanmelding kan een client de openbare tools gebruiken:

- **`oneuptime_help`**: hulp en uitleg over de MCP-tools van OneUptime
- **`oneuptime_list_resources`**: de resources en wat je met elk kunt doen
- **`oneuptime_describe_resource`**: de velden van een resource en hoe je erop filtert, sorteert en selecteert
- **`search_docs`**: zoek in de ingebouwde documentatie van OneUptime
- **`read_docs`**: lees een documentatiepagina volledig in Markdown
- **`get_public_status_page_overview`**: het overzicht van een openbare statuspagina
- **`get_public_status_page_incidents`**: de incidenten van een openbare statuspagina
- **`get_public_status_page_scheduled_maintenance`**: de onderhoudsgebeurtenissen ervan
- **`get_public_status_page_announcements`**: de aankondigingen ervan

De tools voor openbare statuspagina's nemen de ID van een statuspagina (een UUID) of de domeinnaam ervan. Om alleen deze te gebruiken, koppel je met het adres en zonder inloggegevens:

```json
{
  "mcpServers": {
    "oneuptime": {
      "transport": "streamable-http",
      "url": "https://oneuptime.com/mcp"
    }
  }
}
```

De eigenaren van een statuspagina kunnen MCP-toegang voor die pagina uitzetten: open op de statuspagina **Delen & rapporten** in de sectie **Geavanceerd** van het zijmenu, open het tabblad **MCP** en zet **MCP-server inschakelen** uit. De schakelaar slaat op zodra hij wordt omgezet. MCP-toegang staat standaard aan. Zolang die uit staat, geven de vier tools `get_public_status_page_*` een fout voor die statuspagina; de website van de statuspagina, de RSS-feed en de openbare JSON-API ervan worden niet geraakt, en de statuspaginatools die aanmelding vereisen (`get_status_page`, `list_status_pages` enzovoort) blijven werken voor het eigen project van de pagina.

### Aanmelden (OAuth 2.1)

Elke andere tool moet weten wie hem aanroept. Een client die geen inloggegevens stuurt en een van die tools aanroept, krijgt `401 Unauthorized` met een header `WWW-Authenticate` die verwijst naar de metadata van de beschermde resource van de server. Dat is het signaal waarop een MCP-client reageert om je aan te melden; `initialize`, `tools/list` en de openbare tools vragen er nooit om.

De server implementeert de [MCP-autorisatiespecificatie](https://modelcontextprotocol.io/specification/latest/basic/authorization):

- **Stroom**: OAuth 2.1-authorization code met PKCE (alleen `S256`). Toegangstokens worden verstuurd als `Authorization: Bearer`.
- **Ontdekking**: metadata van de beschermde resource (RFC 9728) en metadata van de autorisatieserver (RFC 8414). De uitgever en de resource zijn allebei `https://<host>/mcp`.
- **Clientidentiteit**: een Client ID Metadata Document (de client-ID is een `https`-URL die de server ophaalt), of dynamische clientregistratie (RFC 7591). Geen enkele client hoeft door een beheerder te worden geregistreerd.
- **Bereiken**: `mcp:read` voor de tools `get_`, `list_` en `count_`; `mcp:write` voegt elke tool toe die iets wijzigt en omvat `mcp:read`. Een alleen-lezen-token dat een schrijftool aanroept, krijgt `403` met `error="insufficient_scope"`.
- **Levensduur van tokens**: een toegangstoken is een uur geldig. Een refreshtoken is 30 dagen geldig en wordt bij elk gebruik vervangen; een refreshtoken gebruiken dat al vervangen is, beëindigt de verbinding.
- **Resource-indicatoren** (RFC 8707): een token wordt uitgegeven voor `https://<host>/mcp` en nergens anders geaccepteerd.
- **Intrekking** (RFC 7009): het intrekken van een van beide tokens beëindigt de verbinding.

### API-sleutel

Een agent die zonder toezicht draait, stuurt een OneUptime-API-sleutel mee in een van deze headers:

- `x-api-key`: je OneUptime-API-sleutel
- `Authorization`: een bearer-token met je API-sleutel (bijv. `Bearer your-api-key-here`)

Het schema `Bearer` is niet hoofdlettergevoelig. Een verzoek met een API-sleutel wordt nooit gevraagd om aan te melden.

Op OneUptime Cloud werken API-sleutels alleen zolang het project op **Growth** of hoger zit. Daaronder antwoordt elke tool die de sleutel nodig heeft met `402` en een melding die het abonnement noemt, en krijgt de agent te horen het niet opnieuw te proberen. Er wordt niets verwijderd: de sleutel werkt weer zoals hij is zodra het project weer op Growth zit, zonder iets opnieuw te koppelen. Een client die door aanmelden is gekoppeld, handelt als een persoon en blijft werken ([API-sleutels en SCIM onder hun abonnement](/docs/api-reference/api-reference#api-sleutels-en-scim-onder-hun-abonnement)).

## Beschikbare endpoints

| Endpoint | Methode | Beschrijving |
| --- | --- | --- |
| `/mcp` | POST | JSON-RPC-verzoeken voor toolaanroepen en andere bewerkingen |
| `/mcp` | GET | Zonder SSE-header `Accept`: een korte JSON-beschrijving van de server. Met zo'n header: `405`, omdat de stateless server geen losse SSE-stream biedt (clients die de specificatie volgen, gaan zonder verder) |
| `/mcp` | DELETE | Doet niets: de server is stateless, dus er is geen sessie om te beëindigen |
| `/mcp/health` | GET | Gezondheidscontrole |
| `/mcp/tools` | GET | De lijst met tools, als gewone REST |

MCP-clients die zich aanmelden, gebruiken ook de OAuth-endpoints hieronder. Een client vindt ze zelf; ze staan hier voor wie een client schrijft of een proxy inricht.

| Endpoint | Methode | Beschrijving |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | Metadata van de beschermde resource (RFC 9728). Ook op `/.well-known/oauth-protected-resource/mcp` |
| `/.well-known/oauth-authorization-server/mcp` | GET | Metadata van de autorisatieserver (RFC 8414). Ook op `/mcp/.well-known/oauth-authorization-server` |
| `/mcp/oauth/authorize` | GET | Autorisatie-endpoint: waar de client je browser heen stuurt om je aan te melden |
| `/mcp/oauth/token` | POST | Token-endpoint: wisselt een autorisatiecode of een refreshtoken in |
| `/mcp/oauth/register` | POST | Dynamische clientregistratie (RFC 7591) |
| `/mcp/oauth/revoke` | POST | Intrekking van tokens (RFC 7009) |

Om te controleren of de server draait en zijn tools op te sommen:

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))

Every other tool this page names works.

## Tools voor incidentrespons

Naast de tools voor elk soort record heeft de server tools speciaal voor het reageren op incidenten en waarschuwingen:

- **`acknowledge_incident`** / **`resolve_incident`**: een incident naar de toestand Acknowledged of Resolved van het project zetten, zoals de knop in het dashboard doet
- **`acknowledge_alert`** / **`resolve_alert`**: hetzelfde voor waarschuwingen
- **`add_incident_note`**: een notitie aan een incident toevoegen met `visibility: "internal"` (alleen wie het incident kan zien, de standaard) of `visibility: "public"` (geplaatst op de statuspagina). Markdown wordt ondersteund
- **`add_alert_note`**: een interne notitie aan een waarschuwing toevoegen

Een typische lus: `list_incidents` → `acknowledge_incident` → onderzoeken met `list_logs` → `add_incident_note` (openbaar) → `resolve_incident`.

De tool **`oneuptime_whoami`** geeft het project terug waartoe je inloggegevens behoren (de ID en de naam). Voor een client die zich heeft aangemeld, zegt hij ook als wie hij is aangemeld en of hij wijzigingen mag aanbrengen. Het is een goede eerste aanroep voor een agent om zich te oriënteren, en omdat aanmaaktools `projectId` uit de inloggegevens halen, hoeft de agent nooit een project-ID mee te geven.

De tool **`get_setup_health`** controleert wat er in het project verkeerd is geconfigureerd of ontbreekt (monitors zonder oproepbeleid, niet-geverifieerde meldingsmethoden, losgekoppelde sondes, statuspagina's zonder monitors) en geeft voor elke bevinding de aanbevolen oplossing terug. Deze tool wijzigt niets. It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

De tool **`oneuptime_call_read_tool`** voert elke alleen-lezen projecttool uit die via `oneuptime_list_resources` wordt gevonden — zoals `list_security_events`, `get_runbook` of `get_data_table_lineage` — ook wanneer deze niet rechtstreeks in de standaardtoolset `core` staat. Geef `tool` en een optioneel `arguments`-object mee. Deze tool wijzigt niets en weigert schrijftools; maak verbinding met `?toolsets=all` of een domeintoolset om schrijftools buiten `core` aan te roepen.

De tool **`get_data_table_freshness`** vertelt een agent of een tabel die Data Observability bewaakt actueel is voordat hij de gegevens gebruikt: actueel of te laat volgens het eigen ritme van de tabel, wanneer die voor het laatst veranderde, de open waarschuwingen, en hoe de laatste run ging van elke pipeline die de tabel schrijft. Geef `table` op als `schema.table`, alleen de naam van de tabel of de ID. Hij verandert niets.

De tool **`get_data_table_lineage`** vertelt een agent waaruit een bewaakte tabel is opgebouwd en wat er uit haar is opgebouwd, voordat hij de tabel wijzigt of op de gegevens vertrouwt: de stroomopwaartse en stroomafwaartse tabellen die te laat zijn, verwijderd zijn, open waarschuwingen hebben of waarvan de pipeline bij de laatste run mislukte, de dichtstbijzijnde eerst, elk met hoeveel stappen ze verwijderd is, dan de overige, de pipelines die haar bronnen van buiten laden en de BI-dashboards die erop zijn gebouwd. Hij gaat drie stappen in elke richting, of tot vijf met `depth`. Geef `table` op zoals voor `get_data_table_freshness`. Hij verandert niets.

De tool **`oneuptime_move_in_list`** verplaatst een rij van een geordende lijst, zoals een ernstniveau, een incidentstatus of een monitorstatus, naar de plaats van een andere rij, zoals slepen in het dashboard doet: de rijen ertussen schuiven één plaats op, en hij antwoordt met elke rij waarvan het nummer veranderde. Geef `resource` op (zoals `Incident Severity`), de `id` van de rij en `placeOfId`, de ID van de rij waarvan hij de plaats inneemt. Het nummer van een rij schrijven met zijn `update_`-tool plaatst alleen die rij, naast elke rij die dat nummer al heeft.

## Tools for investigating

These tools find out what happened in your project, from its telemetry, its infrastructure, its incidents and alerts, its monitors and SLOs, and the people who were paged. They change nothing, so a read-only connection can use them too:

- **`lookup_context`**: the project's services, its metric names and the attributes its telemetry carries, so the other tools are called with exact names
- **`search_logs`** / **`log_histogram`**: the log lines that match, and how many there are of each severity over time
- **`get_trace`** / **`query_traces`**: one trace's spans as a tree, and how long operations take and how often they fail
- **`query_metrics`**: a metric over time, as one number or as one series for each value of an attribute
- **`baseline_anomaly`**: whether a metric is normal for this hour of the week, judged by its earlier weeks
- **`top_exceptions`**: the open exceptions seen most, when each was first and last seen, and where in the code it happened
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: where a profiled service spends its CPU time or memory, what took more of it after a change, and one function's part of it
- **`recent_changes`**: deploys, changes in connected cloud accounts, new exceptions, monitors that went down or up, and maintenance, in one list, the newest first
- **`get_change_details`**: one change from `recent_changes`, by its `changeId`: its service, version, commit and environment, and for a deploy whose commit is in a repository connected to OneUptime on GitHub, GitLab, Forgejo or Gitea that you can read, the commits it shipped since the service's previous deploy, with their pull or merge requests and the files they touched
- **`query_feature_flag_impact`**: whether a variant of a feature flag your telemetry names (OpenTelemetry `feature_flag.*`) did worse than the flag's baseline: its span error rate, p99 latency, exceptions per span and RUM sessions with an error, the regressions first
- **`find_code_for_exception`**: for an exception from `top_exceptions`, the repository connected to OneUptime its code is in and the files and lines its stack trace names, each with whether `read_code_file` opens it
- **`search_code`** / **`read_code_file`**: the file paths of a repository connected to OneUptime that match a part of their name, and a file's lines, numbered, on its main branch, another branch or a commit, with values that look like secrets or personal data hidden
- **`query_incidents`** / **`query_alerts`**: the open ones, or the latest, with their state, severity and owners; or one of them in full, by its ID
- **`search_incidents`** / **`search_alerts`**: past ones that say what happened, in any words, the closest first
- **`get_incident_timeline`** / **`get_alert_timeline`**: what was done about one of them, when and by whom: its state changes, notes and feed
- **`get_ai_investigation`**: what OneUptime AI's investigation of one of them found: the root cause analysis it posted to the timeline, how its latest runs went, or why none has run yet
- **`query_monitors`**: the monitors with their status, what is broken first, or one of them with its owners and when its status last changed
- **`query_slos`**: the SLOs with how they did at their last evaluation, or one of them with its rules and its error budget policy
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: whom each on-call policy pages, who is on call now, and the pages that were sent and who acknowledged them. Who was notified is each person's own to read, so signed in you see whether you were, and an API key is refused `query_on_call_pages`
- **`query_runbooks`**: the runbooks, or one of them with what each step does and how its latest runs went
- **`query_rum_applications`** / **`query_rum_web_vitals`**: the applications people use and whether data comes from each, and how quickly the pages of one show, against the time before
- **`query_ai_insights`**: the early warnings OneUptime AI found in the telemetry (new or spiking exceptions, error-log spikes, slower traces, drifting metrics), the latest first, with how each was triaged; or one of them with its evidence
- **`list_ai_insights`**: the same insights as the closed-loop toolset lists them: by severity, type and verdict too, with the AI runs that triaged and fixed each and a link to each, or one of them with its evidence
- **`list_auto_remediation_suggestions`**: the fixes OneUptime AI proposed for the incidents and alerts you can see, the latest first: each with its runbook or command plan, why AI proposed it, whether it ran and whether the fix held. By incident, alert, status or verification
- **`list_code_tasks`**: what people and OneUptime asked AI to do in the code of the repositories you can read, the latest first, as **Code** lists it: each request's state, its latest reply, its pull request and the lines it changed. In one repository, by state, title or number, or the pull requests' production reviews
- **`get_ai_outcomes`**: what OneUptime AI's work came to over the last twelve weeks, as **AI** > **Results** shows it: the pages it kept from waking people, the fixes production verified, the root causes people confirmed, what it did for Data Security and the leaks caught before they merged, week by week. With `part` and `outcome`, the records one of those numbers counts
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: the infrastructure the project watches (hosts, clusters, Docker and Podman hosts, virtualization and storage, databases, network devices, serverless functions, IoT fleets and cloud resources) and when each was last seen, and one resource's metrics, log volume or operations
- **`query_containers`**: the containers of a Docker or Podman host: those that stopped reporting first, then the ones that use the most CPU or memory, or restart most
- **`search_security_events`** / **`security_event_summary`**: what was done, by whom and to what, and how many events there were of each class and severity. These two name addresses and people, which every other tool's answer leaves out

A tool reads what the API key or the person signed in may read in the dashboard, and nothing more. Its answer leaves out secrets, and personal data but for the security events', and links to the dashboard page that shows the same. To list them all, connect with `?toolsets=sre`.

The **`confirm_or_dismiss_insight`** tool does what the **Confirm** and **Dismiss** buttons of an insight do: `verdict: "Confirmed"` says the finding was worth raising, and `verdict: "Dismissed"` says it was not and closes the insight. Confirming a dismissed insight opens it again. Your answers tell OneUptime which of its findings help. It changes the insight, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`start_code_task`** tool asks AI to work in a repository, as the request box in **Code** does: `message` says what to investigate or fix, and an `incidentId`, `alertId` or `aiInsightId` gives it what you are looking at. It is held to what asking in **Code** is held to: the project's plan, permission to edit the repository, AI switched on in the project, the repository's connection, an LLM provider, the day's limits and a Runner online. The task starts from the repository's main branch, or from `baseBranch`, and opens a pull request when it changes code; `list_code_tasks` shows how it goes. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop`.

The **`watch_pull_request_in_production`** tool asks OneUptime to follow a pull request it did not open, a person's or another agent's, through its merge and deploy to a production verdict: `pullRequestUrl`, or `codeRepositoryId` and `pullRequestNumber`, names it, and `checkType` says what production must show, such as an exception that stops or a span that gets faster. The **`get_pull_request_production_verdict`** tool reads where a followed pull request stands: not started, waiting for its deploy, watching, verified, regressed or unverifiable, with what was deployed and when. Watching a pull request changes what OneUptime follows, so a read-only connection can only read verdicts.

The **`trigger_runbook`** tool starts a run of a runbook, as **Run** on its page does: `runbookId` names it, an `incidentId`, `alertId` or `scheduledMaintenanceId` links the run to what it is about, and `inputs` gives its steps their values. It is held to what starting a run in the dashboard is held to: permission to run runbooks, a grant whose labels reach the runbook, an incident, alert or maintenance event you can read, and for a private incident or alert, its owners. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

The **`trigger_workflow`** tool runs a workflow, as **Run Workflow** in its Builder does: `workflowId` names it, `data` gives its trigger what to run with, `isDryRun` runs it without the steps that change things, and `failOnUnresolvedReferences` stops it on a `{{...}}` reference that resolves to nothing. A workflow whose trigger acts on a record takes the record by its number, such as `INC-8`, or by its ID. It is held to what running a workflow in the dashboard is held to: permission to run workflows, a grant whose labels reach the workflow, and the permissions the workflow runs with. A workflow that is off runs only when a person starts it, as a test run, so an API key cannot start one. It starts work, so a read-only connection cannot use it; to list it, connect with `?toolsets=closed-loop` or `?toolsets=workflows`.

## Tools om dingen in te stellen

De server heeft ook de instelacties van AI vragen, één aanroep per actie: wat je instelt, in plaats van één record tegelijk. Elke actie maakt de records die AI vragen en de begeleide instellingen voor dezelfde antwoorden maken, met dezelfde controles:

- **`set_up_website_monitoring`**: een website- of API-monitor voor een adres, die een incident opent als het adres niet antwoordt of met een fout antwoordt. Hij is van jou, en een adres dat een monitor al controleert krijgt geen tweede
- **`set_up_service_monitor`**: een van de monitoren die de begeleide telemetrie-instelling aanbeveelt voor een service die telemetrie stuurt: voor mislukte verzoeken, trage verzoeken, onafgehandelde uitzonderingen of een piek in foutlogs. Hij opent een waarschuwing voor je team, en een monitor die de service al heeft krijgt geen tweede
- **`set_up_paging`**: in een project dat nog niemand oproept, het eerste bereikbaarheidsbeleid, dat jou en de mensen en teams die je noemt oproept bij elk nieuw incident en elke nieuwe waarschuwing
- **`add_to_on_call_policy`**: leden en teams toegevoegd aan een bereikbaarheidsbeleid dat het project al heeft, op een van de niveaus of als nieuw niveau dat hen oproept als niemand bevestigt. Wie een niveau al oproept, wordt niet twee keer toegevoegd. Wie is uitgenodigd en nog geen lid is, wordt toegevoegd met het adres waarop de uitnodiging kwam, en opgeroepen zodra die lid is. Een adres zonder uitnodiging voor het project wordt niet toegevoegd
- **`invite_people`**: mensen die per e-mail voor het project worden uitgenodigd. Elk van hen krijgt een uitnodigingsmail op jouw naam, en een adres dat al in het project zit wordt niet opnieuw uitgenodigd. Ze worden pas opgeroepen zodra ze lid zijn, en `add_to_on_call_policy` kan ze al eerder met hun adres aan een bereikbaarheidsbeleid toevoegen
- **`set_how_to_reach_me`**: hoe oproepen je bereiken, bijvoorbeeld meteen een sms en na vijf minuten een telefoontje. Het vervangt je instellingen in Hoe ik bereikbaar ben en gebruikt alleen de methoden die je hebt geverifieerd. Een nummer voor sms of telefoongesprekken dat een beheerder voor je heeft toegevoegd, telt hier als geverifieerd als je server er al oproepen naar stuurt voordat je het verifieert
- **`publish_status_page`**: een openbare statuspagina die de monitoren toont die je noemt
- **`add_monitors_to_status_page`**: monitoren op een statuspagina die het project al heeft
- **`who_is_told`**: wie wordt ingelicht als een monitor plat ligt, en wat zou verhinderen dat iemand wordt bereikt. Het verandert niets

Ze handelen als jij, aangemeld met OAuth: een API-sleutel van een project kan de acht die iets maken niet gebruiken. Je client vraagt het je voor elk ervan, en het antwoord zegt wat er is gemaakt. Wat ontbreekt, zoals een recht, een adres of ruimte in het abonnement, wordt gezegd voordat er iets wordt gemaakt.

## Hulpmiddelen voor Gegevensbeveiliging

De server heeft ook [de Gegevensbeveiligingsacties van AI vragen](/docs/data-security/integrations#ai-vragen), elk één aanroep. Elk voert precies de wijziging door die zijn knop in Gegevensbeveiliging doorvoert, als u en met uw rechten, na dezelfde controles:

- **`query_data_security_proposals`**: wat OneUptime AI voorstelt en op een persoon wacht, de riskantste eerst. Met `which: "data-types"` de gegevenstypen die het heeft gevonden en waar scans nog niet naar zoeken: van elk de naam, de categorie en de gevoeligheid, hoe het is aangetoond, en de gegevensopslagen en velden waarin het staat, nooit een waarde. Het verandert niets
- **`draft_data_security_rule`**: een uit een zin opgestelde residentie-, eigenaars- of labelregel, zoals ‘persoonsgegevens uit de EU moeten in de EU blijven’, met de gegevensopslagen die hij vandaag dekt. Het verandert niets
- **`scrub_data_security_finding`**: **Opschonen** voor een bevinding in de telemetrie
- **`judge_data_security_finding`**: **Bevestigen**, of **Niet gevoelig** met een reden, en hetzelfde voor vergelijkbare bevindingen
- **`change_data_security_issue`**: **Heropenen**, **Toewijzen**, **Risico accepteren** of **Geen probleem**
- **`set_data_store_owners`**: de eigenaren van een gegevensopslag, toegevoegd of verwijderd
- **`save_data_security_rule`**: een regel die `draft_data_security_rule` heeft opgesteld
- **`respond_on_data_store`**: een reactieactie via de cloudverbinding van de gegevensopslag, zoals **Openbare toegang blokkeren**
- **`fix_data_security_issue_with_ai`**: **Oplossen met AI**, een pull request die iemand beoordeelt en samenvoegt
- **`decide_data_security_proposal`**: **Goedkeuren** of **Verbergen** voor een voorstel

AI vragen vraagt een persoon vóór sommige hiervan in elke modus, op een kaart die zegt wat er verandert, wat niet meer werkt en wat het kost: reageren op een gegevensopslag, **Niet gevoelig**, **Risico accepteren**, **Geen probleem**, de eigenaren van een gegevensopslag wijzigen, een regel opslaan, over een voorstel beslissen, een opschoning die iets leest, en **Bevestigen** in een project dat iemand alarmeert bij een kritiek probleem. Deze server kan u die kaart niet tonen, dus weigert hij die, zegt waarom en noemt de pagina in OneUptime waar u de wijziging doorvoert. Niets draait ooit zonder die kaart.

Voor de aanmaak-, bijwerk- en verwijdertools geldt hetzelfde, voor een client die met OAuth is aangemeld net zo goed als voor een API-sleutel, welke rechten die ook heeft: een schrijfactie die een van die wijzigingen doorvoert, wordt met dezelfde woorden geweigerd, en het antwoord noemt dezelfde pagina. `update_data_security_issue` zet `status` niet op `Accepted` of `Not an issue`, `update_data_store_finding` zet `isSuppressed` niet aan, en ook `isConfirmed` niet waar iemand wordt gealarmeerd bij een kritiek probleem, en `create_residency_rule` slaat geen regel op. Evenmin voeren ze door wat OneUptime AI pas doet nadat het een persoon heeft gevraagd, wat zijn regels ook zeggen: een gegevenstype dat in `disabledDataTypeIds` wordt uitgezet, een plek die in `scanExclusions` buiten de scans van een gegevensopslag wordt gelaten, of een stap van een beveiligingsplaybook die een dreiging indamt of op een gegevensopslag reageert zonder dat iemand hem goedkeurt. En `update_label` hernoemt een label dat productie zegt, zoals `Production` of `env: prod`, niet naar een naam die dat niet zegt, en `delete_label` verwijdert er geen: zo'n label houdt de cloudresources waarop het staat buiten bereik van buiten-kantoortijdschema's en van AI-regels die zonder te vragen handelen, en de weigering noemt **Projectinstellingen → Basis → Labels**, waar je de wijziging doorvoert.

Elke andere schrijfactie wordt doorgevoerd zoals voorheen: een probleem dat wordt heropend, toegewezen of opgelost, een bevinding die weer als gevoelig wordt gemarkeerd, een regel die wordt hernoemd of uitgezet, een gegevenstype dat weer wordt aangezet, elk ander label dat wordt hernoemd of verwijderd. `oneuptime_describe_resource` zegt welke schrijfacties van een resource worden geweigerd, en de agent krijgt te horen er geen opnieuw te proberen en die ook niet op een andere manier door te voeren.

De andere handelen als u, aangemeld met OAuth: een API-sleutel van een project kan ze niet gebruiken en gebruikt alleen de twee die niets veranderen. Op een zelf gehoste server laat `MCP_READ_ONLY=true` alleen de hulpmiddelen over die niets veranderen, en weigert `MCP_ALLOW_DESTRUCTIVE=false` het verwijderen van de eigenaren van een gegevensopslag, wat ze wist.

## Telemetrie opvragen

Logs, metrieken, traces (spans), uitzonderingen, monitorlogs en de andere soorten telemetrie komen als alleen-lezen-tools `list_` en `count_` (`list_logs`, `list_metrics`, `list_spans`, `list_exception_instances`, `list_monitor_logs` en hun `count_`-tegenhangers). Telemetrie komt binnen via OpenTelemetry, dus er zijn geen aanmaaktools.

Vraag telemetrie altijd op met een tijdsbereik. Een queryveld neemt een waarde of een operatorobject:

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

De operatoren zijn `EqualTo`, `NotEqual`, `IsNull`, `NotNull`, `EqualToOrNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`, `Search` en `Includes`. Sorteerwaarden zijn `"ASC"` of `"DESC"`.

De tools `list_` en `count_` nemen elk veld, waardoor de lijst met tools klein genoeg blijft om in één keer door een client te worden geladen. Om de velden van een resource te zien, wat elk veld betekent en welke operatoren het neemt, roept een agent `oneuptime_describe_resource` aan met de resource of een van de tools ervan, zoals `Incident` of `list_incidents`.

De andere `list_`-tools, voor incidenten, monitors en elk ander soort record, sorteren zoals de API dat doet: een veld krijgt een richting, of `{ "direction": "DESC", "nulls": "LAST" }` om de records zonder waarde erin achteraan te zetten, en een relatie met één record sorteert op een veld van het record dat ze noemt, zoals in `{ "incidentSeverity": { "order": "ASC" } }`. `oneuptime_describe_resource` markeert elke zulke relatie met `sort` en noemt de velden waarop ze sorteert onder `sortBy`.

## Veldselectie en paginering

De tools `get_` en `list_` nemen een optionele array `select` met veldnamen. Standaard komt elk leesbaar veld terug, behalve de zware (JSON-, zeer lange tekst- en HTML-kolommen), die in `select` moeten worden opgevraagd. Een status of een ernstniveau komt terug met zijn naam naast zijn ID: de `currentIncidentState` van een incident als `{"_id": ..., "name": "Resolved", "isResolvedState": true}`, zijn `incidentSeverity` met zijn `name`, de status en het ernstniveau van een waarschuwing op dezelfde manier, en de `currentMonitorStatus` van een monitor met of hij operationeel of offline is. Zo kan een agent met alleen `list_incidents` zeggen welke incidenten nog open zijn en hoe ernstig elk is.

Lijsttools bladeren met `limit` (standaard 10, hoogstens 100) en `skip`, en elk lijstantwoord zegt precies wat het teruggaf:

```json
{
  "returnedCount": 10,
  "totalCount": 42,
  "skip": 0,
  "limit": 10,
  "hasMore": true,
  "data": ["..."]
}
```

## Gebruiksvoorbeelden

### Alledaagse vragen

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### Monitoren en incidenten

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### Statuspagina's

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### Vragen aan openbare statuspagina's (geen API-sleutel nodig)

Deze werken zonder inloggegevens, met alleen de tools voor openbare statuspagina's:

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### Meerdere stappen tegelijk

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## Machtigingen van API-sleutels

| Wat de agent doet | Kies onder **Toegang** |
| --- | --- |
| Leest alleen | **Kijker**, of voeg leesmachtigingen toe op de pagina van de sleutel |
| Maakt ook aan, werkt bij en verwijdert | **Projectbeheerder**, of voeg de rol Projectbeheerder toe op de pagina van de sleutel |

Geef elke sleutel het minimum dat hij nodig heeft, roteer sleutels regelmatig, gebruik een aparte sleutel voor elke omgeving en houd in OneUptime in de gaten wat elke sleutel doet.

## Configuratie bij zelf hosten

Aanmelden werkt direct op een zelf gehoste instantie. Twee instellingen veranderen dat:

| Omgevingsvariabele | Helm-waarde | Wat het doet |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | Zet op `true` om aanmelden uit te zetten. De OAuth-endpoints worden niet meer aangeboden en de MCP-server accepteert alleen nog API-sleutels. Er wordt niets verwijderd; gekoppelde clients werken weer als het weer wordt aangezet. |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | Zet op `true` op een instantie die het internet niet kan bereiken. Een client kan zich identificeren met een URL die OneUptime ophaalt; met deze instelling registreren clients zich in plaats daarvan rechtstreeks bij je instantie, wat geen uitgaand verzoek nodig heeft. |

Als je een eigen reverse proxy voor OneUptime draait, stuur dan `/.well-known/oauth-protected-resource` en `/.well-known/oauth-authorization-server` (en alles daaronder) samen met `/mcp` door naar OneUptime. De meegeleverde ingress doet dat al.

De server bouwt elke OAuth-URL op uit de instellingen `HOST` en `HTTP_PROTOCOL`, dus die moeten overeenkomen met het adres waarmee mensen je instantie bereiken.

## Problemen oplossen

### Problemen met aanmelden

- **De client vraagt me nooit om aan te melden**: de client ondersteunt misschien geen MCP-autorisatie, of hij is geconfigureerd met een API-sleutelheader, die voorrang heeft. Verwijder de header om je in plaats daarvan aan te melden.
- **Mijn project is grijs op de autorisatiepagina**: de pagina zegt naast de projectnaam waarom: het abonnement van het project omvat het koppelen van MCP-clients niet, het project vereist SSO en deze browser heeft zich er niet met SSO bij aangemeld, of je team mag geen clients koppelen.
- **Een tool wordt geweigerd als "read-only"**: de client is alleen-lezen geautoriseerd. Koppel hem opnieuw en kies **Lezen en schrijven**.
- **De client werkt niet meer**: hij is losgekoppeld, is 30 dagen niet gebruikt, je bent uit het project verwijderd, of de SSO-aanmelding van het project is verlopen of de provider ervan is uitgezet. Koppel hem opnieuw.
- **Zelf gehost - de client zegt dat hij de autorisatieserver niet kan vinden**: controleer of `HOST` en `HTTP_PROTOCOL` overeenkomen met je openbare adres, en of je proxy de paden `/.well-known/oauth-*` doorstuurt.

### Machtigingsfouten

De API-sleutel, of bij een client die zich heeft aangemeld je eigen account, heeft de juiste machtigingen nodig: leestoegang om records op te sommen, schrijftoegang om ze aan te maken en bij te werken, en verwijdertoegang om ze te verwijderen.

### Verbindingsproblemen

Controleer of het OneUptime-adres klopt en bereikbaar is, of de API-sleutel geldig is en of het gezondheids-endpoint antwoordt (zie [Beschikbare endpoints](#beschikbare-endpoints)).

### Ongeldige API-sleutel

- Controleer de API-sleutel in je OneUptime-instellingen, zonder extra spaties of tekens
- Controleer of de sleutel niet is verlopen
- Op OneUptime Cloud betekent een `402` die zegt dat API-sleutels het Growth-abonnement nodig hebben, dat het project daaronder zit: upgrade het project onder **Projectinstellingen → Facturering en facturen → Facturering**, en dezelfde sleutel werkt weer

### Sessiefouten

De MCP-server is stateless: hij geeft geen sessie-id's uit en houdt ze niet bij, zodat elk verzoek tegen elke replica werkt. Een client die een header `mcp-session-id` van een oudere serverversie stuurt, kan die weglaten; hij wordt genegeerd. Werk een oudere clientconfiguratie bij die verwacht dat de server een sessie-id teruggeeft.

## Beschikbare resources

| Gebied | Records met tools om aan te maken, op te halen, op te sommen, bij te werken, te verwijderen en te tellen |
| --- | --- |
| Bewaking | Monitor, Monitor Status, Monitor Status Event |
| Incidenten | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| Waarschuwingen | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| Statuspagina's | Status Page, Status Page Announcement |
| Gepland onderhoud | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| Teams en bereikbaarheid | Team, On-Call Policy, On-Call Schedule |
| Labels | Label |
| Services, SLO's en hosts | Service, Service Level Objective, Host |
| Workflows en runbooks | Workflow, Runbook |
| Beveiliging | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| Gegevensbeveiliging | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| Gegevensobserveerbaarheid | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| Cloud | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| Gebied | Telemetrie met alleen tools om op te sommen en te tellen |
| --- | --- |
| Observeerbaarheid | Log, Metric, Span, Exception Instance, Monitor Log |
| Beveiliging | Security Event, Threat Intel Indicator |
| Wijzigingen en kosten | Change Event, Kubernetes Cost Allocation |

De tools heten in snake case: `create_incident`, `get_incident`, `list_incidents`, `update_incident`, `delete_incident` en `count_incidents`, of `list_logs` en `count_spans` voor telemetrie. `create_incident` en `create_alert` nemen ook `ownerUsers` en `ownerTeams`: de id's van de gebruikers en teams die het record vanaf het begin bezitten en die horen dat het is gemaakt.

## Volgende stappen

:::cards
- [AI vragen](/docs/ai/ask-ai): Vraag in plaats daarvan binnen OneUptime naar je project.
- [API-referentie van OneUptime](/docs/api-reference/api-reference): De REST API achter elke tool.
- [Machtigingen](/docs/permissions/index): Wat een rol, een team of een API-sleutel mag.
:::
