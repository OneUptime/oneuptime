# MCP-server

OneUptimes MCP-server lader en AI-assistent arbejde direkte med dit OneUptime-projekt. Forbind Claude, Cursor, VS Code med GitHub Copilot eller en anden klient til Model Context Protocol (MCP), og bed den om at se på en hændelse, forespørge logs og spor, kvittere for en advarsel eller oprette en monitor: den kalder OneUptimes værktøjer med dine tilladelser eller med en API-nøgles.

:::cards
- [Forbind en klient](#forbind-en-klient): Giv din klient serverens adresse, og log ind.
- [Log ind med OneUptime](#log-ind-med-oneuptime): Hvad en forbundet klient må, og hvordan du afbryder den.
- [Få din API-nøgle](#få-din-api-nøgle): Til en agent, der kører uden opsyn.
- [Fejlfinding](#fejlfinding): Problemer med login, tilladelser og forbindelse.
:::

Denne side handler om AI-assistenter, der forbinder til OneUptime. Hvis OneUptime AI i stedet skal bruge værktøjerne fra andre MCP-servere, f.eks. AWS' eller GitHubs, se [Eksterne MCP-servere](/docs/ai/external-mcp-servers).

## Sådan virker det

MCP-serveren er en del af hver OneUptime-instans, på `/mcp` på samme adresse som dashboardet, og taler streamable HTTP-transporten. Der er intet at installere.

- **OneUptime Cloud**: `https://oneuptime.com/mcp`
- **Selvhostet**: `https://your-oneuptime-domain.com/mcp`

```mermaid title="Sådan når en klient dit projekt"
flowchart TB
    C["Din MCP-klient:<br/>Claude, Cursor,<br/>VS Code"] -->|"HTTP til /mcp"| M["OneUptimes<br/>MCP-server"]
    M --> W{"Hvordan<br/>identificerer<br/>klienten sig?"}
    W -->|"den loggede ind"| P["Som dig, i det<br/>projekt,<br/>du valgte"]
    W -->|"en API-nøgle"| K["Som nøglen, i<br/>nøglens projekt"]
    W -->|"ingen af<br/>delene"| U["Kun værktøjer til<br/>offentlige<br/>statussider"]
    P --> A["OneUptimes API,<br/>med præcis de<br/>tilladelser"]
    K --> A
```

Serveren er tilstandsløs: den udsteder ingen sessions-id'er, og hver anmodning står for sig selv, så den virker bag load balancere og med flere replikaer.

## Hvad værktøjerne dækker

- **Monitorer**: opret og konfigurer monitorer, tjek deres status og se deres historik.
- **Hændelseshåndtering**: opret, kvitter for og løs hændelser, tilføj interne eller offentlige noter, og følg dem til løsning.
- **Advarsler**: kvitter for og løs advarsler, tilføj noter, og administrer advarslers tilstande og alvorlighedsgrader.
- **Teams og vagt**: administrer teams og vagtpolitikker.
- **Statussider**: administrer statussider, og slå meddelelser op.
- **Planlagt vedligeholdelse**: opret og administrer vedligeholdelseshændelser.
- **Telemetri**: forespørg logs, metrikker, spor, undtagelser, monitorlogs, sikkerhedshændelser og mere, kun læsning.

Der er værktøjer til at oprette, hente, liste, opdatere, slette og tælle for 68 slags poster, værktøjer til at liste og tælle for 9 slags telemetri og værktøjer lavet til hændelseshåndtering. En slags post uden et felt, du kan ændre, når den er oprettet, som en hændelses kobling til en advarsel, har intet opdateringsværktøj. Skrivebeskyttede værktøjer har `readOnlyHint`, og alle værktøjer, der ændrer noget, har `destructiveHint`, så en klient selv kan køre skrivebeskyttede kald og spørge dig før enhver ændring. `openWorldHint` markerer de værktøjer, der rækker ud over dit projekt: værktøjerne til offentlige statussider; de ændringer, der vises på en statusside og sendes til dens abonnenter, som en ny hændelse, en ændring af dens tilstand eller en offentlig note; invitationer, som sendes på e-mail til personer, der endnu ikke behøver at være med i dit projekt; og de værktøjer, der opretter eller ændrer en monitor, et datalager eller et BI-værktøj, da OneUptime derefter kontakter den adresse, du angiver. Et mislykket værktøjskald kommer tilbage som et værktøjsresultat (`isError: true`) med en `statusCode`, detaljerne og et forslag, ikke som en MCP-protokolfejl, så agenten kan læse fejlen og rette sig selv. Som standard returnerer `tools/list` det udvalgte `core`-værktøjssæt (op til 60 værktøjer), så IDE-klienter holder sig inden for deres grænser; tilføj `?toolsets=core,incidents,monitors,telemetry` eller `?toolsets=all` for at vælge hvilke værktøjsgrupper der vises. Dato- og farvefelter accepterer almindelige ISO-8601-strenge (`"2026-07-04T00:00:00Z"`) og hex-farver (`"#ff0000"`) såvel som typede objekter.

## Før du begynder

- En OneUptime-instans: OneUptime Cloud eller selvhostet.
- En MCP-klient, såsom Claude Code, Claude, VS Code med GitHub Copilot eller Cursor.
- En OneUptime-konto at logge ind med eller en OneUptime API-nøgle til en agent, der kører uden opsyn. Værktøjerne til offentlige statussider kræver ingen af delene.
- På OneUptime Cloud Growth-planen eller højere: at forbinde en MCP-klient er tilgængeligt på de samme planer som API-nøgler.

## Forbind en klient

Giv klienten serverens adresse og intet andet. Første gang den har brug for dine data, åbner den OneUptime i din browser, så du kan logge ind (se [Log ind med OneUptime](#log-ind-med-oneuptime)). På en selvhostet instans bruger du `https://your-oneuptime-domain.com/mcp` i stedet for `https://oneuptime.com/mcp`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp
```
Kør derefter `/mcp` i Claude Code, og vælg **oneuptime** for at logge ind.
@tab Claude
Åbn **Customize → Connectors** i Claude, vælg **Add custom connector**, og indtast `https://oneuptime.com/mcp`. Claude beder dig logge ind på OneUptime, første gang den har brug for dine data.
@tab VS Code
Føj dette til din MCP-konfiguration (se [VS Code med GitHub Copilot](#vs-code-med-github-copilot) for, hvor den ligger). VS Code åbner OneUptime, så du kan logge ind, når du starter serveren:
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
Åbn Indstillinger > Apps og forbindelser i ChatGPT, vælg Opret, og indtast `https://oneuptime.com/mcp`. ChatGPT beder dig logge ind i OneUptime, første gang den har brug for dine data.
@tab Codex CLI
```bash
codex mcp add oneuptime --url https://oneuptime.com/mcp
```
Kør derefter `codex mcp login oneuptime` for at logge ind.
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

Enhver anden klient, der understøtter MCP-autorisation, fungerer på samme måde: giv den adressen, så finder den selv resten. Se [Log ind (OAuth 2.1)](#log-ind-oauth-21) for protokollen.

Dashboardet har også disse trin, med din instans' adresse udfyldt: **Projektindstillinger → AI → MCP-server**. Og fra enhver ressource (en monitor, en hændelse, en statusside og så videre) folder du **Udvikler** ud i dens sidemenu og vælger **AI-assistenter**: den side foreslår også prompts, der nævner ressourcen og dens id, så assistenten finder den med det samme. For en ressource, som MCP-serveren endnu ikke har værktøjer til, såsom en monitorgruppe, viser siden, hvordan en assistent, der kan køre kommandoer, i stedet kan arbejde med den gennem REST API'et.

## Log ind med OneUptime

Den enkleste måde at forbinde på er at give din MCP-klient serverens adresse og intet andet. Første gang klienten har brug for dine data, åbner den en OneUptime-side i din browser:

:::steps
1. Log ind på OneUptime, hvis du ikke allerede er logget ind.
2. Vælg det projekt, klienten skal arbejde i.
3. Vælg **Læse- og skriveadgang** eller **Kun læseadgang**.
4. Klik på **Godkend**.
:::

Klienten handler derefter som dig i det projekt. Der er ingen API-nøgle at oprette, kopiere eller rotere, og intet hemmeligt gemmes i en konfigurationsfil.

Hvad en forbundet klient kan:

- **Den har dine tilladelser og aldrig flere.** Det, dine teams tillader dig i projektet, er det, klienten kan. Hvis din rolle ændres, eller du forlader projektet, gælder det fra klientens næste anmodning. At forlade projektet afbryder også klienten: dens autorisation slettes, og du forbinder den igen, hvis du vender tilbage til projektet.
- **Kun læsning betyder kun læsning.** En klient, der er godkendt til kun læsning, kan bruge værktøjerne `get_`, `list_` og `count_`. Værktøjer, der opretter, opdaterer, sletter, kvitterer eller løser, afvises af MCP-serveren og af OneUptime API'et bag den. Du kan aldrig give en klient mere adgang, end den bad om.
- **Den gælder ét projekt.** For at bruge et andet projekt forbinder du klienten igen og vælger det projekt.
- **Den virker kun gennem MCP-serveren.** Klientens adgangstoken accepteres af MCP-endpointet og ingen andre steder. Det kan ikke bruges til at kalde OneUptimes REST API direkte.
- **Instansadministratorer får ingen særbehandling.** En klient, som en master-admin har forbundet, har det, personens teams giver i projektet, ikke adgang til hele instansen.

### Administrer forbundne klienter

Hver klient, der er forbundet ved login, står under **Projektindstillinger → AI → MCP-server** under **Forbundne MCP-klienter**, med hvem der forbandt den, hvad den må, og hvornår den sidst blev brugt. Du ser de klienter, du har forbundet; Projektejere og Projektadministratorer ser alles.

Klik på **Afbryd forbindelse** for at logge en klient ud. Den holder op med at virke med det samme.

En klient forbliver forbundet, så længe den bruges. En klient, der ikke er brugt i 30 dage, skal logge ind igen.

### Styr, hvem der kan forbinde klienter

Alle projektmedlemmer kan som standard forbinde en MCP-klient. For at forhindre et teams medlemmer i det åbner du teamets side **Tilladelser**, åbner **Yderligere indstillinger** nederst og tilføjer tilladelsen **Authorize MCP Client** under **Bloker tilladelser**. Klienter, som de medlemmer allerede har forbundet, holder op med at virke med det samme.

Hvis projektet kræver single sign-on, så log ind på projektet med SSO i din browser, før du godkender en klient. Klientens forbindelse varer lige så længe som det SSO-login; når det udløber, eller den SSO-udbyder, du loggede ind med, slås fra eller slettes, forbinder du klienten igen.

På OneUptime Cloud er det at forbinde en MCP-klient tilgængeligt på de samme planer som API-nøgler (Growth og højere).

I Enterprise Edition registreres hver ændring, en forbundet klient laver, i revisionsloggen under den person, der forbandt den, med klientens navn. Ændringer lavet med en API-nøgle viser nøglens navn.

## Få din API-nøgle

Brug en API-nøgle til en agent, der kører uden opsyn, såsom et planlagt job eller en CI-pipeline, hvor ingen er til stede for at logge ind.

:::steps
### Opret nøglen

Gå til **Projektindstillinger → Avanceret → API-nøgler**, og klik på **Opret API-nøgle**. Giv den et navn, såsom "MCP Server".

### Vælg, hvad den må

Under **Adgang** vælger du **Seer** til en agent, der kun læser, eller **Projektadministrator** til en, der også opretter, opdaterer og sletter (se [Tilladelser for API-nøgler](#tilladelser-for-api-nøgler)).

### Kopier nøglen

Klik på **Opret API-nøgle**. OneUptime viser nøglen én gang, i dialogen **Kopiér din API-nøgle**: kopiér den, før du trykker på **Færdig**.
:::

API-nøgler hører til ét projekt: MCP-serveren tager projektet fra nøglen, så oprettelsesværktøjer aldrig har brug for et `projectId`-argument.

> [!WARNING]
> Giv aldrig en AI-agent en masternøgle. En OneUptime master-API-nøgle accepteres også i denne header og giver administratoradgang til hele instansen. Brug altid en projekt-API-nøgle med det mindste, agenten har brug for: en skrivebeskyttet nøgle er nok til alle værktøjerne `get_`, `list_` og `count_`.

## Forbind med en API-nøgle

Send nøglen i headeren `x-api-key`. En anmodning, der har en API-nøgle med, bliver aldrig bedt om at logge ind. På en selvhostet instans bruger du dit eget domæne i stedet for `oneuptime.com`.

:::tabs
@tab Claude Code
```bash
claude mcp add --transport http oneuptime https://oneuptime.com/mcp --header "x-api-key: your-api-key-here"
```
@tab Claude Desktop
Føj dette til `claude_desktop_config.json`, i `~/Library/Application Support/Claude/` på macOS, `%APPDATA%\Claude\` på Windows eller `~/.config/Claude/` på Linux:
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
Inputvariablen med `"password": true` spørger efter nøglen, når serveren starter, i stedet for at gemme den i klartekst:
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

## VS Code med GitHub Copilot

VS Code 1.99 og nyere understøtter MCP-servere direkte i GitHub Copilot Chat.

:::steps
### Tjek, hvad du har brug for

VS Code 1.99 eller nyere med GitHub Copilot-udvidelsen installeret og logget ind og GitHub Copilot Chat slået til.

### Åbn MCP-konfigurationen

Tryk på `Ctrl+Shift+P` (`Cmd+Shift+P` på macOS), skriv "MCP: Open User Configuration", og tryk på Enter. Det åbner eller opretter filen `mcp.json`. Til kun ét workspace opretter du i stedet `.vscode/mcp.json` i det.

### Tilføj OneUptime

Indsæt VS Code-konfigurationen ovenfor: den uden nøgle til login eller den med en API-nøgle.

### Start serveren

Tryk på `Ctrl+Shift+P` (`Cmd+Shift+P` på macOS), skriv "MCP: List Servers", og vælg **oneuptime** for at starte den. VS Code beder dig første gang om at stole på serveren og derefter om at logge ind eller indtaste din API-nøgle.

### Spørg Copilot

Åbn GitHub Copilot Chat i agenttilstand, og spørg for eksempel "Hvilke monitorer har jeg i OneUptime?", "Vis mig de seneste hændelser" eller "Opret en ny monitor for https://example.com".
:::

## Godkendelse

MCP-serveren fungerer på tre måder.

### Offentlige værktøjer (ingen godkendelse påkrævet)

Uden en API-nøgle eller et login kan en klient bruge de offentlige værktøjer:

- **`oneuptime_help`**: hjælp og vejledning om OneUptimes MCP-værktøjer
- **`oneuptime_list_resources`**: ressourcerne, og hvad du kan gøre med hver
- **`oneuptime_describe_resource`**: en ressources felter, og hvordan du filtrerer, sorterer og vælger på dem
- **`search_docs`**: søg i OneUptimes indbyggede dokumentation
- **`read_docs`**: læs en dokumentationsside i fuld Markdown
- **`get_public_status_page_overview`**: oversigten over en offentlig statusside
- **`get_public_status_page_incidents`**: hændelserne på en offentlig statusside
- **`get_public_status_page_scheduled_maintenance`**: dens vedligeholdelseshændelser
- **`get_public_status_page_announcements`**: dens meddelelser

Værktøjerne til offentlige statussider tager en statussides id (et UUID) eller dens domænenavn. For kun at bruge dem forbinder du med adressen og uden legitimationsoplysninger:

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

En statussides ejere kan slå MCP-adgang fra for den side: åbn **Deling og rapporter** i afsnittet **Avanceret** i statussidens sidemenu, åbn fanen **MCP**, og slå **Aktivér MCP-server** fra. Kontakten gemmer, så snart den slås om. MCP-adgang er slået til som standard. Mens den er slået fra, returnerer de fire værktøjer `get_public_status_page_*` en fejl for den statusside; statussidens websted, dens RSS-feed og dens offentlige JSON-API påvirkes ikke, og de statussideværktøjer, der kræver login (`get_status_page`, `list_status_pages` og så videre), virker fortsat for sidens eget projekt.

### Log ind (OAuth 2.1)

Alle andre værktøjer skal vide, hvem der kalder. En klient, der ikke sender legitimationsoplysninger og kalder et af dem, får `401 Unauthorized` med en `WWW-Authenticate`-header, der peger på serverens metadata for den beskyttede ressource. Det er signalet, en MCP-klient reagerer på for at logge dig ind; `initialize`, `tools/list` og de offentlige værktøjer beder aldrig om det.

Serveren implementerer [MCP-autorisationsspecifikationen](https://modelcontextprotocol.io/specification/latest/basic/authorization):

- **Flow**: OAuth 2.1 authorization code med PKCE (kun `S256`). Adgangstokens sendes som `Authorization: Bearer`.
- **Opdagelse**: metadata for beskyttet ressource (RFC 9728) og metadata for autorisationsserver (RFC 8414). Udsteder og ressource er begge `https://<host>/mcp`.
- **Klientidentitet**: et Client ID Metadata Document (klient-id'et er en `https`-URL, som serveren henter) eller Dynamic Client Registration (RFC 7591). Ingen klient skal registreres af en administrator.
- **Omfang**: `mcp:read` for værktøjerne `get_`, `list_` og `count_`; `mcp:write` tilføjer alle værktøjer, der ændrer noget, og omfatter `mcp:read`. Et skrivebeskyttet token, der kalder et skriveværktøj, får `403` med `error="insufficient_scope"`.
- **Tokens' levetid**: et adgangstoken varer én time. Et refresh-token varer 30 dage og udskiftes, hver gang det bruges; at bruge et refresh-token, der allerede er udskiftet, afslutter forbindelsen.
- **Ressourceindikatorer** (RFC 8707): et token udstedes til `https://<host>/mcp` og accepteres ingen andre steder.
- **Tilbagekaldelse** (RFC 7009): tilbagekaldelse af et af de to tokens afslutter forbindelsen.

### API-nøgle

En agent, der kører uden opsyn, sender en OneUptime API-nøgle i en af disse headere:

- `x-api-key`: din OneUptime API-nøgle
- `Authorization`: et bearer-token med din API-nøgle (f.eks. `Bearer your-api-key-here`)

Skemaet `Bearer` skelner ikke mellem store og små bogstaver. En anmodning, der har en API-nøgle med, bliver aldrig bedt om at logge ind.

På OneUptime Cloud virker API-nøgler kun, mens projektet er på **Growth** eller højere. Under det svarer alle værktøjer, der kræver nøglen, `402` med en besked, der nævner planen, og agenten får besked om ikke at prøve igen. Intet slettes: nøglen virker igen, som den er, når projektet er tilbage på Growth, uden at noget skal forbindes igen. En klient, der er forbundet ved login, handler som en person og virker fortsat ([API-nøgler og SCIM under deres plan](/docs/api-reference/api-reference#api-nøgler-og-scim-under-deres-abonnement)).

## Tilgængelige endpoints

| Endpoint | Metode | Beskrivelse |
| --- | --- | --- |
| `/mcp` | POST | JSON-RPC-anmodninger til værktøjskald og andre handlinger |
| `/mcp` | GET | Uden en SSE-`Accept`-header: en kort JSON-beskrivelse af serveren. Med en: `405`, fordi den tilstandsløse server ikke tilbyder en selvstændig SSE-strøm (klienter, der følger specifikationen, fortsætter uden den) |
| `/mcp` | DELETE | Gør intet: serveren er tilstandsløs, så der er ingen session at afslutte |
| `/mcp/health` | GET | Sundhedstjek |
| `/mcp/tools` | GET | Listen over værktøjer, som almindeligt REST |

MCP-klienter, der logger ind, bruger også OAuth-endpointsene nedenfor. En klient finder dem selv; de er listet for folk, der skriver en klient eller sætter en proxy op.

| Endpoint | Metode | Beskrivelse |
| --- | --- | --- |
| `/mcp/.well-known/oauth-protected-resource` | GET | Metadata for beskyttet ressource (RFC 9728). Også på `/.well-known/oauth-protected-resource/mcp` |
| `/.well-known/oauth-authorization-server/mcp` | GET | Metadata for autorisationsserver (RFC 8414). Også på `/mcp/.well-known/oauth-authorization-server` |
| `/mcp/oauth/authorize` | GET | Autorisations-endpoint: hvor klienten sender din browser hen for at logge ind |
| `/mcp/oauth/token` | POST | Token-endpoint: veksler en autorisationskode eller et refresh-token |
| `/mcp/oauth/register` | POST | Dynamisk klientregistrering (RFC 7591) |
| `/mcp/oauth/revoke` | POST | Tilbagekaldelse af tokens (RFC 7009) |

For at tjekke, at serveren kører, og liste dens værktøjer:

```bash
curl https://oneuptime.com/mcp/health
curl https://oneuptime.com/mcp/tools
```

## Tools not available yet

This server does not offer the following tools of OneUptime's MCP server yet. They are not listed, and a client that calls one by name is told that nothing was done and which issue tracks what the tool waits on.

- **Setting things up**: `apply_setup_health_fix`, `set_up_paging`, `add_to_on_call_policy`, `invite_people`, `set_how_to_reach_me`, `add_monitors_to_status_page`, `who_is_told`, whose Ask AI setup actions are not ported yet ([issue 15674](https://github.com/OneUptime/oneuptime/issues/15674))
- **Data Security**: `query_data_security_proposals`, `draft_data_security_rule`, `scrub_data_security_finding`, `judge_data_security_finding`, `change_data_security_issue`, `set_data_store_owners`, `save_data_security_rule`, `respond_on_data_store`, `fix_data_security_issue_with_ai`, `decide_data_security_proposal`, whose Ask AI Data Security actions are not ported yet ([issue 14516](https://github.com/OneUptime/oneuptime/issues/14516))

Every other tool this page names works.

## Værktøjer til hændelseshåndtering

Ud over værktøjerne for hver slags post har serveren værktøjer lavet til at håndtere hændelser og advarsler:

- **`acknowledge_incident`** / **`resolve_incident`**: flyt en hændelse til projektets tilstand Acknowledged eller Resolved, ligesom dashboardets knap gør
- **`acknowledge_alert`** / **`resolve_alert`**: det samme for advarsler
- **`add_incident_note`**: tilføj en note til en hændelse med `visibility: "internal"` (kun dem, der kan se hændelsen, standarden) eller `visibility: "public"` (slået op på statussiden). Markdown understøttes
- **`add_alert_note`**: tilføj en intern note til en advarsel

Et typisk forløb: `list_incidents` → `acknowledge_incident` → undersøg med `list_logs` → `add_incident_note` (offentlig) → `resolve_incident`.

Værktøjet **`oneuptime_whoami`** returnerer det projekt, dine legitimationsoplysninger hører til (dets id og navn). For en klient, der loggede ind, siger det også, hvem den er logget ind som, og om den må lave ændringer. Det er et godt første kald, så en agent kan orientere sig, og da oprettelsesværktøjer tager `projectId` fra legitimationsoplysningerne, behøver agenten aldrig at angive et projekt-id.

Værktøjet **`get_setup_health`** kontrollerer, hvad der er fejlkonfigureret eller mangler i projektet (monitorer uden vagtplan, ubekræftede notifikationsmetoder, afbrudte sonder, statussider uden monitorer) og returnerer den anbefalede løsning for hvert fund. Det ændrer intet. It answers a client that signed in, as the Setup health page answers a member of the project, and refuses an API key.

Værktøjet **`oneuptime_call_read_tool`** kører ethvert skrivebeskyttet projektværktøj, som findes via `oneuptime_list_resources` — såsom `list_security_events`, `get_runbook` eller `get_data_table_lineage` — selv når det ikke er opført direkte i standardværktøjssættet `core`. Angiv `tool` og et valgfrit `arguments`-objekt. Det ændrer intet og afviser skriveværktøjer; opret forbindelse med `?toolsets=all` eller et domæneværktøjssæt for at kalde skriveværktøjer uden for `core`.

Værktøjet **`get_data_table_freshness`** fortæller en agent, om en tabel, som Data Observability overvåger, er frisk, før den bruger dataene: frisk eller forsinket målt på tabellens egen rytme, hvornår den sidst blev ændret, dens åbne advarsler, og hvordan den seneste kørsel af hver pipeline, der skriver den, gik. Angiv `table` som `schema.table`, tabellens navn alene eller dens ID. Det ændrer intet.

Værktøjet **`get_data_table_lineage`** fortæller en agent, hvad en overvåget tabel er bygget af, og hvad der er bygget af den, før den ændrer tabellen eller stoler på dens data: de opstrøms og nedstrøms tabeller, der er forsinkede, slettede, har åbne advarsler, eller hvis pipeline fejlede ved sin seneste kørsel, de nærmeste først, hver med hvor mange trin væk den er, så resten, de pipelines, der indlæser dens kilder udefra, og de BI-dashboards, der er bygget på den. Det går tre trin i hver retning, eller op til fem med `depth`. Angiv `table` som for `get_data_table_freshness`. Det ændrer intet.

Værktøjet **`oneuptime_move_in_list`** flytter en række i en ordnet liste, for eksempel en alvorsgrad, en hændelsestilstand eller en monitorstatus, til en anden rækkes plads, ligesom når du trækker den i dashboardet: rækkerne imellem rykker én plads, og det svarer med hver række, hvis nummer ændrede sig. Angiv `resource` (for eksempel `Incident Severity`), rækkens `id` og `placeOfId`, id'et på den række, hvis plads den tager. Skriver du en rækkes nummer med dens `update_`-værktøj, placeres kun den række, ved siden af en række, der allerede har det nummer.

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

## Værktøjer til at sætte ting op

Serveren har også Spørg AI's opsætningshandlinger, ét kald hver: det, du sætter op, i stedet for én post ad gangen. Hver opretter de poster, som Spørg AI og de guidede opsætninger opretter for de samme svar, med de samme tjek:

- **`set_up_website_monitoring`**: en monitor for et website eller en API på en adresse, som åbner en hændelse, når adressen ikke svarer eller svarer med en fejl. Den er din, og en adresse, som en monitor allerede tjekker, får ikke en anden
- **`set_up_service_monitor`**: en af de monitorer, som den guidede opsætning af telemetri anbefaler for en tjeneste, der sender telemetri: for fejlende forespørgsler, langsomme forespørgsler, uhåndterede undtagelser eller en stigning i fejllogge. Den åbner en advarsel til dit team, og en monitor, som tjenesten allerede har, får ikke en anden
- **`set_up_paging`**: i et projekt, der endnu ikke tilkalder nogen, dets første vagtpolitik, som tilkalder dig og de personer og teams, du nævner, ved hver ny hændelse og hver ny advarsel
- **`add_to_on_call_policy`**: medlemmer og teams føjet til en vagtpolitik, som projektet har, på et af dens niveauer eller som et nyt niveau, der tilkalder dem, når ingen kvitterer. Den, et niveau allerede tilkalder, bliver ikke tilføjet to gange. Den, der er inviteret og ikke er med endnu, bliver tilføjet med den adresse, invitationen blev sendt til, og tilkaldt, når de er med. En adresse uden en invitation til projektet bliver ikke tilføjet
- **`invite_people`**: personer inviteret til projektet via e-mail. Hver af dem får en invitationsmail i dit navn, og en adresse, der allerede er i projektet, bliver ikke inviteret igen. De bliver først tilkaldt, når de er med, og `add_to_on_call_policy` kan føje dem til en vagtpolitik med deres adresse inden da
- **`set_how_to_reach_me`**: hvordan tilkald når dig, for eksempel en sms med det samme og et opkald efter fem minutter. Den erstatter dine indstillinger i Sådan når man mig og bruger kun de metoder, du har bekræftet. Et nummer til sms eller opkald, som en administrator har tilføjet for dig, tæller her som bekræftet, hvis din server sender tilkald til det, før du bekræfter det
- **`publish_status_page`**: en offentlig statusside, der viser de monitorer, du nævner
- **`add_monitors_to_status_page`**: monitorer sat på en statusside, som projektet har
- **`who_is_told`**: hvem der får besked, når en monitor er nede, og hvad der ville forhindre, at nogen bliver nået. Den ændrer intet

De handler som dig, logget ind med OAuth: en API-nøgle til et projekt kan ikke bruge de otte, der opretter noget. Din klient spørger dig før hver af dem, og dens svar siger, hvad der blev oprettet. Det, der mangler, for eksempel en tilladelse, en adresse eller plads i abonnementet, siges, før noget oprettes.

## Værktøjer til Datasikkerhed

Serveren har også [Spørg AI's handlinger i Datasikkerhed](/docs/data-security/integrations#spørg-ai), ét kald hver. Hver foretager præcis den ændring, dens knap foretager i Datasikkerhed, som dig og med dine tilladelser, efter de samme tjek:

- **`query_data_security_proposals`**: hvad OneUptime AI foreslår og venter på en person med, de mest risikable først. Med `which: "data-types"` de datatyper, det har fundet, og som scanninger endnu ikke leder efter: hver enkelts navn, kategori og følsomhed, hvordan den blev bevist, og de datalagre og felter, den står i, aldrig en værdi. Den ændrer intet
- **`draft_data_security_rule`**: en residens-, ejer- eller etiketregel lavet ud fra en sætning, som »personoplysninger fra EU skal blive i EU«, med de datalagre, den rammer i dag. Den ændrer intet
- **`scrub_data_security_finding`**: **Rens** på et fund i telemetrien
- **`judge_data_security_finding`**: **Bekræft**, eller **Ikke følsom** med en begrundelse, og det samme for lignende fund
- **`change_data_security_issue`**: **Genåbn**, **Tildel**, **Accepter risiko** eller **Ikke et problem**
- **`set_data_store_owners`**: et datalagers ejere, tilføjet eller fjernet
- **`save_data_security_rule`**: en regel, som `draft_data_security_rule` har lavet
- **`respond_on_data_store`**: en reaktionshandling gennem datalagerets cloudforbindelse, som **Bloker offentlig adgang**
- **`fix_data_security_issue_with_ai`**: **Ret med AI**, en pull request, som nogen gennemgår og fletter
- **`decide_data_security_proposal`**: **Godkend** eller **Skjul** på et forslag

Spørg AI spørger en person før nogle af disse i alle tilstande, på et kort, der siger, hvad der ændres, hvad der holder op med at virke, og hvad det koster: at reagere på et datalager, **Ikke følsom**, **Accepter risiko**, **Ikke et problem**, at ændre et datalagers ejere, at gemme en regel, at beslutte om et forslag, en rensning, som noget læser, og **Bekræft** i et projekt, der kalder nogen ved et kritisk problem. Denne server kan ikke vise dig det kort, så den afviser dem, siger hvorfor og nævner den side i OneUptime, hvor du foretager ændringen. Intet køres nogensinde uden det.

Det samme gælder værktøjerne til at oprette, opdatere og slette, både for en klient, der er logget ind med OAuth, og for en API-nøgle, uanset dens tilladelser: En skriveoperation, der foretager en af de ændringer, afvises med de samme ord, og svaret nævner den samme side. `update_data_security_issue` sætter ikke `status` til `Accepted` eller `Not an issue`, `update_data_store_finding` slår ikke `isSuppressed` til, og heller ikke `isConfirmed`, hvor nogen kaldes ved et kritisk problem, og `create_residency_rule` gemmer ingen regel. De foretager heller ikke det, som OneUptime AI spørger en person om først, uanset hvad dens regler siger: en datatype, der slås fra i `disabledDataTypeIds`, en placering, der udelades fra et datalagers scanninger i `scanExclusions`, eller et trin i en sikkerhedsplaybook, der inddæmmer en trussel eller reagerer på et datalager, uden at nogen har godkendt det. Og `update_label` omdøber ikke en etiket, der siger produktion, som `Production` eller `env: prod`, til et navn, der ikke gør, og `delete_label` sletter ingen sådan: En sådan etiket holder de cloudressourcer, den sidder på, fri af tidsplaner uden for arbejdstid og af AI-regler, der handler uden at spørge, og afvisningen nævner **Projektindstillinger → Grundlæggende → Etiketter**, hvor du foretager ændringen.

Alle andre skriveoperationer foretages som før: et problem, der genåbnes, tildeles eller løses, et fund, der markeres som følsomt igen, en regel, der omdøbes eller slås fra, en datatype, der slås til igen, enhver anden etiket, der omdøbes eller slettes. `oneuptime_describe_resource` siger, hvilke skriveoperationer på en ressource der afvises, og agenten får besked om ikke at prøve en af dem igen og heller ikke at foretage den på en anden måde.

De andre handler som dig, logget ind med OAuth: En projekt-API-nøgle kan ikke bruge dem og bruger kun de to, der ikke ændrer noget. På en selvhostet server efterlader `MCP_READ_ONLY=true` kun de værktøjer, der ikke ændrer noget, og `MCP_ALLOW_DESTRUCTIVE=false` afviser at fjerne et datalagers ejere, hvilket sletter dem.

## Forespørgsel på telemetri

Logs, metrikker, spor (spans), undtagelser, monitorlogs og de andre slags telemetri findes som skrivebeskyttede værktøjer `list_` og `count_` (`list_logs`, `list_metrics`, `list_spans`, `list_exception_instances`, `list_monitor_logs` og deres `count_`-modstykker). Telemetri kommer ind gennem OpenTelemetry, så der er ingen oprettelsesværktøjer.

Forespørg altid telemetri med et tidsinterval. Et forespørgselsfelt tager en værdi eller et operatorobjekt:

```json
{
  "query": {
    "time": { "_type": "GreaterThan", "value": "2026-07-04T00:00:00.000Z" }
  },
  "sort": { "time": "DESC" },
  "limit": 50
}
```

Operatorerne er `EqualTo`, `NotEqual`, `IsNull`, `NotNull`, `EqualToOrNull`, `GreaterThan`, `LessThan`, `GreaterThanOrEqual`, `LessThanOrEqual`, `InBetween`, `Search` og `Includes`. Sorteringsværdier er `"ASC"` eller `"DESC"`.

Værktøjerne `list_` og `count_` tager ethvert felt, så listen over værktøjer er lille nok til, at en klient kan indlæse den på én gang. For at se en ressources felter, hvad hvert felt betyder, og hvilke operatorer det tager, kalder en agent `oneuptime_describe_resource` med ressourcen eller et af dens værktøjer, for eksempel `Incident` eller `list_incidents`.

De andre `list_`-tools, for hændelser, monitorer og alle andre slags poster, sorterer, som API'et gør: et felt tager en retning, eller `{ "direction": "DESC", "nulls": "LAST" }` for at sætte posterne uden en værdi i det sidst, og en relation til én post sorterer efter et felt i den post, den nævner, som i `{ "incidentSeverity": { "order": "ASC" } }`. `oneuptime_describe_resource` markerer hver sådan relation med `sort` og nævner de felter, den sorterer efter, under `sortBy`.

## Feltvalg og paginering

Værktøjerne `get_` og `list_` tager et valgfrit `select`-array med feltnavne. Som standard kommer alle læsbare felter tilbage undtagen de tunge (JSON, meget lang tekst og HTML-kolonner), som skal bedes om i `select`. En tilstand, en status eller en alvorsgrad kommer tilbage med sit navn ved siden af sit id: en hændelses `currentIncidentState` som `{"_id": ..., "name": "Resolved", "isResolvedState": true}`, dens `incidentSeverity` med sit `name`, en advarsels tilstand og alvorsgrad på samme måde, og en monitors `currentMonitorStatus` med, om den er i drift eller offline. Så kan en agent alene ud fra `list_incidents` sige, hvilke hændelser der stadig er åbne, og hvor alvorlig hver enkelt er.

Listeværktøjer bladrer med `limit` (10 som standard, højst 100) og `skip`, og hvert listesvar siger præcis, hvad det returnerede:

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

## Eksempler på brug

### Hverdagsspørgsmål

```text
"What's the current status of all my monitors?"
"Show me incidents from the last 24 hours"
"List the teams in this project"
"Show me our on-call policies"
```

### Monitorer og hændelser

```text
"Create a new website monitor for https://example.com that checks every 5 minutes"
"Set up an API monitor for https://api.example.com/health with a 30-second timeout"
"Disable the monitor for staging.example.com while we're doing maintenance"
"Create a high-priority incident for the database outage affecting user authentication"
"Add a note to incident #123 saying 'Database connection restored, monitoring for stability'"
"Mark incident #456 as resolved"
```

### Statussider

```text
"Update our status page to show 'Investigating Payment Issues' for the payment service"
"Create a status page announcement about scheduled maintenance this weekend"
```

### Forespørgsler på offentlige statussider (ingen API-nøgle påkrævet)

Disse virker uden legitimationsoplysninger, alene med værktøjerne til offentlige statussider:

```text
"What's the current status of status.example.com?"
"Show me recent incidents from the OneUptime status page"
"Are there any maintenance events on status.acme.com?"
"Get the latest announcements from my public status page with ID abc123-..."
```

### Flere trin på én gang

```text
"Create a scheduled maintenance window for Saturday 2-4 AM, disable all monitors for api.example.com during that time, and update the status page"
"Show me all monitors that have been down in the last hour, create incidents for any that don't already have one"
```

## Tilladelser for API-nøgler

| Hvad agenten gør | Vælg under **Adgang** |
| --- | --- |
| Læser kun | **Seer**, eller tilføj læsetilladelser på nøglens side |
| Opretter, opdaterer og sletter også | **Projektadministrator**, eller tilføj rollen Projektadministrator på nøglens side |

Giv hver nøgle det mindste, den har brug for, roter nøgler jævnligt, hav en separat nøgle til hvert miljø, og hold øje med, hvad hver nøgle gør i OneUptime.

## Konfiguration ved selvhosting

Login virker direkte på en selvhostet instans. To indstillinger ændrer det:

| Miljøvariabel | Helm-værdi | Hvad den gør |
| --- | --- | --- |
| `DISABLE_MCP_OAUTH` | `mcpOAuth.disabled` | Sæt til `true` for at slå login fra. OAuth-endpointsene leveres ikke længere, og MCP-serveren accepterer kun API-nøgler. Intet slettes; forbundne klienter virker igen, når det slås til igen. |
| `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS` | `mcpOAuth.disableClientIdMetadataDocuments` | Sæt til `true` på en instans, der ikke kan nå internettet. En klient kan identificere sig med en URL, som OneUptime henter; med denne indstilling registrerer klienter sig i stedet direkte hos din instans, hvilket ikke kræver nogen udgående anmodning. |

Hvis du kører din egen reverse proxy foran OneUptime, så send `/.well-known/oauth-protected-resource` og `/.well-known/oauth-authorization-server` (og alt under dem) videre til OneUptime sammen med `/mcp`. Den medfølgende ingress gør det allerede.

Serveren bygger hver OAuth-URL ud fra indstillingerne `HOST` og `HTTP_PROTOCOL`, så de skal passe til den adresse, folk bruger til at nå din instans.

## Fejlfinding

### Problemer med login

- **Klienten beder mig aldrig om at logge ind**: klienten understøtter måske ikke MCP-autorisation, eller den er konfigureret med en API-nøgle-header, som har forrang. Fjern headeren for i stedet at logge ind.
- **Mit projekt er gråt på autorisationssiden**: siden siger hvorfor ved siden af projektnavnet: projektets plan omfatter ikke forbindelse af MCP-klienter, projektet kræver SSO, og denne browser har ikke logget ind på det med SSO, eller dit team er blokeret fra at forbinde klienter.
- **Et værktøj afvises som "read-only"**: klienten blev godkendt til kun læsning. Forbind den igen, og vælg **Læse- og skriveadgang**.
- **Klienten holdt op med at virke**: den blev afbrudt, blev ikke brugt i 30 dage, du blev fjernet fra projektet, eller projektets SSO-login udløb, eller dets udbyder blev slået fra. Forbind den igen.
- **Selvhostet - klienten siger, at den ikke kan finde autorisationsserveren**: tjek, at `HOST` og `HTTP_PROTOCOL` passer til din offentlige adresse, og at din proxy sender stierne `/.well-known/oauth-*` videre.

### Tilladelsesfejl

API-nøglen, eller for en klient, der loggede ind, din egen konto, skal have de rette tilladelser: læseadgang for at liste poster, skriveadgang for at oprette og opdatere dem og sletteadgang for at fjerne dem.

### Forbindelsesproblemer

Tjek, at OneUptime-adressen er korrekt og kan nås, at API-nøglen er gyldig, og at sundhedsendpointet svarer (se [Tilgængelige endpoints](#tilgængelige-endpoints)).

### Ugyldig API-nøgle

- Tjek API-nøglen i dine OneUptime-indstillinger, uden ekstra mellemrum eller tegn
- Tjek, at nøglen ikke er udløbet
- På OneUptime Cloud betyder en `402`, der siger, at API-nøgler kræver Growth-planen, at projektet ligger under den: opgrader projektet under **Projektindstillinger → Fakturering og fakturaer → Fakturering**, så virker den samme nøgle igen

### Sessionsfejl

MCP-serveren er tilstandsløs: den hverken udsteder eller sporer sessions-id'er, så hver anmodning virker mod enhver replika. En klient, der sender en `mcp-session-id`-header fra en ældre serverversion, kan udelade den; den ignoreres. Opdater en ældre klientkonfiguration, der forventer, at serveren returnerer et sessions-id.

## Tilgængelige ressourcer

| Område | Poster med værktøjer til at oprette, hente, liste, opdatere, slette og tælle |
| --- | --- |
| Overvågning | Monitor, Monitor Status, Monitor Status Event |
| Hændelser | Incident, Incident State, Incident Severity, Incident State Timeline, Incident Public Note, Incident Internal Note, Incident Alert, Postmortem Action Item, Postmortem Comment, Postmortem Status, Postmortem Version |
| Advarsler | Alert, Alert State, Alert Severity, Alert State Timeline, Alert Internal Note |
| Statussider | Status Page, Status Page Announcement |
| Planlagt vedligeholdelse | Maintenance Event, Scheduled Maintenance State, Scheduled Maintenance State Timeline |
| Teams og vagt | Team, On-Call Policy, On-Call Schedule |
| Etiketter | Label |
| Tjenester, SLO'er og værter | Service, Service Level Objective, Host |
| Arbejdsgange og runbooks | Workflow, Runbook |
| Sikkerhed | Security Case, Security Case Evidence, Security Case Note, Security Case Priority, Security Case Status, Security Case Task, Security Detection, Security Playbook |
| Datasikkerhed | Data Store, Data Store Finding, Data Store Access Entry, Data Security Identity, Data Flow, Data Security Issue, Data Security Scan, Data Security Setting, Check Setting, Compliance Setting, Custom Data Type, Residency Rule |
| Dataobservabilitet | Data Asset, Data Check, Data Observability Setting, Data Pipeline, Data Product, Data Reconciliation, BI Tool, BI Dashboard, Warehouse Job |
| Cloud | Cloud Budget, Cloud Cost Group, Cloud Cost Line Item, Cloud Cost Report, Cloud Cost View, Required Tag |

| Område | Telemetri med kun værktøjer til at liste og tælle |
| --- | --- |
| Observabilitet | Log, Metric, Span, Exception Instance, Monitor Log |
| Sikkerhed | Security Event, Threat Intel Indicator |
| Ændringer og omkostninger | Change Event, Kubernetes Cost Allocation |

Værktøjerne er navngivet i snake case: `create_incident`, `get_incident`, `list_incidents`, `update_incident`, `delete_incident` og `count_incidents`, eller `list_logs` og `count_spans` for telemetri. `create_incident` og `create_alert` tager også `ownerUsers` og `ownerTeams`: id'erne på de brugere og teams, der ejer posten fra starten, og som får besked om, at den er oprettet.

## Næste trin

:::cards
- [Spørg AI](/docs/ai/ask-ai): Spørg i stedet om dit projekt inde i OneUptime.
- [OneUptimes API-reference](/docs/api-reference/api-reference): REST API'et bag hvert værktøj.
- [Tilladelser](/docs/permissions/index): Hvad en rolle, et team eller en API-nøgle må.
:::
