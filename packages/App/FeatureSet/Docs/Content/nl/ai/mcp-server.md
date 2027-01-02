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

## Tools voor incidentrespons

Naast de tools voor elk soort record heeft de server tools speciaal voor het reageren op incidenten en waarschuwingen:

- **`acknowledge_incident`** / **`resolve_incident`**: een incident naar de toestand Acknowledged of Resolved van het project zetten, zoals de knop in het dashboard doet
- **`acknowledge_alert`** / **`resolve_alert`**: hetzelfde voor waarschuwingen
- **`add_incident_note`**: een notitie aan een incident toevoegen met `visibility: "internal"` (alleen wie het incident kan zien, de standaard) of `visibility: "public"` (geplaatst op de statuspagina). Markdown wordt ondersteund
- **`add_alert_note`**: een interne notitie aan een waarschuwing toevoegen

Een typische lus: `list_incidents` → `acknowledge_incident` → onderzoeken met `list_logs` → `add_incident_note` (openbaar) → `resolve_incident`.

De tool **`oneuptime_whoami`** geeft het project terug waartoe je inloggegevens behoren (de ID en de naam). Voor een client die zich heeft aangemeld, zegt hij ook als wie hij is aangemeld en of hij wijzigingen mag aanbrengen. Het is een goede eerste aanroep voor een agent om zich te oriënteren, en omdat aanmaaktools `projectId` uit de inloggegevens halen, hoeft de agent nooit een project-ID mee te geven.

De tool **`get_setup_health`** controleert wat er in het project verkeerd is geconfigureerd of ontbreekt (monitoren zonder oproepbeleid, niet-geverifieerde meldingsmethoden, losgekoppelde sondes, statuspagina's zonder monitoren) en geeft voor elke bevinding de aanbevolen oplossing terug. Deze tool wijzigt niets. Hij antwoordt een client die zich heeft aangemeld zoals de pagina Inrichtingsstatus een lid van het project antwoordt, en weigert een API-sleutel.

De tool **`oneuptime_call_read_tool`** voert elke alleen-lezen projecttool uit die via `oneuptime_list_resources` wordt gevonden — zoals `list_security_events`, `get_runbook` of `get_data_table_lineage` — ook wanneer deze niet rechtstreeks in de standaardtoolset `core` staat. Geef `tool` en een optioneel `arguments`-object mee. Deze tool wijzigt niets en weigert schrijftools; maak verbinding met `?toolsets=all` of een domeintoolset om schrijftools buiten `core` aan te roepen.

De tool **`get_data_table_freshness`** vertelt een agent of een tabel die Data Observability bewaakt actueel is voordat hij de gegevens gebruikt: actueel of te laat volgens het eigen ritme van de tabel, wanneer die voor het laatst veranderde, de open waarschuwingen, en hoe de laatste run ging van elke pipeline die de tabel schrijft. Geef `table` op als `schema.table`, alleen de naam van de tabel of de ID. Hij verandert niets.

De tool **`get_data_table_lineage`** vertelt een agent waaruit een bewaakte tabel is opgebouwd en wat er uit haar is opgebouwd, voordat hij de tabel wijzigt of op de gegevens vertrouwt: de stroomopwaartse en stroomafwaartse tabellen die te laat zijn, verwijderd zijn, open waarschuwingen hebben of waarvan de pipeline bij de laatste run mislukte, de dichtstbijzijnde eerst, elk met hoeveel stappen ze verwijderd is, dan de overige, de pipelines die haar bronnen van buiten laden en de BI-dashboards die erop zijn gebouwd. Hij gaat drie stappen in elke richting, of tot vijf met `depth`. Geef `table` op zoals voor `get_data_table_freshness`. Hij verandert niets.

De tool **`oneuptime_move_in_list`** verplaatst een rij van een geordende lijst, zoals een ernstniveau, een incidentstatus of een monitorstatus, naar de plaats van een andere rij, zoals slepen in het dashboard doet: de rijen ertussen schuiven één plaats op, en hij antwoordt met elke rij waarvan het nummer veranderde. Geef `resource` op (zoals `Incident Severity`), de `id` van de rij en `placeOfId`, de ID van de rij waarvan hij de plaats inneemt. Het nummer van een rij schrijven met zijn `update_`-tool plaatst alleen die rij, naast elke rij die dat nummer al heeft.

## Tools voor onderzoek

Deze tools zoeken uit wat er in je project is gebeurd, aan de hand van zijn telemetrie, zijn infrastructuur, zijn incidenten en waarschuwingen, zijn monitoren en SLO's, en de mensen die zijn opgeroepen. Ze veranderen niets, dus ook een alleen-lezen verbinding kan ze gebruiken:

- **`lookup_context`**: de services van het project, de namen van zijn metrieken en de attributen die zijn telemetrie draagt, zodat de andere tools met de exacte namen worden aangeroepen
- **`search_logs`** / **`log_histogram`**: de logregels die overeenkomen, en hoeveel het er per ernst zijn in de loop van de tijd
- **`get_trace`** / **`query_traces`**: de spans van één trace als boom, en hoe lang operaties duren en hoe vaak ze mislukken
- **`query_metrics`**: een metriek in de loop van de tijd, als één getal of als één reeks voor elke waarde van een attribuut
- **`baseline_anomaly`**: of een metriek normaal is voor dit uur van de week, afgemeten aan haar eerdere weken
- **`top_exceptions`**: de openstaande uitzonderingen die het vaakst zijn gezien, wanneer elk ervan voor het eerst en voor het laatst is gezien, en waar in de code het gebeurde
- **`get_profile_hotspots`** / **`compare_profiles`** / **`get_profile_function`**: waaraan een service waarvan profielen binnenkomen zijn CPU-tijd of geheugen besteedt, wat daar na een wijziging meer van gebruikte, en het aandeel van één functie erin
- **`recent_changes`**: deploys, wijzigingen in gekoppelde cloudaccounts, nieuwe uitzonderingen, monitoren die uitvielen of weer beschikbaar werden, en onderhoud, in één lijst, het nieuwste eerst
- **`get_change_details`**: één wijziging uit `recent_changes`, op haar `changeId`: de service, de versie, de commit en de omgeving, en voor een deploy waarvan de commit in een met OneUptime verbonden repository op GitHub, GitLab, Forgejo of Gitea staat die je kunt lezen, de commits die hij heeft uitgebracht sinds de vorige deploy van de service, met hun pull requests of merge requests en de bestanden die ze hebben gewijzigd
- **`query_feature_flag_impact`**: of een variant van een feature flag die je telemetrie noemt (OpenTelemetry `feature_flag.*`) het slechter deed dan de basislijn van die flag: het foutpercentage van de spans, de p99-latentie, de uitzonderingen per span en de RUM-sessies met een fout, de regressies eerst
- **`find_code_for_exception`**: voor een uitzondering uit `top_exceptions` de met OneUptime verbonden repository waarin haar code staat, en de bestanden en regels die haar stacktrace noemt, met bij elk of `read_code_file` het opent
- **`search_code`** / **`read_code_file`**: de bestandspaden van een met OneUptime verbonden repository, gezocht op een deel van hun naam, en de genummerde regels van een bestand, op de hoofdbranch, een andere branch of een commit, waarbij waarden die op geheimen of persoonsgegevens lijken, verborgen zijn
- **`query_incidents`** / **`query_alerts`**: de openstaande of de nieuwste incidenten of waarschuwingen, met hun status, ernst en eigenaren; of één ervan volledig, op ID
- **`search_incidents`** / **`search_alerts`**: eerdere incidenten of waarschuwingen, gezocht op wat er is gebeurd, in willekeurige woorden, de best passende eerst
- **`get_incident_timeline`** / **`get_alert_timeline`**: wat er aan een incident of een waarschuwing is gedaan, wanneer en door wie: de statuswijzigingen, de notities en de feed
- **`get_ai_investigation`**: wat het onderzoek van OneUptime AI naar een incident of een waarschuwing heeft gevonden: de oorzaakanalyse die het op de tijdlijn plaatste, hoe de laatste runs verliepen, of waarom er nog geen is geweest
- **`query_monitors`**: de monitoren met hun status, eerst wat kapot is, of één ervan met zijn eigenaren en wanneer zijn status voor het laatst veranderde
- **`query_slos`**: de SLO's met hoe ze het bij hun laatste evaluatie deden, of één ervan met zijn regels en zijn foutbudgetbeleid
- **`query_on_call_policies`** / **`get_on_call_status`** / **`query_on_call_pages`**: wie door elk bereikbaarheidsbeleid wordt opgeroepen, wie nu dienst heeft, en de oproepen die zijn verstuurd en wie ze heeft bevestigd. Of iemand bericht kreeg, mag alleen die persoon zelf lezen: aangemeld zie je dus of jij bericht kreeg, en een API-sleutel wordt `query_on_call_pages` geweigerd
- **`query_runbooks`**: de runbooks, of één ervan met wat elke stap doet en hoe de laatste uitvoeringen verliepen
- **`query_rum_applications`** / **`query_rum_web_vitals`**: de applicaties die mensen gebruiken en of van elk ervan gegevens binnenkomen, en hoe snel de pagina's van één applicatie verschijnen, vergeleken met de periode ervoor
- **`query_ai_insights`**: de vroege signalen die OneUptime AI in de telemetrie heeft gevonden (nieuwe of piekende uitzonderingen, pieken in foutlogs, tragere traces, verschuivende metrieken), de nieuwste eerst, met hoe elk ervan is beoordeeld; of één ervan met zijn bewijs
- **`list_ai_insights`**: dezelfde inzichten, zoals de closed-loop-toolset ze opsomt: ook te filteren op ernst, soort en oordeel, met de AI-runs die elk inzicht hebben beoordeeld en opgelost en een link naar elk inzicht, of één ervan met zijn bewijs
- **`list_auto_remediation_suggestions`**: de fixes die OneUptime AI heeft voorgesteld voor de incidenten en waarschuwingen die je kunt zien, de nieuwste eerst: elk met het runbook of het opdrachtenplan, waarom AI hem voorstelde, of hij is uitgevoerd en of hij standhield. Te filteren op incident, waarschuwing, status of verificatie
- **`list_code_tasks`**: wat AI van mensen en van OneUptime moest doen in de code van de repository's die je kunt lezen, het nieuwste eerst, zoals **Code** het toont: van elk verzoek de status, het laatste antwoord, de pull request en de regels die het heeft gewijzigd. Te beperken tot één repository, tot een status, titel of nummer, of in plaats daarvan de productiebeoordelingen van de pull requests
- **`get_ai_outcomes`**: wat het werk van OneUptime AI de afgelopen twaalf weken heeft opgeleverd, zoals **AI** > **Resultaten** het toont: de oproepen waarvoor dankzij dat werk niemand is gewekt, de fixes die in productie zijn geverifieerd, de hoofdoorzaken die mensen hebben bevestigd, wat het voor Gegevensbeveiliging heeft gedaan en de lekken die vóór de merge zijn ontdekt, week voor week. Met `part` en `outcome` krijg je de records die een van die getallen telt
- **`query_telemetry_resources`** / **`query_resource_telemetry`**: de infrastructuur die het project bewaakt (hosts, clusters, Docker- en Podman-hosts, virtualisatie en opslag, databases, netwerkapparaten, serverless functies, IoT-vloten en cloudresources) en wanneer elk onderdeel voor het laatst is gezien, en de metrieken, de hoeveelheid logs of de operaties van één resource
- **`query_containers`**: de containers van een Docker- of Podman-host: eerst die niet meer rapporteren, daarna die de meeste CPU of het meeste geheugen gebruiken of het vaakst herstarten
- **`search_security_events`** / **`security_event_summary`**: wat er is gedaan, door wie en waaraan, en hoeveel gebeurtenissen er van elke klasse en ernst waren. Deze twee noemen adressen en mensen; elke andere tool laat die weg uit zijn antwoord

Een tool leest wat de API-sleutel of de aangemelde persoon in het dashboard mag lezen, en niets meer. Zijn antwoord laat geheimen weg, en ook persoonsgegevens, behalve die van de beveiligingsgebeurtenissen, en linkt naar de pagina in het dashboard die hetzelfde toont. Maak verbinding met `?toolsets=sre` om al deze tools in de lijst te krijgen.

De tool **`confirm_or_dismiss_insight`** doet wat de knoppen **Bevestigen** en **Negeren** van een inzicht doen: `verdict: "Confirmed"` zegt dat de bevinding het melden waard was, en `verdict: "Dismissed"` zegt dat ze dat niet was en sluit het inzicht. Een genegeerd inzicht bevestigen opent het weer. Je antwoorden vertellen OneUptime welke van zijn bevindingen helpen. De tool wijzigt het inzicht, dus een alleen-lezen verbinding kan hem niet gebruiken; maak verbinding met `?toolsets=closed-loop` om hem in de lijst te krijgen.

De tool **`start_code_task`** vraagt AI om in een repository te werken, zoals het vraagvak in **Code** doet: `message` zegt wat er moet worden onderzocht of hersteld, en een `incidentId`, `alertId` of `aiInsightId` geeft mee waar je naar kijkt. Voor de tool geldt hetzelfde als voor een verzoek in **Code**: het abonnement van het project, toestemming om de repository te bewerken, AI ingeschakeld in het project, de verbinding van de repository, een LLM-provider, de daglimieten en een Runner die online is. De taak begint vanaf de hoofdbranch van de repository, of vanaf `baseBranch`, en opent een pull request als ze code wijzigt; `list_code_tasks` laat zien hoe het ermee gaat. De tool zet werk in gang, dus een alleen-lezen verbinding kan hem niet gebruiken; maak verbinding met `?toolsets=closed-loop` om hem in de lijst te krijgen.

De tool **`watch_pull_request_in_production`** vraagt OneUptime een pull request te volgen die het niet zelf heeft geopend, maar een persoon of een andere agent, via de merge en de deploy tot een oordeel uit productie: `pullRequestUrl`, of `codeRepositoryId` en `pullRequestNumber`, zegt welke het is, en `checkType` zegt wat productie moet laten zien, zoals een uitzondering die ophoudt of een span die sneller wordt. De tool **`get_pull_request_production_verdict`** leest hoe een gevolgde pull request ervoor staat: niet gestart, wacht op zijn deploy, wordt gevolgd, geverifieerd, regressie of niet te verifiëren, met wat er is uitgerold en wanneer. Een pull request laten volgen verandert wat OneUptime volgt, dus een alleen-lezen verbinding kan alleen oordelen lezen.

De tool **`trigger_runbook`** start een uitvoering van een runbook, zoals **Uitvoeren** op de pagina ervan doet: `runbookId` zegt welk runbook, een `incidentId`, `alertId` of `scheduledMaintenanceId` koppelt de uitvoering aan waar ze over gaat, en `inputs` geeft de stappen hun waarden. Voor de tool geldt hetzelfde als voor het starten van een uitvoering in het dashboard: toestemming om runbooks uit te voeren, een toekenning waarvan de labels het runbook omvatten, een incident, waarschuwing of onderhoudsgebeurtenis die je kunt lezen, en bij een privé-incident of een privéwaarschuwing de beperking tot de eigenaren. De tool zet werk in gang, dus een alleen-lezen verbinding kan hem niet gebruiken; maak verbinding met `?toolsets=closed-loop` of `?toolsets=workflows` om hem in de lijst te krijgen.

De tool **`trigger_workflow`** voert een workflow uit, zoals **Workflow uitvoeren** in de Bouwer ervan doet: `workflowId` zegt welke workflow, `data` geeft de trigger waarmee hij moet werken, `isDryRun` voert de workflow uit zonder de stappen die iets wijzigen, en `failOnUnresolvedReferences` stopt hem bij een `{{...}}`-verwijzing die niets oplevert. Bij een workflow waarvan de trigger over een record gaat, geef je het record op met zijn nummer, zoals `INC-8`, of met zijn ID. Voor de tool geldt hetzelfde als voor het uitvoeren van een workflow in het dashboard: toestemming om workflows uit te voeren, een toekenning waarvan de labels de workflow omvatten, en de rechten waarmee de workflow werkt. Een workflow die uit staat, wordt alleen uitgevoerd wanneer een persoon hem start, als testrun, dus een API-sleutel kan er zo geen starten. De tool zet werk in gang, dus een alleen-lezen verbinding kan hem niet gebruiken; maak verbinding met `?toolsets=closed-loop` of `?toolsets=workflows` om hem in de lijst te krijgen.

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
- **`decide_data_security_proposal`**: **Goedkeuren** of **Negeren** voor een voorstel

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

De andere `list_`-tools, voor incidenten, monitoren en elk ander soort record, sorteren zoals de API dat doet: een veld krijgt een richting, of `{ "direction": "DESC", "nulls": "LAST" }` om de records zonder waarde erin achteraan te zetten, en een relatie met één record sorteert op een veld van het record dat ze noemt, zoals in `{ "incidentSeverity": { "order": "ASC" } }`. `oneuptime_describe_resource` markeert elke zulke relatie met `sort` en noemt de velden waarop ze sorteert onder `sortBy`.

## Veldselectie en paginering

De tools `get_` en `list_` nemen een optionele array `select` met veldnamen. Standaard komt elk leesbaar veld terug, behalve de zware (JSON-, zeer lange tekst- en HTML-kolommen), die in `select` moeten worden opgevraagd. Een status of een ernstniveau komt terug met zijn naam naast zijn ID: de `currentIncidentState` van een incident als `{"_id": ..., "name": "Resolved", "isResolvedState": true}`, zijn `incidentSeverity` met zijn `name`, de status en het ernstniveau van een waarschuwing op dezelfde manier, en de `currentMonitorStatus` van een monitor met of hij operationeel of offline is. Zo kan een agent met alleen `list_incidents` zeggen welke incidenten nog open zijn en hoe ernstig elk is.

Ook geheime velden, zoals `webhookSecretKey` van een workflow of `incomingRequestSecretKey` van een monitor, worden weggelaten. Een tool geeft zo'n veld alleen terug als `select` het noemt, en alleen aan een aanroeper die het mag lezen. `oneuptime_describe_resource` markeert deze velden met `secret`. Een client die met **Alleen lezen** is gekoppeld, krijgt nooit een geheime sleutel die alleen mensen die het record mogen wijzigen kunnen lezen, zoals deze twee: wie er een heeft, kan de workflow uitvoeren of gegevens namens de monitor versturen. Moet een client er een kunnen lezen, koppel hem dan opnieuw en kies **Lezen en schrijven**.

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
